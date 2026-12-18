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
use std::path::Path;
use std::time::Duration;

pub use transport::Endpoint;
use transport::Transport;

// A cold two-vCPU TCG guest can take over a minute to unlock or launch.
// Give the initial request time to finish without replaying it.
const GUEST_UI_TIMEOUT: Duration = Duration::from_secs(90);
const MAX_HEADER_BYTES: usize = 64 * 1024;

#[derive(Clone, Debug)]
pub struct Client {
    endpoint: Endpoint,
    #[cfg(windows)]
    worker: Option<std::sync::Arc<std::os::windows::io::OwnedHandle>>,
    #[cfg(target_os = "linux")]
    worker: Option<std::sync::Arc<std::os::fd::OwnedFd>>,
}

impl Client {
    pub fn new(endpoint: Endpoint) -> Self {
        Self {
            endpoint,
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
        let mut s = self.connect(timeout)?;
        let body = http::post_rpc(&mut s, method, &payload, *budget)?;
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
        let mut s = self.connect(timeout)?;
        let body = http::upload(&mut s, file, size, guest_path)?;
        Ok(serde_json::from_slice(&body).unwrap_or_else(|_| json!({"uploaded": size})))
    }
}
