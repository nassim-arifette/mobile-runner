function renderResultActions() {
  const run = viewedRun;
  const result = testView === "result" && run;
  const failed = result ? run.res.results.filter((r) => !r.ok).length : 0;
  $("rerunFailed").hidden = !failed;
  $("runAgain").hidden = !result;
  $("rerunFailed").className = "btn primary";
  $("runAgain").className = failed ? "btn" : "btn primary";
  $("runAgain").textContent = failed ? "Run all again" : "Run again";
  $("rerunFailed").textContent = failed === 1 ? "Rerun failed device" : "Rerun " + failed + " failed";
}
function renderRunChip() {
  const chip = $("runChip");
  const run = currentRun || runs[0];
  chip.hidden = !run || !!$("matrixDialog").open;
  $("matrixBtn").dataset.state = currentRun ? "running" : runs[0] ? (runs[0].res.ok ? "passed" : "failed") : "";
  if (chip.hidden) return;
  const live = run === currentRun;
  const icon = chip.querySelector(".run-chip-ico");
  if (live) {
    chip.className = "run-chip running";
    icon.replaceChildren();
    $("runChipText").textContent = "Testing · " + clock(performance.now() - run.started);
    chip.title = "Test running on " + devicesText(run.args.targets.length) + ". Show the test panel.";
  } else {
    const passed = run.res.results.filter((r) => r.ok).length;
    chip.className = "run-chip " + (run.res.ok ? "passed" : "failed");
    icon.innerHTML = run.res.ok ? ICONS.check : ICONS.close;
    $("runChipText").textContent = passed + " of " + run.res.results.length + " passed";
    chip.title = "Last test: " + passed + " of " + run.res.results.length + " devices passed. Show the result.";
  }
  chip.setAttribute("aria-label", chip.title);
}
$("runChip").onclick = () => {
  const run = currentRun || runs[0];
  if (!run) return;
  showTestTab("test");
  openRun(run);
  openTestPanel();
};
// The smoke test: one wait_ready step on each running device (up to 8)
// with a screenshot saved as evidence on every run (run_matrix has no
// screenshot step). It installs, taps and types nothing. Paused devices
// are left asleep.
const SMOKE_STEPS = [{ name: "wait_ready", arguments: { timeout_ms: 60000 } }];
function smokeTargets() {
  return [...cards.values()].filter((c) => c.screenReady && !c.paused).slice(0, 8).map((c) => c.target);
}
function renderSmoke() {
  const n = smokeTargets().length;
  $("smokeTest").disabled = !n || matrixBusy;
  $("smokeHint").textContent = n
    ? "Checks that " + (n === 1 ? "the running device is" : "the " + n + " running devices are") +
      " ready and saves a screenshot of each. Nothing is installed, tapped or typed."
    : "Start a device first. The smoke test checks that each running device is ready and saves a screenshot.";
}
function runSmokeTest() {
  const targets = smokeTargets();
  if (!targets.length || matrixBusy) return renderSmoke();
  return runMatrix({ targets, steps: SMOKE_STEPS.map((s) => ({ ...s, arguments: { ...s.arguments } })),
    evidence: { when: "always", logs: false } }, { mode: "smoke" });
}
$("smokeTest").onclick = () => runSmokeTest();
function renderRuns() {
  const list = $("matrixRuns");
  const items = currentRun ? [currentRun, ...runs] : runs;
  $("runsEmpty").hidden = items.length > 0;
  if (!items.length) renderSmoke();
  $("runsCount").textContent = String(runs.length);
  $("runsCount").hidden = !runs.length;
  list.replaceChildren();
  for (const run of items) {
    const live = run === currentRun;
    const b = document.createElement("button");
    b.type = "button";
    b.className = "run-row " + (live ? "running" : run.res.ok ? "passed" : "failed");
    const ico = document.createElement("span");
    ico.className = "run-ico";
    ico.setAttribute("aria-hidden", "true");
    if (!live) ico.innerHTML = run.res.ok ? ICONS.passed : ICONS.failed;
    const title = document.createElement("span");
    title.className = "run-title";
    const passed = live ? 0 : run.res.results.filter((r) => r.ok).length;
    title.textContent = live
      ? "Running on " + devicesText(run.args.targets.length)
      : passed + " of " + run.res.results.length + (run.res.results.length === 1 ? " device" : " devices") + " passed";
    const time = document.createElement("span");
    time.className = "run-time";
    time.textContent = live ? clock(performance.now() - run.started) : clockTime(run.at) + " · " + elapsedText(run.elapsed);
    const sub = document.createElement("span");
    sub.className = "run-sub";
    sub.textContent = scenarioLine(run);
    const devs = document.createElement("span");
    devs.className = "run-devs";
    devs.textContent = run.args.targets.map((t) => nameOf(run, t)).join(", ");
    b.append(ico, title, time, sub, devs);
    if (run === (live ? (testView === "running" ? run : null) : viewedRun)) b.setAttribute("aria-current", "true");
    b.onclick = () => {
      showTestTab("test");
      openRun(run);
      $("testTab").focus();
    };
    list.append(b);
  }
}
function openRun(run) {
  if (!run) return;
  if (run === currentRun) renderRunning(run);
  else {
    run.seen = true;
    renderResult(run);
  }
}
function openRunFor(target) {
  const run = currentRun?.names.has(target) ? currentRun : runs.find((r) => r.names.has(target));
  if (!run) return;
  if (!$("matrixDialog").open) prepareTestForm();
  showTestTab("test");
  openRun(run);
  openTestPanel();
  revealResult(target);
}
// Rerun a finished run's exact scenario on some of its devices. Steps
// scoped with "only" keep only those devices; empty ones are dropped.
function rerunRun(run, targets) {
  const live = run.args.farm ? targets : targets.filter((t) => cards.has(t));
  if (!live.length) {
    matrixStatus(targets.length === 1 ? "That device is no longer running." : "Those devices are no longer running.", true);
    return;
  }
  // C03: a target that is now another device (same name, other serial,
  // AVD or VM) is never sent the old steps, typed text or log consent.
  // The form opens with the run's scenario and that device unselected.
  const replaced = run.args.farm ? [] : live.filter((t) => !sameDevice(run, t));
  if (replaced.length) {
    showTestTab("test");
    setTestView("form");
    restoreRun(run, live.filter((t) => !replaced.includes(t)));
    const message = replaced.join(", ") + (replaced.length === 1
      ? " is now a different device. Select it again to test it."
      : " are now different devices. Select them again to test them.");
    matrixStatus(message, true);
    announce(message);
    return;
  }
  const steps = run.args.steps
    .map((s) => s.only ? { ...s, only: s.only.filter((t) => live.includes(t)) } : s)
    .filter((s) => !s.only || s.only.length);
  const args = { ...run.args, targets: live, steps };
  if (args.farm) {
    const devices = Object.fromEntries(live.map((t) => [t, args.farm.devices[t]]));
    args.farm = { ...args.farm, devices };
  }
  return runMatrix(args, run.meta);
}
$("rerunFailed").onclick = () => {
  if (viewedRun) rerunRun(viewedRun, viewedRun.res.results.filter((r) => !r.ok).map((r) => r.target));
};
$("runAgain").onclick = () => {
  if (viewedRun) rerunRun(viewedRun, viewedRun.args.targets);
};
const baseTitle = document.title || "Mobile Runner Studio";
document.addEventListener("visibilitychange", () => {
  if (!document.hidden && !currentRun && !linkExpired) document.title = baseTitle;
});
// fromForm: the form holds this run's scenario (Edit test has nothing to restore).
async function runMatrix(args, meta, fromForm) {
  if (matrixBusy || farmState.launching || groupUploading) return;
  matrixBusy = $("matrixInputs").disabled = $("copyScenario").disabled = $("submitMatrix").disabled = true;
  $("rerunFailed").disabled = $("runAgain").disabled = true;
  $("submitMatrixLabel").textContent = "Running…";
  matrixStatus("");
  const run = {
    id: ++runSeq,
    args,
    meta,
    at: new Date(),
    started: performance.now(),
    startedAt: Date.now(),
    elapsed: 0,
    res: null,
    seen: false,
    names: new Map(args.targets.map((t) => [t, args.farm ? args.farm.devices[t].x86sim || t
      : cards.has(t) ? displayName(cards.get(t)) : t])),
    // C03: which device each target was (deviceIdent), for Run again and Edit test.
    idents: new Map(args.targets.filter((t) => cards.has(t)).map((t) => [t, deviceIdent(cards.get(t))])),
    // Re-review F02: the session each target has now. The runner runs no
    // step on a target whose name went to another device meanwhile.
    sessions: Object.fromEntries(args.targets.map((t) => [t, cards.get(t)?.session ?? null]).filter(([, n]) => n !== null)),
    // Re-review F12: this call's id, echoed in its progress. Another run
    // on the same device (an agent's) is never taken for this one.
    request: "studio-" + Math.random().toString(36).slice(2, 10) + "-" + (runSeq + 1),
    // target -> the runner's progress (cleanProgress), and the run_id it reported.
    // baseline (C19): the highest run_id listed before run_matrix was sent.
    progress: new Map(),
    runId: null,
    baseline: undefined,
    // evidence file -> { state, url, text }: Blob URLs, revoked on eviction.
    files: new Map(),
  };
  currentRun = run;
  if (fromForm) formShows = run;
  clearBadges();
  if (!args.farm) for (const target of args.targets) setBadge(target, "running", "Testing");
  showTestTab("test");
  renderRunning(run);
  announce("Running the test on " + devicesText(args.targets.length) + "…");
  clearTimeout(runTick);
  runTick = setTimeout(tickRun, 1000);
  if (document.hidden) document.title = "Running test – " + baseTitle;
  try {
    // C19: read what the runner lists before sending, never after.
    run.baseline = await matrixBaseline();
    // The run's args stay as the scenario (copies, Edit test); the call
    // adds the session numbers and, for a runner that reports progress,
    // the request id (BACKEND-API.md, "Re-review fixes").
    const sent = { ...args };
    if (!args.farm && Object.keys(run.sessions).length) sent.sessions = run.sessions;
    if (matrixWatch.supported === true) sent.request = run.request;
    else run.request = null;
    // C11: errors, the raw JSON and every copy use the masked result.
    const res = safeResult(JSON.parse(await call("run_matrix", sent)));
    run.elapsed = performance.now() - run.started;
    run.res = res;
    currentRun = null;
    runs.unshift(run);
    if (runs.length > 10) for (const old of runs.splice(10)) dropEvidence(old);
    if (!args.farm) for (const r of res.results)
      setBadge(r.target, r.ok ? "passed" : "failed",
        r.ok ? "Passed" : "Failed" + (r.failed_step ? " · " + failedAtText(run, r.target, r.failed_step) : ""));
    const summary = renderResult(run);
    announce("Test finished. " + summary);
    if ($("matrixDialog").open) $("matrixReport").scrollIntoView({ block: "nearest" });
    else notify(summary, !res.ok);
    if (document.hidden) document.title = (res.ok ? "Passed" : "Failed") + " – " + baseTitle;
    await refresh(false);
    if (!args.farm) for (const target of args.targets) cards.get(target)?.requestPreview();
  } catch (err) {
    if (!args.farm) for (const target of args.targets) setBadge(target, null);
    setTestView("form");
    announce("The test could not run.");
    if ($("matrixDialog").open) matrixStatus(scrubSecrets(err.message), true);
    else notify(scrubSecrets(err.message), true);
    if (document.hidden) document.title = baseTitle;
  } finally {
    if (currentRun === run) currentRun = null;
    clearTimeout(runTick);
    runTick = null;
    matrixBusy = $("matrixInputs").disabled = $("copyScenario").disabled = $("submitMatrix").disabled = false;
    $("rerunFailed").disabled = $("runAgain").disabled = false;
    renderTestChrome();
    renderRunChip();
    renderRuns();
  }
}
$("matrixForm").onsubmit = async (e) => {
  e.preventDefault();
  if (matrixBusy) return;
  $("matrixManualCopy").hidden = true;
  let args;
  try {
    args = matrixArgs();
  } catch (err) {
    setTestView("form");
    if ($("matrixDialog").open) {
      matrixStatus(err.message, true);
      focusInvalid(err.message);
    } else notify(err, true);
    return;
  }
  rememberTestFields();
  await runMatrix(args, formMeta(), true);
};
