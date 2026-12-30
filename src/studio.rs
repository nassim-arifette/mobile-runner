//! Studio coordinates a single fleet shared by the browser and MCP clients.
//! Both entry points admit calls through the same desk. A ticket records the
//! result and rechecks manual control after acquiring the device lock.

mod client;
mod http;
mod links;
mod metadata;
mod preferences;
#[cfg(test)]
mod tests;

pub use client::Client;
pub use http::Studio;
pub use links::{forget_link, LinkGuard};
pub(crate) use metadata::{redact, step_label};

use crate::{
    actions::Reply,
    fleet::{Access, Fleet, Gate, InUse},
};
use anyhow::Result;
use metadata::{clip, mask_secret, outcome, Coords, Info};
use serde::Serialize;
use serde_json::{json, Value};
use std::{
    collections::{BTreeMap, VecDeque},
    sync::{atomic::AtomicUsize, Arc, Mutex, MutexGuard, OnceLock, PoisonError},
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

/// Studio's page, served by `GET /`.
const PAGE: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/studio.html"));

const TEXT: &str = "text/plain; charset=utf-8";

const BOOT_QUEUE: usize = 8;

/// Events kept for `GET /activity`. The oldest is dropped first.
const ACTIVITY_MAX: usize = 200;
/// `agents` lists the actors seen within this window.
const AGENT_WINDOW: Duration = Duration::from_secs(10 * 60);
/// Actors remembered at once. The least recently seen is forgotten first.
const AGENTS_MAX: usize = 32;
/// Calls listed under `running` at once.
const RUNNING_MAX: usize = 64;
/// Targets under manual control at once, the fleet's session limit.
const HOLDS_MAX: usize = 64;
/// Manual control ends by itself after this long.
const HOLD_TTL: Duration = Duration::from_secs(30 * 60);
const SUMMARY_MAX: usize = 160;
const ERROR_MAX: usize = 200;
/// The actor of calls from Studio's own page, which sends no `X-Mobile-Actor`.
const STUDIO: &str = "studio";

/// The running Studio in this process, for an MCP server started with
/// `mcp --studio`. Unset in every other mode.
static LOCAL: OnceLock<Arc<Desk>> = OnceLock::new();

pub(crate) fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| u64::try_from(d.as_millis()).unwrap_or(u64::MAX))
}

/// A call refused because of manual control. `/call` and `/upload` answer
/// it with 409, as a refusal at admission.
#[derive(Debug)]
struct Refusal(String);

impl std::fmt::Display for Refusal {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for Refusal {}

fn is_false(value: &bool) -> bool {
    !value
}

/// One target as `target`, several as `targets`, none as neither.
fn split_targets(targets: &[String]) -> (Option<String>, Vec<String>) {
    match targets {
        [one] => (Some(one.clone()), vec![]),
        _ => (None, targets.to_vec()),
    }
}

#[derive(Serialize)]
struct Event {
    id: u64,
    ts_ms: u64,
    actor: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    target: Option<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    targets: Vec<String>,
    tool: String,
    summary: String,
    #[serde(flatten)]
    coords: Coords,
    ok: bool,
    duration_ms: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    error: Option<String>,
    #[serde(skip_serializing_if = "is_false")]
    read_only: bool,
    #[serde(skip_serializing_if = "is_false")]
    blocked: bool,
}

impl Event {
    fn new(actor: &str, info: &Info) -> Self {
        let (target, targets) = split_targets(&info.shown);
        Self {
            id: 0,
            ts_ms: now_ms(),
            actor: actor.to_owned(),
            target,
            targets,
            tool: info.tool.clone(),
            summary: info.summary.clone(),
            coords: info.coords,
            ok: true,
            duration_ms: 0,
            error: None,
            read_only: info.read_only,
            blocked: false,
        }
    }

    /// A change of manual control, made in Studio or by expiry, or a session
    /// that Studio saw end. `target` is shown as it is, see `Board::shown`.
    fn control(target: String, summary: String) -> Self {
        Self {
            id: 0,
            ts_ms: now_ms(),
            actor: STUDIO.into(),
            target: Some(target),
            targets: vec![],
            tool: "control".into(),
            summary: clip(&redact(&summary), SUMMARY_MAX),
            coords: Coords::default(),
            ok: true,
            duration_ms: 0,
            error: None,
            read_only: false,
            blocked: false,
        }
    }
}

/// A call in progress, listed under `running`.
#[derive(Serialize)]
struct Running {
    actor: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    target: Option<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    targets: Vec<String>,
    tool: String,
    summary: String,
    since_ms: u64,
}

struct Seen {
    last: Instant,
    last_ms: u64,
    calls: u64,
    /// Orders actors by their latest request, even within one millisecond.
    order: u64,
}

struct Hold {
    since: Instant,
    since_ms: u64,
    /// The session of the target when it was taken over. The hold ends with
    /// it, also when a new session starts under the same name.
    session: Option<u64>,
}

#[derive(Default)]
struct Board {
    events: VecDeque<Event>,
    /// The id of the newest event. Ids have no gaps.
    last_id: u64,
    agents: BTreeMap<String, Seen>,
    sightings: u64,
    running: BTreeMap<u64, Running>,
    flights: u64,
    holds: BTreeMap<String, Hold>,
    /// The session token, lowercase, masked in the target names that events,
    /// `running` and the boot list show. Empty when unknown, as in tests.
    secret: String,
}

impl Board {
    /// A target name as shown, with the session token masked in any case.
    fn shown(&self, target: &str) -> String {
        mask_secret(target, &self.secret)
    }

    /// Records a `control` event on `target`, a session's name.
    fn push_control(&mut self, target: &str, summary: String) {
        let event = Event::control(self.shown(target), summary);
        self.push(event);
    }

    fn push(&mut self, mut event: Event) {
        self.last_id += 1;
        event.id = self.last_id;
        if self.events.len() == ACTIVITY_MAX {
            self.events.pop_front();
        }
        self.events.push_back(event);
    }

    fn see(&mut self, actor: &str, now: Instant, call: bool) {
        if !self.agents.contains_key(actor) && self.agents.len() >= AGENTS_MAX {
            let oldest = self
                .agents
                .iter()
                .min_by_key(|(_, seen)| seen.order)
                .map(|(name, _)| name.clone());
            if let Some(oldest) = oldest {
                self.agents.remove(&oldest);
            }
        }
        self.sightings += 1;
        let seen = self.agents.entry(actor.to_owned()).or_insert(Seen {
            last: now,
            last_ms: 0,
            calls: 0,
            order: 0,
        });
        seen.last = now;
        seen.last_ms = now_ms();
        seen.calls += u64::from(call);
        seen.order = self.sightings;
    }

    /// Ends holds that are 30 minutes old, or whose session ended: the
    /// target has no session, or a new one. Records each in the feed.
    fn prune_holds(&mut self, now: Instant, fleet: &dyn Sessions) {
        let mut ended = Vec::new();
        self.holds.retain(|target, hold| {
            let expired = now.saturating_duration_since(hold.since) >= HOLD_TTL;
            let keep = !expired && fleet.live(target) && fleet.session_id(target) == hold.session;
            if !keep {
                ended.push((target.clone(), expired));
            }
            keep
        });
        for (target, expired) in ended {
            let summary = if expired {
                format!("Handed {target} back automatically after 30 minutes")
            } else {
                format!("Released {target} because its session ended")
            };
            self.push_control(&target, summary);
        }
    }

    fn held(&self) -> Value {
        let ttl = HOLD_TTL.as_millis() as u64;
        let held: Vec<Value> = self
            .holds
            .iter()
            .map(|(target, hold)| {
                json!({"target": target, "since_ms": hold.since_ms, "expires_ms": hold.since_ms + ttl})
            })
            .collect();
        json!({ "held": held })
    }
}

/// What the desk reads from the fleet. Tests substitute fakes.
trait Sessions: Send + Sync {
    /// Whether `target` has a session as `sessions` lists it, Busy included.
    /// Manual control ends with the session.
    fn live(&self, target: &str) -> bool;
    /// The devices `target` drives, named as by `fleet::requested_devices`.
    /// Manual control covers every target that drives a held device.
    fn devices(&self, target: &str) -> Vec<String>;
    /// The number of the session `target` has now. Manual control ends when
    /// it changes.
    fn session_id(&self, target: &str) -> Option<u64>;
    /// Targets whose session ended since the last read because their device
    /// was gone for good, see `Fleet::take_ended`.
    fn take_ended(&self) -> Vec<String> {
        Vec::new()
    }
    /// Wakes the x86Sim device `phone` and keeps it awake until the result
    /// drops, see `Fleet::use_phone`.
    fn use_phone(&self, _phone: Option<&str>) -> Option<InUse> {
        None
    }
}

impl Sessions for Fleet {
    fn live(&self, target: &str) -> bool {
        self.has_session(target)
    }
    fn devices(&self, target: &str) -> Vec<String> {
        Fleet::devices(self, target)
    }
    fn session_id(&self, target: &str) -> Option<u64> {
        Fleet::session_id(self, target)
    }
    fn take_ended(&self) -> Vec<String> {
        Fleet::take_ended(self)
    }
    fn use_phone(&self, phone: Option<&str>) -> Option<InUse> {
        Fleet::use_phone(self, phone)
    }
}

/// Sessions from a closure, with no known device.
#[cfg(test)]
struct Live(Box<dyn Fn(&str) -> bool + Send + Sync>);

#[cfg(test)]
impl Sessions for Live {
    fn live(&self, target: &str) -> bool {
        (self.0)(target)
    }
    fn devices(&self, _: &str) -> Vec<String> {
        vec![]
    }
    fn session_id(&self, _: &str) -> Option<u64> {
        None
    }
}

/// The refusal of an agent's call on `target` while `holder`, which is
/// `target` itself or drives the same device, is under manual control.
/// `paused`: the call only reads, but the person paused the device.
fn held_message(target: &str, holder: &str, paused: bool) -> String {
    let state = if paused {
        "paused under manual control in Studio. Retry after the user resumes it or hands it back."
    } else {
        "under manual control in Studio. Retry after the user hands it back."
    };
    if target == holder {
        format!("{target} is {state}")
    } else {
        format!("{target} uses the same device as {holder}, which is {state}")
    }
}

/// Recent /call activity, the targets under manual control and the boot
/// queue. Shared by every Studio route and, with `mcp --studio`, the MCP
/// server in-process.
struct Desk {
    fleet: Box<dyn Sessions>,
    x86sim: crate::x86sim::Bridge,
    previews: http::PreviewPool,
    board: Mutex<Board>,
    line: Mutex<BootLine>,
    /// Admitted background requests, including preview and profiling jobs.
    calls: AtomicUsize,
}

/// Android boots that `/call` handed to Studio's boot queue, for `GET /host`.
/// Bounded by the queue: at most `BOOT_QUEUE` waiting plus the requests being
/// handed over, and one running boot per worker.
#[derive(Default)]
struct BootLine {
    next: u64,
    /// Oldest first, with the targets each boot starts.
    queued: VecDeque<(u64, Vec<String>)>,
    running: BTreeMap<u64, Vec<String>>,
}

/// One boot in Studio's queue. A worker calls `start` when it takes it.
/// Dropping it, started or not, removes it from the queue and from `running`.
struct Boot {
    desk: Arc<Desk>,
    id: u64,
}

impl Boot {
    fn start(&self) {
        let mut line = self.desk.line();
        if let Some(at) = line.queued.iter().position(|(id, _)| *id == self.id) {
            let (id, targets) = line.queued.remove(at).unwrap();
            line.running.insert(id, targets);
        }
    }
}

impl Drop for Boot {
    fn drop(&mut self) {
        let mut line = self.desk.line();
        line.queued.retain(|(id, _)| *id != self.id);
        line.running.remove(&self.id);
    }
}

impl Desk {
    fn new(fleet: Fleet) -> Self {
        Self::with_sessions(Box::new(fleet))
    }

    fn with_sessions(fleet: Box<dyn Sessions>) -> Self {
        Self {
            fleet,
            x86sim: Default::default(),
            previews: Default::default(),
            board: Mutex::default(),
            line: Mutex::default(),
            calls: AtomicUsize::new(0),
        }
    }

    /// Masks `token`, the session token, in the target names the desk shows.
    fn with_secret(mut self, token: &str) -> Self {
        let board = self.board.get_mut().unwrap_or_else(PoisonError::into_inner);
        board.secret = token.to_ascii_lowercase();
        self
    }

    #[cfg(test)]
    fn with_live(live: Box<dyn Fn(&str) -> bool + Send + Sync>) -> Self {
        Self::with_sessions(Box::new(Live(live)))
    }

    fn live(&self, target: &str) -> bool {
        self.fleet.live(target)
    }

    /// The target under manual control that a call on `target` would act
    /// on: `target` itself, or a held target that drives a device that
    /// `target` drives or that `wanted`, an attach call, asks for. A vphone
    /// counts as its QMP endpoint and as its guest channel.
    fn holder(&self, board: &Board, target: &str, wanted: &[String]) -> Option<String> {
        if board.holds.contains_key(target) {
            return Some(target.to_owned());
        }
        let mut devices = self.fleet.devices(target);
        devices.extend_from_slice(wanted);
        if devices.is_empty() {
            return None;
        }
        board
            .holds
            .keys()
            .find(|held| self.fleet.devices(held).iter().any(|d| devices.contains(d)))
            .cloned()
    }

    fn board(&self) -> MutexGuard<'_, Board> {
        self.board.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn line(&self) -> MutexGuard<'_, BootLine> {
        self.line.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Records a boot as queued, before it is sent to a worker, so the worker
    /// always finds it.
    fn enqueue(self: &Arc<Self>, targets: Vec<String>) -> Boot {
        let mut line = self.line();
        line.next += 1;
        let id = line.next;
        line.queued.push_back((id, targets));
        Boot {
            desk: self.clone(),
            id,
        }
    }

    /// `boot` in `GET /host`. A pair lists both targets, Android first.
    fn boot_status(&self, limit: usize) -> Value {
        let line = self.line();
        let queued: Vec<&String> = line.queued.iter().flat_map(|(_, t)| t).collect();
        let running: Vec<&String> = line.running.values().flatten().collect();
        json!({
            "limit": limit,
            "queue_max": BOOT_QUEUE,
            "running": line.running.len(),
            "running_targets": running,
            "queued": queued,
        })
    }

    /// Starts recording a call. `actor` is `None` for Studio's own page.
    /// Refuses, and records, an agent's call that would act on a target under
    /// manual control, or on its device under another name. Studio's own
    /// calls and read-only tools pass here. `Ticket::gate` checks again once
    /// the call holds the device.
    fn admit(self: &Arc<Self>, actor: Option<String>, mut info: Info) -> Result<Ticket, String> {
        let now = Instant::now();
        let mut board = self.board();
        info.shown = info.shown.iter().map(|t| board.shown(t)).collect();
        if let Some(actor) = &actor {
            board.see(actor, now, true);
            if !info.read_only && !info.targets.is_empty() && !board.holds.is_empty() {
                board.prune_holds(now, &*self.fleet);
                let held = info.targets.iter().find_map(|target| {
                    let holder = self.holder(&board, target, &info.devices)?;
                    Some(held_message(target, &holder, false))
                });
                if let Some(message) = held {
                    let mut event = Event::new(actor, &info);
                    event.ok = false;
                    event.blocked = true;
                    event.error = Some(clip(&redact(&message), ERROR_MAX));
                    board.push(event);
                    return Err(message);
                }
            }
        }
        let flight = (!info.quiet && board.running.len() < RUNNING_MAX).then(|| {
            board.flights += 1;
            let (target, targets) = split_targets(&info.shown);
            let running = Running {
                actor: actor.as_deref().unwrap_or(STUDIO).to_owned(),
                target,
                targets,
                tool: info.tool.clone(),
                summary: info.summary.clone(),
                since_ms: now_ms(),
            };
            let id = board.flights;
            board.running.insert(id, running);
            id
        });
        drop(board);
        Ok(Ticket {
            desk: self.clone(),
            actor,
            info,
            started: now,
            flight,
        })
    }

    /// Runs once an agent's call holds the runner of `target`, before the
    /// call touches the device. The call may have waited there behind another
    /// call, so the person may have taken the target over since `admit`. A
    /// read-only call on a held target only watches: it may not wake a device
    /// the person paused, and it does not count as activity. `wanted` are
    /// the devices an attach call asks for, as at admission.
    fn recheck(
        &self,
        target: &str,
        read_only: bool,
        paused: bool,
        wanted: &[String],
    ) -> Result<Access> {
        let mut board = self.board();
        if board.holds.is_empty() {
            return Ok(Access::Act);
        }
        board.prune_holds(Instant::now(), &*self.fleet);
        let Some(holder) = self.holder(&board, target, wanted) else {
            return Ok(Access::Act);
        };
        match (read_only, paused) {
            (true, false) => Ok(Access::Watch),
            (true, true) => Err(Refusal(held_message(target, &holder, true)).into()),
            (false, _) => Err(Refusal(held_message(target, &holder, false)).into()),
        }
    }

    /// `owner: "human"` holds a target that has a session, or renews the
    /// hold. `owner: "agent"` releases it. Releasing is idempotent.
    fn control(&self, target: &str, human: bool) -> Result<(), String> {
        let now = Instant::now();
        let mut board = self.board();
        board.prune_holds(now, &*self.fleet);
        if !human {
            if board.holds.remove(target).is_some() {
                board.push_control(target, format!("Handed {target} back"));
            }
            return Ok(());
        }
        if !self.live(target) {
            return Err(format!("{target} has no session"));
        }
        if !board.holds.contains_key(target) && board.holds.len() >= HOLDS_MAX {
            return Err("too many devices are under manual control".into());
        }
        let hold = Hold {
            since: now,
            since_ms: now_ms(),
            session: self.fleet.session_id(target),
        };
        if board.holds.insert(target.to_owned(), hold).is_none() {
            board.push_control(target, format!("Took over {target}"));
        }
        Ok(())
    }

    fn held(&self) -> Value {
        self.held_at(Instant::now())
    }

    fn held_at(&self, now: Instant) -> Value {
        let mut board = self.board();
        board.prune_holds(now, &*self.fleet);
        board.held()
    }

    fn activity(&self, since: u64, limit: usize) -> Value {
        self.activity_at(since, limit, Instant::now())
    }

    /// The newest `limit` events after `since`, oldest first. A `since` past
    /// the newest id (Studio restarted) reads as 0.
    fn activity_at(&self, since: u64, limit: usize, now: Instant) -> Value {
        let mut board = self.board();
        if !board.holds.is_empty() {
            board.prune_holds(now, &*self.fleet);
        }
        let since = if since > board.last_id { 0 } else { since };
        let newer = board.events.iter().filter(|e| e.id > since).count();
        let events: Vec<&Event> = board
            .events
            .iter()
            .skip(board.events.len() - newer.min(limit))
            .collect();
        let truncated = board.last_id - since > events.len() as u64;
        // An actor with a call in progress is connected and counts as seen now.
        let busy = |actor: &str| board.running.values().any(|r| r.actor == actor);
        let mut agents: Vec<((bool, u64), Value)> = board
            .agents
            .iter()
            .filter_map(|(actor, seen)| {
                let busy = busy(actor);
                let recent = now.saturating_duration_since(seen.last) < AGENT_WINDOW;
                let last_seen_ms = if busy { now_ms() } else { seen.last_ms };
                (busy || recent).then(|| {
                    let row =
                        json!({"actor": actor, "last_seen_ms": last_seen_ms, "calls": seen.calls});
                    ((busy, seen.order), row)
                })
            })
            .collect();
        // Most recent first.
        agents.sort_by_key(|(order, _)| std::cmp::Reverse(*order));
        let agents: Vec<Value> = agents.into_iter().map(|(_, row)| row).collect();
        let running: Vec<&Running> = board.running.values().collect();
        json!({
            "events": events,
            "next": board.last_id,
            "truncated": truncated,
            "agents": agents,
            "running": running,
            "now_ms": now_ms(),
        })
    }
}

/// One admitted call. `finish` records its event. Dropping it, finished or
/// not, removes it from `running`.
struct Ticket {
    desk: Arc<Desk>,
    actor: Option<String>,
    info: Info,
    started: Instant,
    flight: Option<u64>,
}

impl Ticket {
    /// The check that the fleet runs once an agent's call holds each target's
    /// runner, see `Desk::recheck`. Studio's own calls have none.
    fn gate(&self) -> Option<Arc<Gate>> {
        self.actor.as_ref()?;
        let (desk, read_only) = (self.desk.clone(), self.info.read_only);
        let wanted = self.info.devices.clone();
        Some(Arc::new(move |target: &str, paused: bool| {
            desk.recheck(target, read_only, paused, &wanted)
        }))
    }

    /// Records the outcome and returns the result. A `sessions` reply gains
    /// `"held_by_human": true` on each target under manual control.
    fn finish(self, result: Result<Reply>) -> Result<Reply> {
        let duration = self.started.elapsed().as_millis();
        // Refused by the gate, after waiting for the device.
        let refusal = match &result {
            Err(e) if e.is::<Refusal>() => Some(clip(&redact(&e.to_string()), ERROR_MAX)),
            _ => None,
        };
        let blocked = refusal.is_some();
        let (ok, error) = match refusal {
            Some(message) => (false, Some(message)),
            None => outcome(&self.info, &result),
        };
        let mut board = self.desk.board();
        if let Some(actor) = &self.actor {
            board.see(actor, Instant::now(), false);
        }
        // Sessions that a call ended because their emulator had exited, such
        // as a start that took its port. Usually this call, or one that ran
        // at the same time.
        for target in self.desk.fleet.take_ended() {
            let summary = format!("Ended {target} because its emulator exited");
            board.push_control(&target, summary);
        }
        if !self.info.quiet {
            let mut event = Event::new(self.actor.as_deref().unwrap_or(STUDIO), &self.info);
            event.ok = ok;
            event.duration_ms = u64::try_from(duration).unwrap_or(u64::MAX);
            event.blocked = blocked;
            event.error = error;
            board.push(event);
        }
        // The call may have ended the session of a held target, such as a
        // `stop` from the page. Its hold ends now, before a new session can
        // start under the same name.
        if !board.holds.is_empty() {
            board.prune_holds(Instant::now(), &*self.desk.fleet);
        }
        let result = match result {
            Ok(Reply::Text(text)) if self.info.tool == "sessions" && !board.holds.is_empty() => {
                Ok(Reply::Text(mark_held(text, &board.holds)))
            }
            other => other,
        };
        drop(board);
        result
    }
}

impl Drop for Ticket {
    fn drop(&mut self) {
        if let Some(id) = self.flight {
            self.desk.board().running.remove(&id);
        }
    }
}

/// Adds `"held_by_human": true` to each `sessions` row whose target is held.
fn mark_held(text: String, holds: &BTreeMap<String, Hold>) -> String {
    let Ok(Value::Array(mut rows)) = serde_json::from_str::<Value>(&text) else {
        return text;
    };
    for row in &mut rows {
        if row["target"]
            .as_str()
            .is_some_and(|t| holds.contains_key(t))
        {
            row["held_by_human"] = Value::Bool(true);
        }
    }
    Value::Array(rows).to_string()
}

/// Runs a call from an MCP server in this process (`mcp --studio`) through
/// the running Studio's feed and manual control, as `/call` does for joined
/// agents. Without a Studio in this process it only calls through.
pub fn observe(
    name: &str,
    args: Value,
    call: impl FnOnce(&str, Value) -> Result<Reply>,
) -> Result<Reply> {
    let Some(desk) = LOCAL.get() else {
        return call(name, args);
    };
    // `mcp::actor` is redacted before it is clipped, like an
    // `X-Mobile-Actor` header: the client's name may hold a secret too.
    let actor = crate::mcp::actor().unwrap_or("mcp").to_owned();
    match desk.admit(Some(actor), Info::new(name, &args)) {
        Ok(ticket) => {
            // `call` runs the fleet on this thread, so the gate reaches it.
            let gate = ticket.gate();
            ticket.finish(crate::fleet::gated(gate, || call(name, args)))
        }
        Err(refusal) => Err(Refusal(refusal).into()),
    }
}

pub(crate) fn refused(error: &anyhow::Error) -> bool {
    error.is::<Refusal>()
}
