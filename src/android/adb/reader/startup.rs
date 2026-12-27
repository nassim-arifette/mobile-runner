//! Instrumentation startup and the one-use reader socket handshake.

use super::{AdbSocket, ReaderStartupInfo, UiReader};
use anyhow::{bail, ensure, Context, Result};
use std::{
    io::{ErrorKind, Read},
    net::TcpStream,
    thread,
    time::{Duration, Instant},
};

// Current readers send one instrumentation status after binding. Older
// readers stay silent, so keep trying with a bounded delay in either case.
const FIRST_PROBE: Duration = Duration::from_millis(60);

fn next_probe(delay: Duration) -> Duration {
    (delay * 2).min(Duration::from_secs(2))
}

#[derive(Default, PartialEq)]
enum Hint {
    #[default]
    Waiting,
    Received,
    Used,
}

// `am instrument -w` stays alive for the lifetime of the reader. Detect an
// early exit even if the shell itself reports success. Keep fragmented frames
// between nonblocking polls and never surface command output or socket names.
#[derive(Default)]
struct ReaderStartup {
    bytes: Vec<u8>,
    consumed: usize,
    hint: Hint,
}

impl ReaderStartup {
    // Block on the existing shell instead of making ADB round trips as
    // UiAutomation initializes. Output can advance only one probe. The
    // socket handshake still checks the protocol and capabilities.
    fn wait_for_probe(&mut self, socket: &TcpStream, until: Instant) -> Result<()> {
        loop {
            self.poll(socket)?;
            if self.hint == Hint::Received {
                self.hint = Hint::Used;
                return Ok(());
            }
            let left = until.saturating_duration_since(Instant::now());
            if left.is_zero() {
                return Ok(());
            }
            socket.set_read_timeout(Some(left))?;
            socket.set_nonblocking(false)?;
            let wake = socket.peek(&mut [0]);
            socket.set_nonblocking(true)?;
            match wake {
                Ok(_) => {}
                Err(e)
                    if matches!(
                        e.kind(),
                        ErrorKind::WouldBlock | ErrorKind::TimedOut | ErrorKind::Interrupted
                    ) => {}
                Err(e) => return Err(e).context("wait for Android UI instrumentation"),
            }
        }
    }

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
            if frame[0] == 1 && len > 0 && self.hint == Hint::Waiting {
                self.hint = Hint::Received;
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
    pub(super) fn connect(port: u16, serial: &str, timeout: Duration, taps: bool) -> Result<Self> {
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

    pub(super) fn launch(
        port: u16,
        serial: &str,
        deadline: Instant,
        timeout: Duration,
        taps: bool,
    ) -> Result<Self> {
        let started = Instant::now();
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
        let mut delay = FIRST_PROBE;
        let mut attempts = 0;
        let service = format!("localabstract:{name}");
        loop {
            startup.wait_for_probe(&instrument.socket, deadline.min(Instant::now() + delay))?;
            let mut check = || startup.poll(&instrument.socket);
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
                    startup: ReaderStartupInfo {
                        elapsed_ms: started.elapsed().as_millis() as u64,
                        socket_probes: attempts,
                        status_wake: startup.hint == Hint::Used,
                    },
                    pinned: None,
                    data: Some(data),
                    fast_poll,
                    taps,
                    extended,
                    mut4,
                    _instrument: instrument,
                });
            }
            delay = next_probe(delay);
        }
    }
}

#[cfg(test)]
mod tests;
