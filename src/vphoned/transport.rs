//! Address selection and connection handshakes for vphoned.

use super::MAX_HEADER_BYTES;
use anyhow::{ensure, Context, Result};
#[cfg(target_os = "linux")]
use std::fs::File;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{SocketAddr, TcpStream};
#[cfg(unix)]
use std::path::PathBuf;
use std::time::Duration;

const GUEST_PORT: u32 = 1339;

pub(super) trait Transport: Read + Write + Send {
    fn set_io_timeout(&self, timeout: Duration) -> std::io::Result<()>;
    fn is_stale(&self) -> bool;
}

impl Transport for TcpStream {
    fn set_io_timeout(&self, timeout: Duration) -> std::io::Result<()> {
        self.set_read_timeout(Some(timeout))?;
        self.set_write_timeout(Some(timeout))
    }

    fn is_stale(&self) -> bool {
        if self.set_nonblocking(true).is_err() {
            return true;
        }
        // EOF, an error, or unsolicited bytes all make the stream unsuitable.
        let idle = matches!(self.peek(&mut [0u8; 1]), Err(e) if e.kind() == std::io::ErrorKind::WouldBlock);
        self.set_nonblocking(false).is_err() || !idle
    }
}

#[cfg(unix)]
fn socket_is_stale(socket: &impl std::os::fd::AsRawFd) -> bool {
    let mut descriptor = libc::pollfd {
        fd: socket.as_raw_fd(),
        events: libc::POLLIN,
        revents: 0,
    };
    // SAFETY: the socket outlives this nonblocking poll of one valid descriptor.
    unsafe { libc::poll(&mut descriptor, 1, 0) != 0 }
}

#[cfg(unix)]
impl Transport for std::os::unix::net::UnixStream {
    fn set_io_timeout(&self, timeout: Duration) -> std::io::Result<()> {
        self.set_read_timeout(Some(timeout))?;
        self.set_write_timeout(Some(timeout))
    }

    fn is_stale(&self) -> bool {
        socket_is_stale(self)
    }
}

#[cfg(target_os = "linux")]
impl Transport for File {
    fn set_io_timeout(&self, timeout: Duration) -> std::io::Result<()> {
        use std::os::fd::AsRawFd;
        let tv = libc::timeval {
            tv_sec: timeout.as_secs() as libc::time_t,
            tv_usec: timeout.subsec_micros() as libc::suseconds_t,
        };
        for opt in [libc::SO_RCVTIMEO, libc::SO_SNDTIMEO] {
            // SAFETY: File owns the AF_VSOCK descriptor and tv is valid throughout the call.
            if unsafe {
                libc::setsockopt(
                    self.as_raw_fd(),
                    libc::SOL_SOCKET,
                    opt,
                    (&tv as *const libc::timeval).cast(),
                    std::mem::size_of::<libc::timeval>() as libc::socklen_t,
                )
            } < 0
            {
                return Err(std::io::Error::last_os_error());
            }
        }
        Ok(())
    }

    fn is_stale(&self) -> bool {
        socket_is_stale(self)
    }
}

#[derive(Clone, Debug)]
pub enum Endpoint {
    Tcp(SocketAddr),
    #[cfg(unix)]
    Unix(PathBuf),
    #[cfg(target_os = "linux")]
    Vsock(u32),
}

impl Endpoint {
    pub fn from_control_id(id: u32) -> Self {
        #[cfg(windows)]
        {
            Self::Tcp(SocketAddr::from(([127, 0, 0, 1], id as u16)))
        }
        #[cfg(unix)]
        {
            let dir = std::env::var_os("VSOCK_DIR")
                .map(PathBuf::from)
                .unwrap_or_else(|| PathBuf::from("/tmp/vphone-vsock"));
            let uds = dir.join(format!("{id}.sock"));
            #[cfg(target_os = "linux")]
            if !uds.exists() {
                return Self::Vsock(id);
            }
            Self::Unix(uds)
        }
    }

    pub fn parse(spec: &str) -> Result<Self> {
        Self::parse_with(spec, Self::from_control_id)
    }

    /// The endpoint as one text, equal for every spec that reaches the same
    /// guest channel: `tcp:<socket address>`, `unix:<path>` or `vsock:<cid>`.
    pub fn key(&self) -> String {
        match self {
            Self::Tcp(addr) => format!("tcp:{addr}"),
            #[cfg(unix)]
            Self::Unix(path) => format!("unix:{}", path.display()),
            #[cfg(target_os = "linux")]
            Self::Vsock(cid) => format!("vsock:{cid}"),
        }
    }

    fn parse_with(spec: &str, lookup: impl FnOnce(u32) -> Self) -> Result<Self> {
        if let Some(addr) = spec.strip_prefix("tcp:") {
            let addr: SocketAddr = addr.parse().context("invalid vphoned TCP address")?;
            ensure!(
                addr.ip().is_loopback(),
                "vphoned TCP endpoint must be local"
            );
            return Ok(Self::Tcp(addr));
        }
        #[cfg(unix)]
        if let Some(path) = spec.strip_prefix("unix:") {
            ensure!(!path.is_empty(), "empty Unix socket path");
            return Ok(Self::Unix(PathBuf::from(path)));
        }
        #[cfg(target_os = "linux")]
        let explicit = spec.strip_prefix("vsock:");
        #[cfg(target_os = "linux")]
        let spec = explicit.unwrap_or(spec);
        #[cfg(target_os = "linux")]
        let expected = "expected tcp:127.0.0.1:PORT, unix:/path.sock, vsock:CID, or numeric CID";
        #[cfg(not(target_os = "linux"))]
        let expected = "expected tcp:127.0.0.1:PORT, unix:/path.sock, or numeric CID/port";
        let id: u32 = spec.parse().context(expected)?;
        #[cfg(target_os = "linux")]
        {
            // Exclude the hypervisor, local, host and wildcard addresses.
            ensure!(
                (3..u32::MAX).contains(&id) && spec.bytes().all(|c| c.is_ascii_digit()),
                "invalid guest vsock CID"
            );
            // Explicit vhost sessions must ignore any stale global Unix socket.
            if explicit.is_some() {
                return Ok(Self::Vsock(id));
            }
        }
        #[cfg(windows)]
        ensure!((1..=65535).contains(&id), "invalid vphoned bridge port");
        Ok(lookup(id))
    }

    pub(super) fn connect(&self, timeout: Duration) -> Result<Box<dyn Transport>> {
        match self {
            Self::Tcp(addr) => {
                let mut s = TcpStream::connect_timeout(addr, timeout)
                    .with_context(|| format!("connecting to vphoned bridge at {addr}"))?;
                s.set_nodelay(true)?;
                s.set_io_timeout(timeout)?;
                hybrid_handshake(&mut s)?;
                Ok(Box::new(s))
            }
            #[cfg(unix)]
            Self::Unix(path) => {
                let mut s = std::os::unix::net::UnixStream::connect(path)
                    .with_context(|| format!("connecting to vphoned socket {}", path.display()))?;
                s.set_io_timeout(timeout)?;
                hybrid_handshake(&mut s)?;
                Ok(Box::new(s))
            }
            #[cfg(target_os = "linux")]
            Self::Vsock(cid) => Ok(Box::new(connect_af_vsock(*cid, GUEST_PORT, timeout)?)),
        }
    }
}

fn hybrid_handshake(s: &mut (impl Read + Write)) -> Result<()> {
    s.write_all(format!("CONNECT {GUEST_PORT}\n").as_bytes())?;
    s.flush()?;
    // The bridge cannot send an HTTP response before the request. Buffer its
    // acknowledgement to avoid a socket read for each byte of every RPC.
    let mut line = Vec::new();
    BufReader::new(s)
        .take(MAX_HEADER_BYTES as u64)
        .read_until(b'\n', &mut line)?;
    ensure!(
        line.last() == Some(&b'\n'),
        "vphoned bridge disconnected or reply too large"
    );
    ensure!(
        line.starts_with(b"OK"),
        "vphoned bridge rejected connection: {}",
        String::from_utf8_lossy(&line).trim()
    );
    Ok(())
}

#[cfg(target_os = "linux")]
fn connect_af_vsock(cid: u32, port: u32, timeout: Duration) -> Result<std::fs::File> {
    use std::os::fd::FromRawFd;
    const AF_VSOCK: libc::c_int = 40;
    const SO_VM_SOCKETS_BUFFER_SIZE: libc::c_int = 0;
    const SO_VM_SOCKETS_BUFFER_MAX_SIZE: libc::c_int = 2;

    #[repr(C)]
    struct SockAddrVm {
        svm_family: libc::sa_family_t,
        svm_reserved1: u16,
        svm_port: u32,
        svm_cid: u32,
        svm_flags: u8,
        svm_zero: [u8; 3],
    }

    unsafe {
        let fd = libc::socket(AF_VSOCK, libc::SOCK_STREAM | libc::SOCK_CLOEXEC, 0);
        if fd < 0 {
            return Err(std::io::Error::last_os_error()).context("creating AF_VSOCK socket");
        }
        // Wrap in File immediately so fd is closed on any error path.
        let file = File::from_raw_fd(fd);
        // 4 MiB vsock credit window prevents stalls on IPA uploads > 256 KiB.
        let buf_size: u64 = 4 * 1024 * 1024;
        for opt in [SO_VM_SOCKETS_BUFFER_MAX_SIZE, SO_VM_SOCKETS_BUFFER_SIZE] {
            if libc::setsockopt(
                fd,
                AF_VSOCK,
                opt,
                (&buf_size as *const u64).cast(),
                std::mem::size_of::<u64>() as libc::socklen_t,
            ) < 0
            {
                return Err(std::io::Error::last_os_error())
                    .with_context(|| format!("setting AF_VSOCK credit window (option {opt})"));
            }
        }
        file.set_io_timeout(timeout)?;
        let addr = SockAddrVm {
            svm_family: AF_VSOCK as libc::sa_family_t,
            svm_reserved1: 0,
            svm_port: port,
            svm_cid: cid,
            svm_flags: 0,
            svm_zero: [0; 3],
        };
        if libc::connect(
            fd,
            (&addr as *const SockAddrVm).cast(),
            std::mem::size_of::<SockAddrVm>() as libc::socklen_t,
        ) < 0
        {
            return Err(std::io::Error::last_os_error())
                .with_context(|| format!("connecting AF_VSOCK CID {cid}:{port}"));
        }
        Ok(file)
    }
}

#[cfg(all(test, target_os = "linux"))]
mod tests {
    use super::*;
    use crate::vphoned::Client;

    #[test]
    fn explicit_vsock_ignores_legacy_socket_lookup() -> Result<()> {
        fn parse(spec: &str) -> Result<Endpoint> {
            Endpoint::parse_with(spec, |_| Endpoint::Unix("/stale.sock".into()))
        }
        assert!(matches!(parse("4455")?, Endpoint::Unix(_)));
        assert!(matches!(parse("vsock:4455")?, Endpoint::Vsock(4455)));
        assert!(matches!(Endpoint::parse("vsock:3")?, Endpoint::Vsock(3)));
        for id in ["0", "1", "2", "4294967295", "4294967296", "+3", "-1", ""] {
            assert!(parse(id).is_err());
            assert!(parse(&format!("vsock:{id}")).is_err());
        }
        for spec in ["vsock:3:1339", "vsock: 3", "vsock:unix:/stale.sock"] {
            assert!(parse(spec).is_err());
        }
        // Attached clients and private Unix transports have no process to monitor.
        Client::new(parse("vsock:4455")?).ensure_alive()?;
        Client::new(parse("unix:/private.sock")?).ensure_alive()?;
        Ok(())
    }
}
