//! App lifecycle and guest-specific operations on a running target.
use super::{
    done,
    tools::{App, AppStatus, DeviceLogs, Empty, Launch, Logs, ReloadApp, VphoneLogs, VphoneTop},
    Device, Reply, Runner,
};
use crate::vphone::Vphone;
use anyhow::{bail, Context, Result};
use serde_json::{json, Value};
use std::{path::Path, thread, time::Duration};

impl Runner {
    pub(super) fn install(&mut self, a: App) -> Result<Reply> {
        match self.current()? {
            Device::Android(d) => d.install(Path::new(&a.path))?,
            Device::Remote(d) => d.install(&a.path)?,
            Device::Vphone(d) => d.install(Path::new(&a.path))?,
            Device::Isim(d) => d.install(Path::new(&a.path))?,
            Device::X86Sim(d) => d.install(Path::new(&a.path))?,
        }
        Ok(done())
    }

    pub(super) fn reload_app(&mut self, a: ReloadApp) -> Result<Reply> {
        let _ = self.install(App { path: a.path })?;
        let _ = self.launch(Launch { id: a.id })?;
        let wait_ms = a.wait_ms.unwrap_or(800).min(10_000);
        if wait_ms > 0 {
            thread::sleep(Duration::from_millis(wait_ms));
        }
        self.screenshot(Empty {})
    }

    pub(super) fn app_status(&mut self, a: AppStatus) -> Result<Reply> {
        let reply = match self.current()? {
            Device::Android(d) => d.app_status(&a.id, a.verify_apk_sha256.as_deref())?,
            Device::X86Sim(_) if a.verify_apk_sha256.is_some() => {
                return Err(crate::tool_error::invalid(
                    "verify_apk_sha256 requires Android",
                ));
            }
            Device::X86Sim(d) => d.app_status(&a.id)?,
            _ => {
                return Err(crate::tool_error::invalid(
                    "app_status requires Android or x86Sim",
                ))
            }
        };
        Ok(reply.into())
    }

    pub(super) fn launch(&mut self, a: Launch) -> Result<Reply> {
        match self.current()? {
            Device::Android(d) => d.launch(&a.id)?,
            Device::Remote(d) => d.launch(&a.id)?,
            Device::Vphone(d) => d.launch(&a.id)?,
            Device::Isim(d) => d.launch(&a.id)?,
            Device::X86Sim(d) => d.launch(&a.id)?,
        }
        Ok(done())
    }

    pub(super) fn logcat(&mut self, a: Logs) -> Result<Reply> {
        let Device::Android(d) = self.current()? else {
            bail!("logcat requires Android")
        };
        Ok(Reply::Text(d.text(&[
            "logcat",
            "-d",
            "-t",
            &a.lines.unwrap_or(80).clamp(1, 1000).to_string(),
        ])?))
    }

    pub(super) fn device_logs(&mut self, a: DeviceLogs) -> Result<Reply> {
        let log = self.recent_logs(a.lines.unwrap_or(80), a.process.as_deref())?;
        Ok(json!({"engine":self.engine(), "log":log}).into())
    }

    pub(crate) fn recent_logs(&mut self, lines: u16, process: Option<&str>) -> Result<String> {
        let lines = lines.clamp(1, 1000);
        let text = match self.current()? {
            Device::Android(d) => d.text(&["shell", "logcat", "-d", "-t", &lines.to_string()])?,
            Device::Isim(d) => d.logs(lines)?,
            Device::X86Sim(d) => d.logs(lines)?,
            Device::Remote(d) => d.syslog(lines)?,
            Device::Vphone(d) => {
                let process = process
                    .filter(|p| !p.trim().is_empty())
                    .context("provide the vphone process name to sample its logs")?;
                let data = d.app_logs(process, None, 2)?;
                data["lines"]
                    .as_array()
                    .context("missing vphone log lines")?
                    .iter()
                    .filter_map(Value::as_str)
                    .collect::<Vec<_>>()
                    .join("\n")
            }
        };
        Ok(crate::evidence::tail(&text, usize::from(lines)).to_owned())
    }

    fn vphone(&mut self, error: &'static str) -> Result<&mut Vphone> {
        match self.current()? {
            Device::Vphone(phone) => Ok(phone),
            _ => bail!(error),
        }
    }

    pub(super) fn vphone_apps(&mut self, _: Empty) -> Result<Reply> {
        let phone = self.vphone("vphone_apps requires a vphone session")?;
        Ok(phone.list_apps()?.into())
    }

    pub(super) fn pause_vphone(&mut self, _: Empty) -> Result<Reply> {
        self.vphone("pause_vphone requires a vphone target")?
            .pause()?;
        Ok(json!({"paused": true}).into())
    }

    pub(super) fn resume_vphone(&mut self, _: Empty) -> Result<Reply> {
        self.vphone("resume_vphone requires a vphone target")?
            .resume()?;
        Ok(json!({"resumed": true}).into())
    }

    pub(super) fn vphone_logs(&mut self, a: VphoneLogs) -> Result<Reply> {
        let phone = self.vphone("vphone_logs requires a vphone target")?;
        Ok(phone
            .app_logs(&a.process, a.subsystem.as_deref(), a.seconds.unwrap_or(5))?
            .into())
    }

    pub(super) fn vphone_top(&mut self, a: VphoneTop) -> Result<Reply> {
        let phone = self.vphone("vphone_top requires a vphone target")?;
        Ok(phone
            .guest_top(a.seconds.unwrap_or(3), a.top.unwrap_or(15))?
            .into())
    }

    pub(super) fn vphone_trim_services(&mut self, _: Empty) -> Result<Reply> {
        let phone = self.vphone("vphone_trim_services requires a vphone target")?;
        Ok(phone.trim_services(true)?.into())
    }

    pub(super) fn vphone_unlock(&mut self, _: Empty) -> Result<Reply> {
        let phone = self.vphone("vphone_unlock requires a vphone session")?;
        Ok(phone.unlock()?.into())
    }
}
