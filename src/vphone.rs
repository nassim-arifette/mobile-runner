//! Local modern iPhone (vphone) controller: QMP screen/touch + native Rust vphoned guest RPC.

mod catalog;
mod cloning;
mod display;
mod launch;
mod qmp;
mod readiness;
mod vnc;

#[cfg(target_os = "linux")]
pub(crate) use catalog::linux_engine;
pub use catalog::{discover_vms, find_launcher, iphone_presets};
pub use cloning::clone_vm;

use crate::{capture, vphoned};
use anyhow::{ensure, Context, Result};
use qmp::Qmp;
use readiness::Startup;
use serde_json::{json, Value};
use std::{
    fs::File,
    path::Path,
    time::{Duration, Instant},
};
use vnc::VncClient;

pub struct Vphone {
    #[cfg(windows)]
    worker: Option<Box<crate::vphone_worker::Worker>>,
    #[cfg(target_os = "linux")]
    worker: Option<Box<crate::vphone_linux_worker::Worker>>,
    // Keep ownership even when the VM disappears before the agent detaches.
    // Guest API connections must never reach the next VM.
    _port_leases: Vec<File>,
    pub paused: bool,
    pub vm: Option<Value>,
    startup: Startup,
    qmp: Qmp,
    vnc: Option<VncClient>,
    vphoned: Option<vphoned::Client>,
    size: (u32, u32),
    frames: tempfile::TempDir,
    attached_at: Instant,
}

fn lock_file(path: &Path) -> Result<File> {
    Ok(File::options()
        .create(true)
        .truncate(false)
        .read(true)
        .write(true)
        .open(path)?)
}

fn tcp_endpoints(port: u16) -> (String, String) {
    (
        format!("tcp:127.0.0.1:{port}"),
        (u32::from(port) + u32::from(cfg!(windows))).to_string(),
    )
}

impl Vphone {
    pub(crate) fn host_pid(&self) -> Option<u32> {
        #[cfg(any(windows, target_os = "linux"))]
        if let Some(worker) = &self.worker {
            return worker.host_pid();
        }
        None
    }

    fn new(qmp: Qmp, vphoned: Option<vphoned::Client>) -> Result<Self> {
        Ok(Self {
            #[cfg(any(windows, target_os = "linux"))]
            worker: None,
            _port_leases: Vec::new(),
            paused: false,
            vm: None,
            startup: Startup::Attached,
            qmp,
            vnc: None,
            vphoned,
            size: (0, 0),
            frames: capture::directory()?,
            attached_at: Instant::now(),
        })
    }

    pub fn attach(endpoint: &str, control: Option<String>) -> Result<Self> {
        Self::attach_display(endpoint, control, vnc::configured_address())
    }

    fn attach_display(
        endpoint: &str,
        control: Option<String>,
        display: Option<std::net::SocketAddr>,
    ) -> Result<Self> {
        let qmp = Qmp::connect(endpoint)?;
        let vphoned = match control {
            Some(spec) if !spec.trim().is_empty() => {
                Some(vphoned::Client::new(vphoned::Endpoint::parse(spec.trim())?))
            }
            _ => None,
        };
        let mut phone = Self::new(qmp, vphoned)?;
        phone.paused = phone.qmp.handshake()?;
        phone.vnc = display.and_then(|addr| VncClient::connect(addr, Duration::from_secs(2)).ok());
        phone.capture()?;
        Ok(phone)
    }

    pub fn is_disposable(&self) -> bool {
        #[cfg(any(windows, target_os = "linux"))]
        {
            self.worker.is_some()
        }
        #[cfg(not(any(windows, target_os = "linux")))]
        {
            false
        }
    }

    pub fn endpoints(&self, port: u16) -> (String, String) {
        #[cfg(target_os = "linux")]
        if let Some(worker) = &self.worker {
            return worker.endpoints(port);
        }
        tcp_endpoints(port)
    }

    pub fn stop_disposable(&mut self) -> Result<()> {
        ensure!(self.is_disposable(), "not a disposable vphone session");
        #[cfg(any(windows, target_os = "linux"))]
        {
            self.qmp.command("quit", json!({}))?;
            self.worker.as_mut().unwrap().wait()?;
        }
        Ok(())
    }

    pub fn pause(&mut self) -> Result<()> {
        if !self.paused {
            self.qmp.command("stop", json!({}))?;
            self.paused = true;
            #[cfg(any(windows, target_os = "linux"))]
            if let Some(worker) = &self.worker {
                worker.trim_memory();
            }
        }
        Ok(())
    }

    pub fn resume(&mut self) -> Result<()> {
        if self.paused {
            self.qmp.command("cont", json!({}))?;
            self.paused = false;
        }
        Ok(())
    }

    fn guest(&self) -> Result<&vphoned::Client> {
        self.vphoned.as_ref().context(
            "vphoned control channel not configured; pass control (CID, vsock TCP port, or tcp:/unix: endpoint) when attaching",
        )
    }

    pub fn install(&self, path: &Path) -> Result<()> {
        self.guest()?.install_ipa(path)?;
        Ok(())
    }

    pub fn launch(&self, bundle: &str) -> Result<()> {
        self.guest()?
            .launch(bundle, self.startup != Startup::Attached)?;
        Ok(())
    }

    pub fn list_apps(&self) -> Result<Value> {
        self.guest()?.list_apps()
    }

    pub fn ui_tree(&self) -> Result<Value> {
        self.guest()?.ui_tree()
    }

    pub fn tap_label(&self, label: &str) -> Result<()> {
        self.guest()?.tap_label(label)
    }

    pub fn wait_for(&self, label: &str, timeout: Duration) -> Result<()> {
        self.guest()?.wait_for(label, timeout)
    }

    pub fn paste(&self, text: &str) -> Result<()> {
        self.guest()?.paste(text)
    }

    pub fn trim_services(&self, enable_trim: bool) -> Result<Value> {
        self.guest()?.trim_services(enable_trim)
    }

    pub fn app_logs(&self, process: &str, subsystem: Option<&str>, seconds: u64) -> Result<Value> {
        self.guest()?.app_logs(process, subsystem, seconds)
    }

    pub fn guest_top(&self, seconds: u64, top: usize) -> Result<Value> {
        self.guest()?.guest_top(seconds, top)
    }

    pub fn unlock(&self) -> Result<Value> {
        self.guest()?.unlock()
    }
}
