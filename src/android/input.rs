//! Guest input and synchronization after a gesture.

use super::Android;
use anyhow::{bail, ensure, Result};
use std::{
    thread,
    time::{Duration, Instant},
};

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
            if let Some(delay) = Duration::from_millis(55).checked_sub(tap.elapsed()) {
                thread::sleep(delay);
            }
        }
    }

    pub fn input_text(&mut self, quoted: &str) -> Result<()> {
        self.settle_input();
        self.text(&["shell", "input", "text", quoted])?;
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
        let code = match key {
            "home" => "KEYCODE_HOME",
            "back" => "KEYCODE_BACK",
            "recents" => "KEYCODE_APP_SWITCH",
            "power" => "KEYCODE_POWER",
            "volume_up" => "KEYCODE_VOLUME_UP",
            "volume_down" => "KEYCODE_VOLUME_DOWN",
            "enter" => "KEYCODE_ENTER",
            "backspace" => "KEYCODE_DEL",
            _ => bail!("unsupported key: {key}"),
        };
        self.text(&["shell", "input", "keyevent", code])?;
        self.last_input = Some(Instant::now());
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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
