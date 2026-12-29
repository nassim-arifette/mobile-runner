// ---- host headroom and the boot queue (I2-3, GET /host). Read when New
// device opens, then every 10 s while it is open or a device is starting.
// A 404 (an older runner) hides the bar; nothing is estimated.
// Under 2.5 GiB free a new emulator or VM may fail to start (BACKEND-API.md
// gives no threshold; an emulator alone takes about 2 GiB).
const HOST_LOW_MIB = 2560;
const HOST_POLL_MS = 10000;
// Device names by the name a start uses in the sidebar, for queue positions.
const startTargets = new Map();
const gibText = (mib) => (mib / 1024).toFixed(1);
// The /host reply in UI terms, or null when it is unusable.
function hostHeadroom(data) {
  if (!isRecord(data)) return null;
  const mib = (v) => (Number.isSafeInteger(v) && v >= 0 ? v : null);
  const total = mib(data.total_mib);
  const avail = mib(data.available_mib);
  const commit = mib(data.commit_available_mib);
  // Windows refuses a new VM once the commit limit runs out, even with free RAM.
  const free = avail === null ? null : Math.min(avail, commit ?? avail);
  const boot = isRecord(data.boot) ? data.boot : {};
  const names = (v) => (Array.isArray(v) ? v.filter((t) => typeof t === "string" && t).slice(0, 16).map((t) => t.slice(0, 80)) : []);
  const queued = names(boot.queued);
  const running = names(boot.running_targets);
  const starting = mib(boot.running) ?? running.length;
  const limit = mib(boot.limit);
  const memory = free !== null;
  return {
    freeMib: free,
    totalMib: total,
    memory,
    low: memory && free < HOST_LOW_MIB,
    commitLimited: commit !== null && avail !== null && commit < avail,
    text: !memory ? "" : total ? gibText(free) + " of " + gibText(total) + " GiB free" : gibText(free) + " GiB free",
    freeShare: memory && total ? Math.max(0, Math.min(1, free / total)) : 0,
    queued,
    running,
    starting,
    limit,
    queueText: starting || queued.length
      ? [starting ? starting + " starting" : "", queued.length ? queued.length + " waiting" : ""].filter(Boolean).join(" · ")
      : "",
    idlePauseSecs: mib(data.idle_pause_secs),
  };
}
// Where a starting device waits in the boot queue: null when it does not.
function bootQueue(target) {
  const h = hostInfo.supported === false ? null : hostHeadroom(hostInfo.data);
  const at = h ? h.queued.indexOf(target) : -1;
  // F1: a start never waits for itself.
  return at < 0 ? null : { at: at + 1, waitingFor: h.running.filter((t) => t !== target) };
}
function hostWanted() {
  return !!$("newDialog").open || [...pendingTiles.values()].some((t) => t.state === "starting") ||
    foreignList.some((f) => !f.busy);
}
// The next read in ms; an earlier one already planned is kept.
function scheduleHost(ms = HOST_POLL_MS) {
  // SEC-04: a hidden page reads nothing; visibilitychange reads once.
  if (hostInfo.supported === false || !hostWanted() || document.hidden || linkExpired) {
    clearTimeout(hostInfo.timer);
    hostInfo.timer = null;
    return;
  }
  const due = performance.now() + ms;
  if (hostInfo.timer && hostInfo.due <= due) return;
  clearTimeout(hostInfo.timer);
  hostInfo.due = due;
  hostInfo.timer = setTimeout(() => {
    hostInfo.timer = null;
    // SEC-04: a read planned before the page was hidden waits for visibilitychange.
    if (document.hidden) return;
    readHost();
  }, ms);
}
async function readHost() {
  if (hostInfo.supported === false || hostInfo.inflight) return;
  hostInfo.inflight = true;
  try {
    const res = await authFetch("/host");
    if (res.status === 404) {
      hostInfo.supported = false;
      hostInfo.data = null;
    } else if (res.ok) {
      hostInfo.data = await res.json();
      hostInfo.supported = true;
    }
  } catch {
  } finally {
    hostInfo.inflight = false;
  }
  paintHost();
  scheduleHost();
}
// R2-12: what a failed screen capture shows. A timeout while the display
// starts is expected for a while, so the first ones read as a calm,
// muted retry; the runner's message turns into the error after
// SHOT_ALARM_AFTER failures in a row, or at once for any other error.
const SHOT_ALARM_AFTER = 4;
function captureNote(message, fails) {
  const text = String(message ?? "");
  const transient = /timed out|timeout|may still be starting|not ready/i.test(text);
  return transient && fails < SHOT_ALARM_AFTER
    ? { text: "Screen not ready yet · retrying", quiet: true }
    : { text, quiet: false };
}
function paintHost() {
  const h = hostInfo.supported ? hostHeadroom(hostInfo.data) : null;
  const bar = $("hostBar");
  bar.hidden = !h;
  if (h) {
    $("hostMemory").hidden = !h.memory;
    bar.dataset.headroom = h.low ? "low" : "ok";
    bar.classList.toggle("low", h.low);
    const meter = $("hostMeter");
    meter.setAttribute("aria-valuemax", String(h.totalMib ? Math.round(h.totalMib / 102.4) / 10 : 0));
    meter.setAttribute("aria-valuenow", String(h.memory ? Math.round(h.freeMib / 102.4) / 10 : 0));
    meter.setAttribute("aria-valuetext", h.text);
    meter.style.setProperty("--free", (h.freeShare * 100).toFixed(1) + "%");
    $("hostFree").textContent = h.text;
    $("hostMemory").title = h.commitLimited
      ? "Free memory, limited by what Windows can still commit (RAM plus page file)."
      : "Memory free for new devices.";
    // R2-08: the queue line only appears when something starts or waits.
    $("hostQueue").textContent = h.queueText;
    $("hostQueue").hidden = !h.queueText;
    // Nothing to show (no memory reading, nothing starting): no empty band.
    bar.hidden = !h.memory && !h.queueText;
    $("hostQueue").title = [
      h.limit ? "Studio starts up to " + h.limit + (h.limit === 1 ? " Android emulator" : " Android emulators") + " at a time; the others wait." : "",
      h.running.length ? "Starting: " + h.running.join(", ") + "." : "",
      h.queued.length ? "Waiting: " + h.queued.join(", ") + "." : "",
    ].filter(Boolean).join(" ");
    $("hostLow").hidden = !h.low;
    $("hostPause").disabled = !othersToPause(null).length;
  }
  // Queue positions on the starting tiles and sidebar rows.
  const key = h ? h.queued.join("\n") + "\u0000" + h.running.join("\n") : "";
  if (key !== hostInfo.queueKey) {
    hostInfo.queueKey = key;
    for (const t of pendingTiles.values()) if (t.state === "starting") updateTileTime(t);
    if (starting.size) renderCatalog();
    syncForeignStarts();
  }
  paintFarmIdle();
  const shown = keepAwakeShown();
  if (shown !== keepAwake.shown) paintKeepAwake();
  // F6: the Sleeping tooltips (card and sidebar row) name the idle time,
  // which is only known once GET /host answers; repaint when it changes.
  const idle = h ? h.idlePauseSecs ?? null : null;
  if (idle !== hostInfo.idleShown) {
    hostInfo.idleShown = idle;
    let sleepers = false;
    for (const c of cards.values()) {
      if (!c.sleeping) continue;
      sleepers = true;
      c.paintPause?.();
    }
    if (sleepers) renderCatalog();
  }
}
$("hostPause").onclick = () => pauseOthers(null);
function defaultLowRamForX86Sim() {
  return prefs.data.lowRam === true || discovered.x86simLowRam === true;
}

$("lowRam").onchange = () => {
  setPref("lowRam", $("lowRam").checked);
  if (discovered.x86simDensity === true) renderEmpty();
  if (farmState.enabled) refreshFarm();
};

const ATD_PREVIEW_NOTE = "ATD screens can be blank. Use Show element list for UI tests or a Google APIs image for visual checks.";
function isAutomatedTestDevice(name) {
  return !!name && ["google_atd", "aosp_atd"].includes(discovered.avdDetails?.[name]?.image_tag);
}

// Keep explicit SDK settings and every non-emulator backend untouched.
function withMemoryPreference(action, args) {
  // Automated test images launch as disposable compact guests from the
  // library. The advanced emulator form supplies its own explicit options.
  if (action === "start_android" && !args.options && !args.window && isAutomatedTestDevice(args.avd)) {
    return { ...args, read_only: args.read_only ?? true, options: { compact: true } };
  }
  if (prefs.data.lowRam !== true) return args;
  if (action === "start_android" && args.options?.low_ram == null && !args.options?.quick_boot) {
    return { ...args, options: { ...args.options, low_ram: true, quick_boot: false } };
  }
  if (action === "start_ios" && args.x86sim && args.x86sim_low_ram == null) {
    return { ...args, x86sim_low_ram: true };
  }
  return args;
}
// ---- sleeping and keep awake (I2-3). The runner's idle monitor pauses an
// idle device ("sleeping"); Keep awake exempts it. Both come from sessions
// rows, so every tab agrees; a row without keep_awake is an older runner.
function keepAwakeShown() {
  const idle = hostInfo.supported ? hostHeadroom(hostInfo.data)?.idlePauseSecs : null;
  // idle_pause_secs 0: only a live group with its own delay pauses, so without
  // one there is nothing to keep awake.
  // missing: POST /keep-awake answered 404, so the toggle cannot work on this runner.
  return keepAwake.supported === true && !keepAwake.missing &&
    (idle !== 0 || [...cards.values()].some((c) => c.idlePause > 0));
}
function sleepTip(card) {
  const idle = card?.idlePause || (hostInfo.supported ? hostHeadroom(hostInfo.data)?.idlePauseSecs : null);
  return "Sleeping · Studio paused it" + (idle > 0 ? " after " + idle + " s without activity" : " while it was idle") +
    " to save CPU. It wakes on your next action.";
}
// Say once why the devices of a live group cannot sleep, not for each of them.
let idleRefusalShown = false;
function showIdleRefusal(sessions) {
  const refused = sessions.find((s) => typeof s.idle_pause_error === "string");
  if (refused && !idleRefusalShown)
    notify("Idle devices stay awake. " + scrubSecrets(refused.idle_pause_error), true);
  idleRefusalShown = !!refused;
}
// Kept-awake targets from a sessions reply. seq: keepAwake.seq when that
// read started; a toggle since then wins over it. Returns true on a change.
function applyKeepAwake(sessions, seq) {
  const rows = Array.isArray(sessions) ? sessions.filter(isRecord) : [];
  if (!rows.length) return false;
  const supported = rows.some((s) => typeof s.keep_awake === "boolean");
  let changed = keepAwake.supported !== supported;
  const first = supported && keepAwake.supported !== true;
  keepAwake.supported = supported;
  if (!supported || seq === keepAwake.seq) {
    const next = new Set(supported
      ? rows.filter((s) => s.keep_awake === true && typeof s.target === "string").map((s) => s.target)
      : []);
    if (next.size !== keepAwake.targets.size || [...next].some((t) => !keepAwake.targets.has(t))) changed = true;
    keepAwake.targets = next;
  }
  // Once: idle_pause_secs says whether anything auto-pauses at all.
  if (first && hostInfo.supported === null) readHost();
  if (changed || keepAwakeShown() !== keepAwake.shown) paintKeepAwake();
  return changed;
}
function paintKeepAwake() {
  keepAwake.shown = keepAwakeShown();
  for (const c of cards.values()) c.setAwake?.(keepAwake.targets.has(c.target));
  renderCatalog();
}
// C18: toggles for one device go one at a time, in click order. A reply
// replaces the list only when no newer toggle started since it was sent;
// an older one is left to the next sessions poll (applyKeepAwake).
const awakeQueue = new Map();
function setKeepAwake(target, on) {
  const run = (awakeQueue.get(target) || Promise.resolve()).then(() => sendKeepAwake(target, on));
  const tail = run.then(() => {}, () => {});
  awakeQueue.set(target, tail);
  tail.then(() => {
    if (awakeQueue.get(target) === tail) awakeQueue.delete(target);
  });
  return run;
}
async function sendKeepAwake(target, on) {
  const seq = ++keepAwake.seq;
  const c = cards.get(target);
  const name = c ? displayName(c) : target;
  try {
    // A toggle that never answers gives up, so the next one for the
    // device goes out; the next sessions poll shows what the runner did.
    const reply = await withDeadline(REQUEST_TIMEOUT_MS, async (signal) => {
      const res = await authFetch("/keep-awake", {
        method: "POST",
        headers: { "Content-Type": "application/json" },
        body: JSON.stringify({ target, on }),
        ...(signal ? { signal } : {}),
      });
      if (res.status === 404) {
        keepAwake.supported = false;
        keepAwake.missing = true;
        paintKeepAwake();
        throw new Error("This runner can't keep devices awake. Update mobile-runner to use Keep awake.");
      }
      if (!res.ok) throw new Error((await res.text()) || "Keep awake failed.");
      return res.json();
    });
    if (seq === keepAwake.seq) {
      // A sessions read that started before this reply is older than it.
      keepAwake.seq++;
      if (Array.isArray(reply?.keep_awake)) {
        keepAwake.targets = new Set(reply.keep_awake.filter((t) => typeof t === "string"));
        paintKeepAwake();
      }
    }
    announce(on ? name + " stays awake. Studio won't pause it when idle." : name + " can sleep again when idle.");
    // Keep awake does not wake a sleeping device by itself.
    // Re-review F18: the wake (resume_device) runs on its own, so a
    // slow resume never holds the next Keep awake change back.
    if (on && c?.sleeping) Promise.resolve(c.wake?.()).catch(() => {});
    return true;
  } catch (err) {
    notify(String(err?.message || err), true);
    return false;
  }
}
// Devices "Pause other devices" pauses: running, pausable, not in a test,
// not used by an agent right now and not kept awake.
function othersToPause(keep) {
  return [...cards.values()].filter((c) => c.target !== keep && c.setPaused && !c.paused && !c.testing &&
    !c.runnerBusy && !c.agent?.running && !keepAwake.targets.has(c.target));
}
async function pauseOthers(keep) {
  const list = othersToPause(keep);
  const awake = [...cards.values()].filter((c) => c.target !== keep && c.setPaused && !c.paused && keepAwake.targets.has(c.target));
  const kept = awake.length ? " " + (awake.length === 1 ? displayName(awake[0]) + " is" : awake.length + " devices are") + " kept awake." : "";
  if (!list.length) {
    notify((keep ? "No other device to pause." : "No device to pause.") + kept);
    return 0;
  }
  const done = await Promise.all(list.map((c) => c.pauseNow()));
  const paused = list.filter((c, i) => done[i]);
  renderCatalog();
  if (!paused.length) notify("Couldn't pause " + (list.length === 1 ? displayName(list[0]) : "the other devices") + ".", true);
  else notify("Paused " + (paused.length === 1 ? displayName(paused[0]) : paused.length + " devices") + "." + kept);
  // Paused devices give memory back over a few seconds.
  if ($("newDialog").open) scheduleHost(2000);
  return paused.length;
}
