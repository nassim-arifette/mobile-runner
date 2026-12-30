//! Device admission, startup and ownership of the running phone.
use super::{catalog::valid_name, mcp::Mcp, X86Sim, RPC_TIMEOUT};
use crate::{capture::Frame, local_rpc::Unanswered, proc};
use anyhow::{bail, ensure, Context, Result};
use serde_json::{json, Value};
use std::{
    fs::{self, File},
    hash::{DefaultHasher, Hash, Hasher},
    path::Path,
    thread,
    time::{Duration, Instant},
};

// A first boot that the CPU draws takes about five minutes, or longer on a
// small computer. x86Sim reports a boot without progress, which ends the wait
// early. So allow the others as much time as x86Sim gives its own phones.
const START_TIMEOUT: Duration = Duration::from_secs(900);
const REGISTRATION_GRACE: Duration = Duration::from_secs(10);
// From the second minute of a boot, x86Sim calls a phone unresponsive when it
// shows its home screen before it takes touches, as a slow computer can do.
// x86Sim allows that for a minute and then restarts the phone, once.
const UNRESPONSIVE_GRACE: Duration = Duration::from_secs(90);
// Preserve quick readiness for warm phones. Long cold starts should not
// spend hundreds of host surveys waiting for SpringBoard.
fn poll_delay(elapsed: Duration, quick_check: bool) -> Duration {
    let ms = match elapsed.as_secs() {
        0..=1 => 100,
        2..=9 => 250,
        10..=59 => 500,
        _ => 1000,
    };
    // Every check walks the host's whole process list. The one-second CPU
    // sample used to keep them apart. Without it, wait longer.
    Duration::from_millis(if quick_check { ms.max(500) } else { ms })
}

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

pub(super) fn exact_phone<'a>(list: &'a Value, name: &str) -> Result<&'a Value> {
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
    Ok(phone)
}

fn installed_phone<'a>(list: &'a Value, name: &str) -> Result<&'a Value> {
    let phone = exact_phone(list, name)?;
    ensure!(
        phone["installed"] == true,
        "x86Sim runtime for {name:?} is not installed"
    );
    if let Some(reason) = phone["unavailable"].as_str().filter(|s| !s.is_empty()) {
        bail!("x86Sim {name:?} unavailable: {reason}");
    }
    Ok(phone)
}

pub(super) fn select_phone<'a>(list: &'a Value, name: &str) -> Result<&'a Value> {
    let phone = installed_phone(list, name)?;
    ensure!(phone["hung"] != true, "x86Sim {name:?} is unresponsive");
    Ok(phone)
}

pub(super) fn require_stopped_simulator(
    device: &Value,
    supports_firmware: bool,
    action: &str,
) -> Result<()> {
    // Older launchers expose simulator runtimes only. Missing kinds on
    // firmware-capable launchers cannot establish which device is selected.
    ensure!(
        match device.get("kind") {
            Some(kind) => kind == "simulator",
            None => !supports_firmware,
        },
        "{action} requires an x86Sim simulator profile. Start retail firmware separately"
    );
    ensure!(
        device["state"] == "off",
        "{action} requires a powered-off x86Sim device"
    );
    Ok(())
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
// until it registers. Native bootwatch can also restart a stalled boot once.
// Only allow that second registration window when we initiated the boot.
#[derive(Clone, Copy)]
enum BootPhase {
    Initial,
    Registering(Instant),
    Resuming,
    Active,
    /// Since when x86Sim gets no answer from the phone.
    Unresponsive(Instant),
}

#[derive(Debug, PartialEq, Eq)]
enum Next {
    Start,
    Resume,
    Wait,
    Ready,
}

impl BootPhase {
    fn allow_native_restart(&mut self, now: Instant, started: &mut Started) {
        if matches!(self, Self::Active | Self::Unresponsive(_)) && !started.restarted {
            *self = Self::Registering(now + REGISTRATION_GRACE);
            started.restarted = true;
        }
    }

    fn observe(&mut self, device: &Value, phone: &str, now: Instant) -> Result<Next> {
        if device["hung"] == true {
            let since = match *self {
                Self::Unresponsive(since) => since,
                _ => now,
            };
            let booting = !matches!(self, Self::Initial);
            ensure!(
                booting && now < since + UNRESPONSIVE_GRACE,
                "x86Sim {phone:?} is unresponsive: {}",
                device["hung_reason"]
                    .as_str()
                    .filter(|why| !why.is_empty())
                    .unwrap_or("no reason given")
            );
            *self = Self::Unresponsive(since);
            return Ok(Next::Wait);
        }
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
                // x86Sim restarts a boot without progress once. Then it leaves
                // the phone as it is, and waiting longer does not help. Until
                // the guest runs, the reason can be from the boot before.
                if let Some(why) = device["stalled"].as_str() {
                    ensure!(
                        device["uptime_ms"].is_null(),
                        "x86Sim {phone:?} makes no progress in its boot: {why}"
                    );
                }
                *self = Self::Active;
                Ok(Next::Wait)
            }
            state => bail!("x86Sim {phone:?} cannot start in state {state:?}"),
        }
    }
}

/// Saved only after a confirmed start. The local profile lock remains
/// held through cleanup, including recovery from a disconnected RPC worker.
#[derive(Default)]
pub(super) struct Started {
    id: Option<String>,
    last_uptime: Option<u64>,
    restarted: bool,
    verify_stop: bool,
}

impl Started {
    fn observe<'a>(
        &mut self,
        list: &'a Value,
        phone: &str,
        phase: &mut BootPhase,
    ) -> Result<&'a Value> {
        // A missing, ambiguous or replaced profile cannot authorize
        // shutdown by name. Require a fresh identity check on failure.
        self.verify_stop = true;
        let device = installed_phone(list, phone)?;
        ensure!(
            self.id.as_deref().is_none_or(|id| device["id"] == id),
            "x86Sim profile changed during startup"
        );
        self.verify_stop = false;
        if device["state"] == "off" {
            phase.allow_native_restart(Instant::now(), self);
        } else if let Some(uptime) = device["uptime_ms"].as_u64() {
            self.last_uptime = Some(uptime);
        }
        Ok(device)
    }

    fn same_boot(&self, device: &Value) -> bool {
        self.id
            .as_deref()
            .is_some_and(|id| !id.is_empty() && device["id"] == id)
            && self.last_uptime.is_none_or(|observed| {
                device["uptime_ms"]
                    .as_u64()
                    .is_some_and(|current| current >= observed)
            })
    }
}

impl X86Sim {
    pub fn start(phone: &str, low_ram: Option<bool>) -> Result<Self> {
        let (mut sim, timeout) = Self::claim(phone, low_ram)?;
        sim.boot(timeout, false, |_| Ok(false))?;
        Ok(sim)
    }

    pub(crate) fn claim(phone: &str, low_ram: Option<bool>) -> Result<(Self, Duration)> {
        let low_ram = super::limits::low_ram(low_ram)?;
        let timeout = boot_timeout(
            std::env::var("MOBILE_X86SIM_BOOT_TIMEOUT_SECS")
                .ok()
                .as_deref(),
        )?;
        ensure!(
            valid_name(phone),
            "provide the exact x86Sim device name from list_x86sim"
        );
        // A tool of Studio's x86Sim panel finds the session by this key.
        crate::fleet::reserve(&crate::fleet::phone_key(phone))?;
        let lock = lock_phone(&proc::home().join("x86sim"), phone)?;
        let sim = Self {
            phone: phone.into(),
            model: String::new(),
            os: String::new(),
            paused: false,
            restore_paused: None,
            client: Mcp::open_session(low_ram)?,
            started: None,
            apps: Default::default(),
            tap_release: None,
            _lock: lock,
        };
        Ok((sim, timeout))
    }

    fn require_independent(&mut self) -> Result<()> {
        ensure!(
            !self.client.profile_controls()?.linked_boots.contains(&self.phone),
            "each device in the group requires an independent profile. Disable starting and stopping the pair together in x86Sim or choose another profile"
        );
        Ok(())
    }

    pub(crate) fn boot(
        &mut self,
        timeout: Duration,
        exclusive: bool,
        mut wait_load: impl FnMut(Duration) -> Result<bool>,
    ) -> Result<()> {
        let name = self.phone.clone();
        let phone = name.as_str();
        if exclusive {
            self.require_independent()?;
        }
        let mut delayed_id: Option<String> = None;
        let mut phase = BootPhase::Initial;
        let mut deferred_for_gpu = false;
        let began = Instant::now();
        let deadline = began + timeout;
        loop {
            crate::fleet::check_start()?;
            let remaining = deadline.saturating_duration_since(Instant::now());
            ensure!(
                !remaining.is_zero(),
                "x86Sim {phone:?} did not reach an interactive home screen (SpringBoard and input) in {}s. A first boot can take longer on a slow computer. To allow up to 1800 seconds, set MOBILE_X86SIM_BOOT_TIMEOUT_SECS",
                timeout.as_secs()
            );
            // A failed shared inventory may leave our individual transport
            // connected. Recheck ownership before cleanup on any failed read.
            let id = self.started.as_mut().and_then(|owned| {
                owned.verify_stop = true;
                owned.id.as_deref()
            });
            let sample = self
                .client
                .boot_phones(phone, id, remaining.min(RPC_TIMEOUT))?;
            let device = match &mut self.started {
                Some(owned) => owned.observe(&sample.list, phone, &mut phase)?,
                None => installed_phone(&sample.list, phone)?,
            };
            // Check the state under the phone lock. Group jobs must never
            // attach, resume or install an app into someone else's session.
            if exclusive && matches!(phase, BootPhase::Initial) {
                require_stopped_simulator(device, self.client.supports_firmware(), "farm")?;
                ensure!(
                    delayed_id.as_deref().is_none_or(|id| device["id"] == id),
                    "x86Sim profile changed while waiting for host load"
                );
                // Use the status we already fetched. Never queue another holder's
                // device for eviction or replay a sim_start after a failure.
                if let Some(id) = device["id"].as_str().filter(|id| !id.is_empty()) {
                    if super::limits::load_limited(&sample.list)
                        && wait_load(deadline.saturating_duration_since(Instant::now()))?
                    {
                        delayed_id.get_or_insert_with(|| id.to_owned());
                        self.require_independent()?;
                        continue;
                    }
                }
            }
            match phase.observe(device, phone, Instant::now())? {
                // 0.22 locks helper allocation in the launcher. Only 0.21
                // needs an extra sample between simultaneous cold starts.
                Next::Start
                    if self.client.version == "0.21.0"
                        && !deferred_for_gpu
                        && sample.defer_for_gpu(device) =>
                {
                    deferred_for_gpu = true;
                }
                Next::Start => {
                    // At a host limit, a start of normal priority stops phones
                    // that no call has named for 30 minutes. They may still be
                    // open here. A background start only takes free room.
                    let args = json!({"priority": "background"});
                    let r = self.call("sim_start", args, RPC_TIMEOUT)?;
                    ensure!(
                        r["structuredContent"]["starting"] == true,
                        "x86Sim did not confirm startup"
                    );
                    self.started = Some(Started {
                        id: device["id"].as_str().map(str::to_owned),
                        ..Started::default()
                    });
                    phase = BootPhase::Registering(Instant::now() + REGISTRATION_GRACE);
                }
                Next::Resume => {
                    if self.started.is_none() {
                        self.restore_paused.get_or_insert(true);
                    }
                    self.paused = true;
                    self.pause(false)?;
                }
                Next::Ready => {
                    if self.started.is_none() {
                        self.restore_paused.get_or_insert(false);
                    }
                    self.model = device["model"].as_str().unwrap_or_default().into();
                    self.os = device["os"].as_str().unwrap_or_default().into();
                    return Ok(());
                }
                Next::Wait => {}
            }
            // A phone that already ran or was paused can be ready at any moment.
            // One started here needs seconds.
            let quick = self.started.is_some() && self.client.quick_checks();
            thread::sleep(
                poll_delay(began.elapsed(), quick)
                    .min(deadline.saturating_duration_since(Instant::now())),
            );
        }
    }

    pub fn stop(&mut self) -> Result<()> {
        if let Some(started) = self.started.take() {
            // A timed-out status read invalidates its channel. Reconnect for
            // this first stop only. Never replay a command or a lost stop.
            if self.client.rpc.disconnected() || started.verify_stop {
                if self.client.rpc.disconnected() {
                    self.client = self.client.cleanup_connection()?;
                }
                let list = self.client.phones(RPC_TIMEOUT, false)?;
                let device = exact_phone(&list, &self.phone)?;
                if device["state"] == "off" {
                    return Ok(());
                }
                ensure!(
                    started.same_boot(device),
                    "x86Sim identity changed before cleanup. Check the device before stopping it"
                );
            }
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

    /// Pauses a phone that nobody uses. With `keep_still` it returns the last
    /// screen. A launcher that refuses that read can still pause.
    pub fn sleep(&mut self, keep_still: bool) -> Result<Option<Frame>> {
        let still = match keep_still.then(|| self.preview_capture(None, None)) {
            Some(Err(error)) if error.is::<Unanswered>() => return Err(error),
            still => still.and_then(Result::ok),
        };
        match self.unattended(|phone| phone.pause(true)) {
            // The launcher may still finish this pause. Let the next call
            // resume the phone first. A phone that runs ignores that.
            Err(error) if error.is::<Unanswered>() => self.paused = true,
            result => result?,
        }
        Ok(still)
    }

    /// Runs work that nobody asked for. If the host is too busy to answer in
    /// time, only this attempt is lost. The session keeps its own handle.
    pub(super) fn unattended<T>(&mut self, work: impl FnOnce(&mut Self) -> Result<T>) -> Result<T> {
        let Some(second) = self.client.rpc.second_handle() else {
            return work(self);
        };
        let session = std::mem::replace(&mut self.client.rpc, second);
        let result = work(self);
        self.client.rpc = session;
        result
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

    /// Answers like the 0.23.0 launcher, except the first screenshot and the
    /// first pause, as if the host was too busy for them.
    #[cfg(unix)]
    const BUSY_LAUNCHER: &str = r#"
        reply() { echo "{\"jsonrpc\":\"2.0\",\"id\":$id,\"result\":$1}"; }
        while read -r line; do
            id=${line#*\"id\":}; id=${id%%,*}
            case $line in
            *'"method":"initialize"'*) reply '{"protocolVersion":"2025-06-18",
                "serverInfo":{"name":"x86sim","version":"0.23.0"},
                "capabilities":{"tools":{},"prompts":{},"resources":{}}}' | tr -d '\n'; echo ;;
            *'"method":"notifications/'*) ;;
            *'"name":"screenshot"'*)
                [ -z "$shot" ] || reply '{"content":[{"type":"image","mimeType":"image/png","data":"PNG"}]}'
                shot=1 ;;
            *'"name":"sim_pause"'*)
                [ -z "$pause" ] || reply '{"structuredContent":{"paused":true}}'
                pause=1 ;;
            *'"name":"sim_resume"'*) reply '{"structuredContent":{"paused":false}}' ;;
            *) reply '{"content":[]}' ;;
            esac
        done"#;

    #[cfg(unix)]
    #[test]
    fn a_host_too_busy_for_an_idle_pause_costs_no_session() -> Result<()> {
        const PNG: &str = "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mNk+A8AAQUBAScY42YAAAAASUVORK5CYII=";
        let mut command = std::process::Command::new("sh");
        command.arg("-c").arg(BUSY_LAUNCHER.replace("PNG", PNG));
        let mut phone = X86Sim {
            phone: "qa".into(),
            model: "iPhone 16".into(),
            os: "27.2".into(),
            paused: false,
            client: Mcp::test(command)?,
            started: None,
            restore_paused: None,
            apps: Default::default(),
            tap_release: None,
            _lock: tempfile::tempfile()?,
        };
        // Without the last screen in time there is no pause either.
        let error = phone.sleep(true).err().unwrap();
        assert!(error.is::<Unanswered>(), "{error:#}");
        assert!(error.to_string().contains("screenshot") && !phone.paused);
        phone.tap(1, 2)?;
        // A pause without an answer can still happen, so the next call resumes.
        assert!(phone.sleep(true)?.is_some() && phone.paused);
        phone.pause(false)?;
        phone.tap(1, 2)?;
        assert!(phone.sleep(false)?.is_none() && phone.paused);
        phone.pause(false)?;
        // A launcher that is gone is no busy host.
        phone.client.rpc = crate::local_rpc::Rpc::spawn(std::process::Command::new("true"))?;
        assert!(phone.sleep(true).is_err() && !phone.paused);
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
    fn native_bootwatch_gets_one_registration_window_without_a_second_start() -> Result<()> {
        let now = Instant::now();
        let mut started = Started {
            id: Some("qa".into()),
            ..Started::default()
        };
        let mut phase = BootPhase::Active;
        let off = json!({"state":"off"});
        phase.allow_native_restart(now, &mut started);
        assert_eq!(phase.observe(&off, "qa", now)?, Next::Wait);
        phase.allow_native_restart(now + REGISTRATION_GRACE, &mut started);
        assert!(phase.observe(&off, "qa", now + REGISTRATION_GRACE).is_err());
        assert_eq!(
            phase.observe(&json!({"state":"starting"}), "qa", now)?,
            Next::Wait
        );
        phase.allow_native_restart(now, &mut started);
        assert!(phase.observe(&off, "qa", now).is_err());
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
    fn disconnected_cleanup_requires_the_original_device_and_uptime() {
        let owned = Started {
            id: Some("dev-A".into()),
            last_uptime: Some(5500),
            ..Started::default()
        };
        assert!(owned.same_boot(&json!({"id":"dev-A", "uptime_ms":5510})));
        assert!(!owned.same_boot(&json!({"id":"dev-B", "uptime_ms":5510})));
        assert!(!owned.same_boot(&json!({"id":"dev-A", "uptime_ms":32})));
        assert!(!owned.same_boot(&json!({"id":"dev-A"})));
    }

    #[test]
    fn cold_start_polling_backs_off_but_stays_responsive() {
        for (elapsed, single, survey) in [
            (0, 100, 500),
            (3, 250, 500),
            (20, 500, 500),
            (1800, 1000, 1000),
        ] {
            let elapsed = Duration::from_secs(elapsed);
            assert_eq!(poll_delay(elapsed, false), Duration::from_millis(single));
            assert_eq!(poll_delay(elapsed, true), Duration::from_millis(survey));
        }
    }

    #[test]
    fn a_boot_that_x86sim_gave_up_on_ends_the_wait() -> Result<()> {
        let mut phase = BootPhase::Initial;
        let now = Instant::now();
        let mut device = json!({"state":"starting", "home":false, "stalled":"no frame λ"});
        // The reason of the boot before goes once x86Sim starts the guest.
        assert_eq!(phase.observe(&device, "Test", now)?, Next::Wait);
        device["uptime_ms"] = json!(190_000);
        let error = phase.observe(&device, "Test", now).unwrap_err();
        assert!(error.to_string().ends_with("in its boot: no frame λ"));
        device.as_object_mut().unwrap().remove("stalled");
        assert_eq!(phase.observe(&device, "Test", now)?, Next::Wait);
        Ok(())
    }

    #[test]
    fn a_slow_boot_may_show_its_home_screen_before_it_takes_touches() -> Result<()> {
        let began = Instant::now();
        let hung = json!({"state":"unresponsive", "home":true, "hung":true,
            "hung_reason":"input λ", "input":"down: λ"});
        let ready = json!({"state":"running", "home":true, "hung":false, "input":"ready"});
        // A phone that was already in this state when the start came fails it.
        let mut phase = BootPhase::Initial;
        let error = phase.observe(&hung, "QA", began).unwrap_err();
        assert!(error.to_string().ends_with("unresponsive: input λ"));
        phase = BootPhase::Active;
        let last = began + UNRESPONSIVE_GRACE - Duration::from_secs(1);
        for now in [began, last] {
            assert_eq!(phase.observe(&hung, "QA", now)?, Next::Wait);
        }
        assert!(phase
            .observe(&hung, "QA", began + UNRESPONSIVE_GRACE)
            .is_err());
        assert_eq!(phase.observe(&ready, "QA", last)?, Next::Ready);
        // x86Sim restarts such a phone once. Its next boot has the time again.
        let mut started = Started::default();
        phase.allow_native_restart(last, &mut started);
        for state in ["off", "starting"] {
            assert_eq!(
                phase.observe(&json!({"state":state}), "QA", last)?,
                Next::Wait
            );
        }
        assert_eq!(
            phase.observe(&hung, "QA", began + UNRESPONSIVE_GRACE)?,
            Next::Wait
        );
        assert!(started.restarted);
        Ok(())
    }

    #[test]
    fn configurable_boot_budget_has_bounds() -> Result<()> {
        assert_eq!(boot_timeout(None)?, START_TIMEOUT);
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
