//! Restoring another copy of a Quick Boot AVD can reset an existing
//! ADB transport. Repair only between requests, before sending any input.
use super::{AdbSocket, Android, UiReader};
use anyhow::{ensure, Context, Result};
use ring::digest::{self, Digest};
use std::{
    io::{ErrorKind, Read},
    path::Path,
    time::{Duration, Instant},
};

pub(super) const READ_APK: &str =
    r#"p=$(pm path org.mobilerunner.ui) && test -n "$p" && head -c 131073 "${p#package:}""#;
const LIMIT: usize = 131_072;

// Pin the original build. A package name or version cannot distinguish APKs
// signed with different ephemeral test keys. Never reinstall during repair.
pub(super) fn reader_digest(path: &Path) -> Option<Digest> {
    let file = std::fs::File::open(path).ok()?;
    let meta = file.metadata().ok()?;
    if !meta.is_file() || !(1..=LIMIT as u64).contains(&meta.len()) {
        return None;
    }
    let mut bytes = Vec::with_capacity(meta.len() as usize);
    file.take(LIMIT as u64 + 1).read_to_end(&mut bytes).ok()?;
    (bytes.len() as u64 == meta.len()).then(|| digest::digest(&digest::SHA256, &bytes))
}

pub(super) fn matches_reader(expected: Digest, installed: &[u8]) -> bool {
    (1..=LIMIT).contains(&installed.len())
        && digest::digest(&digest::SHA256, installed).as_ref() == expected.as_ref()
}

fn lost(kind: ErrorKind) -> bool {
    matches!(
        kind,
        ErrorKind::ConnectionReset
            | ErrorKind::ConnectionAborted
            | ErrorKind::NotConnected
            | ErrorKind::UnexpectedEof
            | ErrorKind::BrokenPipe
    )
}

impl UiReader {
    pub(in crate::android) fn lost_during_read(&self, error: &anyhow::Error) -> bool {
        self.can_reconnect()
            && error
                .downcast_ref::<std::io::Error>()
                .is_some_and(|e| lost(e.kind()))
    }

    pub(super) fn disconnected(&self) -> Result<bool> {
        let Some(data) = &self.data else {
            return Ok(true);
        };
        // Peek only while the request/response channel is idle. Leave the
        // stream blocking and do not consume bytes from the next response.
        let probe = || {
            data.socket.set_nonblocking(true)?;
            let bytes = data.socket.peek(&mut [0]);
            data.socket.set_nonblocking(false)?;
            bytes
        };
        match probe() {
            Ok(n) => Ok(n == 0),
            Err(e) if e.kind() == ErrorKind::WouldBlock => Ok(false),
            Err(e) if lost(e.kind()) => Ok(true),
            Err(e) => Err(e.into()),
        }
    }

    pub(super) fn replacement(
        port: u16,
        serial: &str,
        until: Instant,
        pinned: Digest,
        taps: bool,
    ) -> Result<Self> {
        let remaining = || {
            until
                .checked_duration_since(Instant::now())
                .filter(|t| !t.is_zero())
                .context("Android UI reader recovery timed out")
        };
        // ADB can list a just-restored emulator as offline briefly. Probe
        // only the package, within the original request's remaining budget.
        let mut delays = [100, 200, 400, 600].into_iter();
        let installed = loop {
            let time = remaining()?;
            match AdbSocket::transport(port, serial, time).and_then(|c| c.shell(READ_APK)) {
                Ok(data) => break data,
                Err(error) => {
                    let Some(wait) = delays.next().map(Duration::from_millis) else {
                        return Err(error);
                    };
                    if remaining()? <= wait {
                        return Err(error);
                    }
                    std::thread::sleep(wait);
                }
            }
        };
        ensure!(
            matches_reader(pinned, &installed),
            "The Android UI reader APK changed"
        );
        // One launch for this request. A later request can recover after
        // a separate ADB reset, using the same original APK fingerprint.
        let mut reader = Self::launch(port, serial, until, remaining()?, taps)?;
        reader.pinned = Some(pinned);
        ensure!(
            reader.taps == taps,
            "Android UI reader input capability changed"
        );
        Ok(reader)
    }
}

impl Android {
    pub(super) fn set_reader(&mut self, reader: UiReader) {
        self.info.tap_backend = reader.taps.then_some("instrumentation");
        self.info.ui_reader = Some("instrumentation");
        self.info.ui_reader_startup = Some(reader.startup);
        self.ui_reader = Some(reader);
    }

    fn recover_if_needed(&mut self, budget: Duration) -> Result<Duration> {
        let Some(reader) = self.ui_reader.as_ref() else {
            return Ok(budget);
        };
        let Some(pinned) = reader.pinned else {
            return Ok(budget);
        };
        if !reader.disconnected()? {
            return Ok(budget);
        }

        let taps = reader.taps;
        ensure!(
            !budget.is_zero(),
            "No time left to reconnect the Android UI reader"
        );
        ensure!(!self.paused, "Paused Android UI reader cannot reconnect");
        let port = self
            .adb_direct
            .context("Android UI reader needs local ADB")?;
        self.owned
            .as_mut()
            .context("Android UI reader needs an owned emulator")?
            .alive()?;
        let started = Instant::now();
        let until = started + budget.min(Duration::from_secs(5));
        self.disconnect_reader();
        let replacement = UiReader::replacement(port, &self.serial, until, pinned, taps)
            .context("Reconnect Android UI reader before request")?;
        self.set_reader(replacement);
        budget
            .checked_sub(started.elapsed())
            .context("Android UI reader request timed out")
    }

    pub(in crate::android) fn reader_request(
        &mut self,
        budget: Duration,
    ) -> Result<Option<(&mut UiReader, Duration)>> {
        let timeout = self.recover_if_needed(budget)?;
        Ok(self.ui_reader.as_mut().map(|reader| (reader, timeout)))
    }
}
