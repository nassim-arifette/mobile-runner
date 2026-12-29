
// ---- presence: cards, sidebar rows and the footer
// SEC-A11Y-03: who is using which device, as announced to screen readers
// (target -> actor). One announcement when an agent arrives on a device,
// none per call; the entry clears when its banner goes.
const presenceSaid = new Map();
function renderPresence() {
  for (const c of cards.values()) {
    c.setPresence?.(
      agentFeatures() ? agentOn(c.target) : null,
      activity.supported === false ? null : holds.get(c.target) || null,
      agentFeatures() ? blockedOn(c.target) : null,
    );
    const actor = c.agent?.actor || null;
    if (!actor) presenceSaid.delete(c.target);
    else if (presenceSaid.get(c.target) !== actor) {
      presenceSaid.set(c.target, actor);
      announce(actorName(actor) + " is using " + displayName(c) + ".");
    }
  }
  markPresence();
  renderAgentStatus();
}
function markPresence() {
  for (const [target, row] of catalogRows) {
    const agent = agentFeatures() && !holds.has(target) ? agentOn(target) : null;
    row.classList.toggle("agent", !!agent);
    row.classList.toggle("agent-live", !!agent?.running);
    // The violet dot is not the only cue: the row's name says it too.
    const main = row.querySelector(".dev-main");
    const base = main.dataset.label;
    if (base) main.setAttribute("aria-label", base + (agent ? ", " + actorName(agent.actor) + " is using it" : ""));
  }
  markTabPresence();
}
// Phones show one device at a time; the other devices' tabs carry the
// same violet dot (an agent on it) and hand (you are in control).
function markTabPresence() {
  for (const tab of $("deviceTabs").children) {
    const target = tab.dataset?.target;
    if (!target) continue;
    const held = activity.supported !== false && holds.has(target);
    const agent = agentFeatures() && !held ? agentOn(target) : null;
    tab.classList.toggle("agent", !!agent);
    tab.classList.toggle("agent-live", !!agent?.running);
    tab.classList.toggle("held", held);
    const hand = tab.querySelector(".tab-held");
    if (hand) hand.hidden = !held;
    // R2-03: a glyph as well as the violet dot.
    const mark = tab.querySelector(".tab-agent");
    if (mark) mark.hidden = !agent;
    const c = cards.get(target);
    const name = c ? displayName(c) : target;
    const state = held
      ? "You are in control. Agents are paused on this device."
      : agent ? actorName(agent.actor) + (agent.running ? " is using this device" : " just used this device") : "";
    // I2-3: Sleeping (the idle monitor paused it) or Paused (by hand).
    const rest = c?.paused ? (c.sleeping ? "Sleeping, wakes on your next action" : "Paused") : "";
    tab.title = [name, target, state, rest].filter(Boolean).join(" · ");
    const spoken = [held ? state : agent ? "used by " + actorName(agent.actor) : "", rest]
      .filter(Boolean).map((s) => s.charAt(0).toLowerCase() + s.slice(1));
    if (spoken.length) tab.setAttribute("aria-label", [name, ...spoken].join(", "));
    else tab.removeAttribute("aria-label");
  }
  renderPresenceBar();
}
// R2-03: phones show one device at a time. When an agent uses another
// one, a slim bar under the tabs says so, with Show and Take over.
function renderPresenceBar() {
  const bar = $("presenceBar");
  const current = currentTarget();
  let found = null;
  if (agentFeatures())
    for (const c of cards.values()) {
      if (c.target === current || holds.has(c.target)) continue;
      const agent = agentOn(c.target);
      if (agent) {
        found = { c, agent };
        break;
      }
    }
  bar.hidden = !found;
  bar.dataset.target = found ? found.c.target : "";
  if (!found) return;
  const { c, agent } = found;
  bar.classList.toggle("live", !!agent.running);
  $("presenceBarWho").textContent = actorName(agent.actor);
  $("presenceBarVerb").textContent = agent.running ? " is using " : " just used ";
  $("presenceBarName").textContent = displayName(c);
  $("presenceBarText").title = actorName(agent.actor) + (agent.running ? " is using " : " just used ") +
    displayName(c) + " (" + c.target + "): " + (agent.summary || agent.tool);
  $("presenceBarTake").hidden = !canControl();
}
$("presenceBarShow").onclick = () => {
  const target = $("presenceBar").dataset.target;
  if (target && cards.has(target)) selectDevice(target, true);
};
$("presenceBarTake").onclick = () => {
  const target = $("presenceBar").dataset.target;
  if (target && cards.has(target)) return setOwner(target, "human");
};
function agentTooltip() {
  const now = serverNow();
  const lines = activity.agents.map((a) => actorName(a.actor) + " · last seen " + agoText(now - a.seen));
  const last = activity.events.findLast((e) => isAgent(e.actor));
  if (last) {
    const where = eventTargets(last).join(", ");
    lines.push("Last activity " + agoText(now - last.ts) + ": " + (last.summary || last.tool) + (where ? " on " + where : ""));
  }
  lines.push("Click to show the activity.");
  return lines.join("\n");
}
// R2-16: "Connected" only while the agent's last request is recent (or a
// call runs). The runner lists agents for 10 minutes; after a minute of
// silence the footer says how long ago it was active instead.
const AGENT_RECENT_MS = 60000;
// The runner lists the agent seen last first.
function agentRecent() {
  return activity.agents.length > 0 &&
    (activity.running.some((r) => isAgent(r.actor)) || serverNow() - activity.agents[0].seen < AGENT_RECENT_MS);
}
let agentsSaid = 0;
function renderAgentStatus() {
  const label = $("mcpLabel");
  const agents = agentFeatures() ? activity.agents : [];
  const busy = agents.length > 0 && activity.running.some((r) => isAgent(r.actor));
  $("activityLive").hidden = !busy;
  // SEC-A11Y-03: one announcement when the first agent shows up.
  if (agents.length && !agentsSaid) announce(actorName(agents[0].actor) + " connected.");
  agentsSaid = agents.length;
  if (!agents.length) {
    $("mcpRowLabel").textContent = "Connect an AI agent";
    label.textContent = "Ready to connect";
    label.className = "badge neutral";
    label.dataset.agentStatus = "ready";
    $("copyMcp").title = "Connect Claude Code, Codex, Cursor or another MCP client";
    return;
  }
  const first = agents[0];
  const recent = agentRecent();
  const more = agents.length > 1 ? " +" + (agents.length - 1) : "";
  $("mcpRowLabel").textContent = "AI agent";
  label.textContent = recent
    ? "Connected · " + actorName(first.actor) + more
    : actorName(first.actor) + more + " · active " + agoText(serverNow() - first.seen);
  label.className = "badge agent" + (busy ? " busy" : recent ? "" : " idle");
  label.dataset.agentStatus = busy ? "working" : recent ? "connected" : "idle";
  $("copyMcp").title = agentTooltip();
}
// The ghost cursor's place on the screen, in percent of its width and
// height: the centre of native pixel (x, y), the inverse of the pointer
// mapping that turns Studio's own clicks into taps.
function ghostPoint(x, y, width, height) {
  const pct = (v, size) => Math.min(100, Math.max(0, ((v + 0.5) / size) * 100));
  return [pct(x, width), pct(y, height)];
}
// Calls that change what the session list says about a device.
const STATE_TOOLS = new Set(["stop", "pause_device", "resume_device", "pause_vphone", "resume_vphone"]);
function onFreshEvents(fresh, first) {
  if (first) return;
  const now = activity.nowMs;
  let recheck = false;
  for (const e of fresh) {
    if (activity.hover || activity.focus) if (matchesFilter(e)) activity.unseen++;
    if (e.tool === "control" && e.actor === "studio" && /automatically/.test(e.summary)) notify(e.summary + ".");
    // F3: a call that may have changed a screen (an agent's, or another
    // tab's) makes that device's inspector snapshot stale. C30: a failed
    // call counts too (a test can tap, then fail a later step); a refused
    // (blocked) call never ran.
    const acted = !e.readOnly && !e.blocked && e.tool !== "control";
    for (const c of eventTargets(e).map((t) => cards.get(t)).filter(Boolean)) {
      if (acted) c.onInteract?.();
      if (e.blocked || !isAgent(e.actor)) continue;
      // Any call wakes a sleeping device, also one that only reads.
      if (c.paused || STATE_TOOLS.has(e.tool)) recheck = true;
      // The end of a wait is news too: what it waited for is on the screen.
      else if (acted || e.tool === "wait_for") c.screenChanged?.();
    }
    // SEC-A11Y-03: each refused agent call is said once.
    if (e.blocked && isAgent(e.actor)) {
      const where = eventTargets(e).map(targetLabel).join(", ");
      announce("Blocked " + actorName(e.actor) + (where ? " on " + where : "") + ": " + (e.summary || e.tool) + ".");
    }
    if (!isAgent(e.actor) || !e.ok || e.x === null || e.y === null || now - e.ts > GHOST_MAX_AGE_MS) continue;
    cards.get(e.target)?.ghost(e);
  }
  if (recheck) refresh(false);
}

// ---- polling
function activityDelay() {
  const watching = $("mcpDialog").open && activity.tab === "activity";
  const base = agentRecent() && !activity.failures ? ACTIVITY_LIVE
    : watching || activity.agents.length || activity.running.length || holds.size ? ACTIVITY_FAST : ACTIVITY_SLOW;
  return Math.min(ACTIVITY_MAX_DELAY, base * 2 ** Math.min(activity.failures, 5));
}
function scheduleActivity(ms) {
  clearTimeout(activity.timer);
  activity.timer = null;
  if (activity.supported === false || document.hidden || linkExpired) return;
  activity.timer = setTimeout(pollActivity, ms ?? activityDelay());
}
function pollActivitySoon() {
  if (activity.supported !== false && !activity.inflight) scheduleActivity(0);
}
function disableActivity() {
  activity.supported = false;
  activity.events = [];
  activity.gaps.clear();
  activity.agents = [];
  activity.running = [];
  holds.clear();
  syncAgentPanel();
  renderCatalog();
  renderPresence();
}
async function pollActivity() {
  clearTimeout(activity.timer);
  activity.timer = null;
  if (activity.supported === false || activity.inflight || document.hidden) return;
  activity.inflight = true;
  try {
    const res = await authFetch("/activity?since=" + activity.since + "&limit=" + ACTIVITY_MAX);
    // An older runner (or the mock): no agent features at all, silently.
    if (res.status === 404) return disableActivity();
    if (!res.ok) throw new Error(await res.text());
    const { fresh, first } = applyFeed(await res.json());
    const wasSupported = activity.supported === true;
    activity.supported = true;
    activity.failures = 0;
    if (!wasSupported) syncAgentPanel();
    onFreshEvents(fresh, first);
    // Most of the quick reads bring no news. Then the page and the holds are
    // brought up to date as often as without them.
    const running = activity.running.map((r) => [r.actor, r.tool, r.since, ...eventTargets(r)].join(" ")).join("\n");
    const news = fresh.length || running !== activity.shownRunning || !agentRecent();
    if (!news && performance.now() - activity.shownAt < ACTIVITY_FAST) return;
    activity.shownRunning = running;
    activity.shownAt = performance.now();
    if (activity.control !== false && (holds.size || fresh.some((e) => e.tool === "control"))) await readControl();
    renderPresence();
    renderActivity();
    syncForeignStarts();
  } catch {
    activity.failures++;
    renderActivityStatus();
  } finally {
    activity.inflight = false;
    scheduleActivity();
  }
}
document.addEventListener("visibilitychange", () => {
  if (document.hidden) {
    clearTimeout(activity.timer);
    activity.timer = null;
  } else pollActivitySoon();
});
