//! Guest input and synchronization after a gesture.

use super::Android;
use crate::tool_error::invalid;
use anyhow::{ensure, Result};
use std::{
    sync::LazyLock,
    thread,
    time::{Duration, Instant},
};

// Name, ADB key constant and instrumentation code, in discovery order.
const KEYS: [(&str, &str, i32); 8] = [
    ("home", "KEYCODE_HOME", 3),
    ("back", "KEYCODE_BACK", 4),
    ("recents", "KEYCODE_APP_SWITCH", 187),
    ("power", "KEYCODE_POWER", 26),
    ("volume_up", "KEYCODE_VOLUME_UP", 24),
    ("volume_down", "KEYCODE_VOLUME_DOWN", 25),
    ("enter", "KEYCODE_ENTER", 66),
    ("backspace", "KEYCODE_DEL", 67),
];

pub(crate) static KEY_NAMES: LazyLock<[&str; KEYS.len()]> =
    LazyLock::new(|| KEYS.map(|(name, ..)| name));

pub(crate) fn validate_text(text: &str) -> Result<()> {
    if !text.bytes().all(|b| matches!(b, 32..=126)) || text.contains("%s") {
        return Err(invalid("use printable ASCII without literal %s"));
    }
    Ok(())
}

fn shell_text(text: &str) -> String {
    format!("'{}'", text.replace('\'', "'\\''").replace(' ', "%s"))
}

fn needs_input_sync(owned: bool, api: Option<u32>, windows: bool, reader: bool) -> bool {
    // On WHPX the first hierarchy can arrive before the main activity
    // replaces the splash window. The stock reader already waits for idle.
    owned && (api >= Some(37) || (windows && reader && api >= Some(35)))
}

impl Android {
    pub(super) fn sync_input(&self) -> bool {
        needs_input_sync(
            self.owned.is_some(),
            self.info.api,
            cfg!(windows),
            self.ui_reader.is_some(),
        )
    }

    // Input returns before the guest has drawn the result. Wait only
    // for the remaining frames before reading the UI or typing.
    pub(super) fn settle_input(&mut self) {
        if let Some(tap) = self.last_input.take() {
            let wait_ms = if self.ui_reader.as_ref().is_some_and(|r| r.taps) {
                15
            } else {
                55
            };
            if let Some(delay) = Duration::from_millis(wait_ms).checked_sub(tap.elapsed()) {
                thread::sleep(delay);
            }
        }
    }
    pub fn input_text(&mut self, raw: &str) -> Result<()> {
        validate_text(raw)?;
        self.resume()?;
        self.settle_input();
        let timeout = self.adb_timeout();
        if let Some((reader, timeout)) = self.reader_request(timeout)?.filter(|(r, _)| r.extended) {
            if reader.type_text(raw, timeout)? {
                self.last_input = Some(Instant::now());
                return Ok(());
            }
        }
        self.text(&["shell", "input", "text", &shell_text(raw)])?;
        self.last_input = Some(Instant::now());
        Ok(())
    }
    fn touch(&mut self, x: i32, y: i32, down: bool) -> Result<()> {
        let state = if down { "1" } else { "0" };
        let reply = self.emu(&["event", "mouse", &x.to_string(), &y.to_string(), "0", state])?;
        ensure!(reply.trim() == "OK", "emulator touch failed: {reply}");
        Ok(())
    }
    pub fn tap(&mut self, x: i32, y: i32) -> Result<()> {
        let timeout = self.adb_timeout();
        if let Some((reader, timeout)) = self.reader_request(timeout)?.filter(|(r, _)| r.taps) {
            // Never replay on another transport after a lost acknowledgement.
            reader.tap(x, y, timeout)?;
            self.last_input = Some(Instant::now());
            return Ok(());
        }
        if self.console_touch {
            self.touch(x, y, true)?;
            // On WHPX the emulator can acknowledge both mouse events in
            // under 1 ms, then miss a tap. Hold through one 60 Hz frame.
            #[cfg(windows)]
            thread::sleep(Duration::from_millis(17));
            self.touch(x, y, false)?;
            self.last_input = Some(Instant::now());
            return Ok(());
        }
        if self.sync_input() {
            // Give the guest a complete press and release even under load.
            // A stationary swipe is one touch sequence, never a retry.
            return self.swipe(x, y, x, y, 55);
        }
        self.text(&["shell", "input", "tap", &x.to_string(), &y.to_string()])?;
        self.last_input = Some(Instant::now());
        Ok(())
    }
    pub fn swipe(&mut self, x: i32, y: i32, x2: i32, y2: i32, ms: u32) -> Result<()> {
        let timeout = self.adb_timeout();
        if let Some((reader, timeout)) = self.reader_request(timeout)?.filter(|(r, _)| r.extended) {
            reader.swipe(x, y, x2, y2, ms, timeout)?;
            self.last_input = Some(Instant::now());
            return Ok(());
        }
        if self.console_touch {
            self.touch(x, y, true)?;
            let mut last = (x, y);
            let moves = crate::proc::swipe_steps(x, y, x2, y2, ms, |px, py| {
                self.touch(px, py, true)?;
                last = (px, py);
                Ok(())
            });
            // Release even if an intermediate event failed. Never replay a partial swipe.
            moves.and(self.touch(last.0, last.1, false))?;
            self.last_input = Some(Instant::now());
            return Ok(());
        }
        self.text(&[
            "shell",
            "input",
            "swipe",
            &x.to_string(),
            &y.to_string(),
            &x2.to_string(),
            &y2.to_string(),
            &ms.to_string(),
        ])?;
        self.last_input = Some(Instant::now());
        Ok(())
    }
    pub fn key(&mut self, key: &str) -> Result<()> {
        let &(_, code, keycode) = KEYS
            .iter()
            .find(|&&(name, ..)| name == key)
            .ok_or_else(|| invalid(format!("unsupported key: {key}")))?;
        self.resume()?;
        let timeout = self.adb_timeout();
        if let Some((reader, timeout)) = self.reader_request(timeout)?.filter(|(r, _)| r.extended) {
            reader.key(keycode, timeout)?;
            self.last_input = Some(Instant::now());
            return Ok(());
        }
        self.text(&["shell", "input", "keyevent", code])?;
        self.last_input = Some(Instant::now());
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn android_shell_text_preserves_quotes_and_rejects_ambiguous_escapes() {
        validate_text("I'm here").unwrap();
        assert_eq!(shell_text("I'm here"), "'I'\\''m%shere'");
        assert!(validate_text("100%safe").is_err());
        assert!(validate_text("Café").is_err());
    }

    #[test]
    fn extra_input_synchronization_is_limited_to_owned_emulators() {
        for api in [Some(35), Some(36)] {
            assert!(needs_input_sync(true, api, true, true));
            assert!(!needs_input_sync(false, api, true, true));
            assert!(!needs_input_sync(true, api, false, true));
            assert!(!needs_input_sync(true, api, true, false));
        }
        assert!(needs_input_sync(true, Some(37), false, false));
        assert!(!needs_input_sync(false, Some(37), true, true));
        assert!(!needs_input_sync(true, Some(34), true, true));
        assert!(!needs_input_sync(true, None, true, true));
    }
}
