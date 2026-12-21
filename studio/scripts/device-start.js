const starting = new Set();
const pendingTargets = new Set();
// ------------------------------------------------------------ starting tiles
// One tile per start on the stage, keyed by agent ID. A tile turns into
// an error with Try again, Copy error and Dismiss, and stays until dismissed.
const pendingTiles = new Map();
let pendingTick = null;
const ENGINE_NAMES = {
  start_android: "Android emulator", attach_android: "Android over USB or ADB", boot_vphone: "iPhone VM",
  attach_vphone: "Running iPhone VM", connect_ios: "iPhone via Appium",
};
function engineLabel(action, args) {
  if (action !== "start_ios") return ENGINE_NAMES[action] || "Device";
  if (args.isim) return "iOS compatibility check · isim";
  if (args.x86sim) return "Apple simulator · x86Sim";
  if (args.udid) return "iPhone Simulator · Xcode";
  return args.path ? "iPhone VM" + (args.disposable ? " · temporary copy" : "") : "iPhone";
}
function freshTarget(target, action) {
  return targetsInUse().has(target) ? nextName(action) : target;
}
function clock(ms) {
  const s = Math.max(0, Math.floor(ms / 1000));
  return Math.floor(s / 60) + ":" + String(s % 60).padStart(2, "0");
}
function tileStart(target, label, engine) {
  const tile = { target, label: label || target, engine, started: performance.now(), state: "starting" };
  tile.el = document.createElement("div");
  pendingTiles.set(target, tile);
  drawTile(tile);
  renderPending();
  return tile;
}
function drawTile(tile) {
  const el = tile.el;
  const failed = tile.state === "failed";
  el.className = "start-tile " + tile.state;
  el.setAttribute("role", failed ? "alert" : "status");
  const icon = document.createElement("span");
  icon.className = failed ? "tile-ico err" : "tile-ico spin";
  icon.setAttribute("aria-hidden", "true");
  if (failed) icon.innerHTML = ICONS.alert;
  const text = document.createElement("div");
  text.className = "tile-text";
  const title = document.createElement("strong");
  title.className = "tile-title";
  title.setAttribute("dir", "auto");
  title.textContent = (failed ? "Couldn't start " : "Starting ") + tile.label;
  tile.titleEl = title;
  tile.sub = document.createElement("span");
  tile.sub.className = "tile-sub";
  text.append(title, tile.sub);
  const head = document.createElement("div");
  head.className = "tile-head";
  head.append(icon, text);
  // I2-3: "Queued · #2" while Studio's boot queue holds this start.
  tile.queue = document.createElement("span");
  tile.queue.className = "pill tile-queue";
  tile.queue.hidden = true;
  if (!failed) head.append(tile.queue);
  el.replaceChildren(head);
  if (failed) {
    const dismiss = iconBtn("close", "Dismiss", () => dismissTile(tile), "tile-dismiss");
    head.append(dismiss);
    const msg = document.createElement("p");
    msg.className = "tile-msg";
    msg.textContent = tile.error;
    msg.title = tile.error;
    const actions = document.createElement("div");
    actions.className = "tile-actions";
    const retry = document.createElement("button");
    retry.type = "button";
    retry.className = "btn sm";
    retry.textContent = tile.retryLabel || "Try again";
    retry.onclick = () => {
      dismissTile(tile);
      return tile.retry?.();
    };
    const copy = document.createElement("button");
    copy.type = "button";
    copy.className = "btn sm ghost";
    copy.textContent = "Copy error";
    copy.onclick = () => copyText(tile.error, copy);
    actions.append(retry, copy);
    el.append(msg, actions);
  }
  updateTileTime(tile);
}
function updateTileTime(tile) {
  const parts = [tile.engine];
  if (tile.label !== tile.target) parts.push(tile.target);
  const queued = tile.state === "starting" ? bootQueue(tile.target) : null;
  if (queued?.waitingFor.length) parts.push("waiting for " + queued.waitingFor.join(", "));
  if (tile.state === "starting") parts.push(clock(performance.now() - tile.started));
  if (tile.state === "connected") parts.push("opening the screen…");
  tile.sub.textContent = parts.filter(Boolean).join(" · ");
  // R2-07: a start the boot queue holds is not starting yet.
  if (tile.titleEl && tile.state === "starting")
    tile.titleEl.textContent = (queued ? "Waiting to start " : "Starting ") + tile.label;
  if (tile.queue) {
    tile.queue.hidden = !queued;
    tile.queue.textContent = queued ? "Queued · #" + queued.at : "";
    tile.queue.title = queued ? "Studio starts a few emulators at a time. This one is number " + queued.at + " in line." : "";
    tile.el.className = "start-tile " + tile.state + (queued ? " queued" : "");
  }
}
function renderPending() {
  const host = $("pending");
  const tiles = [...[...pendingTiles.values()].map((t) => t.el), ...[...foreignTiles.values()].map((t) => t.el)];
  host.replaceChildren(...tiles);
  host.hidden = !tiles.length;
  $("empty").hidden = cards.size > 0 || tiles.length > 0;
  // Cards on screen shrink by the height of the tiles above them.
  const h = tiles.length && cards.size ? (host.offsetHeight || 0) + 16 : 0;
  $("stage").style.setProperty("--pending-h", h + "px");
  const live = [...pendingTiles.values()].some((t) => t.state === "starting") || foreignTiles.size > 0;
  if (live && !pendingTick) pendingTick = setTimeout(tickPending, 1000);
  renderCount();
  fitGrid();
}
// Elapsed time, once a second and only while something is starting.
function tickPending() {
  pendingTick = null;
  let live = false;
  for (const t of pendingTiles.values())
    if (t.state === "starting") {
      updateTileTime(t);
      live = true;
    }
  for (const t of foreignTiles.values()) {
    paintForeignTile(t);
    live = true;
  }
  if (live) pendingTick = setTimeout(tickPending, 1000);
}
// ---- starts Studio did not make (R2-01, F1, F5): an agent's (or another
// tab's) start_android, start_pair, start_ios or boot_vphone from the
// activity feed's running calls, and Busy sessions rows with no card.
// They get a read-only tile and a sidebar row, their saved device loses
// its Start, and their names are never reused by a start from here.
const START_TOOLS = new Set(["start_android", "start_pair", "start_ios", "boot_vphone"]);
let sessionTargets = new Set(); // every target in the last sessions reply
let busyTargets = new Set(); // Busy rows (a call holds the target) with no card
let foreignList = [];
let foreignKey = "";
const foreignTiles = new Map();
// Every target name something already uses or is about to use.
function targetsInUse() {
  const used = new Set([...cards.keys(), ...pendingTargets, ...sessionTargets]);
  for (const r of activity.running) for (const t of eventTargets(r)) used.add(t);
  const h = hostInfo.supported ? hostHeadroom(hostInfo.data) : null;
  if (h) for (const t of [...h.running, ...h.queued]) used.add(t);
  return used;
}
function foreignStarts() {
  const out = new Map();
  const ours = (t) => cards.has(t) || pendingTargets.has(t);
  if (activity.supported !== false)
    for (const r of activity.running) {
      if (!START_TOOLS.has(r.tool)) continue;
      eventTargets(r).forEach((t, i) => {
        if (ours(t) || out.has(t)) return;
        // "Start Android Pixel_7_Pro_API_36", "Boot vphone iPhone 15" (BACKEND-API.md summaries).
        const m = r.tool === "start_android" ? /^Start Android (\S+)$/.exec(r.summary)
          : r.tool === "boot_vphone" ? /^Boot vphone (.+)$/.exec(r.summary) : null;
        out.set(t, {
          target: t, actor: r.actor, tool: r.tool, since: r.since, busy: false,
          profile: m && !m[1].endsWith("…") ? m[1] : "",
          ios: r.tool === "start_ios" || r.tool === "boot_vphone" || (r.tool === "start_pair" && i === 1),
        });
      });
    }
  for (const t of busyTargets) {
    if (ours(t) || out.has(t)) continue;
    const r = activity.running.find((x) => onTarget(x, t));
    out.set(t, { target: t, actor: r?.actor || "", tool: r?.tool || "", since: r?.since || 0, busy: true, profile: "", ios: false });
  }
  return [...out.values()];
}
// Who started it, in words: the agent's name, or Studio (another tab).
function foreignWho(f) {
  return !f.actor ? "" : isAgent(f.actor) ? actorName(f.actor) : "Studio";
}
// The name to show: the saved device's display name when the summary names it.
function foreignLabel(f) {
  if (f.profile && f.tool === "start_android") {
    const meta = discovered.avdDetails?.[f.profile];
    return storedName("avd:" + f.profile) || meta?.model || f.profile;
  }
  if (f.profile && f.tool === "boot_vphone") {
    const vm = discovered.vms.find((v) => v.name === f.profile);
    return (vm && storedName(vphoneKey(vm.path || vm.name))) || f.profile;
  }
  return f.target;
}
function foreignQueue(f) {
  return f.busy ? null : bootQueue(f.target);
}
function foreignState(f) {
  const queued = foreignQueue(f);
  return f.busy ? "Busy" : queued ? "Queued · #" + queued.at : "Starting";
}
function paintForeignTile(tile) {
  const f = tile.f;
  const who = foreignWho(f);
  const queued = foreignQueue(f);
  const label = foreignLabel(f);
  tile.titleEl.textContent = f.busy
    ? (who ? who + " is using " : "In use: ") + label
    : queued ? "Waiting to start " + label : (who ? who + " is starting " : "Starting ") + label;
  const since = f.since && activity.nowAt ? serverNow() - f.since : performance.now() - tile.seen;
  tile.sub.textContent = [
    f.busy ? "" : ENGINE_NAMES[f.tool] || (f.tool === "start_pair" ? (f.ios ? "iPhone" : "Android emulator") : f.ios ? "iPhone" : ""),
    label !== f.target ? f.target : "",
    queued?.waitingFor.length ? "waiting for " + queued.waitingFor.join(", ") : "",
    f.busy ? "" : clock(since),
  ].filter(Boolean).join(" · ");
  tile.queue.hidden = !queued;
  tile.queue.textContent = queued ? "Queued · #" + queued.at : "";
  tile.el.className = "start-tile starting foreign" + (f.actor && isAgent(f.actor) ? " agent" : "") + (queued ? " queued" : "");
  tile.el.title = (who ? who + (f.busy ? " is using " : " is starting ") : "") + label + " (" + f.target + "). Studio didn't start it, so it can't be cancelled here.";
}
function foreignTile(f) {
  const tile = foreignTiles.get(f.target) || { seen: performance.now() };
  tile.f = f;
  if (!tile.el) {
    tile.el = document.createElement("div");
    tile.el.setAttribute("role", "status");
    const icon = document.createElement("span");
    icon.className = "tile-ico spin";
    icon.setAttribute("aria-hidden", "true");
    const text = document.createElement("div");
    text.className = "tile-text";
    tile.titleEl = document.createElement("strong");
    tile.titleEl.className = "tile-title";
    tile.titleEl.setAttribute("dir", "auto");
    tile.sub = document.createElement("span");
    tile.sub.className = "tile-sub";
    text.append(tile.titleEl, tile.sub);
    tile.queue = document.createElement("span");
    tile.queue.className = "pill tile-queue";
    const head = document.createElement("div");
    head.className = "tile-head";
    head.append(icon, text, tile.queue);
    tile.el.append(head);
  }
  paintForeignTile(tile);
  return tile;
}
// Recomputes the starts Studio did not make; redraws only on a change.
function syncForeignStarts() {
  const list = foreignStarts();
  const key = list.map((f) => [f.target, f.actor, f.tool, f.profile, f.busy, foreignState(f)].join(" ")).join("\n") +
    "\u0000" + [...cards.keys()].join();
  if (key !== foreignKey) {
    const had = foreignList.length;
    foreignKey = key;
    foreignList = list;
    const next = new Map();
    for (const f of list) next.set(f.target, foreignTile(f));
    foreignTiles.clear();
    for (const [t, tile] of next) foreignTiles.set(t, tile);
    renderCatalog();
    renderPending();
    // Queue positions come from /host while such a start is listed.
    if (list.length && !had) scheduleHost(800);
  }
  renderCount();
}
// R2-07: the top bar counts what runs, what starts and what waits.
function renderCount() {
  const starts = [...[...pendingTiles.values()].filter((t) => t.state !== "failed").map((t) => t.target),
    ...foreignList.filter((f) => !f.busy).map((f) => f.target)];
  const waiting = starts.filter((t) => bootQueue(t)).length;
  const parts = [cards.size ? cards.size + " running" : "None running"];
  if (starts.length - waiting) parts.push(starts.length - waiting + " starting");
  if (waiting) parts.push(waiting + " waiting");
  $("count").textContent = parts.join(" · ");
  // R2-13: with nothing running and the device list unreadable, a count would guess.
  $("count").hidden = scanFailed && !cards.size && !starts.length;
}
function tileDone(tile) {
  if (pendingTiles.get(tile.target) !== tile) return;
  // Keep the tile until the card arrives, so the stage never flashes empty.
  if (cards.has(tile.target)) return dismissTile(tile);
  tile.state = "connected";
  tile.waits = 0;
  drawTile(tile);
  renderPending();
}
function tileFail(tile, error, retryLabel, retry) {
  if (pendingTiles.get(tile.target) !== tile) return;
  tile.state = "failed";
  tile.error = String(error?.message || error || "Unknown error");
  tile.retryLabel = retryLabel;
  tile.retry = retry;
  drawTile(tile);
  renderPending();
  announce("Couldn't start " + tile.label + ".");
}
function dismissTile(tile) {
  if (pendingTiles.get(tile.target) === tile) pendingTiles.delete(tile.target);
  renderPending();
}
// `name` identifies the start in the sidebar; `label` is what the user reads.
async function startDevice(action, args, name, label = name) {
  if (pendingTargets.has(args.target)) return;
  args = withMemoryPreference(action, args);
  pendingTargets.add(args.target);
  starting.add(name);
  const tile = tileStart(args.target, label, engineLabel(action, args));
  startTargets.set(name, args.target);
  renderCatalog();
  closeDrawer();
  announce("Starting " + tile.label + "…");
  // The boot queue position, once the runner has the request.
  if (action === "start_android") scheduleHost(800);
  try {
    await call(action, args);
    if (action === "start_ios" && args.x86sim) setPref("lastX86Sim", args.x86sim);
    await refresh(false);
    tileDone(tile);
    announce(tile.label + " connected.");
    await scanDevices();
  } catch (err) {
    tileFail(tile, err, "Try again", () =>
      startDevice(action, { ...args, target: freshTarget(args.target, action) }, name, label));
  } finally {
    pendingTargets.delete(args.target);
    starting.delete(name);
    if (startTargets.get(name) === args.target) startTargets.delete(name);
    renderCatalog();
  }
}
