//! Emulator console negotiation, authentication and command acknowledgements.

use super::Android;
use crate::proc::read_limited;
use anyhow::{ensure, Context, Result};
use std::{
    io::{BufRead, BufReader, Read, Write},
    net::TcpStream,
    path::Path,
    time::Duration,
};

impl Android {
    pub(super) fn probe_console(&mut self, api: Option<u32>) {
        let port = self
            .serial
            .strip_prefix("emulator-")
            .and_then(|port| port.parse::<u16>().ok());
        // On WHPX, API 37 can return the splash frame from the console
        // after the app has handled input. Prefer Android's own input and
        // capture on those guests unless explicitly overridden.
        let prefer_adb = cfg!(windows) && self.owned.is_some() && api >= Some(37);
        let use_console = std::env::var("MOBILE_ANDROID_CONSOLE").map_or(!prefer_adb, |v| v != "0");
        if let Some(port) = port.filter(|_| {
            std::env::var_os("ADB_SERVER_SOCKET").is_none()
                && std::env::var_os("ANDROID_ADB_SERVER_ADDRESS").is_none()
                && use_console
        }) {
            if self.owned.is_some() {
                self.console = Console::connect(port).ok();
            }
            self.console_touch = self
                .emu(&["help", "event", "mouse"])
                .is_ok_and(|help| help.contains("event mouse"));
            self.console_capture = true;
        }
    }

    pub(super) fn emu(&mut self, args: &[&str]) -> Result<String> {
        if let Some(console) = &mut self.console {
            let result = console.command(&args.join(" "));
            if result.is_err() {
                // Delivery is ambiguous. Use ADB for subsequent commands but
                // never replay an input event after a lost acknowledgement.
                self.console = None;
            }
            return result;
        }
        self.text(&[&["emu"][..], args].concat())
    }
}

// Reuse the same authenticated loopback console for gestures and screenshots.
// Only connect to standard SDK ports reported by an emulator we spawned.
pub(super) struct Console(BufReader<TcpStream>);

impl Console {
    fn connect(port: u16) -> Result<Self> {
        ensure!(
            (5554..=5584).contains(&port) && port.is_multiple_of(2),
            "nonstandard console port"
        );
        let socket =
            TcpStream::connect_timeout(&([127, 0, 0, 1], port).into(), Duration::from_secs(1))?;
        Self::handshake(socket, || {
            let home = std::env::var_os(if cfg!(windows) { "USERPROFILE" } else { "HOME" })
                .context("missing user home")?;
            let path = Path::new(&home).join(".emulator_console_auth_token");
            let bytes = read_limited(std::fs::File::open(path)?, 4096)?;
            Ok(String::from_utf8(bytes)?)
        })
    }

    fn handshake(socket: TcpStream, token: impl FnOnce() -> Result<String>) -> Result<Self> {
        socket.set_nodelay(true)?;
        socket.set_read_timeout(Some(Duration::from_secs(3)))?;
        socket.set_write_timeout(Some(Duration::from_secs(3)))?;
        let mut console = Self(BufReader::new(socket));
        let greeting = console.receive()?;
        ensure!(
            greeting.starts_with("Android Console: "),
            "unexpected console greeting"
        );
        if greeting.lines().next() == Some("Android Console: Authentication required") {
            let token = token()?;
            let token = token.trim();
            ensure!(
                !token.is_empty() && token.bytes().all(|b| b.is_ascii_graphic()),
                "invalid console token"
            );
            console.command(&format!("auth {token}"))?;
        }
        Ok(console)
    }

    fn receive(&mut self) -> Result<String> {
        let mut input = self.0.by_ref().take(16 * 1024);
        let mut reply = String::new();
        loop {
            let start = reply.len();
            ensure!(
                input.read_line(&mut reply)? > 0 && reply.ends_with('\n'),
                "incomplete console response"
            );
            let line = reply[start..].trim_end();
            if line == "OK" {
                return Ok(reply);
            }
            // Never include a command or authentication reply in errors.
            ensure!(!line.starts_with("KO"), "emulator rejected console command");
        }
    }

    fn command(&mut self, command: &str) -> Result<String> {
        ensure!(
            !command.contains(['\r', '\n', '\0']),
            "invalid console command"
        );
        self.0
            .get_mut()
            .write_all(format!("{command}\n").as_bytes())?;
        self.receive()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::android::sockets;
    use anyhow::bail;

    #[test]
    fn unexpected_greetings_do_not_request_authentication() -> Result<()> {
        for greeting in [
            "unrelated service\r\nOK\r\n",
            "Android Console: incomplete",
            &"x".repeat(17000),
        ] {
            let (client, mut server) = sockets()?;
            server.write_all(greeting.as_bytes())?;
            server.shutdown(std::net::Shutdown::Write)?;
            assert!(Console::handshake(client, || panic!("unexpected token read")).is_err());
        }
        Ok(())
    }

    #[test]
    fn rejected_authentication_never_echoes_credentials() -> Result<()> {
        let (client, mut server) = sockets()?;
        server.write_all(
            b"Android Console: Authentication required\r\nOK\r\nKO: bad-auth-value\r\n",
        )?;
        let Err(error) = Console::handshake(client, || Ok("bad-auth-value".into())) else {
            bail!("accepted rejected handshake")
        };
        assert!(!format!("{error:#}").contains("bad-auth-value"));
        Ok(())
    }

    #[test]
    fn lost_ack_is_not_replayed() -> Result<()> {
        let (client, mut server) = sockets()?;
        server.write_all(b"Android Console: type 'help' for a list of commands\r\nOK\r\n")?;
        server.shutdown(std::net::Shutdown::Write)?;
        let console = Console::handshake(client, || panic!("unexpected token read"))?;
        let mut device = Android {
            console: Some(console),
            console_touch: true,
            console_capture: true,
            ..Android::new("mock".into())
        };
        let error = device.tap(10, 20).unwrap_err();
        assert_eq!(error.to_string(), "incomplete console response");
        assert!(device.console.is_none());
        let mut commands = String::new();
        server.read_to_string(&mut commands)?;
        assert_eq!(commands, "event mouse 10 20 0 1\n");
        Ok(())
    }
}
