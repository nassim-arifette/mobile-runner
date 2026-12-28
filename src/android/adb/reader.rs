//! Resident instrumentation for disposable AVDs. Each read requests a
//! fresh accessibility root from the same UiAutomation object.

mod recovery;
mod startup;

use super::AdbSocket;
use crate::android::{avd::ReaderStartupInfo, Android};
use anyhow::{bail, ensure, Context, Result};
use recovery::{matches_reader, reader_digest, READ_APK};
use std::{
    io::Write,
    path::{Path, PathBuf},
    time::{Duration, Instant},
};

pub(in crate::android) fn configured_apk(read_only: bool) -> Result<Option<PathBuf>> {
    if !read_only {
        return Ok(None);
    }
    std::env::var_os("MOBILE_ANDROID_UI_APK")
        .filter(|s| !s.is_empty() && s != "0")
        .map(|s| {
            Path::new(&s)
                .canonicalize()
                .context("MOBILE_ANDROID_UI_APK")
        })
        .transpose()
}

impl Android {
    pub(in crate::android) fn start_reader(&mut self, path: &Path, quickboot: bool) -> Result<()> {
        let port = self
            .adb_direct
            .context("MOBILE_ANDROID_UI_APK needs local ADB shell v2")?;
        ensure!(
            self.info.api.is_some_and(|api| api >= 26),
            "UI reader requires Android API 26+"
        );
        // A cold-booted guest can also lose the instrumentation shell under memory pressure.
        // Pin both builds for recovery, but only reuse a preinstalled APK on Quick Boot.
        let pinned = reader_digest(path);
        let reuse = quickboot
            && pinned.is_some_and(|expected| {
                self.execute(
                    &["exec-out", READ_APK],
                    self.adb_timeout().min(Duration::from_secs(30)),
                )
                .is_ok_and(|apk| matches_reader(expected, &apk))
            });
        if !reuse {
            self.install(path).context("install Android UI reader")?;
        }
        let setting = std::env::var("MOBILE_ANDROID_UI_TAP").ok();
        let taps = match setting.as_deref() {
            Some("0") => false,
            Some("1") => true,
            _ => self.info.api.is_some_and(|api| api >= 35),
        };
        let mut reader = UiReader::connect(port, &self.serial, self.adb_timeout(), taps)
            .context("start Android UI reader. Unset MOBILE_ANDROID_UI_APK for uiautomator dump")?;
        // An older APK can still provide read-only snapshots, unless the
        // caller specifically required touch injection.
        ensure!(
            setting.as_deref() != Some("1") || reader.taps,
            "instrumented taps require API 35+ and a compatible UI APK"
        );
        reader.pinned = pinned;
        self.set_reader(reader);
        Ok(())
    }
}

pub(in crate::android) struct UiReader {
    startup: ReaderStartupInfo,
    pinned: Option<ring::digest::Digest>,
    data: Option<AdbSocket>,
    fast_poll: bool,
    pub(in crate::android) taps: bool,
    pub(in crate::android) extended: bool,
    mut4: bool,
    // Keep 'am instrument -w' alive until after closing its UI socket.
    _instrument: AdbSocket,
}

impl UiReader {
    pub(in crate::android) fn can_reconnect(&self) -> bool {
        self.pinned.is_some() && self.data.is_none()
    }

    fn begin(&mut self, timeout: Duration) -> Result<AdbSocket> {
        // Discard the connection on a truncated frame or a timeout. The
        // next read must never consume the answer to an earlier request.
        let mut data = self
            .data
            .take()
            .context("Android UI reader disconnected. Restart the disposable AVD")?;
        data.deadline = Instant::now() + timeout;
        data.socket.set_write_timeout(Some(data.remaining()?))?;
        Ok(data)
    }

    pub(in crate::android) fn tap(&mut self, x: i32, y: i32, timeout: Duration) -> Result<()> {
        ensure!(self.taps, "UI reader is read-only");
        let mut data = self.begin(timeout)?;
        let mut request = [3u8; 9];
        request[1..5].copy_from_slice(&x.to_be_bytes());
        request[5..9].copy_from_slice(&y.to_be_bytes());
        data.socket.write_all(&request)?;
        let mut reply = [0];
        data.receive(&mut reply)
            .context("instrumented tap delivery unknown")?;
        ensure!(reply == [1], "instrumented tap not acknowledged");
        self.data = Some(data);
        Ok(())
    }

    pub(in crate::android) fn swipe(
        &mut self,
        x1: i32,
        y1: i32,
        x2: i32,
        y2: i32,
        ms: u32,
        timeout: Duration,
    ) -> Result<()> {
        ensure!(
            self.extended,
            "UI reader does not support instrumented swipe"
        );
        let mut data = self.begin(timeout.max(Duration::from_millis(ms as u64 + 5000)))?;
        let mut request = [4u8; 21];
        request[1..5].copy_from_slice(&x1.to_be_bytes());
        request[5..9].copy_from_slice(&y1.to_be_bytes());
        request[9..13].copy_from_slice(&x2.to_be_bytes());
        request[13..17].copy_from_slice(&y2.to_be_bytes());
        request[17..21].copy_from_slice(&(ms as i32).to_be_bytes());
        data.socket.write_all(&request)?;
        let mut reply = [0];
        data.receive(&mut reply)
            .context("instrumented swipe delivery unknown")?;
        ensure!(reply == [1], "instrumented swipe not acknowledged");
        self.data = Some(data);
        Ok(())
    }

    pub(in crate::android) fn key(&mut self, keycode: i32, timeout: Duration) -> Result<()> {
        ensure!(
            self.extended,
            "UI reader does not support instrumented keys"
        );
        let mut data = self.begin(timeout)?;
        let mut request = [5u8; 5];
        request[1..5].copy_from_slice(&keycode.to_be_bytes());
        data.socket.write_all(&request)?;
        let mut reply = [0];
        data.receive(&mut reply)
            .context("instrumented key delivery unknown")?;
        ensure!(reply == [1], "instrumented key not acknowledged");
        self.data = Some(data);
        Ok(())
    }

    pub(in crate::android) fn type_text(&mut self, text: &str, timeout: Duration) -> Result<bool> {
        ensure!(
            self.extended,
            "UI reader does not support instrumented text"
        );
        let raw = text.as_bytes();
        // MUT3 did not distinguish unsupported text from partial input.
        // Leave the entire operation to ADB on that protocol.
        if !self.mut4 || raw.len() > 4096 {
            return Ok(false);
        }
        let mut data = self.begin(timeout)?;
        let mut header = [6u8; 5];
        header[1..5].copy_from_slice(&(raw.len() as i32).to_be_bytes());
        // Keep the command and its bounded UTF-8 argument in one ADB write.
        data.socket.write_all(&[&header[..], raw].concat())?;
        let mut reply = [0];
        data.receive(&mut reply)
            .context("instrumented text delivery unknown")?;
        self.data = Some(data);
        match reply[0] {
            0 => Ok(false),
            1 => Ok(true),
            2 => bail!("instrumented text delivery uncertain, do not replay"),
            _ => bail!("unexpected instrumented text status"),
        }
    }

    pub(in crate::android) fn wait_for_exact(
        &mut self,
        label: &str,
        timeout: Duration,
    ) -> Result<Option<String>> {
        ensure!(
            self.extended,
            "UI reader does not support event-driven wait"
        );
        let raw = label.as_bytes();
        ensure!(!raw.is_empty() && raw.len() <= 4096, "invalid wait label");
        let ms = timeout.as_millis().min(120_000) as i32;
        let mut data = self.begin(timeout + Duration::from_secs(5))?;
        let mut header = [7u8; 9];
        header[1..5].copy_from_slice(&ms.to_be_bytes());
        header[5..9].copy_from_slice(&(raw.len() as i32).to_be_bytes());
        data.socket.write_all(&[&header[..], raw].concat())?;
        let mut status = [0u8; 1];
        data.receive(&mut status)
            .context("event-driven wait_for response interrupted")?;
        if status == [0] {
            self.data = Some(data);
            return Ok(None);
        }
        ensure!(status == [1], "unexpected event-driven wait_for status");
        let mut len_buf = [0u8; 4];
        data.receive(&mut len_buf)?;
        let size = u32::from_be_bytes(len_buf) as usize;
        ensure!(size <= crate::proc::LIMIT, "UI hierarchy too large");
        let mut bytes = vec![0; size];
        data.receive(&mut bytes)?;
        self.data = Some(data);
        Ok(Some(String::from_utf8(bytes)?))
    }

    pub(in crate::android) fn tap_exact(&mut self, label: &str, timeout: Duration) -> Result<bool> {
        ensure!(
            self.extended,
            "UI reader does not support in-guest tap_exact"
        );
        let raw = label.as_bytes();
        ensure!(!raw.is_empty() && raw.len() <= 4096, "invalid tap label");
        let mut data = self.begin(timeout)?;
        let mut header = [8u8; 5];
        header[1..5].copy_from_slice(&(raw.len() as i32).to_be_bytes());
        data.socket.write_all(&[&header[..], raw].concat())?;
        let mut status = [0u8; 1];
        data.receive(&mut status)
            .context("instrumented tap_exact delivery unknown")?;
        ensure!(status != [2], "instrumented tap_exact injection failed");
        ensure!(
            status == [0] || status == [1],
            "unexpected instrumented tap_exact status"
        );
        self.data = Some(data);
        Ok(status == [1])
    }

    pub(in crate::android) fn preview_fast(
        &mut self,
        max_width: Option<u32>,
        previous: Option<&str>,
        timeout: Duration,
    ) -> Result<Option<crate::capture::Frame>> {
        if !self.mut4 {
            return Ok(None);
        }
        let mut request = [9u8; 14];
        request[1..5].copy_from_slice(&(max_width.unwrap_or(0) as i32).to_be_bytes());
        let prev_hash = previous
            .and_then(|t| t.strip_prefix("and-"))
            .and_then(|s| s.split('-').next())
            .and_then(|h| u64::from_str_radix(h, 16).ok());
        request[5] = u8::from(prev_hash.is_some());
        request[6..14].copy_from_slice(&prev_hash.unwrap_or(0).to_be_bytes());
        let mut data = self.begin(timeout)?;
        data.socket.write_all(&request)?;
        let mut status = [0u8; 1];
        data.receive(&mut status)?;
        match status[0] {
            0 => {
                self.data = Some(data);
                ensure!(
                    prev_hash.is_some(),
                    "unconditional preview reported unchanged"
                );
                Ok(Some(crate::capture::Frame::Unchanged))
            }
            1 => {
                let mut meta = [0u8; 20];
                data.receive(&mut meta)?;
                let hash = u64::from_be_bytes(meta[0..8].try_into().unwrap());
                let nat_w = u32::from_be_bytes(meta[8..12].try_into().unwrap());
                let nat_h = u32::from_be_bytes(meta[12..16].try_into().unwrap());
                let size = u32::from_be_bytes(meta[16..20].try_into().unwrap()) as usize;
                ensure!(
                    size > 0 && size <= crate::proc::LIMIT,
                    "preview PNG size invalid"
                );
                let mut png = vec![0u8; size];
                data.receive(&mut png)?;
                self.data = Some(data);
                ensure!(
                    (1..=16_384).contains(&nat_w) && (1..=16_384).contains(&nat_h),
                    "preview dimensions invalid"
                );
                crate::android_png::validate(&png)?;
                let tag = format!(
                    "and-{hash:016x}-{nat_w}x{nat_h}-{}",
                    max_width.unwrap_or(nat_w)
                );
                let native = max_width
                    .filter(|&mw| mw > 0 && mw < nat_w)
                    .map(|_| (nat_w, nat_h));
                Ok(Some(crate::capture::Frame::PreviewReady {
                    tag,
                    png,
                    native,
                }))
            }
            2 => {
                self.data = Some(data);
                Ok(None)
            }
            _ => bail!("unexpected in-guest preview status"),
        }
    }

    pub(in crate::android) fn read(
        &mut self,
        timeout: Duration,
        poll: bool,
    ) -> Result<Option<String>> {
        let mut data = self.begin(timeout)?;
        // An exact wait can check the fresh tree while an animation is running.
        // Ordinary snapshots and hit tests still request a settled window.
        let command = if self.fast_poll && poll { 2 } else { 1 };
        data.socket.write_all(&[command])?;
        let mut header = [0; 4];
        data.receive(&mut header)?;
        let size = u32::from_be_bytes(header) as usize;
        ensure!(size <= crate::proc::LIMIT, "UI hierarchy too large");
        let mut bytes = vec![0; size];
        data.receive(&mut bytes)?;
        self.data = Some(data);
        if size == 0 {
            return Ok(None);
        }
        Ok(Some(String::from_utf8(bytes)?))
    }
}

#[cfg(test)]
mod tests;
