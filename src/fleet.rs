//! Named device sessions. The slot map protects membership, each runner
//! serializes calls on one target, and the watch holds observable metadata.
//! Never wait for a busy runner while holding the map or the watch.

mod capabilities;
mod context;
mod devices;
mod matrix;
mod pair;
mod progress;
mod sessions;
#[cfg(test)]
mod tests;

pub use context::{check_start, gated, reserve, Access, Gate};
pub use devices::requested_devices;
pub(crate) use devices::{phone_key, udid_key};
pub use sessions::idle_pause_secs;
pub(crate) use sessions::{InUse, UploadSession};

use crate::{
    actions::{self, tool_kind, Reply, Runner, ToolKind},
    tool_error,
};
use anyhow::{ensure, Result};
use capabilities::Capabilities;
use progress::Progress;
use serde_json::{json, Value};
use std::{
    collections::{BTreeMap, BTreeSet},
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc, Mutex, MutexGuard, OnceLock, PoisonError,
    },
    time::{Duration, Instant},
};

type Slot = Arc<Mutex<Runner>>;
type SlotMap = BTreeMap<String, Slot>;
type Slots = Mutex<SlotMap>;

struct Session {
    id: u64,
    /// Set only while a read-only screen capture owns the runner lock.
    preview_engine: Option<&'static str>,
    /// Captured once at start so profiling never waits on the device.
    profile: Arc<crate::profile::Source>,
    /// Chosen by the live group that started this device. Takes the place of
    /// `MOBILE_IDLE_PAUSE_SECS`.
    idle_pause: Option<Duration>,
    /// Why the last idle pause of a device with its own delay did not happen.
    idle_refusal: Option<String>,
    /// Work on this device outside the session's own calls, see `InUse`.
    uses: usize,
    /// When the last such work ended.
    last_use: Option<Instant>,
}

/// Also bounds per-target progress, keep-awake flags and the ended-session feed.
const MAX_TARGETS: usize = 64;

pub(crate) const MAX_MATRIX_TARGETS: usize = MAX_TARGETS;
pub(crate) const MAX_PARALLEL: usize = 8;

#[derive(Default, Clone)]
pub struct Fleet {
    slots: Arc<Slots>,
    shutting_down: Arc<AtomicBool>,
    /// Held while the sessions close, see `close`.
    closing: Arc<Mutex<()>>,
    /// How to end the process after that, once a signal came.
    exit_code: Arc<OnceLock<i32>>,
    watch: Arc<Mutex<Watch>>,
    pub(crate) profiler: Arc<crate::profile::Profiler>,
}

/// Fleet state that stays readable while a runner is locked: matrix progress
/// and the idle monitor's flags. A leaf lock: nothing waits for another lock
/// while holding it.
#[derive(Default)]
struct Watch {
    progress: BTreeMap<String, Progress>,
    /// Reserved for one device group, including jobs still waiting for RAM.
    farm: BTreeSet<String>,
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
    sessions: BTreeMap<String, Session>,
    next_session: u64,
    /// Targets whose device exited, oldest first, until Studio reads them
    /// (`take_ended`). Discovery or a new claim can detect the exit.
    /// At most `MAX_TARGETS`.
    ended: Vec<String>,
}

impl Watch {
    fn has_guest(&self, target: &str) -> bool {
        self.devices
            .get(target)
            .is_some_and(|ids| ids.iter().any(|id| id.starts_with("vphoned:")))
    }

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
        self.sessions.insert(
            target.to_owned(),
            Session {
                id: self.next_session,
                preview_engine: None,
                profile: Arc::new(crate::profile::Source::Pending),
                idle_pause: None,
                idle_refusal: None,
                uses: 0,
                last_use: None,
            },
        );
    }

    fn retain_slots(&mut self, slots: &SlotMap) {
        self.devices.retain(|target, _| slots.contains_key(target));
        self.sessions.retain(|target, _| slots.contains_key(target));
    }

    /// How long `target` may stay idle before the monitor pauses it, or `None`
    /// to leave it running. A live group can choose its own delay. It also
    /// covers members that are ready while the rest of the group starts, since
    /// no call can reach them yet. Other reserved devices are never paused.
    fn idle_limit(&self, target: &str, default: Option<Duration>) -> Option<Duration> {
        if self.stays_awake(target) {
            return None;
        }
        let session = self.sessions.get(target);
        let limit = session
            .and_then(|session| session.idle_pause)
            .or(default.filter(|_| !self.farm.contains(target)))?;
        let recent = session
            .and_then(|session| session.last_use)
            .is_some_and(|end| end.elapsed() < limit);
        (!recent).then_some(limit)
    }

    /// Whether a person keeps `target` awake or works on it at the moment.
    fn stays_awake(&self, target: &str) -> bool {
        self.awake.contains(target) || self.sessions.get(target).is_some_and(|s| s.uses > 0)
    }

    /// Adds `keep_awake`, `sleeping`, the delay of a live group and, while a
    /// matrix runs on the target, `progress` to a `sessions` row.
    fn annotate(&self, row: &mut Value, target: &str, paused: bool) {
        row["keep_awake"] = json!(self.awake.contains(target));
        row["sleeping"] = json!(paused && self.asleep.contains(target));
        if let Some(session) = self.sessions.get(target) {
            if let Some(delay) = session.idle_pause {
                row["idle_pause_secs"] = json!(delay.as_secs());
            }
            if let Some(why) = &session.idle_refusal {
                row["idle_pause_error"] = json!(why);
            }
        }
        if let Some(progress) = self.progress.get(target).filter(|p| p.running()) {
            row["progress"] = json!(progress);
        }
    }
}

fn lock_watch(watch: &Mutex<Watch>) -> MutexGuard<'_, Watch> {
    watch.lock().unwrap_or_else(PoisonError::into_inner)
}

// A page tag describes content. Only a pinned session can identify the
// device that produced it. Reject an explicitly missing tag before serde
// can interpret null as an absent optional argument.
fn guarded_tap(name: &str, args: &Value) -> Result<bool> {
    if name != "tap_and_observe" || args.get("if_tag").is_none() {
        return Ok(false);
    }
    if !args["if_tag"].is_string() {
        return Err(tool_error::invalid("if_tag requires a snapshot tag"));
    }
    Ok(true)
}

/// A target name the fleet accepts: 1 to 80 bytes, no control characters.
pub(crate) fn valid_target(key: &str) -> bool {
    !key.is_empty() && key.len() <= 80 && !key.chars().any(char::is_control)
}

/// Target selection shared by Studio admission and MCP scheduling. Actual
/// argument validation still belongs to the tool, before any device is used.
pub(crate) fn call_targets(name: &str, args: &Value) -> Vec<String> {
    match name {
        "start_pair" => pair::pair_names(args),
        "run_matrix" => args["targets"]
            .as_array()
            .into_iter()
            .flatten()
            .take(MAX_MATRIX_TARGETS)
            .filter_map(Value::as_str)
            .map(str::to_owned)
            .collect(),
        "sessions" => Vec::new(),
        _ if tool_kind(name).is_global() => Vec::new(),
        _ => vec![args["target"].as_str().unwrap_or("main").to_owned()],
    }
}

pub fn catalog() -> Value {
    let mut catalog = actions::catalog();
    let tools = catalog.as_array_mut().unwrap();
    for tool in tools.iter_mut() {
        let kind = tool_kind(tool["name"].as_str().unwrap());
        if kind.is_global() {
            continue;
        }
        if kind != ToolKind::Start {
            tool["inputSchema"]["properties"]["session"] = json!({
                "type": "integer", "minimum": 1,
                "description": "Expected session number from sessions. Refuse the call if the target has changed.",
            });
        }
        tool["inputSchema"]["properties"]["target"] = json!({
            "type": "string",
            "description": "Session name, default main. Use distinct names for concurrent devices.",
        });
    }
    tools.push(json!({
        "name": "sessions",
        "description": concat!(
            "List live and busy sessions. Pass capabilities=true for engine-specific tools and ",
            "restrictions. Pass measure as a map of targets to session numbers for host memory ",
            "and CPU readings. Structured accounting excludes separate GPU helpers from proportional_mib ",
            "and omits the total if any selected reading is missing. To avoid acting on a replacement device, pass the returned session ",
            "number with target on subsequent calls.",
        ),
        "inputSchema": schemars::schema_for!(sessions::Sessions),
    }));
    tools.push(json!({
        "name": "start_pair",
        "description": concat!(
            "Boot Android and iOS on this computer. By default they start in parallel. Set ",
            "stagger_boot to true to start Android first. Use android_low_ram and ",
            "ios.x86sim_low_ram to request lower memory use. Targets default to android and ",
            "ios. Pass ios.path for vphone, ios.x86sim for an x86Sim device or ios.udid for ",
            "Xcode or ios.isim for an isim compatibility preset. Returns both outcomes. A ",
            "successful session stays open if the other fails. Retry only the failed side.",
        ),
        "inputSchema": schemars::schema_for!(pair::Pair),
    }));
    tools.push(json!({
        "name": "run_matrix",
        "description": format!(concat!(
            "Run ordered steps on 1–64 targets, up to 8 at once. Set parallelism to bound workers. ",
            "For a device group, supply farm.devices keyed by target to boot and stop ",
            "read-only Android copies or powered-off x86Sim profiles. Use farm.plan_only to ",
            "check estimated memory before booting. To keep several guests live, use ",
            "farm.keep_running=true with steps=[] and parallelism=1. Successful boots ",
            "stay awake until stopped or released from keep-awake. To save CPU, set ",
            "farm.idle_pause_secs to pause each idle device until its next call. x86Sim data persists. ",
            "Supported steps are {}. ",
            "For an Android install step, set skip_matching_apk to the package name to ",
            "skip an identical single APK by SHA-256. Check unchanged_apk_steps for its one-based index. ",
            "Use the only field to restrict a step to specific targets. Each ",
            "target must have at least one applicable step. Set preflight=true to validate ",
            "all steps and target compatibility before execution. Stops each target at its first ",
            "failure. Add an empty snapshot object for a compact view of each successful ",
            "target. Set evidence.when to failure or always to save local PNGs and a step ",
            "report. Set evidence.logs to true only for trusted test devices.",
        ), actions::matrix_names().collect::<Vec<_>>().join(", ")),
        "inputSchema": schemars::schema_for!(matrix::Matrix),
    }));
    catalog
}

fn batch_result(results: impl Into<Vec<Value>>) -> Value {
    let results = results.into();
    let mut reply = json!({"ok": results.iter().all(|row| row["ok"] == true)});
    // Move potentially large snapshots into the reply without reserializing them.
    reply["results"] = Value::Array(results);
    reply
}

/// Remove only the original slot, and only if nobody else is waiting for it.
/// At that point the map and the caller hold the two remaining references.
fn remove_unused(slots: &mut SlotMap, key: &str, slot: &Slot) -> bool {
    if Arc::strong_count(slot) == 2
        && slots
            .get(key)
            .is_some_and(|current| Arc::ptr_eq(current, slot))
        && slot
            .try_lock()
            .is_ok_and(|runner| runner.engine().is_none())
    {
        slots.remove(key);
        return true;
    }
    false
}

impl Fleet {
    fn watch(&self) -> MutexGuard<'_, Watch> {
        lock_watch(&self.watch)
    }

    /// Closes every session. Does not return once `close_and_exit` has begun.
    pub fn close_all(&self) {
        let _closing = self.close();
        if let Some(code) = self.exit_code.get() {
            std::process::exit(*code);
        }
    }

    /// Closes every session and ends the process with `code`.
    pub fn close_and_exit(&self, code: i32) -> ! {
        let _ = self.exit_code.set(code);
        let _closing = self.close();
        std::process::exit(code)
    }

    /// Each caller ends the process next. So a second one must wait for the
    /// first, which can still have most devices ahead of it. After Ctrl-C both
    /// come: the signal handler, and the scenario whose step it interrupted.
    fn close(&self) -> MutexGuard<'_, ()> {
        self.shutting_down.store(true, Ordering::Release);
        let closing = self.closing.lock().unwrap_or_else(PoisonError::into_inner);
        {
            let mut watch = self.watch();
            watch.awake.clear();
            watch.asleep.clear();
            watch.devices.clear();
            watch.sessions.clear();
        }
        let slots = std::mem::take(&mut *self.slots.lock().unwrap());
        // One slow emulator shutdown must not keep every other VM running.
        let slots: Vec<_> = slots.into_values().collect();
        for group in slots.chunks(4) {
            std::thread::scope(|scope| {
                for runner in group {
                    scope.spawn(move || {
                        let _ = runner.lock().unwrap().close();
                    });
                }
            });
        }
        closing
    }

    fn check_running(&self) -> Result<()> {
        ensure!(
            !self.shutting_down.load(Ordering::Acquire),
            "runner is shutting down"
        );
        Ok(())
    }

    fn slot_for(&self, key: &str, start: bool) -> Result<Slot> {
        let mut slots = self.slots.lock().unwrap();
        self.check_running()?;
        if let Some(slot) = slots.get(key) {
            ensure!(
                !self.watch().farm.contains(key),
                "target {key:?} belongs to an active device group"
            );
            return Ok(slot.clone());
        }
        if !start {
            return Err(tool_error::no_session(key));
        }
        // Prune empty slots only when allocating a new one. The hot
        // path for an existing target should never lock its neighbours.
        self.prune_empty_slots(&mut slots);
        ensure!(slots.len() < MAX_TARGETS, "too many active targets");
        Ok(slots.entry(key.to_owned()).or_default().clone())
    }

    fn prune_empty_slots(&self, slots: &mut SlotMap) {
        slots.retain(|_, slot| {
            Arc::strong_count(slot) > 1 || slot.lock().unwrap().engine().is_some()
        });
        // A claim is only made under the runner lock of a listed slot.
        self.watch().retain_slots(slots);
    }

    /// Runs one tool. A gate set with `gated` on this thread applies to each
    /// target the call acts on.
    pub fn call(&self, name: &str, args: Value) -> Result<Reply> {
        let gate = context::current_gate();
        self.dispatch(name, args, gate.as_deref())
    }

    fn dispatch(&self, name: &str, mut args: Value, gate: Option<&Gate>) -> Result<Reply> {
        let obj = args
            .as_object_mut()
            .ok_or_else(|| tool_error::invalid("arguments must be an object"))?;
        let invalid = |e: serde_json::Error| tool_error::invalid(e.to_string());
        if name == "run_matrix" {
            return self.matrix(serde_json::from_value(args).map_err(invalid)?, gate);
        }
        if name == "start_pair" {
            return self.pair(serde_json::from_value(args).map_err(invalid)?, gate);
        }
        if name == "sessions" {
            let options: sessions::Sessions = serde_json::from_value(args).map_err(invalid)?;
            return Ok(self.list_sessions(options)?.into());
        }
        if tool_kind(name).is_global() {
            return Runner::default().call(name, args);
        }
        let target = obj.remove("target").unwrap_or(json!("main"));
        let key = target
            .as_str()
            .ok_or_else(|| tool_error::invalid("target must be a name"))?;
        if !valid_target(key) {
            return Err(tool_error::invalid("invalid target name"));
        }
        let expected = match obj.remove("session") {
            Some(_) if tool_kind(name) == ToolKind::Start => {
                return Err(tool_error::invalid(
                    "session applies only to existing devices",
                ))
            }
            Some(id) => Some(
                id.as_u64()
                    .filter(|n| *n > 0)
                    .ok_or_else(|| tool_error::invalid("session must be a positive integer"))?,
            ),
            None => None,
        };
        if guarded_tap(name, &args)? && expected.is_none() {
            return Err(tool_error::invalid(
                "if_tag requires the session number from sessions",
            ));
        }
        self.dispatch_target(key, name, args, gate, expected)
    }

    fn dispatch_target(
        &self,
        key: &str,
        name: &str,
        args: Value,
        gate: Option<&Gate>,
        expected: Option<u64>,
    ) -> Result<Reply> {
        let start = tool_kind(name) == ToolKind::Start;
        let slot = self.slot_for(key, start)?;
        let wanted = requested_devices(name, &args);
        let mut runner = slot.lock().unwrap();
        // The shutdown handler may have already closed this slot while an
        // earlier call held it. Never boot a guest into a detached slot.
        self.check_running()?;
        // A stop and a start can finish before a queued call gets this lock.
        // Check before the gate, automatic resume, and even a read or stop.
        if let Some(expected) = expected {
            let current = self
                .session_id(key)
                .ok_or_else(|| tool_error::no_session(key))?;
            if expected != current {
                return Err(tool_error::preflight("SESSION_CHANGED", format!(
                    "target {key:?} now has session {current}, expected {expected}. Refresh sessions before retrying"
                )));
            }
        }
        if start && runner.engine().is_none() {
            // A new session: Keep awake, the idle mark and manual control of
            // an earlier session on this name never carry over.
            self.watch().begin_session(key);
        }
        let mut result = self.run(&mut runner, key, name, args, &wanted, gate);
        if let Ok(reply) = &result {
            if start && runner.engine().is_some() {
                let devices = devices::started_devices(&runner, &wanted, reply);
                // A late conflict only detaches a device this runner did not start.
                if let Err(conflict) = self.register(key, devices) {
                    let _ = runner.close();
                    result = Err(conflict);
                }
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
            } else if start && result.is_ok() {
                if let Some(session) = watch.sessions.get_mut(key) {
                    session.profile = Arc::new(runner.profile_source());
                }
            }
        }
        drop(runner);
        if empty {
            let mut slots = self.slots.lock().unwrap();
            if remove_unused(&mut slots, key, &slot) {
                // `keep_awake` may have set its flag while this call still
                // held the runner. Without the slot, nothing is live.
                self.watch().end_session(key);
            }
        }
        result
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
            Access::Act if tool_kind(name) == ToolKind::Start => {
                context::reserving(self, target, || runner.call(name, args))
            }
            Access::Act if tool_kind(name).resumes(name, &args) => {
                self.waking(target, runner, |runner| runner.call(name, args))
            }
            Access::Act => runner.call(name, args),
            Access::Watch => runner.observe(name, args),
        }
    }

    /// Runs work that resumes `target`. Its idle mark goes first, so `sessions`
    /// does not call the device asleep for as long as this work holds it.
    fn waking<T>(
        &self,
        target: &str,
        runner: &mut Runner,
        work: impl FnOnce(&mut Runner) -> T,
    ) -> T {
        let asleep = self.watch().asleep.remove(target);
        let result = work(runner);
        // It can fail before it resumes the device.
        if asleep && runner.is_paused() {
            self.watch().asleep.insert(target.to_owned());
        }
        result
    }
}
