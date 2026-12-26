//! Local ADB smart sockets and the SDK fallback for unsupported transports.

mod observation;
mod reader;

use super::{valid_name, Android};
use crate::proc::output;
use anyhow::{bail, ensure, Context, Result};
pub(super) use reader::{configured_apk, UiReader};
use std::{
    io::{ErrorKind, Read, Write},
    net::TcpStream,
    process::Command,
    thread,
    time::{Duration, Instant},
};

fn command_timeout(owned: bool, configured: Option<&str>, launching: bool) -> Duration {
    // A cold activity can reach its welcome screen while am start -W still
    // waits for its launch report. Never send a second start to find out.
    let seconds = if owned {
        configured
            .and_then(|s| s.parse::<u64>().ok())
            .unwrap_or(if launching { 45 } else { 15 })
    } else {
        15
    };
    Duration::from_secs(seconds.clamp(15, 120))
}

impl Android {
    pub(super) fn check_state(&self) -> Result<()> {
        let state =
            match local_adb_port().and_then(|port| AdbSocket::get_state(port, &self.serial).ok()) {
                Some(state) => state,
                // The SDK starts the local server if it is not already running.
                None => self.text(&["get-state"])?,
            };
        ensure!(state.trim() == "device", "device unavailable");
        Ok(())
    }

    pub(super) fn probe_shell(&mut self) -> Option<String> {
        let probe = [
            "shell",
            "echo M=$(getprop ro.product.model); echo F=$(getprop ro.product.manufacturer); echo R=$(getprop ro.build.version.release); echo S=$(getprop ro.build.version.sdk); echo A=$(getprop ro.product.cpu.abi); wm size",
        ];
        // Only this read-only probe can be retried after sending. It verifies
        // shell v2 support before enabling the direct path for other actions.
        local_adb_port()
            .and_then(|port| {
                let conn = AdbSocket::transport(port, &self.serial, self.adb_timeout()).ok()?;
                let raw = String::from_utf8(conn.shell(probe[1]).ok()?).ok()?;
                self.adb_direct = Some(port);
                Some(raw)
            })
            .or_else(|| self.text(&probe).ok())
    }

    pub fn cmd(&self) -> Command {
        let mut c = super::adb();
        c.args(["-s", &self.serial]);
        c
    }

    pub(super) fn adb_timeout(&self) -> Duration {
        self.command_timeout(false)
    }

    pub(super) fn command_timeout(&self, launching: bool) -> Duration {
        command_timeout(
            self.owned.is_some(),
            std::env::var("MOBILE_ANDROID_ADB_TIMEOUT_SECS")
                .ok()
                .as_deref(),
            launching,
        )
    }

    pub fn text(&self, args: &[&str]) -> Result<String> {
        Ok(String::from_utf8(self.execute(args, self.adb_timeout())?)?)
    }

    pub(super) fn execute(&self, args: &[&str], timeout: Duration) -> Result<Vec<u8>> {
        if let (Some(port), ["shell" | "exec-out", command @ ..]) = (self.adb_direct, args) {
            let start = Instant::now();
            if let Ok(conn) = AdbSocket::transport(port, &self.serial, timeout) {
                // Never replay gestures after an ambiguous error or a lost exit frame.
                return conn.shell(&command.join(" "));
            }
            let remaining = timeout
                .checked_sub(start.elapsed())
                .context("ADB connection timed out")?;
            return output(self.cmd().args(args), remaining);
        }
        output(self.cmd().args(args), timeout)
    }
}

// ADB's smart socket runs on the host. A shell v2 request consumes one
// connection, but avoids spawning adb and its two pipe readers for each poll,
// gesture and screenshot. Keep the SDK client for non-local transports.
pub(super) fn local_adb_port() -> Option<u16> {
    if std::env::var("MOBILE_ANDROID_ADB_DIRECT").as_deref() == Ok("0")
        || std::env::var_os("ANDROID_ADB_SERVER_ADDRESS").is_some()
    {
        return None;
    }
    if let Some(socket) = std::env::var_os("ADB_SERVER_SOCKET") {
        return socket
            .to_str()?
            .strip_prefix("tcp:127.0.0.1:")?
            .parse()
            .ok();
    }
    match std::env::var_os("ANDROID_ADB_SERVER_PORT") {
        Some(port) => port.to_str()?.parse().ok(),
        None => Some(5037),
    }
}

struct AdbSocket {
    socket: TcpStream,
    deadline: Instant,
}

// Only reader startup has a second stream to check during a pending ADB read.
type AdbWatch<'a> = Option<&'a mut dyn FnMut() -> Result<()>>;

impl AdbSocket {
    fn connect(port: u16, timeout: Duration) -> Result<Self> {
        let deadline = Instant::now() + timeout;
        let socket = TcpStream::connect_timeout(
            &([127, 0, 0, 1], port).into(),
            timeout.min(Duration::from_millis(250)),
        )?;
        socket.set_nodelay(true)?;
        Ok(Self { socket, deadline })
    }

    fn remaining(&self) -> Result<Duration> {
        self.deadline
            .checked_duration_since(Instant::now())
            .filter(|d| !d.is_zero())
            .context("ADB command timed out")
    }

    fn receive(&mut self, mut bytes: &mut [u8]) -> Result<()> {
        // A stream of partial frames must not extend the command deadline.
        while !bytes.is_empty() {
            self.socket.set_read_timeout(Some(self.remaining()?))?;
            let n = self.socket.read(bytes).map_err(|error| {
                if matches!(
                    error.kind(),
                    std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut
                ) {
                    std::io::Error::new(
                        std::io::ErrorKind::TimedOut,
                        "ADB command timed out while reading a response",
                    )
                } else {
                    error
                }
            })?;
            if n == 0 {
                return Err(std::io::Error::new(
                    ErrorKind::UnexpectedEof,
                    "incomplete ADB response",
                )
                .into());
            }
            bytes = &mut bytes[n..];
        }
        Ok(())
    }

    fn receive_watched(&mut self, mut bytes: &mut [u8], watch: &mut AdbWatch<'_>) -> Result<()> {
        let Some(check) = watch else {
            return self.receive(bytes);
        };
        // A blocking receive timeout can leave a Windows socket unusable.
        // Probe nonblocking until this frame completes. On error the caller
        // drops the probe and never replays an ambiguous request.
        self.socket.set_nonblocking(true)?;
        let mut delay = Duration::from_millis(1);
        while !bytes.is_empty() {
            self.remaining()
                .context("ADB command timed out while reading a response")?;
            match self.socket.read(bytes) {
                Ok(0) => bail!("incomplete ADB response"),
                Ok(n) => {
                    bytes = &mut bytes[n..];
                    if !bytes.is_empty() {
                        check()?;
                    }
                }
                Err(e) if e.kind() == ErrorKind::WouldBlock => {
                    check()?;
                    thread::sleep(delay.min(self.remaining()?));
                    delay = (delay * 2).min(Duration::from_millis(50));
                }
                Err(e) if e.kind() == ErrorKind::Interrupted => continue,
                Err(e) => return Err(e.into()),
            }
        }
        self.socket.set_nonblocking(false)?;
        Ok(())
    }

    fn message(&mut self, watch: &mut AdbWatch<'_>) -> Result<String> {
        let mut size = [0; 4];
        self.receive_watched(&mut size, watch)
            .context("read ADB message length")?;
        let len = u16::from_str_radix(std::str::from_utf8(&size)?, 16)?;
        let mut bytes = vec![0; usize::from(len)];
        self.receive_watched(&mut bytes, watch)
            .context("read ADB message body")?;
        Ok(String::from_utf8(bytes)?)
    }

    // Keep an explicit rejection separate from an ambiguous transport failure.
    // ADB diagnostics can include the service name, including a private socket.
    fn request_status(&mut self, service: &str, mut watch: AdbWatch<'_>) -> Result<Option<String>> {
        let len = u16::try_from(service.len()).context("ADB request too long")?;
        ensure!(!service.contains('\0'), "invalid ADB request");
        self.socket.set_write_timeout(Some(self.remaining()?))?;
        self.socket
            .write_all(format!("{len:04x}{service}").as_bytes())?;
        let mut status = [0; 4];
        self.receive_watched(&mut status, &mut watch)
            .context("read ADB status")?;
        match &status {
            b"OKAY" => Ok(None),
            b"FAIL" => Ok(Some(self.message(&mut watch)?)),
            _ => bail!("invalid ADB status"),
        }
    }

    fn request(&mut self, service: &str) -> Result<()> {
        if let Some(reason) = self.request_status(service, None)? {
            bail!("ADB rejected request: {reason}");
        }
        Ok(())
    }

    fn get_state(port: u16, serial: &str) -> Result<String> {
        // More complex serials (e.g. IPv6 addresses) are parsed by adb itself.
        ensure!(valid_name(serial), "use SDK serial parser");
        let mut conn = Self::connect(port, Duration::from_secs(2))?;
        conn.request(&format!("host-serial:{serial}:get-state"))?;
        conn.message(&mut None)
    }

    fn transport(port: u16, serial: &str, timeout: Duration) -> Result<Self> {
        let mut conn = Self::connect(port, timeout)?;
        conn.request(&format!("host:transport:{serial}"))?;
        Ok(conn)
    }

    fn shell(mut self, command: &str) -> Result<Vec<u8>> {
        self.request(&format!("shell,v2,raw:{command}"))?;
        let mut stdout = Vec::new();
        let mut stderr = Vec::new();
        loop {
            // AOSP shell_protocol.h: stream ID, little-endian u32 size, data.
            let mut header = [0; 5];
            self.receive(&mut header)?;
            let len = u32::from_le_bytes(header[1..].try_into().unwrap()) as usize;
            let (out, limit) = match header[0] {
                1 => (&mut stdout, crate::proc::LIMIT),
                2 => (&mut stderr, 1024 * 1024),
                3 if len == 1 => {
                    let mut code = [0];
                    self.receive(&mut code)?;
                    if code[0] != 0 {
                        let detail = if stderr.is_empty() { &stdout } else { &stderr };
                        bail!(
                            "ADB shell exited with {}: {}",
                            code[0],
                            String::from_utf8_lossy(&detail[..detail.len().min(2048)]).trim()
                        );
                    }
                    return Ok(stdout);
                }
                _ => bail!("invalid ADB shell frame"),
            };
            let start = out.len();
            ensure!(len <= limit - start, "ADB response exceeds {limit} bytes");
            out.resize(start + len, 0);
            self.receive(&mut out[start..])?;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::android::sockets;

    #[test]
    fn cold_launch_budget_applies_only_to_managed_activity_starts() {
        let secs = |owned, setting, launch| command_timeout(owned, setting, launch).as_secs();
        assert_eq!(secs(true, None, true), 45);
        assert_eq!(secs(true, None, false), 15);
        assert_eq!(secs(true, Some("30"), true), 30);
        assert_eq!(secs(true, Some("30"), false), 30);
        assert_eq!(secs(true, Some("2"), true), 15);
        assert_eq!(secs(true, Some("500"), true), 120);
        assert_eq!(secs(false, Some("120"), true), 15);
        assert_eq!(secs(false, None, false), 15);
    }

    #[test]
    fn adb_read_deadline_has_a_portable_error() -> Result<()> {
        let (socket, _silent_peer) = sockets()?;
        let deadline = Instant::now() + Duration::from_millis(30);
        let mut adb = AdbSocket { socket, deadline };
        let error = adb.receive(&mut [0]).unwrap_err();
        assert!(
            error.to_string().contains("ADB command timed out"),
            "{error}"
        );
        Ok(())
    }
}
