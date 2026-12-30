
// ------------------------------------------------------------ agent activity (I2-2)
// GET /activity?since=<next> polls the runner while Studio is visible:
// the calls agents made (at most 200 kept, in memory only), the agents
// seen in the last 10 minutes and the calls running now. GET|POST
// /control is manual control: Take over pauses agents on one device,
// Hand back lets them in again (BACKEND-API.md). A runner without these
// routes answers 404: every agent feature stays hidden and the footer
// keeps "Ready to connect". Actor names, summaries and errors come from
// any token holder, so they are only ever set as text.
const ACTIVITY_MAX = 200;
// Polls: 300 ms while an agent works, so that a card shows what a call did
// right after it. 1.5 s while an agent is connected, a device is held or the
// Activity tab is open, 2 s otherwise (with sessions, as BACKEND-API.md asks);
// doubled after each failure up to 30 s.
const ACTIVITY_LIVE = 300;
const ACTIVITY_FAST = 1500;
const ACTIVITY_SLOW = 2000;
const ACTIVITY_MAX_DELAY = 30000;
// Agents work in bursts of short calls: the card keeps the banner (and
// Take over) this long after the agent's last call there.
const AGENT_LINGER_MS = 6000;
// Only calls this recent get a ghost cursor; older ones are history.
const GHOST_MAX_AGE_MS = 5000;
// A person still using a held device renews the hold in its last 10 minutes.
const HOLD_RENEW_MS = 10 * 60 * 1000;
const BLOCKED_NOTE_MS = 5000;
const reducedMotion = matchMedia("(prefers-reduced-motion: reduce)");
const ACTOR_NAMES = { mcp: "AI agent", run: "Test scenario", agent: "Unknown agent", studio: "You" };
const ACTIVITY_ICONS = {
  tap: "tap", tap_element: "tap", tap_and_observe: "tap", swipe: "swipe", scroll_until: "swipe", type_text: "keyboard",
  press_key: "keyboard", wait_for: "wait", wait_ready: "wait", screenshot: "camera", snapshot: "eye",
  source: "eye", logcat: "logs", device_logs: "logs", vphone_logs: "logs", install: "install",
  reload_app: "refresh", launch: "launch", run_matrix: "play", start_pair: "phone", start_android: "phone",
  start_ios: "phone", boot_vphone: "phone", attach_android: "plug", attach_vphone: "plug", connect_ios: "plug",
  stop: "stop", control: "hand", pause_device: "pause", pause_vphone: "pause", resume_device: "play",
  resume_vphone: "play", vphone_apps: "apps", app_status: "apps", vphone_unlock: "unlock", vphone_trim_services: "trim",
  vphone_top: "gauge", create_android_avd: "plus", delete_android_avd: "close", clone_vphone: "copy", clone_x86sim: "copy",
  inspect_x86sim: "tree",
};
// "mcp:Claude Code" reads "Claude Code"; the runner's own names read as words.
// SEC-10: a client that calls itself "You" or "Studio" must not pass for
// the person or for Studio, so it reads as Agent “You”.
function actorName(actor) {
  const a = String(actor ?? "");
  if (Object.hasOwn(ACTOR_NAMES, a)) return ACTOR_NAMES[a];
  const name = a.startsWith("mcp:") && a.length > 4 ? a.slice(4).trim() : a;
  if (/^(you|studio)$/i.test(name)) return "Agent “" + name + "”";
  return name || ACTOR_NAMES.agent;
}
function isAgent(actor) {
  return actor !== "studio";
}
// Automatic hand-backs are recorded as Studio's own; they are not "You".
function eventActor(e) {
  if (e.actor === "studio" && e.tool === "control" && /automatically|because/.test(e.summary)) return "Studio";
  return actorName(e.actor);
}
// The runner's clock now: its last now_ms plus the time since, on this page's clock.
function serverNow() {
  return activity.nowMs + (performance.now() - activity.nowAt);
}
function agoText(ms) {
  const s = Math.max(0, Math.round(ms / 1000));
  if (s < 5) return "just now";
  if (s < 60) return s + " s ago";
  const m = Math.floor(s / 60);
  if (m < 60) return m + " min ago";
  const h = Math.floor(m / 60);
  return h < 24 ? h + " h ago" : Math.floor(h / 24) + " d ago";
}
function spanText(ms) {
  if (!(ms > 0)) return "";
  if (ms < 1000) return Math.round(ms) + " ms";
  if (ms < 10000) return (ms / 1000).toFixed(1) + " s";
  if (ms < 60000) return Math.round(ms / 1000) + " s";
  const s = Math.round(ms / 1000);
  return Math.floor(s / 60) + " min " + (s % 60) + " s";
}
// C28: max counts code points, so an emoji is never cut in half.
const clipText = (v, max) => {
  if (typeof v !== "string") return "";
  if (v.length <= max) return v;
  return Array.from(v.slice(0, max * 2)).slice(0, max).join("");
};
// R2-19: the runner's labels quote with straight quotes; Studio's own text
// uses “…”. Display only: copies keep the runner's text as it is.
const displayQuotes = (text) => String(text ?? "").replace(/"([^"\n]{1,200})"/g, "\u201c$1\u201d");
const listOf = (v) => (Array.isArray(v) ? v.filter((t) => typeof t === "string" && t).slice(0, 64).map((t) => t.slice(0, 80)) : []);
const coordOf = (v) => (Number.isInteger(v) && v >= 0 && v <= 65535 ? v : null);
// One event of the feed, checked field by field; null when it has no id.
function cleanEvent(e) {
  if (!isRecord(e) || !Number.isSafeInteger(e.id) || e.id < 1) return null;
  return {
    id: e.id,
    ts: Number.isFinite(e.ts_ms) ? e.ts_ms : 0,
    actor: clipText(e.actor, 64) || "agent",
    target: clipText(e.target, 80),
    targets: listOf(e.targets),
    tool: clipText(e.tool, 40) || "unknown",
    summary: clipText(e.summary, 200),
    x: coordOf(e.x), y: coordOf(e.y), x2: coordOf(e.x2), y2: coordOf(e.y2),
    ok: e.ok === true,
    ms: Number.isFinite(e.duration_ms) && e.duration_ms > 0 ? e.duration_ms : 0,
    error: clipText(e.error, 240),
    readOnly: e.read_only === true,
    blocked: e.blocked === true,
  };
}
function cleanRunning(r) {
  if (!isRecord(r)) return null;
  return {
    actor: clipText(r.actor, 64) || "agent",
    target: clipText(r.target, 80),
    targets: listOf(r.targets),
    tool: clipText(r.tool, 40) || "unknown",
    summary: clipText(r.summary, 200),
    since: Number.isFinite(r.since_ms) ? r.since_ms : 0,
  };
}
function eventTargets(e) {
  return e.targets.length ? e.targets : e.target ? [e.target] : [];
}
function onTarget(e, target) {
  return e.target === target || e.targets.includes(target);
}
// Adds one /activity reply to the feed and returns its new events, oldest
// first. A `next` below the cursor means Studio restarted: the feed
// starts over. `truncated` marks missing activity below the oldest new event.
function mergeActivity(feed) {
  const next = Number.isSafeInteger(feed.next) && feed.next >= 0 ? feed.next : 0;
  if (next < activity.since) {
    activity.events = [];
    activity.gaps.clear();
  }
  const list = (Array.isArray(feed.events) ? feed.events : []).map(cleanEvent).filter(Boolean)
    .sort((a, b) => a.id - b.id);
  const fresh = [];
  let last = activity.events.length ? activity.events[activity.events.length - 1].id : 0;
  for (const e of list)
    if (e.id > last) {
      fresh.push(e);
      last = e.id;
    }
  if (fresh.length && feed.truncated === true) activity.gaps.add(fresh[0].id);
  activity.events.push(...fresh);
  const extra = activity.events.length - ACTIVITY_MAX;
  if (extra > 0) {
    activity.events.splice(0, extra);
    activity.gaps.add(activity.events[0].id);
  }
  if (activity.gaps.size) {
    const ids = new Set(activity.events.map((e) => e.id));
    for (const id of activity.gaps) if (!ids.has(id)) activity.gaps.delete(id);
  }
  activity.since = next;
  return fresh;
}
// A whole reply: events, agents, running calls and the runner's clock.
function applyFeed(feed) {
  if (!isRecord(feed)) throw new Error("Unexpected reply from /activity");
  activity.nowMs = Number.isFinite(feed.now_ms) ? feed.now_ms : Date.now();
  activity.nowAt = performance.now();
  const fresh = mergeActivity(feed);
  activity.agents = (Array.isArray(feed.agents) ? feed.agents : [])
    .filter((a) => isRecord(a) && typeof a.actor === "string" && a.actor && isAgent(a.actor))
    .slice(0, 32)
    .map((a) => ({
      actor: a.actor.slice(0, 64),
      seen: Number.isFinite(a.last_seen_ms) ? a.last_seen_ms : 0,
      calls: Number.isSafeInteger(a.calls) ? a.calls : 0,
    }));
  activity.running = (Array.isArray(feed.running) ? feed.running : []).map(cleanRunning).filter(Boolean).slice(0, 64);
  const first = !activity.loaded;
  activity.loaded = true;
  return { fresh, first };
}
// What an agent does on a device: its running call, or its last call in
// the past few seconds (running: false). Refused calls never count.
function agentOn(target) {
  const run = activity.running.find((r) => isAgent(r.actor) && onTarget(r, target));
  if (run) return { actor: run.actor, summary: run.summary, tool: run.tool, running: true, since: run.since };
  const now = serverNow();
  for (let i = activity.events.length - 1; i >= 0; i--) {
    const e = activity.events[i];
    if (now - e.ts > AGENT_LINGER_MS) break;
    if (isAgent(e.actor) && !e.blocked && onTarget(e, target))
      return { actor: e.actor, summary: e.summary, tool: e.tool, running: false, at: e.ts };
  }
  return null;
}
// The agent call refused on a held device in the last few seconds.
function blockedOn(target) {
  const now = serverNow();
  for (let i = activity.events.length - 1; i >= 0; i--) {
    const e = activity.events[i];
    if (now - e.ts > BLOCKED_NOTE_MS) break;
    if (e.blocked && isAgent(e.actor) && onTarget(e, target)) return e;
  }
  return null;
}
function agentFeatures() {
  return activity.supported === true;
}
function canControl() {
  return activity.supported === true && activity.control !== false;
}
