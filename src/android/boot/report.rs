//! Wait for the console port of the child we just started.
//! The listener must stay nonblocking so an early child exit is observable.
//! The accepted stream may inherit that mode and deliver a fragmented port.

use crate::proc::OwnedChild;
use anyhow::{bail, ensure, Context, Result};
use std::{
    io::{ErrorKind, Read},
    net::{TcpListener, TcpStream},
    thread,
    time::{Duration, Instant},
};

pub(super) fn reported_port(
    listener: TcpListener,
    child: &mut OwnedChild,
    until: Instant,
) -> Result<u16> {
    loop {
        child.alive()?;
        let remaining = until.saturating_duration_since(Instant::now());
        ensure!(!remaining.is_zero(), "emulator did not report its port");
        match listener.accept() {
            Ok((socket, _)) => {
                return read_port(socket, until).context("read emulator console port")
            }
            Err(e) if e.kind() == ErrorKind::WouldBlock => {}
            Err(e) if e.kind() == ErrorKind::Interrupted => continue,
            Err(e) => return Err(e).context("accept emulator console port"),
        }
        thread::sleep(remaining.min(Duration::from_millis(100)));
    }
}

fn read_port(mut socket: TcpStream, until: Instant) -> Result<u16> {
    socket.set_nonblocking(false)?;
    // A busy VM can take time to close the report socket. A partial read
    // must not reset either the report deadline or the overall boot budget.
    let deadline = until.min(Instant::now() + Duration::from_secs(15));
    let mut bytes = [0u8; 16];
    let mut used = 0;
    loop {
        let remaining = deadline.saturating_duration_since(Instant::now());
        ensure!(!remaining.is_zero(), "emulator port report timed out");
        socket.set_read_timeout(Some(remaining))?;
        match socket.read(&mut bytes[used..]) {
            Ok(0) => break,
            Ok(n) => {
                used += n;
                ensure!(used < bytes.len(), "emulator port report too long");
            }
            Err(e) if e.kind() == ErrorKind::Interrupted => continue,
            Err(e) if matches!(e.kind(), ErrorKind::TimedOut | ErrorKind::WouldBlock) => {
                bail!("emulator port report timed out")
            }
            Err(e) => return Err(e.into()),
        }
    }
    let text = std::str::from_utf8(&bytes[..used])?.trim();
    ensure!(
        text.bytes().all(|c| c.is_ascii_digit()),
        "invalid emulator console port"
    );
    let port = text
        .parse::<u16>()
        .context("invalid emulator console port")?;
    ensure!(port != 0, "invalid emulator console port");
    Ok(port)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::android::sockets;
    use std::io::Write;

    #[test]
    fn accept_a_split_report_on_an_initially_nonblocking_stream() -> Result<()> {
        let (mut client, server) = sockets()?;
        server.set_nonblocking(true)?;
        client.write_all(b"55")?;
        let writer = thread::spawn(move || {
            thread::sleep(Duration::from_millis(40));
            client.write_all(b"56\r\n")
        });
        let result = read_port(server, Instant::now() + Duration::from_secs(3));
        writer.join().unwrap()?;
        assert_eq!(result?, 5556);
        Ok(())
    }

    #[test]
    fn a_partial_report_cannot_be_used_as_a_port_after_timeout() -> Result<()> {
        let (mut client, server) = sockets()?;
        client.write_all(b"55")?;
        let err = read_port(server, Instant::now() + Duration::from_millis(60)).unwrap_err();
        assert!(err.to_string().contains("timed out"), "{err}");
        Ok(())
    }

    #[test]
    fn malformed_or_oversized_ports_never_select_a_device() -> Result<()> {
        for data in ["", "0", "65536", "5554\n5556", "+5554", "5554            6"] {
            let (mut client, server) = sockets()?;
            client.write_all(data.as_bytes())?;
            drop(client);
            assert!(
                read_port(server, Instant::now() + Duration::from_secs(2)).is_err(),
                "{data}"
            );
        }
        Ok(())
    }
}
