// ---- live progress (I2-3). Fields: BACKEND-API.md "The progress object".
const PROGRESS_STATES = new Set(["running", "passed", "failed"]);
const PROGRESS_PHASES = new Set(["queued", "boot", "step", "snapshot", "evidence", "stopping", "done"]);
// A progress object from the runner, checked field by field; null when unusable.
function cleanProgress(p) {
  if (!isRecord(p)) return null;
  const whole = (v) => (Number.isSafeInteger(v) && v >= 0 ? v : null);
  const total = whole(p.total);
  if (!total) return null;
  const step = Math.min(whole(p.step) ?? 0, total);
  const completed = (Array.isArray(p.completed) ? p.completed : [])
    .filter((c) => isRecord(c) && whole(c.step) && c.step <= total)
    .slice(-32)
    .map((c) => ({ step: c.step, index: whole(c.index) || 0, ok: c.ok === true, ms: whole(c.duration_ms) }));
  return {
    runId: whole(p.run_id),
    state: PROGRESS_STATES.has(p.state) ? p.state : "running",
    phase: PROGRESS_PHASES.has(p.phase) ? p.phase : "step",
    step,
    index: whole(p.index) || 0,
    total,
    tool: clipText(p.tool, 40),
    label: clipText(p.label, 160),
    startedMs: whole(p.started_ms),
    stepStartedMs: whole(p.step_started_ms),
    finishedMs: whole(p.finished_ms),
    completed,
    // The run_matrix request id: a string, null for a call without one,
    // undefined from a runner that does not report it.
    request: typeof p.request === "string" ? p.request.slice(0, 64) : p.request === null ? null : undefined,
  };
}
// True when b is the same report as a or a later one. Two polls (sessions
// and /matrix-status) answer out of order; an older answer never wins.
function progressNewer(a, b) {
  if (!a) return true;
  if (!b) return false;
  if (a.runId !== b.runId) return (b.startedMs ?? 0) >= (a.startedMs ?? 0);
  if (a.state !== "running") return b.state !== "running";
  if (b.state !== "running") return true;
  const at = (p) => p.stepStartedMs ?? 0;
  return at(b) > at(a) || (at(b) === at(a) && b.completed.length >= a.completed.length);
}
// A step's own clock: "2.1 s" (tenths under 10 s), "14 s", "1 min 4 s".
function liveElapsed(ms) {
  if (!Number.isFinite(ms) || ms < 0) return "";
  return ms < 10000 ? (Math.floor(ms / 100) / 10).toFixed(1) + " s" : elapsedText(ms);
}
// One line of progress for a device, from the runner's own report.
// now: the runner's clock (runnerNow), for the current step's elapsed time.
// R2-04: with the run, the step is named the way the results name it
// (Studio's stepLabel for progress.index); the runner's label otherwise.
function progressText(p, now, run) {
  if (!p) return "";
  if (p.state === "passed") return "Passed · " + p.total + (p.total === 1 ? " step" : " steps");
  if (p.state === "failed") {
    const last = p.completed[p.completed.length - 1];
    if (last && !last.ok) return "Failed at step " + last.step + " of " + p.total;
    return !run?.args?.farm && p.step === p.total && p.phase !== "step" ? "Failed reading the screen" : "Failed";
  }
  if (p.phase === "queued") return "Queued";
  if (p.phase === "boot") return "Starting device…";
  if (p.phase === "stopping") return "Stopping device…";
  if (p.phase === "snapshot") return "Reading the screen…";
  if (p.phase === "evidence") return "Saving evidence…";
  if (!p.step) return "Starting…";
  const took = Number.isFinite(now) && p.stepStartedMs ? liveElapsed(Math.max(0, now - p.stepStartedMs)) : "";
  const step = run && p.index ? run.args.steps[p.index - 1] : null;
  const label = step ? stepLabel(run, p.index - 1, step.name, "todo") : displayQuotes(p.label);
  return ["Step " + p.step + " of " + p.total, label, took].filter(Boolean).join(" · ");
}
// The card badge: short, with the full line as its tooltip.
function progressBadge(p) {
  if (!p || p.state !== "running") return "Testing";
  if (p.phase === "snapshot" || p.phase === "evidence" || !p.step) return "Testing";
  return "Testing · " + p.step + " of " + p.total;
}
// The runner's clock: /matrix-status now_ms, else the activity feed's, else ours.
function runnerNow() {
  if (matrixWatch.nowAt) return matrixWatch.nowMs + (performance.now() - matrixWatch.nowAt);
  if (activity.nowAt) return serverNow();
  return Date.now();
}
// The steps that apply to one target, as [step, request index] pairs:
// progress.step counts these (steps scoped with "only" may skip it).
function targetSteps(run, target) {
  return run.args.steps.map((s, i) => [s, i]).filter(([s]) => !s.only || s.only.includes(target));
}
// Progress for a device in the running test, from sessions or /matrix-status.
// C19: run_id grows with every run_matrix of this runner process, and
// finished progress stays listed for a minute. So progress is ours only
// when its run_id is above the highest one listed just before our
// run_matrix was sent (run.baseline), and a run is first recognized by
// a running state: an earlier run's final state is never adopted.
function noteProgress(target, raw) {
  const run = currentRun;
  if (!run || !run.names.has(target) || run.baseline === undefined) return;
  const p = cleanProgress(raw);
  if (!p) return;
  // Re-review F12: progress that names its request is ours only with
  // our id. An agent's run_matrix on the same device (no id, or its
  // own) never moves this run's badge or unlocks the device.
  if (run.request && p.request !== undefined && p.request !== run.request) return;
  // A run that held the device before ours started is someone else's.
  if (Number.isFinite(p.startedMs) && p.startedMs < run.startedAt - 2000) return;
  if (p.runId != null && p.runId <= run.baseline) return;
  if (run.runId == null && p.runId != null) {
    if (p.state !== "running") return;
    run.runId = p.runId;
  }
  if (p.runId != null && p.runId !== run.runId) return;
  if (!progressNewer(run.progress.get(target), p)) return;
  run.progress.set(target, p);
  paintProgress(run, target);
}
function paintProgress(run, target) {
  const p = run.progress.get(target);
  const live = run === currentRun;
  const done = p && p.state !== "running";
  const text = p ? progressText(p, runnerNow(), run) : "Running · " + clock(performance.now() - run.started);
  const view = runSteps.get(target);
  if (view && live && testView === "running") {
    view.step.textContent = text;
    view.row.dataset.stepProgress = p && p.step ? p.step + "/" + p.total : "";
    view.row.classList.toggle("is-done", !!done);
    view.ico.className = "res-ico " + (!done ? "spin" : p.state === "passed" ? "ok" : "fail");
    view.ico.innerHTML = !done ? "" : p.state === "passed" ? ICONS.passed : ICONS.failed;
    paintTrack(run, target, p, view);
  }
  if (!live) return;
  const badge = testBadges.get(target);
  if (done && badge?.[0] === "running") {
    // The runner released the device: its final state is true now, before
    // the other devices finish. The run_matrix reply has the last word.
    const failed = p.state === "failed";
    const at = failed ? p.completed[p.completed.length - 1] : null;
    setBadge(target, failed ? "failed" : "passed",
      failed ? "Failed" + (at && !at.ok && at.step ? " · step " + at.step + " of " + p.total : "") : "Passed");
  } else if (!done && badge?.[0] === "running") setBadge(target, "running", progressBadge(p), p ? text : "");
}
// Ticks, one per step of this device: passed, current, failed, still to run.
function paintTrack(run, target, p, view) {
  const track = view.track;
  if (!p) {
    track.hidden = true;
    return;
  }
  const failedAt = p.completed.find((c) => !c.ok)?.step || 0;
  const states = [];
  for (let i = 1; i <= p.total; i++) {
    const ok = p.state === "passed" || i < p.step || p.completed.some((c) => c.step === i && c.ok);
    states.push(failedAt === i ? "fail" : ok ? "ok" : i === p.step && p.state === "running" ? "now" : "todo");
  }
  const key = states.join(",");
  track.hidden = false;
  if (key === view.key) return;
  view.key = key;
  const plan = targetSteps(run, target);
  track.setAttribute("role", "img");
  track.setAttribute("aria-label", states.filter((s) => s === "ok").length + " of " + p.total + " steps passed");
  track.replaceChildren();
  states.forEach((state, i) => {
    const tick = document.createElement("span");
    tick.className = "run-tick " + state;
    const [step, index] = plan[i] || [];
    const done = p.completed.find((c) => c.step === i + 1);
    const label = step ? stepLabel(run, index, step.name, state === "ok" ? "ok" : state === "fail" ? "fail" : "todo") : "";
    tick.title = ["Step " + (i + 1), label, done && Number.isFinite(done.ms) ? duration(done.ms) : ""]
      .filter(Boolean).join(" · ");
    track.append(tick);
  });
}
// GET /matrix-status, once a second while a test runs (BACKEND-API.md).
// It also has the final state of devices that finished between two
// sessions polls. 404: an older runner; sessions progress is still used.
async function readMatrixStatus() {
  const res = await authFetch("/matrix-status");
  if (res.status === 404) {
    matrixWatch.supported = false;
    return null;
  }
  if (!res.ok) return null;
  const reply = await res.json();
  matrixWatch.supported = true;
  if (Number.isFinite(reply?.now_ms)) {
    matrixWatch.nowMs = reply.now_ms;
    matrixWatch.nowAt = performance.now();
  }
  return isRecord(reply?.targets) ? reply : null;
}
async function pollMatrix() {
  const run = currentRun;
  if (!run || run.baseline === undefined || matrixWatch.supported === false || matrixWatch.inflight) return;
  matrixWatch.inflight = true;
  try {
    const reply = await readMatrixStatus();
    if (run !== currentRun || !reply) return;
    // Running entries first: a run is recognized by its running state.
    const entries = Object.entries(reply.targets)
      .sort(([, a], [, b]) => (b?.state === "running") - (a?.state === "running"));
    for (const [target, p] of entries) noteProgress(target, p);
  } catch {
  } finally {
    matrixWatch.inflight = false;
  }
}
// C19: the highest run_id the runner lists right before our run_matrix
// is sent (0 when none, or on a runner without /matrix-status). The run
// waits for it 3 s at most; then only a running state is adopted.
const BASELINE_WAIT_MS = 3000;
async function matrixBaseline() {
  if (matrixWatch.supported === false) return 0;
  const expired = {};
  let timer;
  const read = readMatrixStatus().catch((err) => (err?.expired ? expired : null));
  const late = new Promise((resolve) => {
    timer = setTimeout(() => resolve(null), BASELINE_WAIT_MS);
  });
  const reply = await Promise.race([read, late]);
  clearTimeout(timer);
  if (reply === expired) throw expiredError();
  let max = 0;
  for (const p of Object.values(reply?.targets || {}))
    if (isRecord(p) && Number.isSafeInteger(p.run_id) && p.run_id > max) max = p.run_id;
  return max;
}
