
// ---- the Activity tab
function syncAgentPanel() {
  const on = agentFeatures();
  const d = $("mcpDialog");
  d.classList.toggle("has-activity", on);
  $("agentTabs").hidden = !on;
  $("agentHeadSpacer").hidden = !on;
  $("mcpTitle").classList.toggle("sr-only", on);
  $("mcpTitle").textContent = on ? "AI agent" : "Connect an AI agent";
  if (on) $("connectView").setAttribute("role", "tabpanel");
  else $("connectView").removeAttribute("role");
  if (!on && activity.tab === "activity" && d.open) showAgentTab("connect");
}
async function showAgentTab(name, focus) {
  if (!agentFeatures()) name = "connect";
  activity.tab = name;
  const on = name === "activity";
  $("mcpDialog").dataset.tab = name;
  $("activityTab").setAttribute("aria-selected", String(on));
  $("connectTab").setAttribute("aria-selected", String(!on));
  $("activityTab").tabIndex = on ? 0 : -1;
  $("connectTab").tabIndex = on ? -1 : 0;
  $("activityView").hidden = !on;
  $("connectView").hidden = on;
  if (on && mcpRevealed) hideMcpSecret();
  if (focus) $(on ? "activityTab" : "connectTab").focus();
  if (on) {
    activity.hover = activity.focus = false;
    renderActivity(true);
    pollActivitySoon();
  } else await loadMcpConfig();
}
$("activityTab").onclick = () => showAgentTab("activity");
$("connectTab").onclick = () => showAgentTab("connect");
$("agentTabs").onkeydown = (e) => {
  if (!["ArrowLeft", "ArrowRight", "Home", "End"].includes(e.key)) return;
  e.preventDefault();
  const next = e.key === "Home" ? "activity" : e.key === "End" ? "connect" : activity.tab === "activity" ? "connect" : "activity";
  showAgentTab(next, true);
};
$("activityConnect").onclick = () => showAgentTab("connect", true);
$("activityDevice").onchange = () => {
  activity.filter = $("activityDevice").value;
  renderActivity(true);
};
// New calls wait while the pointer or keyboard focus is on the list, so
// rows never move under the cursor; "n new calls" shows them at once.
const resumeActivity = () => {
  if (!activity.hover && !activity.focus) renderActivity();
};
$("activityScroll").onmouseenter = () => {
  activity.hover = true;
};
$("activityScroll").onmouseleave = () => {
  activity.hover = false;
  resumeActivity();
};
// Keyboard focus only: a click on Copy leaves focus there, and the list
// must not stay frozen once the pointer leaves. SEC-A11Y-06: the pause
// covers the scroller, which holds the "n new calls" pill too, so
// Shift+Tab can reach the pill without the list moving under it.
$("activityScroll").addEventListener?.("focusin", (e) => {
  activity.focus = !!e.target?.matches?.(":focus-visible");
});
$("activityScroll").addEventListener?.("focusout", (e) => {
  if (e.relatedTarget && $("activityScroll").contains(e.relatedTarget)) return;
  activity.focus = false;
  resumeActivity();
});
$("activityNew").onclick = () => {
  renderActivity(true);
  $("activityScroll").scrollTop = 0;
};
function matchesFilter(e) {
  return !activity.filter || onTarget(e, activity.filter);
}
function targetLabel(target) {
  const c = cards.get(target);
  return c ? displayName(c) : target;
}
function renderActivityFilter() {
  const select = $("activityDevice");
  const targets = new Set(cards.keys());
  for (const e of activity.events) for (const t of eventTargets(e)) targets.add(t);
  if (activity.filter) targets.add(activity.filter);
  const options = [["", "All devices"], ...[...targets].map((t) => [t, targetLabel(t) === t ? t : targetLabel(t) + " · " + t])];
  const key = JSON.stringify(options);
  if (select.dataset.key === key) return;
  select.dataset.key = key;
  select.replaceChildren(...options.map(([value, text]) => {
    const o = document.createElement("option");
    o.value = value;
    o.textContent = text;
    return o;
  }));
  select.value = activity.filter;
}
function renderActivityAgents() {
  const box = $("activityAgents");
  const now = serverNow();
  box.replaceChildren();
  if (!activity.agents.length) {
    box.textContent = "No agent connected";
    return;
  }
  for (const a of activity.agents) {
    const chip = document.createElement("span");
    chip.className = "agent-chip" + (activity.running.some((r) => r.actor === a.actor) ? " busy" : "");
    const name = document.createElement("span");
    name.textContent = actorName(a.actor);
    chip.append(name);
    chip.title = actorName(a.actor) + " · connected · last seen " + agoText(now - a.seen) +
      (a.calls ? " · " + a.calls + (a.calls === 1 ? " request" : " requests") : "");
    box.append(chip);
  }
}
function renderActivityStatus() {
  const status = $("activityStatus");
  if (activity.failures) {
    status.className = "activity-status err";
    status.textContent = "Couldn't refresh the activity. Trying again…";
    return;
  }
  const n = activity.events.length;
  status.className = "activity-status";
  status.textContent = n
    ? (n === 1 ? "1 call" : n + " calls") + (n >= ACTIVITY_MAX ? " (the latest " + ACTIVITY_MAX + ")" : "") + " · newest first · not saved"
    : "";
}
// Copy text for one call: time, who, where, what and how it ended.
function eventText(e) {
  let time = "";
  try {
    time = new Date(e.ts).toLocaleTimeString([], { hour: "2-digit", minute: "2-digit", second: "2-digit" });
  } catch {}
  const state = e.blocked ? "blocked (you have control)" : e.ok ? "ok" : "failed";
  const parts = [time, eventActor(e), eventTargets(e).join(", ") || "no device", e.summary || e.tool,
    state + (e.ms ? " in " + spanText(e.ms) : "")].filter(Boolean);
  return scrubSecrets(parts.join(" · ") + (e.error ? "\n" + e.error : ""));
}
// opts.device: the device label to show (a list of several devices);
// opts.actor: false hides the actor (the same agent as the row above).
function activityRow(e, now, running, opts = {}) {
  const agent = isAgent(e.actor);
  const state = running ? "running" : e.blocked ? "blocked" : e.ok ? "ok" : "failed";
  const row = document.createElement("div");
  row.className = "act-row " + state + (agent ? " agent" : " you") + (e.readOnly ? " quiet" : "");
  if (!running) row.dataset.id = String(e.id);
  const icon = document.createElement("span");
  icon.className = "act-ico";
  icon.setAttribute("aria-hidden", "true");
  // SEC-12: tool names are data; "constructor" is not an icon.
  icon.innerHTML = ICONS[Object.hasOwn(ACTIVITY_ICONS, e.tool) ? ACTIVITY_ICONS[e.tool] : "dash"];
  const main = document.createElement("div");
  main.className = "act-main";
  const line = document.createElement("p");
  line.className = "act-line";
  const summary = document.createElement("span");
  summary.className = "act-summary";
  summary.setAttribute("dir", "auto");
  summary.textContent = displayQuotes(e.summary || "Call " + e.tool);
  const time = document.createElement("span");
  time.className = "act-time";
  time.textContent = running ? spanText(now - e.since) || "now" : agoText(now - e.ts);
  activityTimes.push([time, e, running]);
  line.append(summary, time);
  const meta = document.createElement("p");
  meta.className = "act-meta";
  const bits = [];
  if (opts.device) bits.push(["act-dev", opts.device]);
  if (opts.actor !== false) bits.push(["act-actor", running || !e.tool ? actorName(e.actor) : eventActor(e)]);
  if (running) bits.push(["act-state running", "Running"]);
  else {
    if (e.ms) bits.push(["act-dur", spanText(e.ms)]);
    if (e.blocked) bits.push(["act-state blocked", "Blocked (you have control)"]);
    else if (!e.ok) bits.push(["act-state failed", "Failed"]);
  }
  for (const [cls, text] of bits) {
    const span = document.createElement("span");
    span.className = cls;
    span.textContent = text;
    if (cls === "act-actor") span.setAttribute("dir", "auto");
    if (cls === "act-dev") span.title = eventTargets(e).join(", ");
    if (cls === "act-state blocked" && e.error) span.title = e.error;
    meta.append(span);
  }
  main.append(line, meta);
  if (!running && !e.ok && !e.blocked && e.error) {
    const error = document.createElement("p");
    error.className = "act-error";
    error.textContent = e.error;
    main.append(error);
  }
  row.append(icon, main);
  if (!running) {
    const copy = iconBtn("copy", "Copy", () => copyText(eventText(e), copy), "act-copy");
    copy.setAttribute("aria-label", "Copy: " + (e.summary || e.tool));
    row.append(copy);
  }
  return row;
}
// Times shown in the list, refreshed in place between rebuilds: [span, event, running].
let activityTimes = [];
// Newest first. Running calls lead; then the feed. F7: with calls on
// several devices each row names its device (no heading per change).
// R2-17: the actor shows when it changes from the row above, or when
// several agents are in the list; Studio's own rows always say "You".
function renderActivity(force) {
  if (!$("mcpDialog").open || activity.tab !== "activity") return;
  renderActivityAgents();
  const more = $("activityNew");
  if ((activity.hover || activity.focus) && !force) {
    more.hidden = !activity.unseen;
    more.textContent = activity.unseen === 1 ? "1 new call" : activity.unseen + " new calls";
    renderActivityStatus();
    return;
  }
  activity.unseen = 0;
  more.hidden = true;
  renderActivityFilter();
  const now = serverNow();
  // SEC-A11Y-06: nothing new means no rebuild (focus and rows stay put);
  // only the relative times move.
  const key = [activity.events.at(-1)?.id ?? 0, activity.events[0]?.id ?? 0, activity.filter, [...activity.gaps].join(),
    activity.running.map((r) => [r.actor, r.tool, r.since, eventTargets(r).join()].join(" ")).join("|"),
    [...cards.values()].map((c) => displayName(c)).join("|")].join("\n");
  if (!force && key === activity.renderKey) {
    for (const [span, e, running] of activityTimes)
      span.textContent = running ? spanText(now - e.since) || "now" : agoText(now - e.ts);
    renderActivityStatus();
    return;
  }
  activity.renderKey = key;
  activityTimes = [];
  const scroller = $("activityScroll");
  const fromBottom = scroller.scrollTop > 4 ? scroller.scrollHeight - scroller.scrollTop : null;
  const nodes = [];
  const running = activity.running.filter(matchesFilter);
  const events = activity.events.filter(matchesFilter);
  const devices = new Set([...events, ...running].flatMap(eventTargets));
  const showDevice = !activity.filter && devices.size > 1;
  const deviceOf = (e) => {
    const targets = eventTargets(e);
    return showDevice ? (targets.length ? targets.map(targetLabel).join(" + ") : "This computer") : "";
  };
  if (running.length) {
    const head = document.createElement("div");
    head.className = "act-group";
    const label = document.createElement("span");
    label.className = "act-group-name";
    label.textContent = "In progress";
    head.append(label);
    nodes.push(head, ...running.map((r) => activityRow(r, now, true, { device: deviceOf(r) })));
  }
  const agentNames = new Set(events.filter((e) => isAgent(e.actor)).map((e) => e.actor));
  const manyAgents = agentNames.size > 1 || activity.agents.length > 1;
  let above = null;
  for (let i = events.length - 1; i >= 0; i--) {
    const e = events[i];
    const who = eventActor(e);
    const showActor = !isAgent(e.actor) || manyAgents || who !== above;
    above = who;
    nodes.push(activityRow(e, now, false, { device: deviceOf(e), actor: showActor }));
    if (activity.gaps.has(e.id)) {
      const gap = document.createElement("p");
      gap.className = "activity-gap";
      gap.textContent = "Earlier activity not shown";
      nodes.push(gap);
      above = null;
    }
  }
  // SEC-A11Y-06: a focused Copy button is focused again in its new row.
  const focusedRow = document.activeElement?.closest?.(".act-row");
  const focusedId = focusedRow && $("activityList").contains?.(focusedRow) ? focusedRow.dataset.id : "";
  $("activityList").replaceChildren(...nodes);
  if (focusedId) {
    const again = nodes.find((n) => n.dataset?.id === focusedId)?.querySelector(".act-copy");
    (again || $("activityList")).focus({ preventScroll: true });
  }
  const empty = !nodes.length;
  $("activityEmpty").hidden = !empty;
  if (empty) {
    const who = activity.agents.length ? actorName(activity.agents[0].actor) : "";
    $("activityEmptyTitle").textContent = activity.filter
      ? "Nothing on " + targetLabel(activity.filter) + " yet"
      : who ? who + " is connected" : "No agent activity yet";
    $("activityEmptyText").textContent = activity.filter
      ? "Calls on this device show up here as they happen."
      : who ? "Its calls show up here as it uses a device: taps, swipes, screenshots and tests."
        : "When Claude Code or another agent uses a device, each call shows up here as it happens.";
    $("activityConnect").hidden = !!who || !!activity.filter;
  }
  if (fromBottom !== null) scroller.scrollTop = Math.max(0, scroller.scrollHeight - fromBottom);
  renderActivityStatus();
}
