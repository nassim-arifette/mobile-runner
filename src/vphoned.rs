//! Native Rust client for the vphone guest daemon (vphoned, guest port 1339).
//! Supports Windows/Linux TCP vsock bridges, Linux hybrid Unix sockets, and kernel AF_VSOCK.

mod apps;
mod controls;
mod diagnostics;
mod http;
mod transport;

#[cfg(test)]
mod tests;

#[cfg(windows)]
use anyhow::ensure;
use anyhow::{bail, Context, Result};
use serde_json::{json, Value};
use std::fs::File;
use std::io::{BufReader, ErrorKind};
use std::path::Path;
use std::sync::{atomic::AtomicBool, Arc, Mutex};
use std::time::{Duration, Instant};

pub use transport::Endpoint;
use transport::Transport;

// A cold two-vCPU TCG guest can take over a minute to unlock or launch.
// Give the initial request time to finish without replaying it.
const GUEST_UI_TIMEOUT: Duration = Duration::from_secs(90);
const MAX_HEADER_BYTES: usize = 64 * 1024;

type Connection = BufReader<Box<dyn Transport>>;

#[derive(Default)]
struct Session {
    idle: Mutex<Option<Connection>>,
    unlocked: AtomicBool,
}

#[derive(Clone)]
pub struct Client {
    endpoint: Endpoint,
    session: Arc<Session>,
    #[cfg(windows)]
    worker: Option<Arc<std::os::windows::io::OwnedHandle>>,
    #[cfg(target_os = "linux")]
    worker: Option<Arc<std::os::fd::OwnedFd>>,
}

impl std::fmt::Debug for Client {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Client")
            .field("endpoint", &self.endpoint)
            .finish_non_exhaustive()
    }
}

fn retryable_read(method: &str, error: &anyhow::Error) -> bool {
    // A write can return an error after the guest has received the request.
    // Never replay launch, unlock, input or any other mutation.
    matches!(
        method,
        "apps.list" | "processes.list" | "logs.syslog" | "ui.tree" | "ui.wait"
    ) && error.downcast_ref::<std::io::Error>().is_some_and(|io| {
        matches!(
            io.kind(),
            ErrorKind::ConnectionReset
                | ErrorKind::ConnectionAborted
                | ErrorKind::BrokenPipe
                | ErrorKind::UnexpectedEof
        )
    })
}

impl Client {
    pub fn new(endpoint: Endpoint) -> Self {
        Self {
            endpoint,
            session: Arc::default(),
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

    // Check both sides of connect so a recycled port or guest CID cannot
    // receive a request after its original worker exits.
    fn connect(&self, timeout: Duration) -> Result<Box<dyn Transport>> {
        #[cfg(any(windows, target_os = "linux"))]
        self.ensure_alive()?;
        let stream = self.endpoint.connect(timeout)?;
        #[cfg(any(windows, target_os = "linux"))]
        self.ensure_alive()?;
        Ok(stream)
    }

    pub fn rpc(&self, method: &str, params: Value, timeout: Duration) -> Result<Value> {
        let mut budget = http::MAX_BODY_BYTES;
        self.rpc_bounded(method, params, timeout, &mut budget)
    }

    fn take_idle(&self, timeout: Duration) -> Option<Connection> {
        // Release the mutex before I/O, including the liveness check.
        let reader = self
            .session
            .idle
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .take()?;
        if reader.get_ref().is_stale() || reader.get_ref().set_io_timeout(timeout).is_err() {
            return None;
        }
        Some(reader)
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
        let started = Instant::now();
        let pooled = self.take_idle(timeout);
        let reused = pooled.is_some();
        let mut reader = match pooled {
            Some(reader) => {
                #[cfg(any(windows, target_os = "linux"))]
                self.ensure_alive()?;
                reader
            }
            None => BufReader::new(self.connect(timeout)?),
        };
        let (body, keep_alive) = match http::post_rpc(&mut reader, method, &payload, *budget) {
            Err(error) if reused && retryable_read(method, &error) => {
                let remaining = timeout.saturating_sub(started.elapsed());
                if remaining.is_zero() {
                    return Err(error);
                }
                drop(reader);
                reader = BufReader::new(self.connect(remaining)?);
                http::post_rpc(&mut reader, method, &payload, *budget)?
            }
            response => response?,
        };
        *budget -= body.len();
        let mut reply: Value =
            serde_json::from_slice(&body).context("invalid JSON from vphoned")?;
        if keep_alive {
            *self.session.idle.lock().unwrap_or_else(|e| e.into_inner()) = Some(reader);
        }
        if let Some(err) = reply.get("error").filter(|v| !v.is_null()) {
            bail!("vphoned {method} failed: {err}");
        }
        Ok(reply.get_mut("result").map(Value::take).unwrap_or(reply))
    }

    pub fn upload(&self, local: &Path, guest_path: &str, timeout: Duration) -> Result<Value> {
        let file = File::open(local).with_context(|| format!("opening {}", local.display()))?;
        let size = file.metadata()?.len();
        let mut s = self.connect(timeout)?;
        let body = http::upload(&mut s, file, size, guest_path)?;
        Ok(serde_json::from_slice(&body).unwrap_or_else(|_| json!({"uploaded": size})))
    }
}
