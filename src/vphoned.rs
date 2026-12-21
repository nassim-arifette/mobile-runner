//! Native Rust client for the vphone guest daemon (vphoned, guest port 1339).
//! Supports Windows/Linux TCP vsock bridges, Linux hybrid Unix sockets, and kernel AF_VSOCK.

use anyhow::{bail, ensure, Context, Result};
use serde_json::{json, Value};
use std::{
    collections::HashSet,
    fmt,
    fs::File,
    io::{BufRead, BufReader, Read, Write},
    net::{SocketAddr, TcpStream},
    path::Path,
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc, Mutex,
    },
    time::{Duration, Instant},
};

#[cfg(unix)]
use std::path::PathBuf;

const GUEST_PORT: u32 = 1339;
// A cold two-vCPU TCG guest can take over a minute to unlock or launch.
// Give the initial request time to finish without replaying it.
const GUEST_UI_TIMEOUT: Duration = Duration::from_secs(90);
const MAX_HEADER_BYTES: usize = 64 * 1024;
const MAX_BODY_BYTES: usize = 64 * 1024 * 1024;
const APPS_PAGE_SIZE: usize = 1000;
const MAX_APP_PAGES: usize = 10;
const MAX_APP_BYTES: usize = 16 * 1024 * 1024;
const UPLOAD_CHUNK: usize = 256 * 1024;

fn launch_timeout(value: Option<&str>) -> Result<Duration> {
    let Some(value) = value else {
        return Ok(GUEST_UI_TIMEOUT);
    };
    match value.parse::<u64>() {
        Ok(seconds @ 1..=300) => Ok(Duration::from_secs(seconds)),
        _ => bail!("MOBILE_VPHONE_LAUNCH_TIMEOUT_SECS must be between 1 and 300"),
    }
}

trait Transport: Read + Write + Send {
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
        let mut buf = [0u8; 1];
        let stale = match self.peek(&mut buf) {
            Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => false,
            _ => true,
        };
        let _ = self.set_nonblocking(false);
        stale
    }
}

#[cfg(unix)]
impl Transport for std::os::unix::net::UnixStream {
    fn set_io_timeout(&self, timeout: Duration) -> std::io::Result<()> {
        self.set_read_timeout(Some(timeout))?;
        self.set_write_timeout(Some(timeout))
    }
    fn is_stale(&self) -> bool {
        use std::os::fd::AsRawFd;
        let mut pfd = libc::pollfd {
            fd: self.as_raw_fd(),
            events: libc::POLLIN,
            revents: 0,
        };
        // SAFETY: valid borrowed Unix socket fd for a 0 ms non-blocking check.
        unsafe { libc::poll(&mut pfd, 1, 0) != 0 }
    }
}

#[cfg(target_os = "linux")]
impl Transport for File {
    fn set_io_timeout(&self, timeout: Duration) -> std::io::Result<()> {
        use std::os::fd::AsRawFd;
        let fd = self.as_raw_fd();
        let tv = libc::timeval {
            tv_sec: timeout.as_secs() as libc::time_t,
            tv_usec: timeout.subsec_micros() as libc::suseconds_t,
        };
        for opt in [libc::SO_RCVTIMEO, libc::SO_SNDTIMEO] {
            // SAFETY: valid borrowed socket fd and stack-allocated timeval.
            let rc = unsafe {
                libc::setsockopt(
                    fd,
                    libc::SOL_SOCKET,
                    opt,
                    (&tv as *const libc::timeval).cast(),
                    std::mem::size_of::<libc::timeval>() as libc::socklen_t,
                )
            };
            if rc < 0 {
                return Err(std::io::Error::last_os_error());
            }
        }
        Ok(())
    }
    fn is_stale(&self) -> bool {
        use std::os::fd::AsRawFd;
        let mut pfd = libc::pollfd {
            fd: self.as_raw_fd(),
            events: libc::POLLIN,
            revents: 0,
        };
        // SAFETY: valid borrowed AF_VSOCK fd for a 0 ms non-blocking check.
        unsafe { libc::poll(&mut pfd, 1, 0) != 0 }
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
        #[cfg(target_os = "linux")]
        {
            let dir = std::env::var_os("VSOCK_DIR")
                .map(PathBuf::from)
                .unwrap_or_else(|| PathBuf::from("/tmp/vphone-vsock"));
            let uds = dir.join(format!("{id}.sock"));
            if uds.exists() {
                Self::Unix(uds)
            } else {
                Self::Vsock(id)
            }
        }
        #[cfg(all(unix, not(target_os = "linux")))]
        {
            let dir = std::env::var_os("VSOCK_DIR")
                .map(PathBuf::from)
                .unwrap_or_else(|| PathBuf::from("/tmp/vphone-vsock"));
            Self::Unix(dir.join(format!("{id}.sock")))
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

    fn connect(&self, timeout: Duration) -> Result<Box<dyn Transport>> {
        match self {
            Self::Tcp(addr) => {
                let mut s = TcpStream::connect_timeout(addr, timeout)
                    .with_context(|| format!("connecting to vphoned bridge at {addr}"))?;
                s.set_nodelay(true)?;
                s.set_read_timeout(Some(timeout))?;
                s.set_write_timeout(Some(timeout))?;
                hybrid_handshake(&mut s)?;
                Ok(Box::new(s))
            }
            #[cfg(unix)]
            Self::Unix(path) => {
                let mut s = std::os::unix::net::UnixStream::connect(path)
                    .with_context(|| format!("connecting to vphoned socket {}", path.display()))?;
                s.set_read_timeout(Some(timeout))?;
                s.set_write_timeout(Some(timeout))?;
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
        let tv = libc::timeval {
            tv_sec: timeout.as_secs() as libc::time_t,
            tv_usec: timeout.subsec_micros() as libc::suseconds_t,
        };
        for opt in [libc::SO_RCVTIMEO, libc::SO_SNDTIMEO] {
            if libc::setsockopt(
                fd,
                libc::SOL_SOCKET,
                opt,
                (&tv as *const libc::timeval).cast(),
                std::mem::size_of::<libc::timeval>() as libc::socklen_t,
            ) < 0
            {
                return Err(std::io::Error::last_os_error())
                    .with_context(|| format!("setting AF_VSOCK I/O timeout (option {opt})"));
            }
        }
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

fn percent_encode(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for b in s.bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'~') {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

fn read_http_response(s: &mut dyn Read) -> Result<(u16, Vec<u8>)> {
    let mut reader = BufReader::new(s);
    let (status, body, _) = read_http_response_buf(&mut reader, MAX_BODY_BYTES)?;
    Ok((status, body))
}

#[derive(Debug)]
struct EmptyKeepAliveEof;

impl fmt::Display for EmptyKeepAliveEof {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("incomplete HTTP response headers from vphoned")
    }
}

impl std::error::Error for EmptyKeepAliveEof {}

fn is_idempotent_rpc(method: &str) -> bool {
    matches!(
        method,
        "apps.list" | "processes.list" | "logs.syslog" | "ui.tree" | "ui.wait" | "screen.unlock"
    )
}

fn read_http_response_buf<R: Read>(
    s: &mut BufReader<R>,
    limit: usize,
) -> Result<(u16, Vec<u8>, bool)> {
    let mut head = Vec::new();
    while !head.ends_with(b"\r\n\r\n") {
        ensure!(
            head.len() < MAX_HEADER_BYTES,
            "vphoned HTTP headers too large"
        );
        let bytes = s
            .by_ref()
            .take((MAX_HEADER_BYTES - head.len()) as u64)
            .read_until(b'\n', &mut head)?;
        if bytes == 0 {
            if head.is_empty() {
                return Err(anyhow::Error::new(EmptyKeepAliveEof));
            }
            bail!("incomplete HTTP response headers from vphoned");
        }
    }
    let header_str = std::str::from_utf8(&head).context("non-UTF8 HTTP headers from vphoned")?;
    let mut lines = header_str.split("\r\n");
    let status_line = lines.next().context("missing HTTP status line")?;
    let status: u16 = status_line
        .split_whitespace()
        .nth(1)
        .context("malformed HTTP status line")?
        .parse()
        .context("invalid HTTP status code")?;
    let mut content_length: Option<usize> = None;
    // Only pool connections when the server explicitly confirms keep-alive;
    // one-shot bridges and older vphoned builds omit Connection and drop the socket.
    let mut keep_alive = false;
    for line in lines {
        if let Some((k, v)) = line.split_once(':') {
            if k.eq_ignore_ascii_case("content-length") {
                ensure!(
                    content_length.is_none(),
                    "duplicate Content-Length from vphoned"
                );
                content_length = Some(v.trim().parse().context("invalid Content-Length")?);
            } else if k.eq_ignore_ascii_case("connection") {
                let lower = v.to_ascii_lowercase();
                if lower.contains("close") {
                    keep_alive = false;
                } else if lower.contains("keep-alive") {
                    keep_alive = true;
                }
            }
        }
    }
    let len = content_length.context("missing Content-Length from vphoned")?;
    ensure!(
        len <= limit,
        "vphoned response exceeds remaining budget of {limit} bytes"
    );
    let mut body = vec![0u8; len];
    s.read_exact(&mut body)
        .context("incomplete HTTP body from vphoned")?;
    if !(200..300).contains(&status) {
        bail!(
            "vphoned HTTP {status}: {}",
            String::from_utf8_lossy(&body[..body.len().min(1024)]).trim()
        );
    }
    Ok((status, body, keep_alive))
}

// The vphoned bridge needs Content-Length up front. Keep disk and socket I/O in
// large chunks even behind a trait object, without buffering entire IPAs.
fn stream_upload(mut file: impl Read, mut socket: impl Write, mut left: u64) -> Result<()> {
    let mut buffer = vec![0; left.min(UPLOAD_CHUNK as u64) as usize];
    while left != 0 {
        let n = left.min(buffer.len() as u64) as usize;
        file.read_exact(&mut buffer[..n])
            .context("IPA truncated or unreadable during upload")?;
        socket.write_all(&buffer[..n])?;
        left -= n as u64;
    }
    socket.flush()?;
    Ok(())
}

#[derive(Clone)]
pub struct Client {
    endpoint: Endpoint,
    pool: Arc<Mutex<Option<BufReader<Box<dyn Transport>>>>>,
    unlocked: Arc<AtomicBool>,
    #[cfg(windows)]
    worker: Option<Arc<std::os::windows::io::OwnedHandle>>,
    #[cfg(target_os = "linux")]
    worker: Option<Arc<std::os::fd::OwnedFd>>,
}

impl fmt::Debug for Client {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Client")
            .field("endpoint", &self.endpoint)
            .field("unlocked", &self.unlocked.load(Ordering::Relaxed))
            .finish()
    }
}

impl Client {
    pub fn new(endpoint: Endpoint) -> Self {
        Self {
            endpoint,
            pool: Arc::new(Mutex::new(None)),
            unlocked: Arc::new(AtomicBool::new(false)),
            #[cfg(any(windows, target_os = "linux"))]
            worker: None,
        }
    }

    #[cfg(target_os = "linux")]
    pub fn bind_worker(&mut self, child: &std::process::Child) -> Result<()> {
        use std::os::fd::{FromRawFd, OwnedFd};
        // The worker still owns the unreaped child. Its pidfd stays tied to
        // this process even after the host reuses its PID or guest CID.
        // SAFETY: pidfd_open takes a PID and flags, with no pointer arguments.
        let fd = unsafe { libc::syscall(libc::SYS_pidfd_open, child.id() as libc::pid_t, 0) };
        if fd < 0 {
            return Err(std::io::Error::last_os_error())
                .context("disposable vhost sessions require pidfd_open (Linux 5.3 or later)");
        }
        // SAFETY: a successful pidfd_open returned a new descriptor owned here.
        let process = unsafe { OwnedFd::from_raw_fd(fd as libc::c_int) };
        self.worker = Some(process.into());
        self.ensure_alive()
    }

    #[cfg(target_os = "linux")]
    pub fn ensure_alive(&self) -> Result<()> {
        use std::os::fd::AsRawFd;
        let Some(process) = &self.worker else {
            return Ok(());
        };
        let mut descriptor = libc::pollfd {
            fd: process.as_raw_fd(),
            events: libc::POLLIN,
            revents: 0,
        };
        loop {
            // SAFETY: poll borrows one valid pollfd and the Arc keeps it open.
            match unsafe { libc::poll(&mut descriptor, 1, 0) } {
                0 => return Ok(()),
                -1 => {
                    let error = std::io::Error::last_os_error();
                    if error.kind() != std::io::ErrorKind::Interrupted {
                        return Err(error).context("checking disposable vphone launcher");
                    }
                }
                // POLLIN on exit, POLLHUP after reaping. Also fail on errors.
                _ => bail!("disposable vphone launcher exited or unavailable"),
            }
        }
    }

    #[cfg(windows)]
    pub fn bind_worker(&mut self, child: &std::process::Child) -> Result<()> {
        use std::os::windows::io::AsHandle;
        // A handle stays bound to this launcher even if its process ID is reused.
        self.worker = Some(child.as_handle().try_clone_to_owned()?.into());
        self.ensure_alive()
    }

    #[cfg(windows)]
    pub fn ensure_alive(&self) -> Result<()> {
        use std::os::windows::io::AsRawHandle;
        use windows_sys::Win32::{
            Foundation::WAIT_TIMEOUT, System::Threading::WaitForSingleObject,
        };
        if let Some(process) = &self.worker {
            // SAFETY: the Arc owns this valid process handle throughout the call.
            let status = unsafe { WaitForSingleObject(process.as_raw_handle(), 0) };
            ensure!(
                status == WAIT_TIMEOUT,
                "disposable vphone launcher exited or unavailable"
            );
        }
        Ok(())
    }

    fn connect(&self, timeout: Duration) -> Result<Box<dyn Transport>> {
        #[cfg(any(windows, target_os = "linux"))]
        self.ensure_alive()?;
        let stream = self.endpoint.connect(timeout)?;
        #[cfg(any(windows, target_os = "linux"))]
        self.ensure_alive()?;
        Ok(stream)
    }

    pub fn rpc(&self, method: &str, params: Value, timeout: Duration) -> Result<Value> {
        let mut budget = MAX_BODY_BYTES;
        self.rpc_bounded(method, params, timeout, &mut budget)
    }

    fn take_pooled(&self, timeout: Duration) -> Option<BufReader<Box<dyn Transport>>> {
        let reader = self.pool.lock().unwrap_or_else(|e| e.into_inner()).take()?;
        if !reader.buffer().is_empty()
            || reader.get_ref().is_stale()
            || reader.get_ref().set_io_timeout(timeout).is_err()
        {
            return None;
        }
        Some(reader)
    }

    fn return_pooled(&self, reader: BufReader<Box<dyn Transport>>) {
        if reader.buffer().is_empty() {
            *self.pool.lock().unwrap_or_else(|e| e.into_inner()) = Some(reader);
        }
    }

    fn rpc_bounded(
        &self,
        method: &str,
        params: Value,
        timeout: Duration,
        budget: &mut usize,
    ) -> Result<Value> {
        let payload = serde_json::to_vec(&json!({
            "method": method,
            "params": params,
            "id": 1
        }))?;
        // Reuse an idle keep-alive connection when verified live via non-blocking
        // peek/poll. Never half-close the write side: vphoned drops half-closed sockets.
        let mut packet = format!(
            "POST /v1/rpc HTTP/1.1\r\nHost: localhost\r\nConnection: keep-alive\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n",
            payload.len()
        )
        .into_bytes();
        packet.extend_from_slice(&payload);

        let (mut reader, used_pooled) = match self.take_pooled(timeout) {
            Some(mut pooled) => {
                #[cfg(any(windows, target_os = "linux"))]
                self.ensure_alive()?;
                if pooled.get_mut().write_all(&packet).is_ok() && pooled.get_mut().flush().is_ok() {
                    (pooled, true)
                } else {
                    let mut fresh = BufReader::new(self.connect(timeout)?);
                    fresh.get_mut().write_all(&packet)?;
                    fresh.get_mut().flush()?;
                    (fresh, false)
                }
            }
            None => {
                let mut fresh = BufReader::new(self.connect(timeout)?);
                fresh.get_mut().write_all(&packet)?;
                fresh.get_mut().flush()?;
                (fresh, false)
            }
        };

        let (_, body, keep_alive) = match read_http_response_buf(&mut reader, *budget) {
            Ok(resp) => resp,
            Err(err)
                if used_pooled
                    && is_idempotent_rpc(method)
                    && (err.is::<EmptyKeepAliveEof>()
                        || err.downcast_ref::<std::io::Error>().is_some_and(|io| {
                            matches!(
                                io.kind(),
                                std::io::ErrorKind::ConnectionReset
                                    | std::io::ErrorKind::ConnectionAborted
                                    | std::io::ErrorKind::BrokenPipe
                                    | std::io::ErrorKind::UnexpectedEof
                            )
                        })) =>
            {
                let mut fresh = BufReader::new(self.connect(timeout)?);
                fresh.get_mut().write_all(&packet)?;
                fresh.get_mut().flush()?;
                reader = fresh;
                read_http_response_buf(&mut reader, *budget)
                    .with_context(|| format!("waiting for vphoned response to {method}"))?
            }
            Err(err) => {
                return Err(err)
                    .with_context(|| format!("waiting for vphoned response to {method}"));
            }
        };
        if keep_alive {
            self.return_pooled(reader);
        }
        *budget -= body.len();
        let mut reply: Value =
            serde_json::from_slice(&body).context("invalid JSON from vphoned")?;
        if let Some(err) = reply.get("error").filter(|v| !v.is_null()) {
            bail!("vphoned {method} failed: {err}");
        }
        Ok(reply.get_mut("result").map(Value::take).unwrap_or(reply))
    }

    pub fn upload(&self, local: &Path, guest_path: &str, timeout: Duration) -> Result<Value> {
        let file = File::open(local).with_context(|| format!("opening {}", local.display()))?;
        let size = file.metadata()?.len();
        let uri = format!("/v1/files/content?path={}", percent_encode(guest_path));
        let mut s = self.connect(timeout)?;
        let head = format!(
            "PUT {uri} HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\nContent-Type: application/octet-stream\r\nContent-Length: {size}\r\n\r\n"
        );
        s.write_all(head.as_bytes())?;
        stream_upload(file, &mut s, size)?;
        let (_, body) = read_http_response(&mut *s)?;
        Ok(serde_json::from_slice(&body).unwrap_or_else(|_| json!({"uploaded": size})))
    }

    pub fn delete_guest_file(&self, guest_path: &str, timeout: Duration) -> Result<()> {
        let uri = format!("/v1/files/content?path={}", percent_encode(guest_path));
        let mut s = self.connect(timeout)?;
        let head = format!(
            "DELETE {uri} HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\nContent-Length: 0\r\n\r\n"
        );
        s.write_all(head.as_bytes())?;
        s.flush()?;
        let _ = read_http_response(&mut *s)?;
        Ok(())
    }

    pub fn install_ipa(&self, local: &Path) -> Result<Value> {
        let path = local.canonicalize().context("IPA path")?;
        ensure!(
            path.is_file()
                && path
                    .extension()
                    .is_some_and(|e| e.eq_ignore_ascii_case("ipa")),
            "expected a local .ipa file"
        );
        // Use a single reusable staging path and best-effort DELETE after install
        // so repeated multi-app installs never accumulate gigabytes in guest Caches.
        let guest = "/var/root/Library/Caches/mobile-runner-install.ipa";
        self.upload(&path, guest, Duration::from_secs(300))?;
        let res = self.rpc(
            "apps.install",
            json!({"path": guest}),
            Duration::from_secs(600),
        );
        let _ = self.delete_guest_file(guest, Duration::from_secs(5));
        res
    }

    pub fn launch(&self, bundle_id: &str, prepare_screen: bool) -> Result<Value> {
        ensure!(
            !bundle_id.is_empty()
                && bundle_id
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-' | b'_')),
            "invalid iOS bundle identifier"
        );
        // Validate before touching the display. Memory pressure on a paired
        // host can delay the guest reply after the system accepted the launch.
        let timeout = launch_timeout(
            std::env::var("MOBILE_VPHONE_LAUNCH_TIMEOUT_SECS")
                .ok()
                .as_deref(),
        )?;
        if prepare_screen && !self.unlocked.load(Ordering::Acquire) {
            // A working apps.list can precede a usable display. The official
            // screen.unlock checks the current state and never gets a passcode.
            let screen = self.unlock().context(
                "launch requires a running vphoned with screen.unlock and a passcode-free test VM",
            )?;
            ensure!(screen["locked"] != true, "vphone screen is still locked");
            ensure!(screen["screen_off"] != true, "vphone display is still off");
            ensure!(
                screen["locked"] == false && screen["screen_off"] == false,
                "vphoned screen.unlock did not confirm an unlocked, active display"
            );
            self.unlocked.store(true, Ordering::Release);
        }
        let result = match self.rpc("apps.launch", json!({"bundle_id": bundle_id}), timeout) {
            Ok(res) => res,
            Err(err) => {
                // Clear cached unlock state after a launch failure so the next launch re-verifies.
                self.unlocked.store(false, Ordering::Release);
                return Err(err);
            }
        };
        if result["frontmost_verified"] == false {
            self.unlocked.store(false, Ordering::Release);
            bail!("vphoned could not confirm that {bundle_id} reached the foreground");
        }
        Ok(result)
    }

    pub fn list_apps(&self) -> Result<Value> {
        self.list_apps_bounded(MAX_APP_BYTES)
    }

    fn list_apps_bounded(&self, mut budget: usize) -> Result<Value> {
        let deadline = Instant::now() + GUEST_UI_TIMEOUT;
        let mut fetch = |cursor: Option<&str>| {
            let timeout = deadline.saturating_duration_since(Instant::now());
            ensure!(!timeout.is_zero(), "apps.list pagination timed out");
            ensure!(budget > 0, "apps.list response byte budget exhausted");
            let mut params = json!({"limit": APPS_PAGE_SIZE});
            if let Some(cursor) = cursor {
                params["cursor"] = json!(cursor);
            }
            self.rpc_bounded("apps.list", params, timeout, &mut budget)
        };
        let mut page = fetch(None)?;
        // Older daemons returned an unpaged result. Leave its shape intact.
        if page["next_cursor"].is_null()
            && (page.get("truncated").is_none()
                || (page["truncated"] == false && page.get("total").is_none()))
        {
            return Ok(page);
        }
        let key = ["apps", "applications", "items"]
            .into_iter()
            .find(|key| page[*key].is_array())
            .context("apps.list missing app array")?;
        let total = page["total"].as_u64().context("apps.list invalid total")?;
        ensure!(
            total <= (APPS_PAGE_SIZE * MAX_APP_PAGES) as u64,
            "apps.list exceeds the {MAX_APP_PAGES}-page budget"
        );
        let mut cursors = HashSet::new();
        let mut apps = Vec::new();
        loop {
            ensure!(
                page["total"].as_u64() == Some(total),
                "apps.list changed during pagination: inconsistent total"
            );
            let truncated = page["truncated"]
                .as_bool()
                .context("apps.list invalid truncated flag")?;
            let batch = page
                .get_mut(key)
                .and_then(Value::as_array_mut)
                .context("apps.list missing app array")?;
            let count = batch.len();
            ensure!(
                count <= APPS_PAGE_SIZE,
                "apps.list page exceeds {APPS_PAGE_SIZE} apps"
            );
            if apps.is_empty() {
                apps = std::mem::take(batch);
            } else {
                apps.append(batch);
            }
            if let Some(value) = page.get("count") {
                ensure!(
                    value.as_u64() == Some(count as u64),
                    "apps.list inconsistent page count"
                );
            }
            let received = apps.len() as u64;
            if !truncated {
                ensure!(
                    page["next_cursor"].is_null(),
                    "apps.list unexpected final next_cursor"
                );
                ensure!(
                    received == total,
                    "apps.list changed during pagination: received {received} of {total} apps"
                );
                break;
            }
            let cursor = page
                .get("next_cursor")
                .context("apps.list missing next_cursor")?
                .as_str()
                .filter(|s| !s.trim().is_empty() && s.len() <= 4096)
                .context("apps.list invalid next_cursor")?;
            ensure!(
                cursors.insert(cursor.to_owned()),
                "apps.list repeated next_cursor"
            );
            ensure!(
                cursors.len() < MAX_APP_PAGES,
                "apps.list exceeds the {MAX_APP_PAGES}-page budget"
            );
            ensure!(
                count > 0 && received < total,
                "apps.list changed during pagination: inconsistent partial page"
            );
            page = fetch(Some(cursor))?;
        }
        if !cursors.is_empty() {
            // A cursor points into a fresh listing. A shift can repeat an
            // entry even when total stayed constant. Keep distinct paths.
            let mut seen = HashSet::new();
            for app in &apps {
                let id = app["bundle_id"]
                    .as_str()
                    .context("apps.list missing bundle_id")?;
                let path = app["path"].as_str().or_else(|| app["bundle_path"].as_str());
                ensure!(
                    seen.insert((id, path)),
                    "apps.list changed during pagination: repeated app"
                );
            }
            page["count"] = json!(total);
        }
        page[key] = Value::Array(apps);
        Ok(page)
    }

    // Recent vphoned builds expose accessibility and Unicode input directly.
    // Issue a single guest RPC per operation. In particular, never turn a
    // missing or ambiguous acknowledgement into a second tap via QMP.
    fn ui(&self, method: &str, params: Value, timeout: Duration) -> Result<Value> {
        self.rpc(method, params, timeout)
            .with_context(|| format!("vphone requires a running vphoned with support for {method}"))
    }

    pub fn ui_tree(&self) -> Result<Value> {
        let tree = self.ui(
            "ui.tree",
            json!({"visible_only": true, "max_elements": 500}),
            GUEST_UI_TIMEOUT,
        )?;
        ensure!(
            tree["elements"].is_array(),
            "vphoned ui.tree returned no elements array"
        );
        Ok(tree)
    }

    pub fn tap_label(&self, label: &str) -> Result<()> {
        ensure!(!label.is_empty(), "label cannot be empty");
        let result = self.ui(
            "ui.tap_element",
            json!({"text": label, "match": "exact"}),
            GUEST_UI_TIMEOUT,
        )?;
        ensure!(
            result["tapped"] == true,
            "vphoned did not confirm ui.tap_element"
        );
        Ok(())
    }

    pub fn wait_for(&self, label: &str, timeout: Duration) -> Result<()> {
        ensure!(!label.is_empty(), "label cannot be empty");
        ensure!(
            timeout <= Duration::from_secs(60),
            "vphoned ui.wait supports timeout_ms up to 60000"
        );
        // The guest polls its own accessibility tree. Allow extra time for the
        // transport and a final AX query even for a zero-duration probe.
        let result = self.ui(
            "ui.wait",
            json!({"text": label, "match": "exact", "timeout_ms": timeout.as_millis() as u64}),
            timeout + Duration::from_secs(5),
        )?;
        ensure!(
            result["found"] == true,
            "vphoned ui.wait did not find {label:?}"
        );
        Ok(())
    }

    pub fn paste(&self, text: &str) -> Result<()> {
        ensure!(
            (1..=65536).contains(&text.len()),
            "vphoned input.paste requires 1–65536 UTF-8 bytes"
        );
        let result = self.ui("input.paste", json!({"text": text}), GUEST_UI_TIMEOUT)?;
        ensure!(
            result["sent"].as_u64().is_some_and(|sent| sent > 0),
            "vphoned did not confirm input.paste"
        );
        Ok(())
    }

    pub fn trim_services(&self, enable_trim: bool) -> Result<Value> {
        let profile = if enable_trim { "trimmed" } else { "none" };
        self.rpc(
            "services.profile.apply",
            json!({
                "profile": profile,
                "allow": ["com.apple.generativeexperiencesd"],
                "force": true
            }),
            Duration::from_secs(180),
        )
    }
    /// Native Rust port of vphone-linux/tools/app-logs.py (logs.syslog)
    pub fn app_logs(&self, process: &str, subsystem: Option<&str>, seconds: u64) -> Result<Value> {
        let secs = seconds.clamp(1, 60);
        let res = self.rpc(
            "logs.syslog",
            json!({"seconds": secs, "process": process, "max_lines": 5000}),
            Duration::from_secs(secs + 60),
        )?;
        let entries = res
            .get("entries")
            .and_then(Value::as_array)
            .map(Vec::as_slice)
            .unwrap_or_default();
        let lines: Vec<Value> = entries
            .iter()
            .filter(|e| {
                subsystem.is_none_or(|sub| e.get("subsystem").and_then(Value::as_str) == Some(sub))
            })
            .map(|e| {
                let date = e.get("date").and_then(Value::as_str).unwrap_or("");
                let when = date.get(11..19).unwrap_or(date);
                let level = e.get("level").and_then(Value::as_str).unwrap_or("");
                let sub = e.get("subsystem").and_then(Value::as_str).unwrap_or("");
                let cat = e.get("category").and_then(Value::as_str).unwrap_or("");
                let slash = if sub.is_empty() || cat.is_empty() {
                    ""
                } else {
                    "/"
                };
                let msg = e.get("message").and_then(Value::as_str).unwrap_or("");
                Value::String(format!("{when} {level} {sub}{slash}{cat}: {msg}"))
            })
            .collect();
        let mut result = json!({
            "process": process,
            "count": lines.len(),
            "truncated": res.get("truncated").and_then(Value::as_bool).unwrap_or(false)
        });
        result["lines"] = Value::Array(lines);
        Ok(result)
    }

    /// Native Rust port of vphone-linux/tools/guest-top.py (processes.list delta)
    pub fn guest_top(&self, seconds: u64, top: usize) -> Result<Value> {
        let secs = seconds.clamp(1, 30);
        let snap = || -> Result<std::collections::HashMap<(i64, String), f64>> {
            let res = self.rpc("processes.list", json!({}), Duration::from_secs(30))?;
            let mut map = std::collections::HashMap::new();
            if let Some(arr) = res.get("processes").and_then(Value::as_array) {
                for p in arr {
                    let pid = p.get("pid").and_then(Value::as_i64).unwrap_or(0);
                    let name = p
                        .get("name")
                        .and_then(Value::as_str)
                        .unwrap_or("?")
                        .to_string();
                    let cpu = p.get("cpu_seconds").and_then(Value::as_f64).unwrap_or(0.0);
                    map.insert((pid, name), cpu);
                }
            }
            Ok(map)
        };
        let t0 = std::time::Instant::now();
        let s0 = snap()?;
        std::thread::sleep(Duration::from_secs(secs));
        let s1 = snap()?;
        let wall = t0.elapsed().as_secs_f64().max(0.001);
        let process_count = s1.len();
        let mut rows: Vec<(f64, i64, String)> = s1
            .into_iter()
            .map(|(key, cpu)| {
                let prev = s0.get(&key).copied().unwrap_or(0.0);
                ((cpu - prev).max(0.0), key.0, key.1)
            })
            .collect();
        rows.sort_by(|a, b| b.0.partial_cmp(&a.0).unwrap_or(std::cmp::Ordering::Equal));
        let total: f64 = rows.iter().map(|r| r.0).sum();
        let top_rows: Vec<Value> = rows
            .into_iter()
            .take(top.clamp(1, 50))
            .filter(|r| r.0 > 0.0)
            .map(|(d, pid, name)| {
                json!({
                    "pid": pid,
                    "name": name,
                    "cpu_seconds": (d * 100.0).round() / 100.0,
                    "cpu_percent": (1000.0 * d / wall).round() / 10.0,
                    "share_percent": (1000.0 * d / total.max(1e-9)).round() / 10.0
                })
            })
            .collect();
        Ok(json!({
            "window_seconds": (wall * 10.0).round() / 10.0,
            "total_cpu_seconds": (total * 100.0).round() / 100.0,
            "busy_cpus": (100.0 * total / wall).round() / 100.0,
            "process_count": process_count,
            "top": top_rows
        }))
    }

    pub fn unlock(&self) -> Result<Value> {
        self.rpc("screen.unlock", json!({}), GUEST_UI_TIMEOUT)
    }

    pub fn button(&self, name: &str) -> Result<Value> {
        if matches!(name, "power" | "lock") {
            self.unlocked.store(false, Ordering::Release);
        }
        self.rpc(
            "input.button",
            json!({"name": name}),
            Duration::from_secs(15),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::TcpListener;
    use std::thread;

    #[test]
    fn launch_wait_is_opt_in_and_bounded() -> Result<()> {
        assert_eq!(launch_timeout(None)?, Duration::from_secs(90));
        for seconds in [1, 210, 300] {
            assert_eq!(
                launch_timeout(Some(&seconds.to_string()))?,
                Duration::from_secs(seconds)
            );
        }
        for invalid in ["", "0", "301", "-1", "2s", "1.5"] {
            assert!(launch_timeout(Some(invalid)).is_err());
        }
        Ok(())
    }

    #[test]
    fn uploads_stream_in_large_bounded_writes() -> Result<()> {
        #[derive(Default)]
        struct Sink {
            writes: usize,
            bytes: usize,
        }
        impl Write for Sink {
            fn write(&mut self, data: &[u8]) -> std::io::Result<usize> {
                self.writes += 1;
                self.bytes += data.len();
                Ok(data.len())
            }
            fn flush(&mut self) -> std::io::Result<()> {
                Ok(())
            }
        }
        let size = 8 * 1024 * 1024;
        let mut before = Sink::default();
        let mut after = Sink::default();
        let file = tempfile::tempfile()?;
        file.set_len(size + 1)?;
        std::io::copy(&mut (&file).take(size), &mut before)?;
        std::io::Seek::rewind(&mut &file)?;
        stream_upload(file, &mut after, size)?;
        assert_eq!(after.bytes as u64, size);
        assert_eq!(after.writes, size as usize / UPLOAD_CHUNK);
        eprintln!(
            "8 MiB upload writes without short writes: {} -> {}",
            before.writes, after.writes
        );
        assert!(stream_upload(&b"bad"[..], std::io::sink(), 4).is_err());
        Ok(())
    }

    #[test]
    fn bounded_http_parser_preserves_body_after_buffered_headers() -> Result<()> {
        let mut response = &b"HTTP/1.1 200 OK\r\nContent-Length: 4\r\n\r\n1234"[..];
        assert_eq!(read_http_response(&mut response)?.1, b"1234");
        let mut too_big = &vec![b'a'; MAX_HEADER_BYTES + 1][..];
        assert!(read_http_response(&mut too_big).is_err());
        let mut incomplete = &b"HTTP/1.1 200 OK\r\nContent-Length: 4\r\n\r\n123"[..];
        assert!(read_http_response(&mut incomplete).is_err());
        let mut duplicate =
            &b"HTTP/1.1 200 OK\r\nContent-Length: 3\r\ncontent-length: 4\r\n\r\n1234"[..];
        assert!(read_http_response(&mut duplicate).is_err());
        Ok(())
    }

    #[cfg(target_os = "linux")]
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

    #[cfg(any(windows, target_os = "linux"))]
    #[test]
    fn closed_worker_never_contacts_a_reused_bridge() -> Result<()> {
        use std::process::Command;
        let listener = TcpListener::bind("127.0.0.1:0")?;
        let mut client = Client::new(Endpoint::Tcp(listener.local_addr()?));
        #[cfg(windows)]
        let mut child = Command::new("powershell.exe")
            .args([
                "-NonInteractive",
                "-NoProfile",
                "-Command",
                "$null = [Console]::ReadLine()",
            ])
            .stdin(std::process::Stdio::piped())
            .spawn()?;
        #[cfg(target_os = "linux")]
        let mut child = Command::new("cat")
            .stdin(std::process::Stdio::piped())
            .spawn()?;
        client.bind_worker(&child)?;
        let clone = client.clone();
        clone.ensure_alive()?;
        drop(child.stdin.take());
        child.wait()?;
        assert!(clone.ensure_alive().is_err());
        let error = client
            .rpc("apps.list", json!({}), Duration::from_secs(1))
            .unwrap_err();
        assert!(error.to_string().contains("launcher exited"));
        listener.set_nonblocking(true)?;
        assert_eq!(
            listener.accept().unwrap_err().kind(),
            std::io::ErrorKind::WouldBlock
        );
        Ok(())
    }

    fn scripted_guest(
        replies: Vec<(&'static str, Value)>,
    ) -> Result<(Client, thread::JoinHandle<Result<()>>)> {
        let listener = TcpListener::bind("127.0.0.1:0")?;
        let addr = listener.local_addr()?;

        let server = thread::spawn(move || -> Result<()> {
            let mut list_params = json!({"limit":1000});
            for (method, reply) in replies {
                let (mut s, _) = listener.accept()?;
                s.set_read_timeout(Some(Duration::from_secs(5)))?;
                let mut line = Vec::new();
                let mut b = [0u8; 1];
                while !line.ends_with(b"\n") {
                    s.read_exact(&mut b)?;
                    line.push(b[0]);
                }
                assert_eq!(line, b"CONNECT 1339\n");
                s.write_all(b"OK 1339\n")?;
                s.flush()?;

                let mut head = Vec::new();
                while !head.ends_with(b"\r\n\r\n") {
                    s.read_exact(&mut b)?;
                    head.push(b[0]);
                }
                let head_str = String::from_utf8(head)?;
                let len: usize = head_str
                    .lines()
                    .find_map(|l| l.strip_prefix("Content-Length: "))
                    .unwrap()
                    .trim()
                    .parse()?;
                let mut body = vec![0u8; len];
                s.read_exact(&mut body)?;
                if method == "PUT" {
                    assert!(head_str.starts_with("PUT /v1/files/content?path="));
                    assert_eq!(body, b"FAKE-IPA-BYTES");
                } else if method == "DELETE" {
                    assert!(head_str.starts_with("DELETE /v1/files/content?path="));
                } else {
                    assert!(head_str.starts_with("POST /v1/rpc HTTP/1.1"));
                    let v: Value = serde_json::from_slice(&body)?;
                    assert_eq!(v["method"], method);
                    if method == "screen.unlock" {
                        assert_eq!(v["params"], json!({}));
                    } else if method == "apps.list" {
                        assert_eq!(v["params"], list_params);
                        if let Some(cursor) = reply["result"].get("next_cursor") {
                            list_params["cursor"] = cursor.clone();
                        }
                    }
                }
                if reply.is_null() {
                    continue; // Request arrived, but the reply was lost.
                }
                let resp = reply.to_string();
                let response = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{}",
                    resp.len(),
                    resp
                );
                s.write_all(response.as_bytes())?;
                s.flush()?;
            }
            Ok(())
        });
        Ok((Client::new(Endpoint::Tcp(addr)), server))
    }

    fn app_guest(pages: Vec<Value>) -> Result<(Client, thread::JoinHandle<Result<()>>)> {
        scripted_guest(
            pages
                .into_iter()
                .map(|page| ("apps.list", json!({"id":1, "result":page})))
                .collect(),
        )
    }

    #[test]
    fn app_list_fits_259_apps_in_one_call_and_preserves_legacy_replies() -> Result<()> {
        let apps: Vec<_> = (0..259)
            .map(|i| json!({"bundle_id":format!("app{i:03}")}))
            .collect();
        for reply in [
            json!({"apps":apps,"count":259,"total":259,"truncated":false}),
            json!({"apps":[]}),
            json!({"apps":[],"truncated":false,"next_cursor":null}),
            json!({"applications":[{"bundle_id":"demo"}],"legacy":true}),
            json!([{"bundle_id":"old"}]),
        ] {
            let (client, server) = app_guest(vec![reply.clone()])?;
            assert_eq!(client.list_apps()?, reply);
            server.join().unwrap()?;
        }
        Ok(())
    }

    #[test]
    fn app_list_passes_opaque_cursors_and_keeps_distinct_paths() -> Result<()> {
        let a = json!({"bundle_id":"same","path":"/a"});
        let b = json!({"bundle_id":"same","path":"/b"});
        let (client, server) = app_guest(vec![
            json!({"apps":[a],"count":1,"total":2,"truncated":true,"next_cursor":" opaque:/+A= "}),
            json!({"apps":[b],"count":1,"total":2,"truncated":false}),
        ])?;
        assert_eq!(
            client.list_apps()?,
            json!({"apps":[a,b],"count":2,"total":2,"truncated":false})
        );
        server.join().unwrap()?;
        Ok(())
    }

    #[test]
    fn app_list_rejects_bad_cursors_and_inconsistent_pages() -> Result<()> {
        let reject = |pages, reason: &str| -> Result<()> {
            let (client, server) = app_guest(pages)?;
            let error = client.list_apps().unwrap_err().to_string();
            assert!(error.contains(reason), "{error}");
            server.join().unwrap()?;
            Ok(())
        };
        let mut first = json!({"apps":[{"bundle_id":"a"}],"total":3,"truncated":true});
        reject(vec![first.clone()], "missing next_cursor")?;
        for bad in [
            Value::Null,
            json!(42),
            json!(""),
            json!(" "),
            json!("x".repeat(4097)),
        ] {
            first["next_cursor"] = bad;
            reject(vec![first.clone()], "invalid next_cursor")?;
        }
        first["next_cursor"] = json!("c1");
        reject(vec![first.clone(), first.clone()], "repeated next_cursor")?;
        for last in [
            json!({"apps":[{"bundle_id":"b"}],"total":2,"truncated":false}),
            json!({"apps":[{"bundle_id":"b"}],"total":3,"truncated":false}),
            json!({"apps":[{"bundle_id":"a"},{"bundle_id":"b"}],"total":3,"truncated":false}),
        ] {
            reject(vec![first.clone(), last], "changed during pagination")?;
        }
        first["count"] = json!(2);
        reject(vec![first], "inconsistent page count")?;
        Ok(())
    }

    #[test]
    fn app_list_bounds_pages_and_combined_http_bytes() -> Result<()> {
        let pages = (0..10).map(|i| json!({
            "apps":[{"bundle_id":format!("app{i}")}],"total":11,"truncated":true,"next_cursor":i.to_string()
        })).collect();
        let (client, server) = app_guest(pages)?;
        assert!(client
            .list_apps()
            .unwrap_err()
            .to_string()
            .contains("10-page budget"));
        server.join().unwrap()?;

        let first =
            json!({"apps":[{"bundle_id":"a"}],"total":2,"truncated":true,"next_cursor":"b"});
        let budget = json!({"id":1,"result":first}).to_string().len() + 4;
        let (client, server) = app_guest(vec![
            first,
            json!({"apps":[{"bundle_id":"b"}],"total":2,"truncated":false}),
        ])?;
        let error = client.list_apps_bounded(budget).unwrap_err();
        assert!(format!("{error:#}").contains("remaining budget of 4 bytes"));
        server.join().unwrap()?;
        Ok(())
    }

    #[test]
    fn managed_launch_requires_confirmed_screen_and_does_not_replay() -> Result<()> {
        let awake = json!({"id":1,"result":{
            "was_locked":true,"was_screen_off":true,"locked":false,"screen_off":false
        }});
        let (client, server) = scripted_guest(vec![
            (
                "screen.unlock",
                json!({"id":1,"result":{"locked":true,"screen_off":false}}),
            ),
            (
                "screen.unlock",
                json!({"id":1,"result":{"locked":false,"screen_off":true}}),
            ),
            ("screen.unlock", json!({"id":1,"result":{"locked":false}})),
            (
                "screen.unlock",
                json!({"id":1,"error":{"message":"unknown method"}}),
            ),
            ("screen.unlock", Value::Null),
            ("screen.unlock", awake.clone()),
            ("apps.launch", Value::Null),
            ("screen.unlock", awake),
            (
                "apps.launch",
                json!({"id":1,"result":{"frontmost_verified":true,"pid":447}}),
            ),
        ])?;
        assert!(client.launch("bad id", true).is_err());
        for expected in [
            "still locked",
            "still off",
            "did not confirm",
            "unknown method",
            "waiting for vphoned response to screen.unlock",
            "waiting for vphoned response to apps.launch",
        ] {
            let err = client.launch("dev.example.demo", true).unwrap_err();
            assert!(format!("{err:#}").contains(expected), "{err:#}");
        }
        assert_eq!(client.launch("dev.example.demo", true)?["pid"], 447);
        server.join().unwrap()?;
        Ok(())
    }

    #[test]
    fn native_vphoned_tcp_upload_and_rpc() -> Result<()> {
        let (client, server) = scripted_guest(vec![
            ("PUT", json!({"ok":true})),
            ("apps.install", json!({"id":1,"result":{"ok":true}})),
            ("DELETE", json!({"ok":true})),
            (
                "apps.launch",
                json!({"id":1,"result":{"frontmost_verified":true,"pid":448}}),
            ),
            (
                "apps.launch",
                json!({"id":1,"result":{"frontmost_verified":false,"pid":449}}),
            ),
            (
                "logs.syslog",
                json!({"id":1,"result":{"truncated":true,"entries":[
                    {"date":"2026-01-01 11:12:13","level":"info","subsystem":"demo","category":"user","message":"hi"},
                    {"subsystem":"other","message":"unrelated"}
                ]}}),
            ),
        ])?;

        let dir = tempfile::tempdir()?;
        let ipa = dir.path().join("demo.ipa");
        std::fs::write(&ipa, b"FAKE-IPA-BYTES")?;

        let inst = client.install_ipa(&ipa)?;
        assert_eq!(inst["ok"], true);
        let launched = client.launch("dev.example.demo", false)?;
        assert_eq!(launched["pid"], 448);
        assert!(client.launch("dev.example.stalled", false).is_err());

        let logs = client.app_logs("Demo", Some("demo"), 1)?;
        assert_eq!(logs["count"], 1);
        assert_eq!(logs["truncated"], true);
        assert_eq!(logs["lines"], json!(["11:12:13 info demo/user: hi"]));
        server.join().unwrap()?;
        Ok(())
    }

    #[test]
    fn keep_alive_reuses_one_connection_and_caches_unlock() -> Result<()> {
        let listener = TcpListener::bind("127.0.0.1:0")?;
        let addr = listener.local_addr()?;
        let server = thread::spawn(move || -> Result<()> {
            // Only ONE accept() serves all three sequential RPCs over keep-alive.
            let (mut s, _) = listener.accept()?;
            let mut line = String::new();
            let mut reader = BufReader::new(s.try_clone()?);
            reader.read_line(&mut line)?;
            assert_eq!(line, "CONNECT 1339\n");
            s.write_all(b"OK 1339\n")?;
            s.flush()?;
            let replies = [
                ("screen.unlock", json!({"id":1,"result":{"locked":false,"screen_off":false}})),
                ("apps.launch", json!({"id":1,"result":{"frontmost_verified":true,"pid":101}})),
                ("apps.launch", json!({"id":1,"result":{"frontmost_verified":true,"pid":102}})),
            ];
            for (expected, reply) in replies {
                let mut head = Vec::new();
                while !head.ends_with(b"\r\n\r\n") {
                    reader.read_until(b'\n', &mut head)?;
                }
                let head_str = std::str::from_utf8(&head)?;
                assert!(head_str.contains("Connection: keep-alive"));
                let cl: usize = head_str
                    .lines()
                    .find_map(|l| l.strip_prefix("Content-Length: "))
                    .unwrap()
                    .trim()
                    .parse()?;
                let mut body = vec![0u8; cl];
                reader.read_exact(&mut body)?;
                let req: Value = serde_json::from_slice(&body)?;
                assert_eq!(req["method"], expected);
                let resp = reply.to_string();
                let wire = format!(
                    "HTTP/1.1 200 OK\r\nConnection: keep-alive\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{}",
                    resp.len(),
                    resp
                );
                s.write_all(wire.as_bytes())?;
                s.flush()?;
            }
            Ok(())
        });
        let client = Client::new(Endpoint::Tcp(addr));
        assert_eq!(client.launch("dev.example.one", true)?["pid"], 101);
        // Second launch skips screen.unlock and reuses the same TCP connection.
        assert_eq!(client.launch("dev.example.two", true)?["pid"], 102);
        server.join().unwrap()?;
        Ok(())
    }
}
