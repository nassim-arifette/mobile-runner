//! Resident instrumentation for disposable AVDs. Each read requests a
//! fresh accessibility root from the same UiAutomation object.

use super::AdbSocket;
use crate::android::Android;
use anyhow::{bail, ensure, Context, Result};
use std::{
    io::{ErrorKind, Read, Write},
    net::TcpStream,
    path::{Path, PathBuf},
    thread,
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
        let reuse = quickboot && self.execute(
            &["exec-out", r#"p=$(pm path org.mobilerunner.ui) && test -n "$p" && head -c 131073 "${p#package:}""#],
            self.adb_timeout().min(Duration::from_secs(30)),
        ).is_ok_and(|apk| same_reader(path, &apk));
        if !reuse {
            self.install(path).context("install Android UI reader")?;
        }
        let setting = std::env::var("MOBILE_ANDROID_UI_TAP").ok();
        let taps = match setting.as_deref() {
            Some("0") => false,
            Some("1") => true,
            _ => self.info.api.is_some_and(|api| api >= 35),
        };
        let reader = UiReader::connect(port, &self.serial, self.adb_timeout(), taps)
            .context("start Android UI reader. Unset MOBILE_ANDROID_UI_APK for uiautomator dump")?;
        // An older APK can still provide read-only snapshots, unless the
        // caller specifically required touch injection.
        ensure!(
            setting.as_deref() != Some("1") || reader.taps,
            "instrumented taps require API 35+ and a compatible UI APK"
        );
        self.info.tap_backend = reader.taps.then_some("instrumentation");
        self.ui_reader = Some(reader);
        self.info.ui_reader = Some("instrumentation");
        Ok(())
    }
}

// A Quick Boot template can carry an exact copy of our tiny, single APK.
// Compare the bytes before reusing it. Package names and version numbers
// alone cannot distinguish builds signed with different ephemeral test keys.
fn same_reader(path: &Path, installed: &[u8]) -> bool {
    !installed.is_empty()
        && installed.len() <= 131_072
        && std::fs::metadata(path).is_ok_and(|m| m.is_file() && m.len() == installed.len() as u64)
        && std::fs::read(path).is_ok_and(|local| local == installed)
}

pub(in crate::android) struct UiReader {
    data: Option<AdbSocket>,
    fast_poll: bool,
    pub(in crate::android) taps: bool,
    pub(in crate::android) extended: bool,
    mut4: bool,
    // Keep 'am instrument -w' alive until after closing its UI socket.
    _instrument: AdbSocket,
}

// `am instrument -w` stays alive for the lifetime of the reader. Detect an
// early exit even if the shell itself reports success. Keep fragmented frames
// between nonblocking polls and never surface command output or socket names.
#[derive(Default)]
struct ReaderStartup {
    bytes: Vec<u8>,
    consumed: usize,
}

impl ReaderStartup {
    fn poll(&mut self, socket: &TcpStream) -> Result<()> {
        const LIMIT: usize = 64 * 1024;
        let closed = match socket
            .take((LIMIT + 1 - self.bytes.len()) as u64)
            .read_to_end(&mut self.bytes)
        {
            Ok(_) => true,
            Err(error) if error.kind() == ErrorKind::WouldBlock => false,
            Err(error) => return Err(error).context("read Android UI instrumentation status"),
        };
        ensure!(
            self.bytes.len() <= LIMIT,
            "excessive UI instrumentation output"
        );
        while self.bytes.len() - self.consumed >= 5 {
            let frame = &self.bytes[self.consumed..];
            let len = u32::from_le_bytes(frame[1..5].try_into().unwrap()) as usize;
            ensure!(
                matches!(frame[0], 1 | 2) && len <= LIMIT || frame[0] == 3 && len == 1,
                "invalid UI instrumentation shell frame"
            );
            if frame.len() < 5 + len {
                break;
            }
            if frame[0] == 3 {
                let (stdout, stderr) = self.output();
                return Err(ReaderExit::parse(frame[5], &[stdout, stderr].join(&b'\n')).into());
            }
            self.consumed += 5 + len;
        }
        ensure!(
            !closed,
            "Android UI instrumentation closed before the reader was ready"
        );
        Ok(())
    }

    /// What the instrumentation printed before its exit frame, as
    /// (stdout, stderr). Only `ReaderExit::parse` reads it.
    fn output(&self) -> (Vec<u8>, Vec<u8>) {
        let (mut stdout, mut stderr) = (Vec::new(), Vec::new());
        let mut at = 0;
        while at + 5 <= self.consumed {
            let len = u32::from_le_bytes(self.bytes[at + 1..at + 5].try_into().unwrap()) as usize;
            let data = &self.bytes[at + 5..at + 5 + len];
            match self.bytes[at] {
                1 => stdout.extend_from_slice(data),
                _ => stderr.extend_from_slice(data),
            }
            at += 5 + len;
        }
        (stdout, stderr)
    }
}

/// How `am instrument` ended before the reader was ready. Its output never
/// leaves this type: only fixed words and the result code do, because the
/// output can carry the socket name.
#[derive(Debug, Default, PartialEq)]
struct ReaderExit {
    status: u8,
    /// `INSTRUMENTATION_CODE`: 1 when the reader failed (`Reader.onStart`).
    code: Option<i32>,
    /// Where the reader stopped, one of `Reader.java`'s stage words.
    stage: Option<&'static str>,
    crashed: bool,
    missing: bool,
}

impl ReaderExit {
    const STAGES: [&'static str; 5] = ["name", "automation", "listen", "peer", "serve"];

    fn parse(status: u8, output: &[u8]) -> Self {
        let mut exit = Self {
            status,
            ..Self::default()
        };
        for line in output.split(|&b| b == b'\n') {
            let line = String::from_utf8_lossy(line);
            let line = line.trim();
            if let Some(code) = line.strip_prefix("INSTRUMENTATION_CODE: ") {
                exit.code = code.parse().ok();
            } else if let Some(stage) = line.strip_prefix("INSTRUMENTATION_RESULT: stage=") {
                exit.stage = Self::STAGES.into_iter().find(|&s| s == stage);
            } else if line.contains("shortMsg=Process crashed") {
                exit.crashed = true;
            } else if line.contains("INSTRUMENTATION_FAILED")
                || line.contains("Unable to find instrumentation")
            {
                exit.missing = true;
            }
        }
        exit
    }

    /// A busy guest can miss UiAutomation's connect timeout (5 s on
    /// Android 10) or kill the reader process. A new launch can then work.
    /// A missing reader, a rejected client or a failed `am` cannot.
    fn transient(&self) -> bool {
        self.status == 0
            && !self.missing
            && (self.crashed
                || self.stage == Some("automation")
                || (self.stage.is_none() && self.code.is_some_and(|code| code != 0)))
    }
}

impl std::fmt::Display for ReaderExit {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "Android UI instrumentation exited before the reader was ready (shell status {}",
            self.status
        )?;
        if self.missing {
            write!(f, ", reader not installed")?;
        } else if self.crashed {
            write!(f, ", reader process crashed")?;
        } else if let Some(stage) = self.stage {
            write!(f, ", reader stopped at {stage}")?;
        }
        if let Some(code) = self.code {
            write!(f, ", result {code}")?;
        }
        write!(f, ")")
    }
}

impl std::error::Error for ReaderExit {}

impl UiReader {
    /// Starts the reader, launching it again (three launches in all, within
    /// one deadline) when it ended on a transient failure, such as a busy
    /// Android 10 guest on one core that misses UiAutomation's connect timeout.
    fn connect(port: u16, serial: &str, timeout: Duration, taps: bool) -> Result<Self> {
        const LAUNCHES: u32 = 3;
        let timeout = timeout.max(Duration::from_secs(20));
        let deadline = Instant::now() + timeout;
        let mut launches = 1;
        loop {
            let error = match Self::launch(port, serial, deadline, timeout, taps) {
                Ok(reader) => return Ok(reader),
                Err(error) => error,
            };
            let pause = Duration::from_millis(500) * launches;
            let left = deadline.saturating_duration_since(Instant::now());
            let again = launches < LAUNCHES
                && left > pause + Duration::from_secs(2)
                && error
                    .downcast_ref::<ReaderExit>()
                    .is_some_and(ReaderExit::transient);
            if !again {
                return Err(if launches > 1 {
                    error.context(format!("Android UI reader launched {launches} times"))
                } else {
                    error
                });
            }
            thread::sleep(pause);
            launches += 1;
        }
    }

    fn launch(
        port: u16,
        serial: &str,
        deadline: Instant,
        timeout: Duration,
        taps: bool,
    ) -> Result<Self> {
        let mut random = [0; 16];
        getrandom::getrandom(&mut random).map_err(|e| anyhow::anyhow!("{e}"))?;
        let name = format!("mr-ui-{:032x}", u128::from_be_bytes(random));
        let protocol = if taps { "2tap -e preview 1" } else { "2" };
        let mut instrument = AdbSocket::transport(
            port,
            serial,
            deadline.saturating_duration_since(Instant::now()),
        )
        .context("select Android device for UI instrumentation")?;
        let rejected = instrument
            .request_status(
                &format!(
                    "shell,v2,raw:am instrument -w -e protocol {protocol} -e socket {name} org.mobilerunner.ui/.Reader"
                ),
                None,
            )
            .context("launch Android UI instrumentation")?;
        ensure!(
            rejected.is_none(),
            "ADB rejected Android UI instrumentation"
        );
        instrument.socket.set_nonblocking(true)?;
        let mut startup = ReaderStartup::default();
        let mut check = || startup.poll(&instrument.socket);
        let mut delay = Duration::from_millis(25);
        let mut attempts = 0;
        let service = format!("localabstract:{name}");
        loop {
            check()?;
            let remaining = instrument.remaining().with_context(|| {
                format!(
                    "Android UI reader socket unavailable after {}s ({attempts} probes)",
                    timeout.as_secs()
                )
            })?;
            attempts += 1;
            let mut data = AdbSocket::connect(port, remaining)
                .context("open ADB connection for Android UI reader")?;
            let rejected = data
                .request_status(&format!("host:transport:{serial}"), Some(&mut check))
                .context("select Android device for UI reader connection")?;
            ensure!(
                rejected.is_none(),
                "ADB rejected Android UI reader transport"
            );
            // Only a rejected connection is safe to retry. Once accepted,
            // the single-use listener may already belong to this client.
            if data
                .request_status(&service, Some(&mut check))
                .with_context(|| format!("connect to Android UI reader socket (probe {attempts})"))?
                .is_none()
            {
                let mut hello = [0; 4];
                data.receive_watched(&mut hello, &mut Some(&mut check))
                    .context("read Android UI reader greeting")?;
                // Only MUT4 can answer preview requests and distinguish a
                // rejected text input from one that reached the device in part.
                let (fast_poll, taps, extended, mut4) = match (&hello, taps) {
                    (b"MUI1", _) => (false, false, false, false),
                    (b"MUI2", _) => (true, false, false, false),
                    (b"MUT2", true) => (true, true, false, false),
                    (b"MUT3", true) => (true, true, true, false),
                    (b"MUT4", true) => (true, true, true, true),
                    _ => bail!("unexpected UI reader protocol"),
                };
                return Ok(Self {
                    data: Some(data),
                    fast_poll,
                    taps,
                    extended,
                    mut4,
                    _instrument: instrument,
                });
            }
            drop(data);
            check()?;
            let remaining = instrument
                .deadline
                .saturating_duration_since(Instant::now());
            thread::sleep(delay.min(remaining));
            delay = (delay * 2).min(Duration::from_millis(400));
        }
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
