//! Serial QMP channel. An ambiguous acknowledgement invalidates the connection.

use anyhow::{bail, ensure, Context, Result};
use serde_json::{json, Value};
use std::{
    io::{BufRead, BufReader, Read, Write},
    net::{SocketAddr, TcpStream},
    time::{Duration, Instant},
};

trait Stream: Read + Write + Send {}
impl<T: Read + Write + Send> Stream for T {}

const QMP_TIMEOUT: Duration = Duration::from_secs(8);

pub(super) struct Qmp {
    socket: BufReader<Box<dyn Stream>>,
    pending: bool,
}

impl Qmp {
    pub(super) fn connect(endpoint: &str) -> Result<Self> {
        let timeout = QMP_TIMEOUT;
        let stream: Box<dyn Stream> = if let Some(addr) = endpoint.strip_prefix("tcp:") {
            let addr: SocketAddr = addr.parse()?;
            ensure!(addr.ip().is_loopback(), "QMP must be local");
            let s = TcpStream::connect_timeout(&addr, timeout)?;
            s.set_nodelay(true)?;
            s.set_read_timeout(Some(timeout))?;
            s.set_write_timeout(Some(timeout))?;
            Box::new(s)
        } else {
            #[cfg(unix)]
            {
                let s = std::os::unix::net::UnixStream::connect(
                    endpoint
                        .strip_prefix("unix:")
                        .context("expected unix:/path or tcp:127.0.0.1:port")?,
                )?;
                s.set_read_timeout(Some(timeout))?;
                s.set_write_timeout(Some(timeout))?;
                Box::new(s)
            }
            #[cfg(windows)]
            {
                bail!("use tcp:127.0.0.1:port for a Windows vphone")
            }
        };
        Ok(Self::new(stream))
    }

    fn new(stream: Box<dyn Stream>) -> Self {
        Self {
            socket: BufReader::new(stream),
            pending: false,
        }
    }

    /// Negotiate capabilities and return whether the guest is paused.
    pub(super) fn handshake(&mut self) -> Result<bool> {
        ensure!(self.read()?.get("QMP").is_some(), "expected a QMP greeting");
        self.command("qmp_capabilities", json!({}))?;
        Ok(self.command("query-status", json!({}))?["status"] == "paused")
    }

    fn read(&mut self) -> Result<Value> {
        let mut line = Vec::new();
        self.socket
            .by_ref()
            .take(1024 * 1024)
            .read_until(b'\n', &mut line)?;
        ensure!(
            line.last() == Some(&b'\n'),
            "QMP disconnected or response too large"
        );
        Ok(serde_json::from_slice(&line)?)
    }

    fn write_packet(&mut self, name: &str, args: Value) -> Result<()> {
        #[derive(serde::Serialize)]
        struct CommandPacket<'a> {
            execute: &'a str,
            arguments: Value,
        }
        // A split request can wait for a delayed TCP ACK on every gesture step.
        let mut packet = serde_json::to_vec(&CommandPacket {
            execute: name,
            arguments: args,
        })?;
        packet.push(b'\n');
        let w = self.socket.get_mut();
        w.write_all(&packet)?;
        w.flush()?;
        Ok(())
    }

    pub(super) fn command(&mut self, name: &str, args: Value) -> Result<Value> {
        // QMP is serial on this connection. After a lost reply we cannot tell
        // which command a late response belongs to. Require a new handshake.
        ensure!(
            !self.pending,
            "previous QMP command not acknowledged; stop and attach_vphone again"
        );
        self.pending = true;
        self.write_packet(name, args)?;
        let start = Instant::now();
        loop {
            let mut r = self
                .read()
                .with_context(|| format!("waiting for QMP {name} acknowledgement"))?;
            if r.get("event").is_some() {
                ensure!(
                    start.elapsed() < QMP_TIMEOUT,
                    "QMP {name} timed out during event stream"
                );
                continue;
            }
            if let Some(v) = r.get_mut("return") {
                self.pending = false;
                return Ok(v.take());
            }
            if let Some(e) = r.get("error") {
                self.pending = false;
                bail!("QMP {name}: {e}");
            }
            bail!("unexpected QMP response to {name}");
        }
    }

    pub(super) fn hold(
        &mut self,
        button: &str,
        press: Value,
        action: impl FnOnce(&mut Self) -> Result<()>,
    ) -> Result<()> {
        let release = json!({"events": [{"type":"btn","data":{"button":button,"down":false}}]});
        let was_pending = self.pending;
        let result = self
            .command("input-send-event", press)
            .and_then(|_| action(self));
        if self.pending {
            if !was_pending {
                // A down or move may have reached the guest even though its
                // reply was lost. Send only a best-effort release, never a new
                // press. The connection remains unusable until reattachment.
                let _ = self.write_packet("input-send-event", release);
            }
            return result;
        }
        let released = self.command("input-send-event", release);
        result.and(released.map(|_| ()))
    }
}

#[cfg(test)]
mod tests {
    use super::super::Vphone;
    use super::*;

    #[test]
    fn lost_touch_ack_releases_once_then_requires_reattachment() -> Result<()> {
        use std::sync::{Arc, Mutex};
        #[derive(Default, Clone)]
        struct TimedOut(Arc<Mutex<Vec<u8>>>);
        impl Read for TimedOut {
            fn read(&mut self, _: &mut [u8]) -> std::io::Result<usize> {
                Err(std::io::ErrorKind::TimedOut.into())
            }
        }
        impl Write for TimedOut {
            fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
                self.0.lock().unwrap().extend_from_slice(bytes);
                Ok(bytes.len())
            }
            fn flush(&mut self) -> std::io::Result<()> {
                Ok(())
            }
        }
        let transport = TimedOut::default();
        let mut phone = Vphone::new(Qmp::new(Box::new(transport.clone())), None)?;
        phone.size = (100, 200);
        assert!(phone.gesture(50, 100, None).is_err());
        assert!(phone.gesture(50, 100, None).is_err());
        assert!(phone.key("home").is_err());
        let bytes = transport.0.lock().unwrap();
        let packets = serde_json::Deserializer::from_slice(&bytes)
            .into_iter::<Value>()
            .collect::<Result<Vec<_>, _>>()?;
        assert_eq!(packets.len(), 2);
        assert_eq!(packets[0]["arguments"]["events"][2]["data"]["down"], true);
        assert_eq!(packets[1]["arguments"]["events"][0]["data"]["down"], false);
        Ok(())
    }
}
