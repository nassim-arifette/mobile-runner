//! Android session ownership and lifecycle. The backend modules implement
//! device operations on this session and keep their wire protocols private.

mod adb;
mod app_status;
mod avd;
mod boot;
mod console;
mod controls;
mod input;
mod readiness;
mod ui;

use adb::UiReader;
pub(crate) use app_status::valid_package;
pub(crate) use avd::snapshot_ram_mib;
pub use avd::{
    avd_info, catalog, create_avd, create_template, delete_avd, discover_avds, images, run_native,
    running_avds, BootOptions, DeviceInfo,
};
pub use boot::boot_parallelism;
pub(crate) use boot::guest_mib;
use console::Console;
pub(crate) use input::{validate_text, KEY_NAMES};
pub use readiness::Readiness;
pub use ui::center;
pub(crate) use ui::Stability;

use crate::proc::{sdk_tool, OwnedChild};
use anyhow::{ensure, Result};
use std::{
    process::Command,
    time::{Duration, Instant},
};
use wait_timeout::ChildExt;

pub(crate) fn is_emulator_serial(serial: &str) -> bool {
    serial.strip_prefix("emulator-").is_some_and(|s| {
        !s.is_empty() && s.bytes().all(|c| c.is_ascii_digit()) && s.parse::<u16>().is_ok()
    })
}

pub fn adb() -> Command {
    Command::new(sdk_tool("platform-tools", "adb"))
}

pub fn emulator() -> Command {
    Command::new(sdk_tool("emulator", "emulator"))
}

pub(crate) fn valid_name(s: &str) -> bool {
    !s.is_empty()
        && s.len() <= 64
        && !s.starts_with('-')
        && s.chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | '.'))
}

pub struct Android {
    pub serial: String,
    pub info: DeviceInfo,
    pub paused: bool,
    ui_reader: Option<UiReader>,
    owned: Option<OwnedChild>,
    _emulator_port: Option<boot::PortLease<'static>>,
    // Drop the child before removing its private SDK overlays.
    _sdk_tmp: Option<tempfile::TempDir>,
    save_snapshot: bool,
    #[cfg(any(windows, target_os = "linux"))]
    snapshot_image: Option<std::path::PathBuf>,
    adb_direct: Option<u16>,
    console: Option<Console>,
    console_touch: bool,
    console_capture: bool,
    last_input: Option<Instant>,
}

impl Android {
    fn new(serial: String) -> Self {
        Self {
            serial,
            ui_reader: None,
            info: DeviceInfo::default(),
            paused: false,
            owned: None,
            _emulator_port: None,
            _sdk_tmp: None,
            save_snapshot: false,
            #[cfg(any(windows, target_os = "linux"))]
            snapshot_image: None,
            adb_direct: None,
            console: None,
            console_touch: false,
            console_capture: false,
            last_input: None,
        }
    }

    /// Whether this session started the emulator, so that `stop` shuts it
    /// down. An attached device stays running.
    pub fn is_owned(&self) -> bool {
        self.owned.is_some()
    }

    pub(crate) fn profile_source(&self) -> crate::profile::Source {
        let source =
            crate::profile::Source::process(self.owned.as_ref().map(|child| child.child.id()));
        #[cfg(any(windows, target_os = "linux"))]
        let source = source.with_snapshot(self.snapshot_image.as_deref(), self.owned.as_ref());
        source
    }

    /// Whether this session started the emulator and its process has exited,
    /// as after a crash, an out-of-memory kill or a closed emulator window.
    pub fn emulator_exited(&mut self) -> bool {
        self.owned
            .as_mut()
            .is_some_and(|child| matches!(child.child.try_wait(), Ok(Some(_))))
    }

    /// A device as `attach` or `start` leaves it, without adb. `owned` is the
    /// emulator process of a started device.
    #[cfg(test)]
    pub(crate) fn test(serial: &str, paused: bool, owned: Option<OwnedChild>) -> Self {
        Self {
            paused,
            owned,
            ..Self::new(serial.into())
        }
    }

    pub fn attach(serial: String) -> Result<Self> {
        ensure!(!serial.is_empty(), "select an adb serial from devices");
        let mut device = Self::new(serial);
        device.check_state()?;
        device.probe_info(None);
        Ok(device)
    }

    fn probe_info(&mut self, avd: Option<&str>) {
        let mut info = avd.map(avd_info).unwrap_or_default();
        if info.avd.is_none() && self.serial.starts_with("emulator-") {
            if let Some(name) = avd::running_avd(&self.serial) {
                info = avd_info(&name);
            }
        }
        self.probe_console(info.api);
        if self.serial.starts_with("emulator-") && self.owned.is_none() {
            // A paused guest cannot serve shell or getprop requests.
            self.paused = self
                .text(&["emu", "avd", "status"])
                .is_ok_and(|status| status.contains("virtual device is stopped"));
            if self.paused {
                self.info = info;
                return;
            }
        }
        if let Some(raw) = self.probe_shell() {
            info.apply_probe(&raw);
        }
        self.info = info;
    }

    pub fn check(&mut self) -> Result<()> {
        if let Some(c) = &mut self.owned {
            c.alive()?;
        }
        Ok(())
    }

    fn disconnect_reader(&mut self) {
        self.ui_reader = None;
        self.info.ui_reader = None;
        self.info.ui_reader_startup = None;
        self.info.tap_backend = None;
    }

    pub fn pause(&mut self) -> Result<()> {
        ensure!(
            self.serial.starts_with("emulator-"),
            "only emulators can pause"
        );
        if !self.paused {
            self.emu(&["avd", "stop"])?;
            self.paused = true;
            if let Some(child) = &self.owned {
                child.trim_memory();
            }
        }
        Ok(())
    }
    pub fn resume(&mut self) -> Result<()> {
        if self.paused {
            self.emu(&["avd", "start"])?;
            self.paused = false;
        }
        Ok(())
    }
    pub fn stop(&mut self) -> Result<()> {
        self.ui_reader = None;
        if let Some(c) = &mut self.owned {
            if c.child.try_wait()?.is_some() {
                return Ok(());
            }
        }
        if self.owned.is_some() {
            if self.console.is_some() {
                let _ = self.emu(&["kill"]);
            } else {
                self.text(&["emu", "kill"])?;
            }
            if let Some(c) = &mut self.owned {
                let seconds = if self.save_snapshot { 60 } else { 8 };
                let stopped = c
                    .child
                    .wait_timeout(Duration::from_secs(seconds))?
                    .is_some();
                ensure!(
                    stopped || !self.save_snapshot,
                    "emulator still shutting down with Quick Boot enabled"
                );
            }
        }
        Ok(())
    }
}

/// The adb serial of the emulator whose console listens on `port`, reserved
/// for the target whose start runs on this thread (`fleet::reserve`). adb
/// lists the emulator as a device long before it has booted, so the serial
/// is reserved as soon as the emulator reports its port: another target can
/// then not attach it during the boot.
pub(crate) fn reserve_emulator(port: u16) -> Result<String> {
    let serial = format!("emulator-{port}");
    crate::fleet::reserve(&format!("adb:{serial}"))?;
    Ok(serial)
}

#[cfg(test)]
fn sockets() -> Result<(std::net::TcpStream, std::net::TcpStream)> {
    use std::net::{TcpListener, TcpStream};

    let listener = TcpListener::bind(("127.0.0.1", 0))?;
    let client = TcpStream::connect(listener.local_addr()?)?;
    Ok((client, listener.accept()?.0))
}
