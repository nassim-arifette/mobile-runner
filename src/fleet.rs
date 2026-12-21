use crate::{
    actions::{self, Reply, Runner},
    evidence::{self, Report},
    snapshot::Snapshot,
};
use anyhow::{bail, ensure, Context, Result};
use serde::Serialize;
use serde_json::{json, Value};
use std::{
    cell::RefCell,
    collections::{BTreeMap, BTreeSet},
    net::SocketAddr,
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc, Condvar, Mutex, MutexGuard, PoisonError,
    },
    time::{Duration, Instant},
};

type Slots = Mutex<BTreeMap<String, Arc<Mutex<Runner>>>>;

/// Tools that give a target its device. Only these may create a slot.
const STARTS: [&str; 6] = [
    "start_android",
    "start_ios",
    "attach_android",
    "attach_vphone",
    "boot_vphone",
    "connect_ios",
];

/// How a call that passed its gate may use the device.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Access {
    /// As usual: a paused device is resumed, and the call counts as activity.
    Act,
    /// Read only, for an observer. The device must be running. The call does
    /// not count as activity, so the idle monitor pauses the device on time.
    Watch,
}

/// Decides whether a call may go on once it holds a target's runner, before
/// it touches the device. Takes the target and whether its device is paused.
/// Studio applies manual control here to calls that waited for the device.
pub type Gate = dyn Fn(&str, bool) -> Result<Access> + Send + Sync;

thread_local! {
    static GATE: RefCell<Option<Arc<Gate>>> = const { RefCell::new(None) };
}

/// Runs `f` with `gate` applied to every target that `Fleet::call` acts on
/// from this thread, each target of a matrix or pair included. `None` runs
/// ungated.
pub fn gated<R>(gate: Option<Arc<Gate>>, f: impl FnOnce() -> R) -> R {
    struct Restore(Option<Arc<Gate>>);
    impl Drop for Restore {
        fn drop(&mut self) {
            let previous = self.0.take();
            GATE.with(|g| *g.borrow_mut() = previous);
        }
    }
    let _restore = Restore(GATE.with(|g| g.replace(gate)));
    f()
}

/// The devices an attach call asks for, as keys that are the same for every
/// target: `adb:<serial>`, `qmp:<endpoint>` plus `vphoned:<control>` for a
/// vphone and its guest channel, or `udid:<udid>`. Other tools ask for none.
pub fn requested_devices(name: &str, args: &Value) -> Vec<String> {
    let text = |key: &str| {
        args[key]
            .as_str()
            .filter(|s| !s.trim().is_empty() && s.len() <= 512)
    };
    match name {
        "attach_android" => text("serial")
            .map(|serial| format!("adb:{serial}"))
            .into_iter()
            .collect(),
        // The guest channel carries installs, launches and typed text, so it
        // is as exclusive as the QMP endpoint.
        "attach_vphone" => text("endpoint")
            .map(qmp_key)
            .into_iter()
            .chain(text("control").map(vphoned_key))
            .collect(),
        "connect_ios" => text("udid").map(udid_key).into_iter().collect(),
        _ => vec![],
    }
}

/// `tcp:` endpoints are compared as socket addresses, so `tcp:127.0.0.1:04444`
/// and `tcp:127.0.0.1:4444` name the same VM.
fn qmp_key(endpoint: &str) -> String {
    let endpoint = endpoint.trim();
    match endpoint
        .strip_prefix("tcp:")
        .and_then(|addr| addr.parse::<SocketAddr>().ok())
    {
        Some(addr) => format!("qmp:tcp:{addr}"),
        None => format!("qmp:{endpoint}"),
    }
}

pub(crate) fn udid_key(udid: &str) -> String {
    format!("udid:{}", udid.trim().to_ascii_lowercase())
}

/// A vphoned control endpoint as the client resolves it, so `5001` and
/// `tcp:127.0.0.1:5001` on Windows, or `5` and `vsock:5` on Linux without a
/// hybrid socket, name the same guest. A spec the client cannot parse is
/// compared as text.
fn vphoned_key(control: &str) -> String {
    let control = control.trim();
    match crate::vphoned::Endpoint::parse(control) {
        Ok(endpoint) => format!("vphoned:{}", endpoint.key()),
        Err(_) => format!("vphoned:{control}"),
    }
}

/// The devices that a successful start or attach left on `runner`: its adb
/// serial, the devices the call asked for, or the QMP endpoint and guest
/// channel, or the udid, in its reply.
fn started_devices(runner: &Runner, wanted: &[String], reply: &Reply) -> Vec<String> {
    if let Some(serial) = runner.serial() {
        return vec![format!("adb:{serial}")];
    }
    if !wanted.is_empty() {
        return wanted.to_vec();
    }
    let Reply::Text(text) = reply else {
        return vec![];
    };
    let Ok(reply) = serde_json::from_str::<Value>(text) else {
        return vec![];
    };
    let text = |key: &str| reply[key].as_str().filter(|s| !s.trim().is_empty());
    match (text("endpoint"), text("udid")) {
        (Some(endpoint), _) => {
            let control = text("control").map(vphoned_key);
            std::iter::once(qmp_key(endpoint)).chain(control).collect()
        }
        (None, Some(udid)) => vec![udid_key(udid)],
        (None, None) => vec![],
    }
}

thread_local! {
    /// The fleet and target of the start running on this thread, if any.
    static RESERVE: RefCell<Option<(Fleet, String)>> = const { RefCell::new(None) };
}

/// Reserves `device` (a key as `requested_devices` writes it) for the target
/// whose start runs on this thread, as soon as the start knows it and before
/// the device is ready. Another target can then not attach it during the
/// boot. Fails when another target already drives it. Outside a start, as
/// for the CLI, it does nothing.
pub fn reserve(device: &str) -> Result<()> {
    let context = RESERVE.with(|r| r.borrow().clone());
    match context {
        Some((fleet, target)) => fleet.claim(&target, &[device.to_owned()]),
        None => Ok(()),
    }
}

/// Runs `f` with `reserve` claiming devices for `target` of `fleet`.
fn reserving<R>(fleet: &Fleet, target: &str, f: impl FnOnce() -> R) -> R {
    struct Restore(Option<(Fleet, String)>);
    impl Drop for Restore {
        fn drop(&mut self) {
            let previous = self.0.take();
            RESERVE.with(|r| *r.borrow_mut() = previous);
        }
    }
    let context = Some((fleet.clone(), target.to_owned()));
    let _restore = Restore(RESERVE.with(|r| r.replace(context)));
    f()
}

#[derive(Default, Clone)]
pub struct Fleet(Arc<Slots>, Arc<AtomicBool>, Arc<Mutex<Watch>>);

/// Completed steps listed per target in matrix progress. Earlier steps all
/// passed, because a target stops at its first failure.
const PROGRESS_STEPS: usize = 32;
/// A finished matrix stays in `matrix_status` this long, for late pollers.
const PROGRESS_LINGER: Duration = Duration::from_secs(60);
/// Targets with matrix progress at once, the fleet's session limit.
const PROGRESS_MAX: usize = 64;
/// Targets kept awake at once, the fleet's session limit.
const AWAKE_MAX: usize = 64;

fn millis(duration: Duration) -> u64 {
    u64::try_from(duration.as_millis()).unwrap_or(u64::MAX)
}

/// Fleet state that stays readable while a runner is locked: matrix progress
/// and the idle monitor's flags. A leaf lock: nothing waits for another lock
/// while holding it.
#[derive(Default)]
struct Watch {
    progress: BTreeMap<String, Progress>,
    /// The id of the latest `run_matrix` call.
    runs: u64,
    /// Targets the idle monitor must not pause.
    awake: BTreeSet<String>,
    /// Targets the idle monitor paused. The next call that resumes the device,
    /// or pauses it on purpose, clears the mark.
    asleep: BTreeSet<String>,
    /// The devices each target drives, as `requested_devices` names them: a
    /// vphone has its QMP endpoint and its guest channel. Claimed by an attach
    /// under the runner lock, reserved by a start while it boots, and set when
    /// a start or attach succeeds. Removed with the device. One entry per
    /// slot, so at most 64, of at most two keys.
    devices: BTreeMap<String, Vec<String>>,
    /// The current session of each target. A start or attach on a target
    /// without a device opens a new one, numbered from `next_session`. Ends
    /// with the device. Manual control is bound to it.
    sessions: BTreeMap<String, u64>,
    next_session: u64,
    /// Targets whose session a start or attach ended because their device was
    /// gone for good, oldest first, until Studio reads them (`take_ended`).
    /// At most `ENDED_MAX`.
    ended: Vec<String>,
}

/// Ended sessions kept for Studio's feed, the fleet's session limit.
const ENDED_MAX: usize = 64;

impl Watch {
    /// Ends what belongs to the session of `target`: keep awake, the idle
    /// mark, the devices it drives and its session number.
    fn end_session(&mut self, target: &str) {
        self.awake.remove(target);
        self.asleep.remove(target);
        self.devices.remove(target);
        self.sessions.remove(target);
    }

    /// Opens a session on `target`, which has no device: no flag of an earlier
    /// session carries over.
    fn begin_session(&mut self, target: &str) {
        self.end_session(target);
        self.next_session += 1;
        self.sessions.insert(target.to_owned(), self.next_session);
    }

    /// Forgets matrices that finished more than a minute ago.
    fn prune(&mut self, now: Instant) {
        self.progress.retain(|_, p| {
            p.finished
                .is_none_or(|at| now.saturating_duration_since(at) < PROGRESS_LINGER)
        });
    }

    /// Adds `keep_awake`, `sleeping` and, while a matrix runs on the target,
    /// `progress` to a `sessions` row.
    fn annotate(&self, row: &mut Value, target: &str, paused: bool) {
        row["keep_awake"] = json!(self.awake.contains(target));
        row["sleeping"] = json!(paused && self.asleep.contains(target));
        if let Some(progress) = self.progress.get(target).filter(|p| p.finished.is_none()) {
            row["progress"] = json!(progress);
        }
    }
}

fn lock_watch(watch: &Mutex<Watch>) -> MutexGuard<'_, Watch> {
    watch.lock().unwrap_or_else(PoisonError::into_inner)
}

/// One finished matrix step of a target.
#[derive(Serialize, Clone, Debug, PartialEq)]
struct StepDone {
    /// 1-based position among the steps that apply to this target.
    step: usize,
    /// 1-based position in the request's `steps`, as `failed_step` counts.
    index: usize,
    ok: bool,
    duration_ms: u64,
}

/// Live progress of one target's `run_matrix`. Holds short labels, never
/// typed text or error messages.
#[derive(Serialize, Clone)]
struct Progress {
    run_id: u64,
    /// The `request` of the `run_matrix` call, or null without one. A client
    /// that sent one tells its own run from another one on the same target.
    request: Option<String>,
    /// `running`, then `passed` or `failed`.
    state: &'static str,
    /// `step`, then `snapshot` and `evidence` when requested, then `done`.
    phase: &'static str,
    /// The current step, or the last one that ran. 0 before the first.
    step: usize,
    index: usize,
    /// The steps that apply to this target.
    total: usize,
    tool: String,
    label: String,
    started_ms: u64,
    /// When the current step or phase began.
    step_started_ms: u64,
    /// The most recent finished steps, at most `PROGRESS_STEPS`.
    completed: Vec<StepDone>,
    #[serde(skip_serializing_if = "Option::is_none")]
    finished_ms: Option<u64>,
    #[serde(skip)]
    finished: Option<Instant>,
}

/// Publishes one target's progress while its matrix holds the runner lock.
/// Each update holds the watch lock briefly, never while a step runs.
struct Tracker<'a> {
    watch: &'a Mutex<Watch>,
    target: &'a str,
    run_id: u64,
}

impl<'a> Tracker<'a> {
    #[cfg(test)]
    fn start(watch: &'a Mutex<Watch>, target: &'a str, run_id: u64, total: usize) -> Self {
        Self::begin(watch, target, run_id, None, total)
    }

    fn begin(
        watch: &'a Mutex<Watch>,
        target: &'a str,
        run_id: u64,
        request: Option<&str>,
        total: usize,
    ) -> Self {
        let now = crate::studio::now_ms();
        let mut w = lock_watch(watch);
        w.prune(Instant::now());
        if !w.progress.contains_key(target) && w.progress.len() >= PROGRESS_MAX {
            // Finished matrices go first, then the oldest.
            let oldest = w
                .progress
                .iter()
                .min_by_key(|(_, p)| (p.finished.is_none(), p.started_ms))
                .map(|(name, _)| name.clone());
            if let Some(oldest) = oldest {
                w.progress.remove(&oldest);
            }
        }
        let progress = Progress {
            run_id,
            request: request.map(str::to_owned),
            state: "running",
            phase: "step",
            step: 0,
            index: 0,
            total,
            tool: String::new(),
            label: String::new(),
            started_ms: now,
            step_started_ms: now,
            completed: Vec::new(),
            finished_ms: None,
            finished: None,
        };
        w.progress.insert(target.to_owned(), progress);
        Self {
            watch,
            target,
            run_id,
        }
    }

    fn update(&self, change: impl FnOnce(&mut Progress)) {
        let mut w = lock_watch(self.watch);
        if let Some(progress) = w.progress.get_mut(self.target) {
            if progress.run_id == self.run_id {
                change(progress);
            }
        }
    }

    fn step(&self, step: usize, index: usize, tool: &str, args: &Value) {
        let label = crate::studio::step_label(tool, args);
        self.update(|p| {
            p.phase = "step";
            (p.step, p.index) = (step, index);
            p.tool = tool.to_owned();
            p.label = label;
            p.step_started_ms = crate::studio::now_ms();
        });
    }

    fn step_done(&self, ok: bool, duration: Duration) {
        self.update(|p| {
            if p.completed.len() >= PROGRESS_STEPS {
                p.completed.remove(0);
            }
            p.completed.push(StepDone {
                step: p.step,
                index: p.index,
                ok,
                duration_ms: millis(duration),
            });
        });
    }

    fn phase(&self, phase: &'static str) {
        self.update(|p| {
            p.phase = phase;
            p.step_started_ms = crate::studio::now_ms();
        });
    }

    /// Ends the run once. Later calls change nothing.
    fn finish(&self, ok: bool) {
        self.update(|p| {
            if p.finished.is_none() {
                p.state = if ok { "passed" } else { "failed" };
                p.phase = "done";
                p.finished_ms = Some(crate::studio::now_ms());
                p.finished = Some(Instant::now());
            }
        });
    }
}

impl Drop for Tracker<'_> {
    /// A matrix thread that panics must not leave its target running forever.
    fn drop(&mut self) {
        self.finish(false);
    }
}

/// What a matrix needs from one device. Tests substitute slow fakes.
trait Steps {
    fn step(&mut self, name: &str, args: Value) -> Result<()>;
    fn snapshot(self, options: &Snapshot) -> Result<Value>;
}

impl Steps for actions::MatrixRun<'_> {
    fn step(&mut self, name: &str, args: Value) -> Result<()> {
        actions::MatrixRun::step(self, name, args)
    }
    fn snapshot(self, options: &Snapshot) -> Result<Value> {
        self.finish(options)
    }
}
#[derive(serde::Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
struct Matrix {
    /// Every selected target must have at least one applicable step.
    targets: Vec<String>,
    steps: Vec<MatrixStep>,
    /// Include a compact UI snapshot at the last successful step. A final
    /// Android wait_for returns the matched screen, before it can change.
    snapshot: Option<Snapshot>,
    /// Save a local report with native PNGs, step durations and optional logs.
    evidence: Option<evidence::Options>,
    /// Studio: an id for this call, echoed as `request` in its progress, so
    /// the page tells its own run from another one on the same target.
    #[schemars(skip)]
    request: Option<String>,
    /// Studio: the session number (`sessions[].session`) each of these
    /// targets had when the test was set up. A target with another session
    /// now (its name went to another device) runs no step.
    #[schemars(skip)]
    sessions: Option<BTreeMap<String, u64>>,
}
#[derive(serde::Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
struct MatrixStep {
    name: String,
    arguments: Value,
    /// Run only on these members of the matrix, e.g. for platform-specific installs.
    only: Option<Vec<String>>,
}
impl MatrixStep {
    fn applies_to(&self, name: &str) -> bool {
        self.only
            .as_ref()
            .is_none_or(|targets| targets.iter().any(|t| t == name))
    }
}
#[derive(serde::Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
struct Pair {
    /// Boot Android first when two simultaneous cold boots overload the host.
    /// Both devices stay online for parallel run_matrix steps.
    #[serde(default)]
    stagger_boot: bool,
    /// Local Android profile. Defaults to MOBILE_AVD, then MobileRunner.
    avd: Option<String>,
    /// Defaults to true for a disposable worker.
    read_only: Option<bool>,
    /// vphone path, x86Sim phone, Xcode Simulator selector, or isim compatibility preset.
    ios: Option<actions::LocalIos>,
    android_target: Option<String>,
    ios_target: Option<String>,
}

pub fn pair_names(args: &Value) -> Vec<String> {
    [("android_target", "android"), ("ios_target", "ios")]
        .into_iter()
        .map(|(key, fallback)| args[key].as_str().unwrap_or(fallback).to_owned())
        .collect()
}

fn pair_avd(explicit: Option<String>, configured: Option<String>) -> String {
    explicit
        .or_else(|| configured.filter(|name| !name.trim().is_empty()))
        .unwrap_or_else(|| "MobileRunner".into())
}

/// A target name the fleet accepts: 1 to 80 bytes, no control characters.
pub(crate) fn valid_target(key: &str) -> bool {
    !key.is_empty() && key.len() <= 80 && !key.chars().any(char::is_control)
}

/// Whether a slot is a session as `sessions` lists it: it has a device, or a
/// call such as a boot holds it. Never waits for a busy runner.
fn live(slot: &Mutex<Runner>) -> bool {
    match slot.try_lock() {
        Ok(runner) => runner.engine().is_some(),
        Err(_) => true,
    }
}

/// Fails when a target other than `target` drives one of `devices`.
fn check_owners(watch: &Watch, target: &str, devices: &[String]) -> Result<()> {
    for device in devices {
        let owner = watch
            .devices
            .iter()
            .find(|(name, keys)| name.as_str() != target && keys.contains(device));
        if let Some((owner, _)) = owner {
            let shown = device
                .split_once(':')
                .map_or(device.as_str(), |(_, rest)| rest);
            bail!("{shown} is already attached as {owner}. Use that target or stop it first");
        }
    }
    Ok(())
}

/// Maximum active (unpaused) VM/simulator sessions allowed concurrently before
/// transparent LRU auto-pause kicks in (`MOBILE_MAX_ACTIVE_VMS`).
/// `0` disables LRU budget eviction; otherwise defaults to host RAM / 2.5 GiB (clamped 2..=16).
pub fn active_vm_budget() -> usize {
    if let Ok(raw) = std::env::var("MOBILE_MAX_ACTIVE_VMS") {
        if let Ok(val) = raw.trim().parse::<usize>() {
            return if val == 0 {
                usize::MAX
            } else {
                val.clamp(1, 64)
            };
        }
    }
    active_vm_budget_for(&crate::studio::memory())
}

fn active_vm_budget_for(mem: &crate::studio::Memory) -> usize {
    match mem.total_mib {
        Some(total) if total > 0 => ((total / 2500) as usize).clamp(2, 16),
        _ => 4,
    }
}

fn host_under_memory_pressure(mem: &crate::studio::Memory) -> bool {
    if let (Some(total), Some(avail)) = (mem.total_mib, mem.available_mib) {
        let floor = (total / 5).clamp(1024, 3072);
        if avail < floor {
            return true;
        }
    }
    if let Some(commit_avail) = mem.commit_available_mib {
        if commit_avail < 1536 {
            return true;
        }
    }
    false
}

/// Bounded concurrency gate for large `run_matrix` waves (`1..=64` targets)
/// so at most `limit` targets stay actively awake simultaneously.
struct WaveGate {
    state: Mutex<usize>,
    ready: Condvar,
}

impl WaveGate {
    fn new(limit: usize) -> Self {
        Self {
            state: Mutex::new(limit.max(1)),
            ready: Condvar::new(),
        }
    }

    fn acquire(&self) -> WavePermit<'_> {
        let mut avail = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        while *avail == 0 {
            avail = self
                .ready
                .wait(avail)
                .unwrap_or_else(PoisonError::into_inner);
        }
        *avail -= 1;
        WavePermit(self)
    }
}

struct WavePermit<'a>(&'a WaveGate);

impl Drop for WavePermit<'_> {
    fn drop(&mut self) {
        let mut avail = self.0.state.lock().unwrap_or_else(PoisonError::into_inner);
        *avail += 1;
        self.0.ready.notify_one();
    }
}

/// One parallel pass of the idle monitor. Skips targets kept awake and busy
/// runners, pauses eligible idle devices concurrently so slow ADB/QMP/x86Sim
/// pause operations do not serialize across a large fleet, and marks asleep.
fn sweep_parallel(
    slots: &Slots,
    watch: &Mutex<Watch>,
    pause: impl Fn(&str, &mut Runner) -> bool + Sync,
    wake: impl Fn(&mut Runner) + Sync,
) {
    let entries: Vec<_> = slots
        .lock()
        .unwrap()
        .iter()
        .map(|(name, slot)| (name.clone(), slot.clone()))
        .collect();
    if entries.len() <= 1 {
        sweep(slots, watch, |n, r| pause(n, r), |r| wake(r));
        return;
    }
    std::thread::scope(|scope| {
        for (name, slot) in entries {
            let pause = &pause;
            let wake = &wake;
            scope.spawn(move || {
                let Ok(mut runner) = slot.try_lock() else {
                    return;
                };
                if lock_watch(watch).awake.contains(&name) || !pause(&name, &mut runner) {
                    return;
                }
                let mut w = lock_watch(watch);
                if w.awake.contains(&name) {
                    drop(w);
                    wake(&mut runner);
                } else {
                    w.asleep.insert(name);
                }
            });
        }
    });
}

/// Seconds without a call before the idle monitor pauses a device, from
/// `MOBILE_IDLE_PAUSE_SECS`. Defaults to 20. 0 turns the monitor off.
pub fn idle_pause_secs() -> u64 {
    std::env::var("MOBILE_IDLE_PAUSE_SECS")
        .ok()
        .and_then(|s| s.parse().ok())
        .unwrap_or(20)
}

/// One pass of the idle monitor. Skips targets kept awake and busy runners,
/// and marks each target that `pause` put to sleep. Keep awake turned on
/// while `pause` ran wins: `wake` resumes that device, which gets no mark.
fn sweep(
    slots: &Slots,
    watch: &Mutex<Watch>,
    mut pause: impl FnMut(&str, &mut Runner) -> bool,
    mut wake: impl FnMut(&mut Runner),
) {
    // Never hold the fleet lock over ADB or QMP I/O.
    let slots: Vec<_> = slots
        .lock()
        .unwrap()
        .iter()
        .map(|(name, slot)| (name.clone(), slot.clone()))
        .collect();
    for (name, slot) in slots {
        let Ok(mut runner) = slot.try_lock() else {
            continue;
        };
        // Checked once the runner is held, so a flag set before this point
        // always prevents the pause.
        if lock_watch(watch).awake.contains(&name) || !pause(&name, &mut runner) {
            continue;
        }
        // Marked under the runner lock, so a call that resumes the device
        // next always clears it afterwards. `keep_awake` sets its flag under
        // the watch lock, so it either sees this mark or is seen here.
        let mut w = lock_watch(watch);
        if w.awake.contains(&name) {
            drop(w);
            wake(&mut runner);
        } else {
            w.asleep.insert(name);
        }
    }
}
pub fn catalog() -> Value {
    let mut tools = actions::catalog();
    let tools = tools.as_array_mut().unwrap();
    for tool in tools.iter_mut().filter(|t| {
        !matches!(
            t["name"].as_str(),
            Some(
                "devices"
                    | "device_catalog"
                    | "list_x86sim"
                    | "check_x86sim"
                    | "inspect_x86sim"
                    | "check_vphone"
                    | "create_android_avd"
                    | "delete_android_avd"
                    | "clone_vphone"
            )
        )
    }) {
        tool["inputSchema"]["properties"]["target"] = json!({"type":"string","description":"Session name, default main. Use distinct names for concurrent devices."});
    }
    tools.push(json!({"name":"sessions","description":"List live and busy sessions by target name.","inputSchema":{"type":"object","properties":{},"additionalProperties":false}}));
    tools.push(json!({"name":"start_pair","description":"Boot Android and iOS on this computer. By default they start in parallel. Set stagger_boot to true to start Android first. Targets default to android and ios. Pass ios.path for vphone, ios.x86sim for an x86Sim phone or ios.udid for Xcode or ios.isim for an isim compatibility preset. Returns both outcomes. A successful session stays open if the other fails. Retry only the failed side.","inputSchema":schemars::schema_for!(Pair)}));
    tools.push(json!({"name":"run_matrix","description":"Run ordered steps in parallel on 1–64 active targets (automatically wave-scheduled within the active VM budget). Supported steps include wait_ready, install, launch, tap, swipe, tap_element, wait_for, type_text and press_key. Use the only field to restrict a step to specific targets. Each target must have at least one applicable step. Stops each target at its first failure. Add an empty snapshot object for a compact view of each successful target. Set evidence.when to failure or always to save local PNGs and a step report. Set evidence.logs to true only for trusted test devices.","inputSchema":schemars::schema_for!(Matrix)}));
    json!(tools)
}
impl Matrix {
    /// The number of steps that run on `name`.
    fn total(&self, name: &str) -> usize {
        self.steps.iter().filter(|s| s.applies_to(name)).count()
    }

    fn execute(&self, runner: &mut Runner, name: &str, tracker: &Tracker) -> Value {
        self.drive(actions::MatrixRun::new(runner), name, tracker)
    }

    /// Runs the steps for `name` in order and publishes progress around each.
    fn drive(&self, mut run: impl Steps, name: &str, tracker: &Tracker) -> Value {
        let started = self.evidence.as_ref().map(|_| Instant::now());
        let mut completed = 0;
        let mut steps = Vec::new();
        let mut row = json!({"target": name, "ok": true});
        let applicable = self
            .steps
            .iter()
            .enumerate()
            .filter(|(_, step)| step.applies_to(name));
        for (n, (i, step)) in applicable.enumerate() {
            tracker.step(n + 1, i + 1, &step.name, &step.arguments);
            let start = Instant::now();
            let result = run.step(&step.name, step.arguments.clone());
            let elapsed = start.elapsed();
            tracker.step_done(result.is_ok(), elapsed);
            if started.is_some() {
                steps.push(json!({"step": i+1, "tool":step.name, "ok":result.is_ok(),
                                  "duration_ms": elapsed.as_millis()}));
            }
            if let Err(e) = result {
                row = json!({"target":name, "ok":false, "failed_step":i+1, "tool":step.name, "error":format!("{e:#}")});
                break;
            }
            completed += 1;
        }
        if row["ok"] == true {
            row["completed"] = json!(completed);
            if let Some(options) = &self.snapshot {
                tracker.phase("snapshot");
                match run.snapshot(options) {
                    Ok(page) => row["snapshot"] = page,
                    Err(e) => {
                        row = json!({"target":name, "ok":false, "completed":completed,
                                           "tool":"snapshot", "error":format!("{e:#}")})
                    }
                }
            }
        }
        if let Some(start) = started {
            row["duration_ms"] = json!(start.elapsed().as_millis());
            row["steps"] = Value::Array(steps);
        }
        row
    }
}

impl Fleet {
    fn pair(&self, p: Pair, gate: Option<&Gate>) -> Result<Reply> {
        let android = p.android_target.unwrap_or_else(|| "android".into());
        let ios = p.ios_target.unwrap_or_else(|| "ios".into());
        ensure!(
            valid_target(&android) && valid_target(&ios) && android != ios,
            "choose two distinct valid target names"
        );
        let mut ios_args = serde_json::to_value(p.ios.unwrap_or_default())?;
        ios_args["target"] = json!(ios);
        let avd = pair_avd(p.avd, std::env::var("MOBILE_AVD").ok());
        let args = json!({"target":android,"avd":avd,"read_only":p.read_only.unwrap_or(true)});
        let start = |name: &str, params: Value, target: &str| match self
            .dispatch(name, params, gate)
        {
            Ok(Reply::Text(s)) => {
                json!({"target":target,"ok":true,"session":serde_json::from_str::<Value>(&s).unwrap_or(Value::String(s))})
            }
            Ok(Reply::Image(_)) => unreachable!(),
            Err(e) => json!({"target":target,"ok":false,"error":format!("{e:#}")}),
        };
        let results = if p.stagger_boot {
            [
                start("start_android", args, &android),
                start("start_ios", ios_args, &ios),
            ]
        } else {
            std::thread::scope(|scope| {
                let first = scope.spawn(|| start("start_android", args, &android));
                let second = start("start_ios", ios_args, &ios);
                [first.join().unwrap(), second]
            })
        };
        Ok(json!({"ok":results.iter().all(|r|r["ok"]==true),"results":results}).into())
    }
    fn matrix(&self, m: Matrix, gate: Option<&Gate>) -> Result<Reply> {
        ensure!(
            (1..=64).contains(&m.targets.len()) && (1..=100).contains(&m.steps.len()),
            "use 1–64 targets and 1–100 steps"
        );
        ensure!(
            m.targets
                .iter()
                .collect::<std::collections::HashSet<_>>()
                .len()
                == m.targets.len(),
            "duplicate target"
        );
        if let Some(snapshot) = &m.snapshot {
            snapshot.validate()?;
        }
        for step in &m.steps {
            ensure!(
                step.arguments.is_object() && step.arguments.get("target").is_none(),
                "put target selection in only, outside arguments"
            );
            if let Some(only) = &step.only {
                ensure!(
                    !only.is_empty() && only.iter().all(|t| m.targets.contains(t)),
                    "only must be a non-empty subset of targets"
                );
            }
            ensure!(
                matches!(
                    step.name.as_str(),
                    "install"
                        | "wait_ready"
                        | "launch"
                        | "tap"
                        | "swipe"
                        | "tap_element"
                        | "wait_for"
                        | "type_text"
                        | "press_key"
                ),
                "unsupported matrix step: {}",
                step.name
            );
        }
        for target in &m.targets {
            ensure!(
                m.steps.iter().any(|step| step.applies_to(target)),
                "no steps apply to target {target:?}"
            );
        }
        if let Some(request) = &m.request {
            ensure!(
                (1..=64).contains(&request.len())
                    && request
                        .bytes()
                        .all(|b| b.is_ascii_alphanumeric() || b"-_.".contains(&b)),
                "request must be 1–64 letters, digits, '-', '_' or '.'"
            );
        }
        if let Some(sessions) = &m.sessions {
            ensure!(
                sessions.keys().all(|t| m.targets.contains(t)),
                "sessions must name only targets of this run"
            );
        }
        let targets = {
            let slots = self.0.lock().unwrap();
            m.targets
                .iter()
                .map(|key| {
                    Ok((
                        key,
                        slots
                            .get(key)
                            .with_context(|| format!("unknown target {key}"))?
                            .clone(),
                    ))
                })
                .collect::<Result<Vec<_>>>()?
        };
        let report = Report::default();
        let run_id = {
            let mut watch = self.watch();
            watch.runs += 1;
            watch.runs
        };
        let wave_cap = active_vm_budget().clamp(1, 64);
        let windowed = targets.len() > wave_cap;
        let wave_gate = WaveGate::new(wave_cap);
        let results = std::thread::scope(|scope| {
            let jobs = targets
                .into_iter()
                .enumerate()
                .map(|(i, (name, slot))| {
                    let (matrix, report, wave_gate) = (&m, &report, &wave_gate);
                    scope.spawn(move || {
                        let _permit = wave_gate.acquire();
                        self.enforce_active_budget(name, true);
                        let mut runner = slot.lock().unwrap();
                        // The target may have been taken over while this
                        // thread waited for the device. A refused target
                        // runs no step and gets no progress or evidence.
                        if let Some(Err(refusal)) = gate.map(|g| g(name, runner.is_paused())) {
                            return json!({"target": name, "ok": false, "completed": 0,
                                          "blocked": true, "error": format!("{refusal:#}")});
                        }
                        // The name may have gone to another device since the
                        // caller looked (a stop, then a start or attach under
                        // the same name). That device runs none of these steps.
                        let expected = matrix.sessions.as_ref().and_then(|s| s.get(name.as_str()));
                        if let Some(&expected) = expected {
                            if self.session_id(name) != Some(expected) {
                                return json!({"target": name, "ok": false, "completed": 0,
                                              "error": format!("{name} has a new session since this test was set up, so no step ran. Select it again to test it")});
                            }
                        }
                        // Progress lives outside the runner, so `sessions`
                        // and `matrix_status` see it while this lock is held.
                        let tracker = Tracker::begin(&self.2, name, run_id, matrix.request.as_deref(), matrix.total(name));
                        let mut row = matrix.execute(&mut runner, name, &tracker);
                        if let Some(options) = &matrix.evidence {
                            tracker.phase("evidence");
                            report.collect(&mut runner, options, i + 1, &mut row);
                        }
                        tracker.finish(row["ok"] == true);
                        // In a windowed matrix (> active budget), immediately
                        // pause completed targets unless kept awake so the next
                        // wave reuses their host RAM/VRAM slot without OOM.
                        if windowed && !runner.is_paused() && !self.watch().awake.contains(name.as_str()) {
                            if runner.pause_for_budget() {
                                let mut w = self.watch();
                                if w.awake.contains(name.as_str()) {
                                    drop(w);
                                    let _ = runner.resume_if_paused();
                                } else {
                                    w.asleep.insert(name.to_owned());
                                }
                            }
                        } else if !runner.is_paused() {
                            self.watch().asleep.remove(name.as_str());
                        }
                        row
                    })
                })
                .collect::<Vec<_>>();
            jobs.into_iter()
                .map(|j| j.join().unwrap())
                .collect::<Vec<_>>()
        });
        let mut result = json!({"ok":results.iter().all(|r|r["ok"]==true),"results":results});
        report.finish(&mut result);
        Ok(result.into())
    }
    fn watch(&self) -> MutexGuard<'_, Watch> {
        lock_watch(&self.2)
    }

    /// Adds an empty slot, which a test can lock to stand for a busy device.
    #[cfg(test)]
    pub(crate) fn test_slot(&self, target: &str) -> Arc<Mutex<Runner>> {
        let slot: Arc<Mutex<Runner>> = Arc::default();
        self.0.lock().unwrap().insert(target.into(), slot.clone());
        slot
    }

    /// Records a device a test slot stands for, as a start or attach would.
    #[cfg(test)]
    pub(crate) fn test_device(&self, target: &str, device: &str) {
        let mut watch = self.watch();
        watch
            .devices
            .entry(target.into())
            .or_default()
            .push(device.into());
    }

    /// An Android device without adb: attached, or started with an emulator
    /// process that has already exited, so neither `stop` nor a drop runs adb.
    #[cfg(test)]
    pub(crate) fn test_android(serial: &str, paused: bool, started: bool) -> Runner {
        let owned = started.then(|| {
            let mut command = if cfg!(windows) {
                let mut command = std::process::Command::new("cmd");
                command.args(["/C", "exit 0"]);
                command
            } else {
                std::process::Command::new("true")
            };
            let mut child = command.spawn().unwrap();
            child.wait().unwrap();
            crate::proc::OwnedChild::from_child(child)
        });
        Runner::test_android(crate::android::Android::test(serial, paused, owned))
    }

    /// Reserves `device` for `target` as its start would from inside the call.
    #[cfg(test)]
    pub(crate) fn test_reserve(&self, target: &str, device: &str) -> Result<()> {
        reserving(self, target, || reserve(device))
    }

    /// Puts `runner` in a slot, as a start or attach that succeeded would.
    #[cfg(test)]
    pub(crate) fn test_runner(&self, target: &str, runner: Runner) -> Arc<Mutex<Runner>> {
        let slot = Arc::new(Mutex::new(runner));
        self.0.lock().unwrap().insert(target.into(), slot.clone());
        self.watch().begin_session(target);
        slot
    }

    pub fn close_all(&self) {
        self.1.store(true, Ordering::Release);
        {
            let mut watch = self.watch();
            watch.awake.clear();
            watch.asleep.clear();
            watch.devices.clear();
            watch.sessions.clear();
        }
        let slots = std::mem::take(&mut *self.0.lock().unwrap());
        // Close every slot concurrently so one slow emulator shutdown never
        // delays the rest of a 16-64 device fleet.
        let slots: Vec<_> = slots.into_values().collect();
        std::thread::scope(|scope| {
            for runner in &slots {
                scope.spawn(move || {
                    let _ = runner.lock().unwrap().close();
                });
            }
        });
    }
    pub fn monitor_idle(&self) {
        let idle_secs = idle_pause_secs();
        if idle_secs == 0 {
            return;
        }
        let max_idle = Duration::from_secs(idle_secs);
        let (sessions, watch) = (Arc::downgrade(&self.0), Arc::downgrade(&self.2));
        std::thread::spawn(move || loop {
            std::thread::sleep(Duration::from_secs(1));
            let (Some(sessions), Some(watch)) = (sessions.upgrade(), watch.upgrade()) else {
                break;
            };
            sweep_parallel(
                &sessions,
                &watch,
                |_, runner| runner.pause_if_idle(max_idle),
                |runner| {
                    let _ = runner.resume_if_paused();
                },
            );
        });
    }

    /// Transparent LRU active-set admission: before starting or waking `exclude`,
    /// if active unpaused VMs would exceed `active_vm_budget()` (or host RAM is
    /// below safety headroom), pause the least-recently-used non-busy, non-awake
    /// runners using only `try_lock` (strictly deadlock-free).
    fn enforce_active_budget(&self, exclude: &str, starting_or_waking: bool) {
        let budget = active_vm_budget();
        let pressure = host_under_memory_pressure(&crate::studio::memory());
        self.evict_lru_with(
            exclude,
            starting_or_waking,
            budget,
            pressure,
            |runner| runner.pause_for_budget(),
            |runner| {
                let _ = runner.resume_if_paused();
            },
        );
    }

    fn evict_lru_with(
        &self,
        exclude: &str,
        starting_or_waking: bool,
        budget: usize,
        pressure: bool,
        pause: impl Fn(&mut Runner) -> bool + Sync,
        wake: impl Fn(&mut Runner) + Sync,
    ) -> usize {
        if budget == usize::MAX && !pressure {
            return 0;
        }
        let entries: Vec<_> = self
            .0
            .lock()
            .unwrap()
            .iter()
            .filter(|(name, _)| name.as_str() != exclude)
            .map(|(name, slot)| (name.clone(), slot.clone()))
            .collect();
        if entries.is_empty() {
            return 0;
        }
        let awake = self.watch().awake.clone();
        let mut active_other = 0usize;
        let mut candidates: Vec<(Instant, String, Arc<Mutex<Runner>>)> = Vec::new();
        for (name, slot) in entries {
            match slot.try_lock() {
                Ok(runner) => {
                    if runner.engine().is_some() && !runner.is_paused() {
                        active_other += 1;
                        if !awake.contains(&name) {
                            candidates.push((runner.last_active(), name, slot.clone()));
                        }
                    }
                }
                Err(_) => {
                    // Busy runners count toward active host load, never evicted.
                    active_other += 1;
                }
            }
        }
        let needed = active_other + usize::from(starting_or_waking);
        let over_budget = needed.saturating_sub(budget);
        let to_evict = if over_budget > 0 {
            over_budget
        } else if pressure && starting_or_waking && !candidates.is_empty() {
            1
        } else {
            0
        };
        if to_evict == 0 || candidates.is_empty() {
            return 0;
        }
        // Oldest last_active first.
        candidates.sort_by_key(|(last, _, _)| *last);
        let victims: Vec<_> = candidates.into_iter().take(to_evict).collect();
        let watch = &self.2;
        let pause = &pause;
        let wake = &wake;
        let paused_count = std::sync::atomic::AtomicUsize::new(0);
        std::thread::scope(|scope| {
            for (_, name, slot) in victims {
                let paused_count = &paused_count;
                scope.spawn(move || {
                    let Ok(mut runner) = slot.try_lock() else {
                        return;
                    };
                    if lock_watch(watch).awake.contains(&name) || runner.is_paused() {
                        return;
                    }
                    if !pause(&mut runner) {
                        return;
                    }
                    let mut w = lock_watch(watch);
                    if w.awake.contains(&name) {
                        drop(w);
                        wake(&mut runner);
                    } else {
                        w.asleep.insert(name);
                        paused_count.fetch_add(1, Ordering::Relaxed);
                    }
                });
            }
        });
        paused_count.load(Ordering::Relaxed)
    }

    /// Lets the idle monitor pause `target` again (`on: false`), or stops it
    /// (`on: true`). Turning it on needs a session as `sessions` lists it,
    /// Busy included. Turning it off is idempotent. The flag ends with the
    /// session. Returns the targets kept awake, sorted.
    ///
    /// An idle pause that was in progress when this returned is undone by
    /// the idle monitor, see `sweep`.
    pub fn keep_awake(&self, target: &str, on: bool) -> Result<Vec<String>, String> {
        if !valid_target(target) {
            return Err("invalid target name".into());
        }
        // The slots lock, then the watch lock, as in `sessions`. The session
        // is checked and the flag set under both, so a stop that ends the
        // session cannot fall between them.
        let slots = self.0.lock().unwrap();
        let mut watch = self.watch();
        if on && !slots.get(target).is_some_and(|slot| live(slot)) {
            return Err(format!("{target} has no session"));
        }
        if on {
            if !watch.awake.contains(target) && watch.awake.len() >= AWAKE_MAX {
                return Err("too many devices are kept awake".into());
            }
            watch.awake.insert(target.to_owned());
        } else {
            watch.awake.remove(target);
        }
        Ok(watch.awake.iter().cloned().collect())
    }

    /// `run_matrix` progress by target: matrices that are running, and those
    /// that finished within the last minute.
    pub fn matrix_status(&self) -> Value {
        let mut watch = self.watch();
        watch.prune(Instant::now());
        json!({"targets": watch.progress, "now_ms": crate::studio::now_ms()})
    }
    pub fn preview_since(
        &self,
        target: &str,
        live: bool,
        max_width: Option<u32>,
        previous: Option<&str>,
    ) -> Result<Option<crate::capture::Frame>> {
        let slot = self.0.lock().unwrap().get(target).cloned();
        let Some(slot) = slot else { return Ok(None) };
        let Ok(mut runner) = slot.try_lock() else {
            return Ok(None);
        };
        if runner.is_paused() || runner.engine().is_none() {
            return Ok(None);
        }
        Ok(Some(runner.preview_since(live, max_width, previous)?))
    }
    pub fn sessions(&self) -> Value {
        let slots = self.0.lock().unwrap();
        // Progress comes from the watch, so a runner locked by a matrix still
        // shows it. try_lock never waits while the watch is held.
        let mut watch = self.watch();
        watch.prune(Instant::now());
        let rows: Vec<Value> = slots
            .iter()
            .filter_map(|(name, r)| {
                let (engine, detail, serial, paused, profile, ready, disposable, attached) = match r.try_lock() {
                    Ok(r) => {
                        (r.engine()?, r.detail(), r.serial(), r.is_paused(), r.profile_id().map(str::to_owned), r.screen_ready(), r.is_disposable_vphone(), r.attached_android())
                    }
                    Err(_) => ("Busy", None, None, false, None, None, false, false),
                };
                let mut row=json!({"target":name,"engine":engine,"detail":detail,"serial":serial,"paused":paused,"profile":profile});
                if let Some(ready)=ready { row["screen_ready"]=json!(ready); }
                if disposable { row["disposable"]=json!(true); }
                // `stop` leaves an Android device this session did not start
                // running, and shuts down one it started.
                if attached { row["attached"]=json!(true); }
                // A new device under this name has a new number, also while Busy.
                if let Some(session) = watch.sessions.get(name) { row["session"]=json!(session); }
                watch.annotate(&mut row, name, paused);
                Some(row)
            })
            .collect();
        // Keep-awake ends with the session, and marks never outlive a slot.
        let live: BTreeSet<&str> = rows.iter().filter_map(|r| r["target"].as_str()).collect();
        watch.awake.retain(|t| live.contains(t.as_str()));
        watch.asleep.retain(|t| slots.contains_key(t));
        watch.devices.retain(|t, _| slots.contains_key(t));
        watch.sessions.retain(|t, _| slots.contains_key(t));
        Value::Array(rows)
    }
    /// The devices `target` drives, as `requested_devices` names them, or
    /// reserves while its start boots. Never waits for a busy runner.
    pub fn devices(&self, target: &str) -> Vec<String> {
        self.watch()
            .devices
            .get(target)
            .cloned()
            .unwrap_or_default()
    }
    /// The number of the session `target` has now, or `None` without one.
    /// A target that loses its device and gets a new one has a new number.
    pub fn session_id(&self, target: &str) -> Option<u64> {
        self.watch().sessions.get(target).copied()
    }
    /// The targets whose session a start or attach ended since the last read,
    /// because their device was gone for good. Studio records each in its feed.
    pub fn take_ended(&self) -> Vec<String> {
        std::mem::take(&mut self.watch().ended)
    }
    /// Ends the session of every target other than `target` that holds one of
    /// `devices` although its device is gone for good (`Runner::device_gone`).
    /// A started emulator that crashed, was killed or had its window closed
    /// keeps its claim on `adb:emulator-<port>`, and the next emulator takes
    /// the same port, so without this every later start would be refused
    /// until the person stopped the dead session. Never waits for a busy
    /// runner, and never holds the watch lock while it takes the slots lock.
    fn end_stale_owners(&self, target: &str, devices: &[String]) {
        let owners: Vec<String> = self
            .watch()
            .devices
            .iter()
            .filter(|(name, keys)| {
                name.as_str() != target && keys.iter().any(|key| devices.contains(key))
            })
            .map(|(name, _)| name.clone())
            .collect();
        for owner in owners {
            let Some(slot) = self.0.lock().unwrap().get(&owner).cloned() else {
                continue;
            };
            let Ok(mut runner) = slot.try_lock() else {
                continue;
            };
            if !runner.device_gone() {
                continue;
            }
            // `stop` runs no adb command for an emulator that has exited.
            let _ = runner.close();
            {
                let mut watch = self.watch();
                watch.end_session(&owner);
                if watch.ended.len() >= ENDED_MAX {
                    watch.ended.remove(0);
                }
                watch.ended.push(owner.clone());
            }
            drop(runner);
            let mut slots = self.0.lock().unwrap();
            if Arc::strong_count(&slot) == 2
                && slots.get(&owner).is_some_and(|s| Arc::ptr_eq(s, &slot))
                && slot.try_lock().is_ok_and(|r| r.engine().is_none())
            {
                slots.remove(&owner);
            }
        }
    }
    /// Adds `devices` to those of `target`. Fails, and adds none, when
    /// another target already drives one of them, so one device never has
    /// two names. A target whose device is gone for good gives its claim up.
    fn claim(&self, target: &str, devices: &[String]) -> Result<()> {
        self.end_stale_owners(target, devices);
        let mut watch = self.watch();
        check_owners(&watch, target, devices)?;
        let mine = watch.devices.entry(target.to_owned()).or_default();
        for device in devices {
            if !mine.contains(device) {
                mine.push(device.clone());
            }
        }
        Ok(())
    }
    /// Records `devices` as all that `target` drives after a start or attach
    /// succeeded, unless another target drives one of them.
    fn register(&self, target: &str, devices: Vec<String>) -> Result<()> {
        self.end_stale_owners(target, &devices);
        let mut watch = self.watch();
        check_owners(&watch, target, &devices)?;
        if devices.is_empty() {
            watch.devices.remove(target);
        } else {
            watch.devices.insert(target.to_owned(), devices);
        }
        Ok(())
    }
    /// The locked part of a call on one target: the gate, then the claim on
    /// the devices an attach asks for, then the call itself. A start reserves
    /// its device from inside the call, see `reserve`.
    fn run(
        &self,
        runner: &mut Runner,
        target: &str,
        name: &str,
        args: Value,
        wanted: &[String],
        gate: Option<&Gate>,
    ) -> Result<Reply> {
        let access = match gate {
            Some(gate) => gate(target, runner.is_paused())?,
            None => Access::Act,
        };
        // A target that has a device fails the attach in the runner.
        if !wanted.is_empty() && runner.engine().is_none() {
            self.claim(target, wanted)?;
        }
        match access {
            Access::Act if STARTS.contains(&name) => {
                reserving(self, target, || runner.call(name, args))
            }
            Access::Act => runner.call(name, args),
            Access::Watch => runner.observe(name, args),
        }
    }
    /// Whether `target` is listed by `sessions`: it has a device, or a call
    /// such as a boot holds it. Never waits for a busy runner.
    pub fn has_session(&self, target: &str) -> bool {
        let slots = self.0.lock().unwrap();
        slots.get(target).is_some_and(|slot| live(slot))
    }
    /// Runs one tool. A gate set with `gated` on this thread applies to each
    /// target the call acts on.
    pub fn call(&self, name: &str, args: Value) -> Result<Reply> {
        let gate = GATE.with(|g| g.borrow().clone());
        self.dispatch(name, args, gate.as_deref())
    }
    fn dispatch(&self, name: &str, mut args: Value, gate: Option<&Gate>) -> Result<Reply> {
        if name == "run_matrix" {
            return self.matrix(serde_json::from_value(args)?, gate);
        }
        if name == "start_pair" {
            return self.pair(serde_json::from_value(args)?, gate);
        }
        let obj = args
            .as_object_mut()
            .context("arguments must be an object")?;
        if name == "sessions" {
            ensure!(obj.is_empty(), "sessions takes no arguments");
            return Ok(self.sessions().into());
        }
        if matches!(
            name,
            "devices"
                | "device_catalog"
                | "list_x86sim"
                | "check_x86sim"
                | "inspect_x86sim"
                | "check_vphone"
                | "create_android_avd"
                | "delete_android_avd"
                | "clone_vphone"
        ) {
            return Runner::default().call(name, args);
        }
        let target = obj.remove("target").unwrap_or(json!("main"));
        let key = target.as_str().context("target must be a name")?;
        ensure!(valid_target(key), "invalid target name");
        let slot = {
            let mut slots = self.0.lock().unwrap();
            ensure!(!self.1.load(Ordering::Acquire), "runner is shutting down");
            if let Some(slot) = slots.get(key) {
                slot.clone()
            } else {
                ensure!(STARTS.contains(&name), "target {key:?} has no session");
                // Prune empty slots only when allocating a new one. The hot
                // path for an existing target should never lock its neighbours.
                slots.retain(|_, v| {
                    Arc::strong_count(v) > 1 || v.lock().unwrap().engine().is_some()
                });
                // A claim is only made under the runner lock of a listed slot.
                let mut watch = self.watch();
                watch.devices.retain(|t, _| slots.contains_key(t));
                watch.sessions.retain(|t, _| slots.contains_key(t));
                drop(watch);
                ensure!(slots.len() < 64, "too many active targets");
                slots.entry(key.to_owned()).or_default().clone()
            }
        };
        let wanted = requested_devices(name, &args);
        let mut runner = slot.lock().unwrap();
        // The shutdown handler may have already closed this slot while an
        // earlier call held it. Never boot a guest into a detached slot.
        ensure!(!self.1.load(Ordering::Acquire), "runner is shutting down");
        let start = STARTS.contains(&name);
        let interactive = !matches!(
            name,
            "pause_device" | "pause_vphone" | "stop"
        );
        if (start && runner.engine().is_none()) || (interactive && runner.is_paused()) {
            self.enforce_active_budget(key, true);
        }
        if start && runner.engine().is_none() {
            // A new session: Keep awake, the idle mark and manual control of
            // an earlier session on this name never carry over.
            self.watch().begin_session(key);
        }
        let mut result = self.run(&mut runner, key, name, args, &wanted, gate);
        let started = match &result {
            Ok(reply) if start && runner.engine().is_some() => {
                Some(started_devices(&runner, &wanted, reply))
            }
            _ => None,
        };
        if let Some(devices) = started {
            // A start that did not reserve its device early can still find it
            // driven by another target. Closing it again only detaches a
            // device it did not start.
            if let Err(conflict) = self.register(key, devices) {
                let _ = runner.close();
                result = Err(conflict);
            }
        }
        let empty = runner.engine().is_none();
        {
            let mut watch = self.watch();
            // The call resumed the device, or paused it on purpose. Either way
            // the idle monitor no longer owns the pause. A failed pause leaves
            // the mark as it was.
            let paused = matches!(name, "pause_device" | "pause_vphone") && result.is_ok();
            if !runner.is_paused() || paused {
                watch.asleep.remove(key);
            }
            if empty {
                // Also drops the claim of an attach, or the reservation of a
                // start, that failed.
                watch.end_session(key);
            }
        }
        drop(runner);
        if empty {
            let mut slots = self.0.lock().unwrap();
            if Arc::strong_count(&slot) == 2
                && slots.get(key).is_some_and(|s| Arc::ptr_eq(s, &slot))
                && slot.try_lock().is_ok_and(|r| r.engine().is_none())
            {
                slots.remove(key);
                // `keep_awake` may have set its flag while this call still
                // held the runner. Without the slot, nothing is live.
                self.watch().end_session(key);
            }
        }
        result
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pair_uses_the_setup_profile_unless_overridden() {
        assert_eq!(pair_avd(None, None), "MobileRunner");
        assert_eq!(pair_avd(None, Some("  ".into())), "MobileRunner");
        assert_eq!(pair_avd(None, Some("MyAvd".into())), "MyAvd");
        assert_eq!(
            pair_avd(Some("Pixel".into()), Some("MyAvd".into())),
            "Pixel"
        );
    }

    #[test]
    fn has_session_matches_the_sessions_list() {
        let fleet = Fleet::default();
        assert!(!fleet.has_session("pixel-1"));
        let slot: Arc<Mutex<Runner>> = Arc::default();
        fleet
            .0
            .lock()
            .unwrap()
            .insert("pixel-1".into(), slot.clone());
        // An idle slot without a device is not a session.
        assert!(!fleet.has_session("pixel-1"));
        assert_eq!(fleet.sessions(), json!([]));
        // A slot held by a call (a boot, for example) is listed as Busy.
        let busy = slot.lock().unwrap();
        assert!(fleet.has_session("pixel-1"));
        assert_eq!(fleet.sessions()[0]["engine"], "Busy");
        assert!(!fleet.has_session("pixel-2"));
        drop(busy);
        assert!(!fleet.has_session("pixel-1"));
    }

    /// A device whose steps wait for the test: each step announces its tool,
    /// then waits for a verdict.
    struct Gate {
        started: std::sync::mpsc::Sender<String>,
        verdicts: std::sync::mpsc::Receiver<Result<(), String>>,
    }

    impl Steps for Gate {
        fn step(&mut self, name: &str, _: Value) -> Result<()> {
            self.started.send(name.to_owned()).unwrap();
            self.verdicts
                .recv()
                .unwrap()
                .map_err(|e| anyhow::anyhow!(e))
        }
        fn snapshot(self, _: &Snapshot) -> Result<Value> {
            Ok(json!({"elements": []}))
        }
    }

    /// A device whose steps pass at once. Its snapshot checks the phase.
    struct Pass<'a>(&'a Fleet, &'a str);

    impl Steps for Pass<'_> {
        fn step(&mut self, _: &str, _: Value) -> Result<()> {
            Ok(())
        }
        fn snapshot(self, _: &Snapshot) -> Result<Value> {
            assert_eq!(self.0.watch().progress[self.1].phase, "snapshot");
            Ok(json!({"elements": []}))
        }
    }

    fn matrix(value: Value) -> Matrix {
        serde_json::from_value(value).unwrap()
    }

    /// The `progress` of `target` in `sessions`, with clocks checked and
    /// zeroed.
    fn progress(fleet: &Fleet, target: &str) -> Value {
        let rows = fleet.sessions();
        let row = rows
            .as_array()
            .unwrap()
            .iter()
            .find(|row| row["target"] == target)
            .unwrap();
        let mut progress = row["progress"].clone();
        for key in ["started_ms", "step_started_ms"] {
            assert!(progress[key].as_u64().unwrap() > 1_700_000_000_000);
            progress[key] = json!(0);
        }
        for done in progress["completed"].as_array_mut().unwrap() {
            assert!(done["duration_ms"].is_u64());
            done["duration_ms"] = json!(0);
        }
        progress
    }

    #[test]
    fn sessions_show_matrix_progress_while_the_runner_is_locked() {
        let fleet = Fleet::default();
        let slot = fleet.test_slot("pixel-1");
        let m = matrix(json!({"targets": ["pixel-1", "ios"], "steps": [
            {"name": "wait_ready", "arguments": {}},
            {"name": "launch", "only": ["ios"], "arguments": {"id": "org.demo"}},
            {"name": "tap_element", "arguments": {"label": "Count 0"}},
            {"name": "type_text", "arguments": {"text": "hunter2"}}
        ]}));
        let (started, announced) = std::sync::mpsc::channel();
        let (verdict, verdicts) = std::sync::mpsc::channel();
        // As in `Fleet::matrix`: the runner stays locked for the whole run.
        let worker = std::thread::spawn({
            let (fleet, slot) = (fleet.clone(), slot.clone());
            move || {
                let _runner = slot.lock().unwrap();
                let tracker = Tracker::start(&fleet.2, "pixel-1", 7, m.total("pixel-1"));
                let row = m.drive(Gate { started, verdicts }, "pixel-1", &tracker);
                tracker.finish(row["ok"] == true);
                row
            }
        });
        assert_eq!(announced.recv().unwrap(), "wait_ready");
        assert_eq!(fleet.sessions()[0]["engine"], "Busy");
        assert_eq!(
            progress(&fleet, "pixel-1"),
            json!({"run_id": 7, "request": null, "state": "running", "phase": "step", "step": 1, "index": 1,
                   "total": 3, "tool": "wait_ready", "label": "Wait until ready",
                   "started_ms": 0, "step_started_ms": 0, "completed": []})
        );
        verdict.send(Ok(())).unwrap();
        // The ios-only step is skipped: step 2 of 3 is request step 3.
        assert_eq!(announced.recv().unwrap(), "tap_element");
        let now = progress(&fleet, "pixel-1");
        assert_eq!(
            (&now["step"], &now["index"], &now["tool"], &now["label"]),
            (
                &json!(2),
                &json!(3),
                &json!("tap_element"),
                &json!("Tap \"Count 0\"")
            )
        );
        assert_eq!(
            now["completed"],
            json!([{"step": 1, "index": 1, "ok": true, "duration_ms": 0}])
        );
        verdict.send(Ok(())).unwrap();
        assert_eq!(announced.recv().unwrap(), "type_text");
        assert_eq!(progress(&fleet, "pixel-1")["label"], "Type 7 characters");
        assert!(!fleet.sessions().to_string().contains("hunter2"));
        verdict.send(Err("typing hunter2 failed".into())).unwrap();
        let row = worker.join().unwrap();
        assert_eq!(
            (&row["ok"], &row["failed_step"]),
            (&json!(false), &json!(4))
        );
        // Finished: the slot has no device, so no row and no progress.
        assert_eq!(fleet.sessions(), json!([]));
        // The final state stays readable for late pollers, without errors.
        let status = fleet.matrix_status();
        assert!(status["now_ms"].as_u64().unwrap() > 0);
        let done = &status["targets"]["pixel-1"];
        assert_eq!(
            (
                &done["state"],
                &done["phase"],
                &done["step"],
                &done["index"]
            ),
            (&json!("failed"), &json!("done"), &json!(3), &json!(4))
        );
        let oks: Vec<&Value> = done["completed"]
            .as_array()
            .unwrap()
            .iter()
            .map(|s| &s["ok"])
            .collect();
        assert_eq!(oks, [&json!(true), &json!(true), &json!(false)]);
        assert!(done["finished_ms"].as_u64() >= done["started_ms"].as_u64());
        assert!(!status.to_string().contains("hunter2"));
        assert_eq!(status["targets"].as_object().unwrap().len(), 1);
    }

    #[test]
    fn matrix_progress_is_bounded_and_lingers_for_a_minute() {
        let fleet = Fleet::default();
        let steps: Vec<Value> = (0..40)
            .map(|x| json!({"name": "tap", "arguments": {"x": x, "y": 1}}))
            .collect();
        let m = matrix(json!({"targets": ["a"], "steps": steps, "snapshot": {}}));
        let tracker = Tracker::start(&fleet.2, "a", 1, m.total("a"));
        let row = m.drive(Pass(&fleet, "a"), "a", &tracker);
        assert_eq!((&row["ok"], &row["completed"]), (&json!(true), &json!(40)));
        tracker.finish(true);
        // Dropping a finished tracker changes nothing.
        drop(tracker);
        let status = fleet.matrix_status();
        let done = &status["targets"]["a"];
        assert_eq!(
            (
                &done["state"],
                &done["phase"],
                &done["step"],
                &done["label"]
            ),
            (
                &json!("passed"),
                &json!("done"),
                &json!(40),
                &json!("Tap at 39, 1")
            )
        );
        let completed = done["completed"].as_array().unwrap();
        assert_eq!(completed.len(), PROGRESS_STEPS);
        assert_eq!(
            (&completed[0]["index"], &completed[31]["index"]),
            (&json!(9), &json!(40))
        );
        // A run ends for pollers one minute after it finished.
        fleet.watch().prune(Instant::now() + PROGRESS_LINGER);
        assert_eq!(fleet.matrix_status()["targets"], json!({}));
        // A tracker dropped unfinished, as by a panic, fails its run.
        Tracker::start(&fleet.2, "b", 2, 1).step(1, 1, "tap", &json!({}));
        assert_eq!(fleet.matrix_status()["targets"]["b"]["state"], "failed");
        // A newer run replaces the target's entry. The older tracker then
        // changes nothing.
        let old = Tracker::start(&fleet.2, "c", 3, 1);
        let new = Tracker::start(&fleet.2, "c", 4, 1);
        old.finish(true);
        drop(old);
        let c = fleet.matrix_status()["targets"]["c"].clone();
        assert_eq!((&c["run_id"], &c["state"]), (&json!(4), &json!("running")));
        drop(new);
        // The map is bounded. Finished entries are evicted first.
        for i in 0..PROGRESS_MAX + 4 {
            Tracker::start(&fleet.2, &format!("t{i}"), 9, 1).finish(true);
        }
        let running = Tracker::start(&fleet.2, "last", 10, 1);
        let targets = fleet.matrix_status()["targets"].clone();
        assert_eq!(targets.as_object().unwrap().len(), PROGRESS_MAX);
        assert_eq!(targets["last"]["state"], "running");
        drop(running);
    }

    #[test]
    fn run_matrix_publishes_progress_and_clears_the_idle_mark() {
        let fleet = Fleet::default();
        fleet.test_slot("pixel-1");
        fleet.watch().asleep.insert("pixel-1".into());
        let args = json!({"targets": ["pixel-1"], "steps": [
            {"name": "tap", "arguments": {"x": 1, "y": 2}},
            {"name": "wait_ready", "arguments": {}}
        ]});
        for run_id in 1..=2 {
            let Ok(Reply::Text(text)) = fleet.call("run_matrix", args.clone()) else {
                panic!("run_matrix must reply with text");
            };
            // The slot has no device, so the first step fails.
            let reply: Value = serde_json::from_str(&text).unwrap();
            assert_eq!(
                (&reply["ok"], &reply["results"][0]["failed_step"]),
                (&json!(false), &json!(1))
            );
            let status = fleet.matrix_status();
            let done = &status["targets"]["pixel-1"];
            assert_eq!(
                (&done["run_id"], &done["state"], &done["total"]),
                (&json!(run_id), &json!("failed"), &json!(2))
            );
            assert_eq!(
                (&done["tool"], &done["label"]),
                (&json!("tap"), &json!("Tap at 1, 2"))
            );
        }
        assert!(fleet.watch().asleep.is_empty());
    }

    /// Re-review F01, F02 and F12: `sessions` rows carry the session number,
    /// a matrix pinned to an older session of a name runs no step there, and
    /// its progress names the request that started it.
    #[test]
    fn a_matrix_runs_only_on_the_sessions_it_was_set_up_for() {
        let fleet = Fleet::default();
        let slot = fleet.test_slot("pixel-1");
        fleet.watch().begin_session("pixel-1");
        let id = fleet.session_id("pixel-1").unwrap();
        // A busy row (a boot, a matrix) has the number too.
        let busy = slot.lock().unwrap();
        assert_eq!(fleet.sessions()[0]["session"], json!(id));
        drop(busy);
        let steps = json!([{"name": "tap", "arguments": {"x": 1, "y": 2}}]);
        let run = |extra: Value| -> Value {
            let mut args = json!({"targets": ["pixel-1"], "steps": steps});
            args.as_object_mut()
                .unwrap()
                .extend(extra.as_object().unwrap().clone());
            match fleet.call("run_matrix", args) {
                Ok(Reply::Text(text)) => serde_json::from_str(&text).unwrap(),
                Ok(_) => panic!("run_matrix must reply with text"),
                Err(e) => json!({"error": format!("{e:#}")}),
            }
        };
        // The session it was set up for: the steps run (and fail here, as
        // the slot has no device), and progress names the request.
        let reply = run(json!({"sessions": {"pixel-1": id}, "request": "studio-a1.b_2"}));
        assert_eq!(reply["results"][0]["failed_step"], json!(1));
        let done = fleet.matrix_status()["targets"]["pixel-1"].clone();
        assert_eq!(
            (&done["request"], &done["run_id"]),
            (&json!("studio-a1.b_2"), &json!(1))
        );
        // Without a request, progress says null.
        run(json!({}));
        assert_eq!(
            fleet.matrix_status()["targets"]["pixel-1"]["request"],
            Value::Null
        );
        // The name went to another device: no step runs and no progress starts.
        let reply = run(json!({"sessions": {"pixel-1": id + 1}, "request": "studio-b"}));
        let row = &reply["results"][0];
        assert_eq!(
            (
                &reply["ok"],
                &row["ok"],
                &row["completed"],
                &row["failed_step"]
            ),
            (&json!(false), &json!(false), &json!(0), &Value::Null)
        );
        assert_eq!(
            row["error"],
            "pixel-1 has a new session since this test was set up, so no step ran. Select it again to test it"
        );
        assert_ne!(
            fleet.matrix_status()["targets"]["pixel-1"]["request"],
            "studio-b"
        );
        // Bad requests and sessions of other targets are refused up front.
        for (extra, error) in [
            (json!({"request": ""}), "request must be 1–64"),
            (json!({"request": "a".repeat(65)}), "request must be 1–64"),
            (json!({"request": "a b"}), "request must be 1–64"),
            (
                json!({"sessions": {"other": 1}}),
                "sessions must name only targets",
            ),
        ] {
            let error_text = run(extra.clone())["error"]
                .as_str()
                .unwrap_or("")
                .to_owned();
            assert!(error_text.starts_with(error), "{extra}: {error_text}");
        }
        // A target with no session at all is not the one the test was set up for.
        fleet.watch().end_session("pixel-1");
        let reply = run(json!({"sessions": {"pixel-1": id}}));
        assert_eq!(reply["results"][0]["completed"], json!(0));
        assert!(reply["results"][0]["error"]
            .as_str()
            .unwrap()
            .contains("has a new session"));
    }

    #[test]
    fn keep_awake_needs_a_session_and_ends_with_it() {
        let fleet = Fleet::default();
        let slot = fleet.test_slot("pixel-1");
        let awake = |target: &str, on: bool| fleet.keep_awake(target, on);
        assert_eq!(awake("pixel-1", true), Err("pixel-1 has no session".into()));
        assert_eq!(awake("", true), Err("invalid target name".into()));
        assert_eq!(awake("a\nb", false), Err("invalid target name".into()));
        assert_eq!(
            awake(&"x".repeat(81), false),
            Err("invalid target name".into())
        );
        assert_eq!(awake("ghost", false), Ok(vec![]));
        // A busy slot is a session, as `sessions` lists it.
        let busy = slot.lock().unwrap();
        assert_eq!(awake("pixel-1", true), Ok(vec!["pixel-1".to_owned()]));
        assert_eq!(awake("pixel-1", true), Ok(vec!["pixel-1".to_owned()]));
        let row = fleet.sessions()[0].clone();
        assert_eq!(
            (&row["keep_awake"], &row["sleeping"], row.get("progress")),
            (&json!(true), &json!(false), None)
        );
        drop(busy);
        // The slot has no device, so the session and the flag are gone.
        assert_eq!(fleet.sessions(), json!([]));
        assert!(fleet.watch().awake.is_empty());
        // A call that leaves the target without a device ends the flag too.
        fleet.watch().awake.insert("pixel-1".into());
        assert!(fleet
            .call("tap", json!({"target": "pixel-1", "x": 1, "y": 1}))
            .is_err());
        assert!(fleet.watch().awake.is_empty());
        // The set is bounded.
        let slot = fleet.test_slot("pixel-1");
        let busy = slot.lock().unwrap();
        fleet
            .watch()
            .awake
            .extend((0..AWAKE_MAX).map(|i| format!("t{i}")));
        assert_eq!(
            awake("pixel-1", true),
            Err("too many devices are kept awake".into())
        );
        assert_eq!(awake("t0", false).unwrap().len(), AWAKE_MAX - 1);
        assert!(awake("pixel-1", true)
            .unwrap()
            .contains(&"pixel-1".to_owned()));
        drop(busy);
    }

    #[test]
    fn idle_monitor_skips_kept_awake_targets_and_marks_its_pauses() {
        let fleet = Fleet::default();
        for target in ["a", "b"] {
            fleet.test_slot(target);
        }
        let held = fleet.test_slot("c");
        let busy = held.lock().unwrap();
        fleet.watch().awake.insert("a".into());
        let mut asked = Vec::new();
        sweep(
            &fleet.0,
            &fleet.2,
            |name, _| {
                asked.push(name.to_owned());
                true
            },
            |_| panic!("nothing is kept awake during the pause"),
        );
        // "a" is kept awake and "c" is busy.
        assert_eq!(asked, ["b"]);
        assert_eq!(fleet.watch().asleep, BTreeSet::from(["b".to_owned()]));
        // A pause that does not happen leaves no mark.
        fleet.watch().asleep.clear();
        sweep(&fleet.0, &fleet.2, |_, _| false, |_| {});
        assert!(fleet.watch().asleep.is_empty());
        drop(busy);
        // Sleeping needs both the monitor's mark and a paused device.
        fleet.watch().asleep.insert("b".into());
        let watch = fleet.watch();
        let row = |target: &str, paused: bool| {
            let mut row = json!({});
            watch.annotate(&mut row, target, paused);
            row
        };
        assert_eq!(
            row("b", true),
            json!({"keep_awake": false, "sleeping": true})
        );
        assert_eq!(
            row("b", false),
            json!({"keep_awake": false, "sleeping": false})
        );
        assert_eq!(
            row("a", true),
            json!({"keep_awake": true, "sleeping": false})
        );
        drop(watch);
        // The next call on the target resumes the device (here it fails, with
        // no device), so the monitor's mark ends.
        assert!(fleet
            .call("tap", json!({"target": "b", "x": 1, "y": 1}))
            .is_err());
        assert!(fleet.watch().asleep.is_empty());
        // Every flag ends when the fleet closes.
        fleet.watch().awake.insert("c".into());
        fleet.test_device("c", "adb:emulator-5554");
        fleet.close_all();
        assert!(fleet.watch().awake.is_empty());
        assert!(fleet.watch().devices.is_empty());
    }

    #[test]
    fn devices_are_named_the_same_for_every_target() {
        let wanted = |name: &str, args: Value| requested_devices(name, &args);
        let none: Vec<String> = vec![];
        let serial = json!({"serial": "emulator-5554"});
        assert_eq!(
            wanted("attach_android", serial.clone()),
            ["adb:emulator-5554"]
        );
        assert_eq!(wanted("tap", serial), none);
        assert_eq!(wanted("attach_android", json!({"serial": " "})), none);
        assert_eq!(wanted("attach_android", json!({"serial": 5554})), none);
        let long = "x".repeat(513);
        assert_eq!(wanted("attach_android", json!({"serial": long})), none);
        // QMP endpoints compare as socket addresses.
        for endpoint in [
            "tcp:[::1]:4444",
            "tcp:[0:0:0:0:0:0:0:1]:4444",
            " tcp:[::1]:4444",
        ] {
            assert_eq!(
                wanted("attach_vphone", json!({"endpoint": endpoint})),
                ["qmp:tcp:[::1]:4444"],
                "{endpoint}"
            );
        }
        let unix = json!({"endpoint": "unix:/run/vphone/qmp.sock"});
        assert_eq!(
            wanted("attach_vphone", unix),
            ["qmp:unix:/run/vphone/qmp.sock"]
        );
        // The guest channel is a device too. TCP specs compare as socket
        // addresses, as the vphoned client resolves them.
        let both = json!({"endpoint": "tcp:127.0.0.1:4444", "control": " tcp:127.0.0.1:05555"});
        assert_eq!(
            wanted("attach_vphone", both),
            ["qmp:tcp:127.0.0.1:4444", "vphoned:tcp:127.0.0.1:5555"]
        );
        let blank = json!({"endpoint": "tcp:127.0.0.1:4444", "control": " "});
        assert_eq!(wanted("attach_vphone", blank), ["qmp:tcp:127.0.0.1:4444"]);
        let bad = json!({"endpoint": "tcp:127.0.0.1:4444", "control": "nonsense"});
        assert_eq!(
            wanted("attach_vphone", bad),
            ["qmp:tcp:127.0.0.1:4444", "vphoned:nonsense"]
        );
        let udid = json!({"device": "iPhone 16", "udid": "00008110-001A2B3C"});
        assert_eq!(wanted("connect_ios", udid), ["udid:00008110-001a2b3c"]);
        assert_eq!(wanted("connect_ios", json!({"device": "iPhone"})), none);
        // What a start or attach leaves on a runner without an adb serial.
        let empty = Runner::default();
        let reply = |text: &str| Reply::Text(text.into());
        let booted =
            reply(r#"{"engine":"vphone","endpoint":"tcp:127.0.0.1:5000","control":"5001"}"#);
        assert_eq!(
            started_devices(&empty, &[], &booted),
            ["qmp:tcp:127.0.0.1:5000".to_owned(), vphoned_key("5001")]
        );
        let simulator = reply(r#"{"engine":"appium","udid":"ABC-1"}"#);
        assert_eq!(started_devices(&empty, &[], &simulator), ["udid:abc-1"]);
        let asked = ["qmp:tcp:127.0.0.1:1".to_owned()];
        assert_eq!(started_devices(&empty, &asked, &booted), asked);
        let isim = reply(r#"{"engine":"isim"}"#);
        assert_eq!(started_devices(&empty, &[], &isim), none);
        assert_eq!(started_devices(&empty, &[], &Reply::Image(vec![])), none);
        // An attached Android device is its serial.
        let android =
            Runner::test_android(crate::android::Android::test("emulator-5556", false, None));
        assert_eq!(
            started_devices(&android, &[], &booted),
            ["adb:emulator-5556"]
        );
    }

    #[test]
    fn attach_refuses_a_device_that_another_target_drives() {
        let fleet = Fleet::default();
        // Kept, so that allocating a new slot does not prune these.
        let kept: Vec<_> = ["pixel-1", "ios", "iphone"]
            .map(|target| fleet.test_slot(target))
            .into();
        fleet.test_device("pixel-1", "adb:emulator-5554");
        fleet.test_device("ios", "qmp:tcp:[::1]:4444");
        fleet.test_device("iphone", "udid:abc-1");
        for (name, args, message) in [
            (
                "attach_android",
                json!({"target": "pixel-1b", "serial": "emulator-5554"}),
                "emulator-5554 is already attached as pixel-1. Use that target or stop it first",
            ),
            (
                "attach_vphone",
                json!({"target": "ios-2", "endpoint": "tcp:[0:0:0:0:0:0:0:1]:4444"}),
                "tcp:[::1]:4444 is already attached as ios. Use that target or stop it first",
            ),
            (
                "connect_ios",
                json!({"target": "iphone-2", "device": "iPhone", "udid": "ABC-1"}),
                "abc-1 is already attached as iphone. Use that target or stop it first",
            ),
        ] {
            let target = args["target"].as_str().unwrap().to_owned();
            assert_eq!(failure(fleet.call(name, args)), message, "{name}");
            // The refused attach leaves no slot and no claim.
            assert!(!fleet.0.lock().unwrap().contains_key(&target), "{name}");
            assert!(fleet.devices(&target).is_empty(), "{name}");
        }
        // An attach that fails drops its claim. The arguments are invalid, so
        // nothing reaches adb.
        let bad = json!({"target": "pixel-2", "serial": "emulator-5556", "extra": 1});
        let error = failure(fleet.call("attach_android", bad));
        assert!(error.contains("invalid tool arguments"), "{error}");
        assert!(fleet.devices("pixel-2").is_empty());
        assert_eq!(fleet.devices("pixel-1"), ["adb:emulator-5554"]);
        // A call that leaves the target without a device ends its entry.
        assert!(fleet
            .call("tap", json!({"target": "pixel-1", "x": 1, "y": 1}))
            .is_err());
        assert!(fleet.devices("pixel-1").is_empty());
        // `sessions` drops entries of targets without a slot, and so does
        // allocating a slot, which prunes empty slots.
        fleet.test_device("gone", "adb:emulator-5560");
        fleet.sessions();
        assert!(fleet.devices("gone").is_empty());
        fleet.test_device("gone", "adb:emulator-5560");
        drop(kept);
        let error = failure(fleet.call("attach_android", json!({"target": "x", "extra": 1})));
        assert!(error.contains("invalid tool arguments"), "{error}");
        assert!(fleet.watch().devices.is_empty());
    }

    /// The error of a call that must fail.
    fn failure(result: Result<Reply>) -> String {
        match result {
            Err(e) => format!("{e:#}"),
            Ok(_) => panic!("the call must fail"),
        }
    }

    /// A gate that records what it was asked and refuses `refused`.
    fn refusing(refused: &'static [&'static str]) -> (Arc<super::Gate>, Arc<Mutex<Vec<String>>>) {
        let asked = Arc::new(Mutex::new(Vec::new()));
        let gate: Arc<super::Gate> = Arc::new({
            let asked = asked.clone();
            move |target: &str, paused: bool| {
                asked.lock().unwrap().push(format!("{target} {paused}"));
                if refused.contains(&target) {
                    bail!("refused {target}");
                }
                Ok(Access::Act)
            }
        });
        (gate, asked)
    }

    #[test]
    fn gates_run_once_the_call_holds_the_runner() {
        let fleet = Fleet::default();
        let slot = fleet.test_slot("pixel-1");
        let busy = slot.lock().unwrap();
        let (gate, asked) = refusing(&["pixel-1"]);
        let tap = json!({"target": "pixel-1", "x": 1, "y": 2});
        let waiting = std::thread::spawn({
            let (fleet, gate, tap) = (fleet.clone(), gate.clone(), tap.clone());
            move || gated(Some(gate), || fleet.call("tap", tap))
        });
        std::thread::sleep(Duration::from_millis(100));
        assert!(
            asked.lock().unwrap().is_empty(),
            "the gate waits for the runner"
        );
        drop(busy);
        assert_eq!(failure(waiting.join().unwrap()), "refused pixel-1");
        assert_eq!(*asked.lock().unwrap(), ["pixel-1 false"]);
        // The gate ends with `gated`, also on this thread.
        let unknown = "start or attach a device first";
        assert_eq!(failure(fleet.call("tap", tap.clone())), unknown);
        let (pass, _) = refusing(&[]);
        let inner = gated(Some(pass), || {
            let refused = gated(Some(gate.clone()), || fleet.call("tap", tap.clone()));
            assert_eq!(failure(refused), "refused pixel-1");
            fleet.call("tap", tap.clone())
        });
        assert_eq!(failure(inner), unknown);
        assert_eq!(asked.lock().unwrap().len(), 2);
        // Tools without a target never reach a gate.
        gated(Some(gate.clone()), || fleet.call("sessions", json!({}))).unwrap();
        assert_eq!(asked.lock().unwrap().len(), 2);
    }

    #[test]
    fn gates_reach_every_target_of_a_matrix_or_pair() {
        let fleet = Fleet::default();
        for target in ["pixel-1", "pixel-2"] {
            fleet.test_slot(target);
        }
        let (gate, asked) = refusing(&["pixel-2", "android", "ios"]);
        let args = json!({"targets": ["pixel-1", "pixel-2"], "steps": [
            {"name": "tap", "arguments": {"x": 1, "y": 2}}
        ]});
        let Ok(Reply::Text(text)) = gated(Some(gate.clone()), || fleet.call("run_matrix", args))
        else {
            panic!("run_matrix must reply with text");
        };
        let reply: Value = serde_json::from_str(&text).unwrap();
        assert_eq!(reply["ok"], false);
        // pixel-1 ran and failed without a device. pixel-2 never ran.
        assert_eq!(reply["results"][0]["failed_step"], 1);
        assert_eq!(
            reply["results"][1],
            json!({"target": "pixel-2", "ok": false, "completed": 0, "blocked": true,
                   "error": "refused pixel-2"})
        );
        let status = fleet.matrix_status();
        assert_eq!(status["targets"]["pixel-1"]["state"], "failed");
        assert!(status["targets"].get("pixel-2").is_none());
        // A refused pair starts nothing and leaves no slot.
        let pair = json!({"android_target": "android", "ios_target": "ios"});
        let Ok(Reply::Text(text)) = gated(Some(gate), || fleet.call("start_pair", pair)) else {
            panic!("start_pair must reply with text");
        };
        let reply: Value = serde_json::from_str(&text).unwrap();
        assert_eq!(
            reply,
            json!({"ok": false, "results": [
                {"target": "android", "ok": false, "error": "refused android"},
                {"target": "ios", "ok": false, "error": "refused ios"}
            ]})
        );
        let mut asked = asked.lock().unwrap().clone();
        asked.sort();
        assert_eq!(
            asked,
            [
                "android false",
                "ios false",
                "pixel-1 false",
                "pixel-2 false"
            ]
        );
        let slots = fleet.0.lock().unwrap();
        assert!(!slots.contains_key("android") && !slots.contains_key("ios"));
    }

    /// See `Fleet::test_android`.
    fn android(serial: &str, paused: bool, started: bool) -> Runner {
        Fleet::test_android(serial, paused, started)
    }

    #[test]
    fn an_android_start_reserves_the_emulator_it_launched_by_its_port() {
        let fleet = Fleet::default();
        let slot = fleet.test_slot("b");
        let booting = slot.lock().unwrap();
        // `Android::start` takes its serial from this as soon as the emulator
        // reports its console port.
        let serial = reserving(&fleet, "b", || crate::android::reserve_emulator(5556)).unwrap();
        assert_eq!(serial, "emulator-5556");
        assert_eq!(fleet.devices("b"), ["adb:emulator-5556"]);
        // An attach of that emulator under another name, during the boot.
        let attach = json!({"target": "a", "serial": "emulator-5556"});
        assert_eq!(
            failure(fleet.call("attach_android", attach)),
            "emulator-5556 is already attached as b. Use that target or stop it first"
        );
        // Another start whose emulator reports the same port stops it again.
        let error = reserving(&fleet, "c", || crate::android::reserve_emulator(5556));
        assert_eq!(
            format!("{:#}", error.unwrap_err()),
            "emulator-5556 is already attached as b. Use that target or stop it first"
        );
        assert!(fleet.devices("c").is_empty());
        // Outside a start, as for the CLI, the serial is all it gives.
        assert_eq!(
            crate::android::reserve_emulator(5558).unwrap(),
            "emulator-5558"
        );
        assert!(fleet.devices("main").is_empty());
        drop(booting);
    }

    #[test]
    fn a_start_takes_the_port_of_an_emulator_that_exited() {
        let fleet = Fleet::default();
        // pixel-1 started an emulator on console port 5554, which then exited.
        fleet.test_runner("pixel-1", android("emulator-5554", false, true));
        fleet.test_device("pixel-1", "adb:emulator-5554");
        assert!(fleet.has_session("pixel-1"));
        // The next emulator takes the free port 5554. pixel-2's start reserves
        // it, which ends pixel-1's dead session instead of failing.
        let slot = fleet.test_slot("pixel-2");
        let booting = slot.lock().unwrap();
        let serial = reserving(&fleet, "pixel-2", || crate::android::reserve_emulator(5554));
        assert_eq!(serial.unwrap(), "emulator-5554");
        assert_eq!(fleet.devices("pixel-2"), ["adb:emulator-5554"]);
        assert!(!fleet.has_session("pixel-1"));
        assert!(!fleet.0.lock().unwrap().contains_key("pixel-1"));
        assert!(fleet.devices("pixel-1").is_empty());
        assert_eq!(fleet.session_id("pixel-1"), None);
        assert!(fleet
            .sessions()
            .as_array()
            .unwrap()
            .iter()
            .all(|r| r["target"] != "pixel-1"));
        // Studio reads it once, for its feed.
        assert_eq!(fleet.take_ended(), ["pixel-1"]);
        assert!(fleet.take_ended().is_empty());
        drop(booting);
        // An attach takes a dead session's device the same way.
        fleet.test_runner("pixel-3", android("emulator-5560", false, true));
        fleet.test_device("pixel-3", "adb:emulator-5560");
        fleet.claim("usb-1", &["adb:emulator-5560".into()]).unwrap();
        assert_eq!(fleet.take_ended(), ["pixel-3"]);
        // A live device keeps its claim: an attached one, whose emulator this
        // runner never owned, and a busy runner, which is never waited for.
        fleet.test_runner("usb", android("R5CT1234", false, false));
        fleet.test_device("usb", "adb:R5CT1234");
        let busy = fleet.test_slot("busy");
        let held = busy.lock().unwrap();
        fleet.test_device("busy", "adb:emulator-5562");
        for (device, owner) in [("adb:R5CT1234", "usb"), ("adb:emulator-5562", "busy")] {
            let error = reserving(&fleet, "pixel-4", || reserve(device)).unwrap_err();
            let message =
                format!("is already attached as {owner}. Use that target or stop it first");
            assert!(error.to_string().ends_with(&message), "{error}");
        }
        assert!(fleet.has_session("usb") && fleet.has_session("busy"));
        assert!(fleet.take_ended().is_empty());
        drop(held);
    }

    #[test]
    fn a_start_reserves_its_device_before_it_boots() {
        let fleet = Fleet::default();
        let slot = fleet.test_slot("b");
        // b's start holds its runner while the emulator boots. adb already
        // lists the emulator as a device.
        let booting = slot.lock().unwrap();
        reserving(&fleet, "b", || reserve("adb:emulator-5556")).unwrap();
        assert!(fleet.has_session("b"));
        assert_eq!(fleet.devices("b"), ["adb:emulator-5556"]);
        // Another target cannot attach it. The refusal comes before adb.
        let attach = json!({"target": "a", "serial": "emulator-5556"});
        assert_eq!(
            failure(fleet.call("attach_android", attach)),
            "emulator-5556 is already attached as b. Use that target or stop it first"
        );
        assert!(fleet.devices("a").is_empty());
        // Nor can another start reserve it.
        let error = reserving(&fleet, "c", || reserve("adb:emulator-5556")).unwrap_err();
        assert!(
            error.to_string().contains("already attached as b"),
            "{error}"
        );
        // Outside a start, as for the CLI, reserving does nothing.
        reserve("adb:emulator-5558").unwrap();
        assert!(fleet.devices("main").is_empty());
        // A start that fails leaves the target without a device, which drops
        // the reservation.
        drop(booting);
        assert!(fleet
            .call("tap", json!({"target": "b", "x": 1, "y": 1}))
            .is_err());
        assert!(fleet.devices("b").is_empty());
        assert!(fleet.watch().devices.is_empty());
    }

    /// A QMP server for one `attach_vphone`. It runs `during` with its
    /// endpoint while the attach is under way.
    fn fake_qmp(
        during: impl FnOnce(&str) + Send + 'static,
    ) -> (String, std::thread::JoinHandle<()>) {
        use std::io::{BufRead, Write};
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let endpoint = format!("tcp:{}", listener.local_addr().unwrap());
        let server = std::thread::spawn({
            let endpoint = endpoint.clone();
            move || {
                let (socket, _) = listener.accept().unwrap();
                socket
                    .set_read_timeout(Some(Duration::from_secs(10)))
                    .unwrap();
                let mut socket = std::io::BufReader::new(socket);
                writeln!(socket.get_mut(), "{}", json!({"QMP": {}})).unwrap();
                let mut during = Some(during);
                for name in ["qmp_capabilities", "query-status", "screendump"] {
                    let mut line = String::new();
                    socket.read_line(&mut line).unwrap();
                    let packet: Value = serde_json::from_str(&line).unwrap();
                    assert_eq!(packet["execute"], name);
                    if name == "screendump" {
                        let path = packet["arguments"]["filename"].as_str().unwrap();
                        std::fs::write(path, b"P6\n2 1\n255\n123456").unwrap();
                        (during.take().unwrap())(&endpoint);
                    }
                    let reply = json!({"return": {"status": "running"}});
                    writeln!(socket.get_mut(), "{reply}").unwrap();
                }
            }
        });
        (endpoint, server)
    }

    #[test]
    fn a_start_whose_device_has_another_owner_is_rolled_back() {
        let fleet = Fleet::default();
        // An attach registers its device once it succeeds.
        let (endpoint, server) = fake_qmp(|_| {});
        let attach = json!({"target": "vp-1", "endpoint": endpoint});
        fleet.call("attach_vphone", attach).unwrap();
        server.join().unwrap();
        assert_eq!(fleet.devices("vp-1"), [format!("qmp:{endpoint}")]);
        assert!(fleet.session_id("vp-1").is_some());
        // A path without an early claim: while the call runs, another target
        // comes to drive the same VM. The new session is detached again and
        // leaves no slot, claim or session number.
        let kept = fleet.test_slot("a");
        let (endpoint, server) = fake_qmp({
            let fleet = fleet.clone();
            move |endpoint| fleet.test_device("a", &format!("qmp:{endpoint}"))
        });
        let attach = json!({"target": "vp-2", "endpoint": endpoint});
        let error = failure(fleet.call("attach_vphone", attach));
        server.join().unwrap();
        assert_eq!(
            error,
            format!("{endpoint} is already attached as a. Use that target or stop it first")
        );
        assert!(!fleet.has_session("vp-2"));
        assert!(!fleet.0.lock().unwrap().contains_key("vp-2"));
        assert!(fleet.devices("vp-2").is_empty());
        assert!(fleet.session_id("vp-2").is_none());
        assert_eq!(fleet.devices("a"), [format!("qmp:{endpoint}")]);
        drop(kept);
    }

    #[test]
    fn a_vphone_guest_channel_belongs_to_one_target() {
        let fleet = Fleet::default();
        let kept = fleet.test_slot("vp-a");
        fleet.test_device("vp-a", "qmp:tcp:127.0.0.1:4444");
        fleet.test_device("vp-a", &vphoned_key("tcp:127.0.0.1:5555"));
        // Another QMP endpoint with vp-a's guest channel would install, launch
        // and type on vp-a's guest. The refusal comes before QMP.
        let attach = json!({"target": "vp-b", "endpoint": "tcp:127.0.0.1:4446",
                            "control": "tcp:127.0.0.1:5555"});
        assert_eq!(
            failure(fleet.call("attach_vphone", attach)),
            "tcp:127.0.0.1:5555 is already attached as vp-a. Use that target or stop it first"
        );
        // Nothing of the refused attach is reserved, its endpoint included.
        assert!(fleet.devices("vp-b").is_empty());
        assert!(!fleet.0.lock().unwrap().contains_key("vp-b"));
        // A claim takes every key or none.
        let both = [
            "qmp:tcp:127.0.0.1:4446".to_owned(),
            vphoned_key("tcp:127.0.0.1:5555"),
        ];
        assert!(fleet.claim("vp-b", &both).is_err());
        assert!(fleet.devices("vp-b").is_empty());
        let free = [
            "qmp:tcp:127.0.0.1:4446".to_owned(),
            vphoned_key("tcp:127.0.0.1:5557"),
        ];
        fleet.claim("vp-b", &free).unwrap();
        assert_eq!(fleet.devices("vp-b"), free);
        drop(kept);
    }

    #[test]
    fn sessions_tell_attached_android_devices_from_started_ones() {
        let fleet = Fleet::default();
        fleet.test_runner("usb", android("R5CT1234", false, false));
        fleet.test_runner("pixel-1", android("emulator-5554", false, true));
        let rows = fleet.sessions();
        let row = |target: &str| {
            let rows = rows.as_array().unwrap();
            rows.iter().find(|r| r["target"] == target).unwrap().clone()
        };
        assert_eq!(
            (&row("usb")["engine"], &row("usb")["attached"]),
            (&json!("Android"), &json!(true))
        );
        assert_eq!(row("pixel-1")["engine"], "Android");
        assert!(row("pixel-1").get("attached").is_none());
        // A busy row has no field either.
        let busy = fleet.test_slot("busy");
        let lock = busy.lock().unwrap();
        let rows = fleet.sessions();
        let busy_row = rows
            .as_array()
            .unwrap()
            .iter()
            .find(|r| r["target"] == "busy");
        assert!(busy_row.unwrap().get("attached").is_none());
        drop(lock);
    }

    #[test]
    fn a_session_number_changes_when_the_target_gets_a_new_device() {
        let fleet = Fleet::default();
        assert_eq!(fleet.session_id("pixel-1"), None);
        fleet.test_runner("pixel-1", android("emulator-5554", false, false));
        let first = fleet.session_id("pixel-1").unwrap();
        // Calls on the same device keep the number.
        assert!(fleet
            .call("pause_vphone", json!({"target": "pixel-1"}))
            .is_err());
        assert_eq!(fleet.session_id("pixel-1"), Some(first));
        fleet.call("stop", json!({"target": "pixel-1"})).unwrap();
        assert_eq!(fleet.session_id("pixel-1"), None);
        fleet.test_runner("pixel-1", android("emulator-5554", false, false));
        assert!(fleet.session_id("pixel-1").unwrap() > first);
        fleet.close_all();
        assert_eq!(fleet.session_id("pixel-1"), None);
    }

    #[test]
    fn keep_awake_during_an_idle_pause_wins() {
        let fleet = Fleet::default();
        fleet.test_runner("b", android("emulator-5556", false, false));
        let mut woke = 0;
        sweep(
            &fleet.0,
            &fleet.2,
            |name, _| {
                // The person turns Keep awake on while the pause is under way.
                assert_eq!(fleet.keep_awake(name, true), Ok(vec!["b".to_owned()]));
                true
            },
            |_| woke += 1,
        );
        assert_eq!(woke, 1, "the pause is undone");
        assert!(fleet.watch().asleep.is_empty());
        assert!(fleet.watch().awake.contains("b"));
        // A flag set before the monitor holds the runner prevents the pause.
        sweep(
            &fleet.0,
            &fleet.2,
            |_, _| panic!("kept awake"),
            |_| panic!("nothing to undo"),
        );
    }

    #[test]
    fn a_new_session_starts_without_flags() {
        let fleet = Fleet::default();
        {
            let mut watch = fleet.watch();
            watch.awake.insert("b".into());
            watch.asleep.insert("b".into());
        }
        // The gate runs once the start holds the runner, before the device
        // is touched. The refusal keeps adb out of the test.
        let gate: Arc<super::Gate> = Arc::new({
            let fleet = fleet.clone();
            move |target: &str, _| {
                let watch = fleet.watch();
                assert!(!watch.awake.contains(target) && !watch.asleep.contains(target));
                assert!(watch.sessions.contains_key(target));
                bail!("refused {target}")
            }
        });
        let attach = json!({"target": "b", "serial": "emulator-5556"});
        let result = gated(Some(gate), || fleet.call("attach_android", attach));
        assert_eq!(failure(result), "refused b");
        let watch = fleet.watch();
        assert!(watch.awake.is_empty() && watch.asleep.is_empty() && watch.sessions.is_empty());
    }

    #[test]
    fn a_failed_explicit_pause_keeps_sleeping() {
        let fleet = Fleet::default();
        fleet.test_runner("pixel-1", android("emulator-5554", true, false));
        fleet.watch().asleep.insert("pixel-1".into());
        let sleeping = || fleet.sessions()[0]["sleeping"].clone();
        assert_eq!(sleeping(), json!(true));
        let pause = |name: &str| fleet.call(name, json!({"target": "pixel-1"}));
        assert_eq!(
            failure(pause("pause_vphone")),
            "pause_vphone requires a vphone target"
        );
        assert_eq!(sleeping(), json!(true));
        // A pause that succeeds turns the idle pause into a pause on purpose.
        pause("pause_device").unwrap();
        let row = fleet.sessions()[0].clone();
        assert_eq!(
            (&row["paused"], &row["sleeping"]),
            (&json!(true), &json!(false))
        );
    }

    #[test]
    fn lru_active_budget_evicts_oldest_non_awake_idle_targets() {
        let fleet = Fleet::default();
        let now = Instant::now();
        let make = |serial: &str, age_secs: u64| {
            let mut r = android(serial, false, false);
            r.set_last_active(now.checked_sub(Duration::from_secs(age_secs)).unwrap_or(now));
            r
        };
        fleet.test_runner("oldest", make("emulator-5554", 120));
        fleet.test_runner("awake", make("emulator-5556", 200));
        fleet.test_runner("mid", make("emulator-5558", 60));
        fleet.test_runner("recent", make("emulator-5560", 5));
        let busy_slot = fleet.test_runner("busy", make("emulator-5562", 300));
        let _held = busy_slot.lock().unwrap();
        fleet.watch().awake.insert("awake".into());

        // 5 active others + 1 starting = 6; budget = 4 -> must evict 2 oldest
        // eligible idle targets ("oldest" and "mid"), skipping "awake" & "busy".
        let evicted = Mutex::new(Vec::<String>::new());
        let count = fleet.evict_lru_with(
            "incoming",
            true,
            4,
            false,
            |runner| {
                evicted.lock().unwrap().push(runner.serial().unwrap());
                true
            },
            |_| {},
        );
        assert_eq!(count, 2);
        let mut names = evicted.into_inner().unwrap();
        names.sort();
        assert_eq!(names, vec!["emulator-5554", "emulator-5558"]);
        assert!(fleet.watch().asleep.contains("oldest"));
        assert!(fleet.watch().asleep.contains("mid"));
        assert!(!fleet.watch().asleep.contains("awake"));
        assert!(!fleet.watch().asleep.contains("busy"));
        assert!(!fleet.watch().asleep.contains("recent"));
    }

    #[test]
    fn host_memory_pressure_and_budget_sizing() {
        let low = crate::studio::Memory {
            total_mib: Some(16_384),
            available_mib: Some(1500),
            commit_limit_mib: None,
            commit_available_mib: None,
        };
        assert!(host_under_memory_pressure(&low));
        assert_eq!(active_vm_budget_for(&low), 6);

        let healthy = crate::studio::Memory {
            total_mib: Some(32_768),
            available_mib: Some(16_000),
            commit_limit_mib: Some(40_000),
            commit_available_mib: Some(16_000),
        };
        assert!(!host_under_memory_pressure(&healthy));
        assert_eq!(active_vm_budget_for(&healthy), 13);
    }

    #[test]
    fn run_matrix_accepts_more_than_eight_targets_with_wave_gating() {
        let fleet = Fleet::default();
        let targets: Vec<String> = (1..=12).map(|i| format!("t-{i}")).collect();
        for t in &targets {
            fleet.test_slot(t);
        }
        let args = json!({
            "targets": targets,
            "steps": [{"name": "tap", "arguments": {"x": 1, "y": 2}}]
        });
        let Ok(Reply::Text(text)) = fleet.call("run_matrix", args) else {
            panic!("run_matrix must accept 12 targets");
        };
        let reply: Value = serde_json::from_str(&text).unwrap();
        assert_eq!(reply["results"].as_array().unwrap().len(), 12);
    }
}
