//! Device admission, startup and ownership of the running phone.
use super::{catalog::valid_name, mcp::Mcp, X86Sim, RPC_TIMEOUT};
use crate::proc;
use anyhow::{bail, ensure, Context, Result};
use serde_json::{json, Value};
use std::{
    fs::{self, File},
    hash::{DefaultHasher, Hash, Hasher},
    path::Path,
    thread,
    time::{Duration, Instant},
};

const START_TIMEOUT: Duration = Duration::from_secs(240);
const REGISTRATION_GRACE: Duration = Duration::from_secs(10);
const BOOT_POLL: Duration = Duration::from_millis(100);

fn boot_timeout(value: Option<&str>) -> Result<Duration> {
    let Some(value) = value else {
        return Ok(START_TIMEOUT);
    };
    value
        .parse::<u64>()
        .ok()
        .filter(|s| (1..=1800).contains(s))
        .map(Duration::from_secs)
        .context("MOBILE_X86SIM_BOOT_TIMEOUT_SECS must be between 1 and 1800")
}

fn select_phone<'a>(list: &'a Value, name: &str) -> Result<&'a Value> {
    let rows = list["phones"].as_array().context("missing x86Sim phones")?;
    // Upstream also accepts folder names and folds case. Reject any collision
    // with an alias to avoid directing an action to a different device.
    let mut matched = rows.iter().filter(|v| {
        v["id"] == name
            || v["name"]
                .as_str()
                .is_some_and(|s| s.eq_ignore_ascii_case(name))
    });
    let phone = matched
        .next()
        .filter(|v| v["name"] == name)
        .with_context(|| format!("no exact x86Sim phone named {name:?}, check list_x86sim"))?;
    ensure!(matched.next().is_none(), "ambiguous x86Sim phone {name:?}");
    ensure!(
        phone["installed"] == true,
        "x86Sim runtime for {name:?} is not installed"
    );
    if let Some(reason) = phone["unavailable"].as_str().filter(|s| !s.is_empty()) {
        bail!("x86Sim {name:?} unavailable: {reason}");
    }
    ensure!(phone["hung"] != true, "x86Sim {name:?} is unresponsive");
    Ok(phone)
}

// "home" is a marker for this boot, not a guarantee that input still works.
// v0.13.2 instance::Summary omits unprobed fields. health::InputState::None
// means input is unavailable by configuration, unlike a socket starting up.
fn input_ready(device: &Value, phone: &str) -> Result<bool> {
    ensure!(
        device["locked"] != true,
        "x86Sim {phone:?} is locked. Start and unlock it in x86Sim before retrying"
    );
    if let Some(input) = device["input"].as_str() {
        ensure!(
            !input.starts_with("none:"),
            "x86Sim {phone:?} has no input service. Check SimulatorHID and X86SIM_HID"
        );
        if input != "ready" {
            return Ok(false);
        }
    }
    Ok(device["backboardd"] != false)
}

pub(super) fn lock_phone(dir: &Path, phone: &str) -> Result<File> {
    fs::create_dir_all(dir)?;
    let mut key = DefaultHasher::new();
    phone.to_ascii_lowercase().hash(&mut key);
    let lock = File::options()
        .create(true)
        .truncate(false)
        .read(true)
        .write(true)
        .open(dir.join(format!("{:016x}.lock", key.finish())))?;
    lock.try_lock()
        .with_context(|| format!("x86Sim phone {phone:?} is already in use"))?;
    Ok(lock)
}

// sim_start returns when the launcher forks. A brief "off" state is normal
// until it registers. Once observed running, an "off" phone has stopped.
#[derive(Clone, Copy)]
enum BootPhase {
    Initial,
    Registering(Instant),
    Resuming,
    Active,
}

#[derive(Debug, PartialEq, Eq)]
enum Next {
    Start,
    Resume,
    Wait,
    Ready,
}

impl BootPhase {
    fn observe(&mut self, device: &Value, phone: &str, now: Instant) -> Result<Next> {
        match device["state"].as_str() {
            Some("off") => match *self {
                Self::Initial => Ok(Next::Start),
                Self::Registering(deadline) if now < deadline => Ok(Next::Wait),
                _ => bail!("x86Sim {phone:?} stopped during boot"),
            },
            Some("running") if device["paused"] == true => {
                if matches!(*self, Self::Resuming) {
                    return Ok(Next::Wait);
                }
                *self = Self::Resuming;
                Ok(Next::Resume)
            }
            Some("running")
                if device["home"] == true
                    && device["responsive"] != false
                    && input_ready(device, phone)? =>
            {
                Ok(Next::Ready)
            }
            Some("starting" | "running") => {
                *self = Self::Active;
                Ok(Next::Wait)
            }
            state => bail!("x86Sim {phone:?} cannot start in state {state:?}"),
        }
    }
}

impl X86Sim {
    pub fn start(phone: &str, low_ram: Option<bool>) -> Result<Self> {
        let low_ram = proc::boot_flag(
            low_ram,
            "MOBILE_X86SIM_LOW_RAM",
            std::env::var("MOBILE_X86SIM_LOW_RAM").ok().as_deref(),
        )?;
        let timeout = boot_timeout(
            std::env::var("MOBILE_X86SIM_BOOT_TIMEOUT_SECS")
                .ok()
                .as_deref(),
        )?;
        ensure!(
            valid_name(phone),
            "provide the exact x86Sim device name from list_x86sim"
        );
        let lock = lock_phone(&proc::home().join("x86sim"), phone)?;
        let mut sim = Self {
            phone: phone.into(),
            model: String::new(),
            os: String::new(),
            paused: false,
            restore_paused: None,
            client: Mcp::open_session(low_ram)?,
            started: false,
            last_launch: None,
            tap_release: None,
            _lock: lock,
        };
        let mut phase = BootPhase::Initial;
        let deadline = Instant::now() + timeout;
        loop {
            let remaining = deadline.saturating_duration_since(Instant::now());
            ensure!(
                !remaining.is_zero(),
                "x86Sim {phone:?} did not reach an interactive home screen (SpringBoard and input) in {}s",
                timeout.as_secs()
            );
            let list = sim.client.phones(remaining.min(RPC_TIMEOUT), false)?;
            let device = select_phone(&list, phone)?;
            match phase.observe(device, phone, Instant::now())? {
                Next::Start => {
                    let r = sim.call("sim_start", json!({}), RPC_TIMEOUT)?;
                    ensure!(
                        r["structuredContent"]["starting"] == true,
                        "x86Sim did not confirm startup"
                    );
                    sim.started = true;
                    phase = BootPhase::Registering(Instant::now() + REGISTRATION_GRACE);
                }
                Next::Resume => {
                    if !sim.started {
                        sim.restore_paused.get_or_insert(true);
                    }
                    sim.paused = true;
                    sim.pause(false)?;
                }
                Next::Ready => {
                    if !sim.started {
                        sim.restore_paused.get_or_insert(false);
                    }
                    sim.model = device["model"].as_str().unwrap_or_default().into();
                    sim.os = device["os"].as_str().unwrap_or_default().into();
                    return Ok(sim);
                }
                Next::Wait => {}
            }
            thread::sleep(BOOT_POLL.min(deadline.saturating_duration_since(Instant::now())));
        }
    }

    pub fn stop(&mut self) -> Result<()> {
        if std::mem::take(&mut self.started) {
            self.paused = false;
            let r = self.call("sim_stop", json!({}), RPC_TIMEOUT)?;
            ensure!(
                r["structuredContent"]["stopped"] == true,
                "x86Sim did not confirm shutdown"
            );
        } else if let Some(paused) = self.restore_paused.take() {
            self.pause(paused)?;
        }
        Ok(())
    }

    pub fn pause(&mut self, paused: bool) -> Result<()> {
        if self.paused == paused {
            return Ok(());
        }
        let tool = if paused { "sim_pause" } else { "sim_resume" };
        let reply = self.call(tool, json!({}), RPC_TIMEOUT)?;
        ensure!(
            reply["structuredContent"]["paused"] == paused,
            "x86Sim did not confirm {tool}"
        );
        self.paused = paused;
        Ok(())
    }
}

impl Drop for X86Sim {
    fn drop(&mut self) {
        if let Err(e) = self.stop() {
            eprintln!("x86Sim {:?} may still be running: {e:#}", self.phone);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn exactly_one_installed_phone_and_one_local_owner() -> Result<()> {
        let mut list = json!({"phones":[
            {"id":"device-a64-busy","name":"busy","installed":true,"state":"running"},
            {"id":"device-a64-test","name":"Test","installed":true,"state":"off"}
        ]});
        assert_eq!(select_phone(&list, "Test")?["state"], "off");
        assert!(select_phone(&list, "test").is_err());
        assert!(select_phone(&list, "missing").is_err());
        list["phones"][1]["installed"] = json!(false);
        assert!(select_phone(&list, "Test").is_err());
        list["phones"][1]["name"] = json!("BUSY");
        assert!(select_phone(&list, "busy").is_err());
        let temp = tempfile::tempdir()?;
        let first = lock_phone(temp.path(), "busy")?;
        assert!(lock_phone(temp.path(), "BUSY").is_err());
        let _other = lock_phone(temp.path(), "Test")?;
        drop(first);
        lock_phone(temp.path(), "busy")?;
        Ok(())
    }

    #[test]
    fn registration_grace_ends_as_soon_as_the_phone_is_observed() -> Result<()> {
        let now = Instant::now();
        let off = json!({"state":"off"});
        let mut phase = BootPhase::Initial;
        assert_eq!(phase.observe(&off, "QA", now)?, Next::Start);
        phase = BootPhase::Registering(now + REGISTRATION_GRACE);
        assert_eq!(phase.observe(&off, "QA", now)?, Next::Wait);
        assert!(phase.observe(&off, "QA", now + REGISTRATION_GRACE).is_err());
        let starting = json!({"state":"starting"});
        assert_eq!(phase.observe(&starting, "QA", now)?, Next::Wait);
        assert!(phase.observe(&off, "QA", now).is_err());
        Ok(())
    }

    #[test]
    fn running_needs_home_and_a_usable_input_service() -> Result<()> {
        let mut phase = BootPhase::Initial;
        let now = Instant::now();
        let mut phone = json!({"state":"running", "home":false, "input":"none:disabled"});
        assert_eq!(phase.observe(&phone, "QA", now)?, Next::Wait);
        phone["home"] = json!(true);
        assert!(phase.observe(&phone, "QA", now).is_err());
        phone["input"] = json!("starting");
        assert_eq!(phase.observe(&phone, "QA", now)?, Next::Wait);
        phone["input"] = json!("ready");
        assert_eq!(phase.observe(&phone, "QA", now)?, Next::Ready);
        phone["locked"] = json!(true);
        assert!(phase.observe(&phone, "QA", now).is_err());
        Ok(())
    }

    #[test]
    fn configurable_boot_budget_has_bounds() -> Result<()> {
        assert_eq!(boot_timeout(None)?, Duration::from_secs(240));
        assert_eq!(boot_timeout(Some("1"))?, Duration::from_secs(1));
        assert_eq!(boot_timeout(Some("1800"))?, Duration::from_secs(1800));
        for value in ["", "0", "1801", "two"] {
            assert!(boot_timeout(Some(value)).is_err());
        }
        Ok(())
    }

    #[test]
    fn standby_resume_runs_once_until_the_device_wakes() -> Result<()> {
        let mut phase = BootPhase::Initial;
        let now = Instant::now();
        let mut device = json!({"state":"running", "home":true, "paused":true});
        assert_eq!(phase.observe(&device, "Test", now)?, Next::Resume);
        assert_eq!(phase.observe(&device, "Test", now)?, Next::Wait);
        device["paused"] = json!(false);
        assert_eq!(phase.observe(&device, "Test", now)?, Next::Ready);
        Ok(())
    }

    #[test]
    fn select_phone_allows_paused_standby_but_rejects_hung() -> Result<()> {
        let list = json!({"phones":[
            {"name":"mr-paused","id":"device-a64-mr-paused","installed":true,"paused":true,"hung":false,"state":"running"},
            {"name":"mr-hung","id":"device-a64-mr-hung","installed":true,"paused":false,"hung":true,"state":"running"}
        ]});
        assert_eq!(select_phone(&list, "mr-paused")?["paused"], true);
        assert!(select_phone(&list, "mr-hung").is_err());
        Ok(())
    }
}
