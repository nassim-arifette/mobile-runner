//! Session discovery, previews and idle management. These paths must not
//! queue behind a runner executing a matrix or booting a device.

use super::{lock_watch, phone_key, valid_target, Capabilities, Fleet, Slots, Watch, MAX_TARGETS};
use crate::actions::Runner;
use anyhow::Result;
use serde_json::{json, Value};
use std::{
    collections::{BTreeMap, BTreeSet},
    sync::{Arc, Mutex, TryLockError},
    time::{Duration, Instant},
};

#[derive(serde::Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub(super) struct Sessions {
    /// Include supported tools, engine restrictions and action discovery hints.
    /// This reads only local session metadata and never wakes a device.
    #[serde(default)]
    pub(super) capabilities: bool,
    /// Target names mapped to their current session numbers. Include performance
    /// only on these rows. An unavailable reading is not a zero. Omit for
    /// fast discovery without host or x86Sim counter sampling.
    measure: Option<BTreeMap<String, u64>>,
}

/// Opaque session numbers are the only identifiers accepted by group uploads.
/// No engine means this session is busy and cannot accept a new upload.
pub(crate) struct UploadSession {
    pub(crate) target: String,
    pub(crate) engine: Option<&'static str>,
}

/// Work on the device of a session that does not go through the session, such
/// as a tool of Studio's x86Sim panel. The idle monitor leaves the device
/// awake until this drops. Then its idle time starts again.
pub(crate) struct InUse {
    watch: Arc<Mutex<Watch>>,
    pub(super) target: String,
    session: u64,
}

impl Drop for InUse {
    fn drop(&mut self) {
        let mut watch = lock_watch(&self.watch);
        // A new session under this name knows nothing of this work.
        if let Some(session) = watch
            .sessions
            .get_mut(&self.target)
            .filter(|session| session.id == self.session)
        {
            session.uses -= 1;
            session.last_use = Some(Instant::now());
        }
    }
}

/// Whether a slot is a session as `sessions` lists it: it has a device, or a
/// call such as a boot holds it. Never waits for a busy runner.
fn live(slot: &Mutex<Runner>) -> bool {
    match slot.try_lock() {
        Ok(runner) => runner.engine().is_some(),
        Err(_) => true,
    }
}

/// Snapshot the device fields together, then release the runner before
/// serializing the row or reading progress. A busy runner is still live.
#[derive(Default)]
struct SessionView {
    engine: &'static str,
    detail: Option<String>,
    serial: Option<String>,
    paused: bool,
    profile: Option<String>,
    screen_ready: Option<bool>,
    disposable: bool,
    attached: bool,
    exited: bool,
    can_trim_memory: bool,
}

impl SessionView {
    fn read(slot: &Mutex<Runner>) -> Option<Self> {
        let Ok(mut runner) = slot.try_lock() else {
            return Some(Self {
                engine: "Busy",
                ..Self::default()
            });
        };
        Some(Self {
            engine: runner.engine()?,
            detail: runner.detail(),
            serial: runner.serial(),
            paused: runner.is_paused(),
            profile: runner.profile_id().map(str::to_owned),
            screen_ready: runner.screen_ready(),
            disposable: runner.is_disposable_vphone(),
            attached: runner.attached_android(),
            // Only polls a local child handle. No ADB request or device wake.
            exited: runner.device_gone(),
            can_trim_memory: runner.can_trim_memory(),
        })
    }

    fn row(self, name: &str, watch: &Watch, capabilities: bool) -> Value {
        let mut row = json!({
            "target": name,
            "engine": self.engine,
            "detail": self.detail,
            "serial": self.serial,
            "paused": self.paused,
            "profile": self.profile,
        });
        if let Some(ready) = self.screen_ready {
            row["screen_ready"] = json!(ready);
        }
        if watch.farm.contains(name) {
            row["farm_reserved"] = json!(true);
        }
        if self.disposable {
            row["disposable"] = json!(true);
        }
        if self.can_trim_memory {
            row["can_trim_memory"] = json!(true);
        }
        // Stop leaves an attached Android device running.
        if self.attached {
            row["attached"] = json!(true);
        }
        // A new device under this name has a new number, also while Busy.
        if let Some(session) = watch.sessions.get(name) {
            row["session"] = json!(session.id);
        }
        if capabilities {
            row["capabilities"] =
                Capabilities::new(self.engine, self.serial.as_deref(), watch.has_guest(name))
                    .describe();
        }
        // A busy device cannot tell. Its idle mark goes as soon as a call
        // starts to wake it.
        watch.annotate(&mut row, name, self.paused || self.engine == "Busy");
        row
    }
}

/// Seconds without a call before the idle monitor pauses a device, from
/// `MOBILE_IDLE_PAUSE_SECS`. Defaults to 20. With 0 only live groups that
/// choose their own delay are paused.
pub fn idle_pause_secs() -> u64 {
    std::env::var("MOBILE_IDLE_PAUSE_SECS")
        .ok()
        .and_then(|s| s.parse().ok())
        .unwrap_or(20)
}

/// Longest refusal kept for a `sessions` row.
const REFUSAL_CHARS: usize = 300;

/// One pass of the idle monitor. Skips targets kept awake or in use and busy
/// runners, and marks each target that `pause` put to sleep within its idle
/// limit. Keep awake turned on, or a use begun, while `pause` ran wins: `wake`
/// resumes that device, which gets no mark.
pub(super) fn sweep(
    slots: &Slots,
    watch: &Mutex<Watch>,
    default: Option<Duration>,
    mut pause: impl FnMut(&str, &mut Runner, Duration) -> Result<bool>,
    mut wake: impl FnMut(&mut Runner),
) {
    // Never hold the fleet lock over ADB or QMP I/O. Nor a slot before its
    // turn: the name of a device stopped meanwhile must be free at once.
    let slots: Vec<_> = slots
        .lock()
        .unwrap()
        .iter()
        .map(|(name, slot)| (name.clone(), Arc::downgrade(slot)))
        .collect();
    for (name, slot) in slots {
        let Some(slot) = slot.upgrade() else {
            continue;
        };
        let Ok(mut runner) = slot.try_lock() else {
            continue;
        };
        // Checked once the runner is held, so a flag set before this point
        // always prevents the pause.
        let Some(limit) = lock_watch(watch).idle_limit(&name, default) else {
            continue;
        };
        let refusal = match pause(&name, &mut runner, limit) {
            Ok(false) => continue,
            Ok(true) => None,
            Err(error) => Some(format!("{error:#}").chars().take(REFUSAL_CHARS).collect()),
        };
        let refused = refusal.is_some();
        // Marked under the runner lock, so a call that resumes the device
        // next always clears it afterwards. `keep_awake` and `use_phone` set
        // theirs under the watch lock, so each sees this mark or is seen here.
        let mut w = lock_watch(watch);
        // A group asked for its delay, so its caller can see why nothing sleeps.
        if let Some(session) = w.sessions.get_mut(&name) {
            session.idle_refusal = refusal.filter(|_| session.idle_pause.is_some());
        }
        if refused {
            continue;
        }
        if w.stays_awake(&name) {
            drop(w);
            wake(&mut runner);
        } else {
            w.asleep.insert(name);
        }
    }
}

impl Fleet {
    /// Pauses idle devices in the background. A live group can choose a delay
    /// of its own, also with `MOBILE_IDLE_PAUSE_SECS=0`. `keep_stills` keeps
    /// the last screen of each sleeping device for Studio.
    pub fn monitor_idle(&self, keep_stills: bool) {
        let default = Some(Duration::from_secs(idle_pause_secs())).filter(|d| !d.is_zero());
        let (sessions, watch) = (Arc::downgrade(&self.slots), Arc::downgrade(&self.watch));
        std::thread::spawn(move || loop {
            std::thread::sleep(Duration::from_secs(1));
            let (Some(sessions), Some(watch)) = (sessions.upgrade(), watch.upgrade()) else {
                break;
            };
            sweep(
                &sessions,
                &watch,
                default,
                |_, runner, limit| runner.pause_if_idle(limit, keep_stills),
                |runner| {
                    let _ = runner.resume_if_paused();
                },
            );
        });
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
        let slots = self.slots.lock().unwrap();
        let mut watch = self.watch();
        if on && watch.farm.contains(target) {
            return Err("temporary devices stop after their test".into());
        }
        if on && !slots.get(target).is_some_and(|slot| live(slot)) {
            return Err(format!("{target} has no session"));
        }
        if on {
            if !watch.awake.contains(target) && watch.awake.len() >= MAX_TARGETS {
                return Err("too many devices are kept awake".into());
            }
            watch.awake.insert(target.to_owned());
        } else {
            watch.awake.remove(target);
        }
        Ok(watch.awake.iter().cloned().collect())
    }

    /// Marks the session that drives the x86Sim device `phone` as in use, and
    /// wakes the device if the idle monitor put it to sleep. A device that a
    /// person paused stays paused. Without a name, x86Sim takes the only
    /// running device, so this takes the only session. `None` without one.
    pub(crate) fn use_phone(&self, phone: Option<&str>) -> Option<InUse> {
        let key = phone_key(phone.unwrap_or_default());
        let drives = |device: &String| match phone {
            Some(_) => *device == key,
            None => device.starts_with(&key),
        };
        let in_use = {
            let mut watch = self.watch();
            let mut owners = watch
                .devices
                .iter()
                .filter(|(_, devices)| devices.iter().any(drives))
                .map(|(target, _)| target.clone());
            let target = owners.next().filter(|_| owners.next().is_none())?;
            let session = watch.sessions.get_mut(&target)?;
            session.uses += 1;
            InUse {
                watch: self.watch.clone(),
                session: session.id,
                target,
            }
        };
        let target = &in_use.target;
        let slot = self.slots.lock().unwrap().get(target).cloned();
        while self.watch().asleep.contains(target) {
            match slot.as_ref().map(|slot| slot.try_lock()) {
                Some(Ok(mut runner)) => {
                    // Without its device, a tool fails with a better reason.
                    // Some tools need none, such as a new start.
                    let _ = self.waking(target, &mut runner, Runner::resume_if_paused);
                    break;
                }
                // Studio reads the last screen of a sleeping device under the
                // same lock. Any call that wakes the device removes the mark.
                Some(Err(TryLockError::WouldBlock)) => {
                    std::thread::sleep(Duration::from_millis(10));
                }
                _ => break,
            }
        }
        Some(in_use)
    }

    pub fn preview_since(
        &self,
        target: &str,
        live: bool,
        max_width: Option<u32>,
        previous: Option<&str>,
    ) -> Result<Option<crate::capture::Frame>> {
        self.with_preview(target, |runner| {
            runner.preview_since(live, max_width, previous)
        })
    }

    fn with_preview<T>(
        &self,
        target: &str,
        capture: impl FnOnce(&mut Runner) -> Result<T>,
    ) -> Result<Option<T>> {
        let slot = self.slots.lock().unwrap().get(target).cloned();
        let Some(slot) = slot else { return Ok(None) };
        let mut runner = {
            // Publish the reason for the busy slot atomically with taking
            // the lock. Never block on a runner while holding the watch.
            let mut watch = self.watch();
            if watch.farm.contains(target) {
                return Ok(None);
            }
            let Ok(runner) = slot.try_lock() else {
                return Ok(None);
            };
            let Some(session) = watch.sessions.get_mut(target) else {
                return Ok(None);
            };
            if runner.engine().is_none() || runner.is_paused() && !runner.has_still() {
                return Ok(None);
            }
            session.preview_engine = runner.engine();
            runner
        };
        let result = capture(&mut runner);
        let mut watch = self.watch();
        if let Some(session) = watch.sessions.get_mut(target) {
            session.preview_engine = None;
        }
        drop(runner);
        result.map(Some)
    }

    /// The HTTP dispatcher must never wait for a live preview. Only a
    /// preview may supply its engine while busy. Matrix preflight still
    /// locks each runner and verifies the session again after the upload.
    pub(crate) fn upload_sessions(&self) -> BTreeMap<u64, UploadSession> {
        let slots = self.slots.lock().unwrap();
        let watch = self.watch();
        watch
            .sessions
            .iter()
            .filter_map(|(name, session)| {
                let slot = slots.get(name)?;
                let engine = if watch.farm.contains(name)
                    || watch.progress.get(name).is_some_and(|p| p.running())
                {
                    None
                } else {
                    match slot.try_lock() {
                        Ok(runner) => runner.engine(),
                        Err(TryLockError::WouldBlock) => session.preview_engine,
                        Err(TryLockError::Poisoned(_)) => None,
                    }
                };
                Some((
                    session.id,
                    UploadSession {
                        target: name.clone(),
                        engine,
                    },
                ))
            })
            .collect()
    }

    #[cfg(test)]
    pub(super) fn sessions(&self) -> Value {
        self.session_rows(false)
    }

    pub(super) fn list_sessions(&self, options: Sessions) -> Result<Value> {
        let mut rows = self.session_rows(options.capabilities);
        let Some(selected) = options.measure else {
            return Ok(rows);
        };
        use crate::tool_error;
        if !(1..=MAX_TARGETS).contains(&selected.len()) {
            return Err(tool_error::invalid(format!(
                "measure requires 1–{MAX_TARGETS} sessions"
            )));
        }
        let changed = || {
            tool_error::preflight(
                "SESSION_CHANGED",
                "Selection changed. Refresh sessions before measuring",
            )
        };
        // Resolve every selection before sampling. The Arc refers to the source
        // captured at session start. Do not retain a fleet or device lock over I/O.
        let mut sources = Vec::with_capacity(selected.len());
        let devices = rows.as_array_mut().unwrap();
        for row in devices {
            let name = row["target"].as_str().unwrap();
            let Some(&expected) = selected.get(name) else {
                continue;
            };
            let (session, source) = self.profile_source(name).ok_or_else(changed)?;
            if session != expected || row["session"] != expected {
                return Err(changed());
            }
            sources.push((row, source));
        }
        if sources.len() != selected.len() {
            return Err(changed());
        }
        let readings = self
            .profiler
            .selected(sources.iter().map(|(_, source)| source.as_ref()));
        for ((row, _), reading) in sources.into_iter().zip(readings) {
            row["performance"] = json!(reading);
        }
        let watch = self.watch();
        if selected
            .iter()
            .any(|(name, expected)| watch.sessions.get(name).map(|s| s.id) != Some(*expected))
        {
            return Err(changed());
        }
        Ok(rows)
    }

    fn session_rows(&self, capabilities: bool) -> Value {
        let slots = self.slots.lock().unwrap();
        // Progress comes from the watch, so a runner locked by a matrix still
        // shows it. try_lock never waits while the watch is held.
        let mut watch = self.watch();
        watch.prune(Instant::now());
        let mut exited = Vec::new();
        let rows: Vec<Value> = slots
            .iter()
            .filter_map(|(name, slot)| {
                let view = SessionView::read(slot)?;
                // Only retire registered owners. A device group has its
                // own cleanup and must keep its reservations until it ends.
                if view.exited && watch.devices.contains_key(name) && !watch.farm.contains(name) {
                    exited.push(name.clone());
                    return None;
                }
                Some(view.row(name, &watch, capabilities))
            })
            .collect();
        // Keep-awake ends with the session, and marks never outlive a slot.
        let live: BTreeSet<&str> = rows.iter().filter_map(|r| r["target"].as_str()).collect();
        watch.awake.retain(|t| live.contains(t.as_str()));
        watch.asleep.retain(|t| slots.contains_key(t));
        watch.retain_slots(&slots);
        drop(watch);
        drop(slots);
        // Closing the device also releases its private files and port lease.
        self.end_exited_owners(exited);
        Value::Array(rows)
    }

    /// The number of the session `target` has now, or `None` without one.
    /// A target that loses its device and gets a new one has a new number.
    pub fn session_id(&self, target: &str) -> Option<u64> {
        self.watch().sessions.get(target).map(|s| s.id)
    }

    pub(crate) fn profile_source(
        &self,
        target: &str,
    ) -> Option<(u64, Arc<crate::profile::Source>)> {
        let watch = self.watch();
        let session = watch.sessions.get(target)?;
        Some((session.id, session.profile.clone()))
    }

    /// Sessions ended since the last read because the emulator exited.
    /// Studio records each in its feed.
    pub fn take_ended(&self) -> Vec<String> {
        std::mem::take(&mut self.watch().ended)
    }

    /// Whether `target` is listed by `sessions`: it has a device, or a call
    /// such as a boot holds it. Never waits for a busy runner.
    pub fn has_session(&self, target: &str) -> bool {
        let slots = self.slots.lock().unwrap();
        slots.get(target).is_some_and(|slot| live(slot))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn upload_resolution_distinguishes_previews_from_mutations_and_farm_reservations() {
        let fleet = Fleet::default();
        let name = "pixel-1";
        let slot = fleet.test_runner(name, Fleet::test_android("test-λ", false, false));
        let id = fleet.session_id(name).unwrap();
        let engine = || fleet.upload_sessions()[&id].engine;

        assert_eq!(engine(), Some("Android"));
        let error = fleet.with_preview::<()>(name, |_| {
            // The same lookup cannot wait on this capture's runner lock.
            assert_eq!(fleet.sessions()[0]["engine"], "Busy");
            assert_eq!(engine(), Some("Android"));
            assert!(fleet.with_preview(name, |_| Ok(())).unwrap().is_none());
            anyhow::bail!("capture failed")
        });
        assert!(error.is_err());
        {
            let _action = slot.lock().unwrap();
            assert_eq!(engine(), None);
        }
        assert_eq!(fleet.with_preview(name, |_| Ok(7)).unwrap(), Some(7));
        {
            let _action = slot.lock().unwrap();
            assert_eq!(engine(), None);
        }
        fleet.watch().farm.insert(name.to_owned());
        assert_eq!(engine(), None);
        assert!(fleet.with_preview(name, |_| Ok(())).unwrap().is_none());
        fleet.watch().begin_session(name);
        assert!(!fleet.upload_sessions().contains_key(&id));
    }
}
