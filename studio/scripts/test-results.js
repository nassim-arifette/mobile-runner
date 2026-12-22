// Step × device overview above the per-device results, for runs on two
// or more devices. A cell says what one device did at one step.
const CELL_WORDS = { ok: "Passed", fail: "Failed", skip: "Not run", na: "Not on this device" };
function stepCell(run, row, index) {
  const step = run.args.steps[index];
  if (step?.only && !step.only.includes(row.target)) return { state: "na", time: "" };
  const timed = (row.steps || []).find((s) => s.step === index + 1);
  if (timed)
    return { state: timed.ok ? "ok" : "fail", time: Number.isFinite(timed.duration_ms) ? duration(timed.duration_ms) : "" };
  if (row.ok) return { state: "ok", time: "" };
  const failed = row.failed_step || 0;
  if (failed === index + 1) return { state: "fail", time: "" };
  return { state: failed && index + 1 < failed ? "ok" : "skip", time: "" };
}
function revealResult(target) {
  for (const row of $("matrixRows").children) {
    if (row.dataset.target !== target) continue;
    if (row.tagName === "DETAILS") row.open = true;
    row.scrollIntoView({ block: "nearest" });
    row.querySelector?.("summary")?.focus?.({ preventScroll: true });
  }
}
// R2-14: who a scoped step runs on, in one word when it is one platform.
function scopeWord(run, only) {
  const kinds = new Set(only.map((t) => {
    const engine = String(cards.get(t)?.engine || run?.engines?.get?.(t) || "");
    return engine === "Android" ? "Android" : /vphone|x86sim|isim|ios|simulator/i.test(engine) ? "iPhone" : "";
  }));
  if (kinds.size === 1 && !kinds.has("")) return [...kinds][0];
  return only.length === 1 ? nameOf(run, only[0]) : only.length + " devices";
}
function renderStepGrid(run) {
  const wrap = $("matrixGrid");
  const results = run.res.results;
  wrap.replaceChildren();
  wrap.hidden = results.length < 2 || !run.args.steps.length;
  if (wrap.hidden) return;
  const byTarget = new Map(results.map((r) => [r.target, r]));
  const order = [
    ...run.args.targets.filter((t) => byTarget.has(t)),
    ...results.map((r) => r.target).filter((t) => !run.args.targets.includes(t)),
  ];
  const table = document.createElement("table");
  table.className = "step-grid";
  table.style.setProperty("--devs", String(order.length));
  const caption = document.createElement("caption");
  caption.className = "sr-only";
  caption.textContent = "Steps by device";
  const head = document.createElement("thead");
  const headRow = document.createElement("tr");
  const corner = document.createElement("th");
  corner.className = "sg-corner";
  corner.setAttribute("scope", "col");
  corner.textContent = "Step";
  headRow.append(corner);
  for (const target of order) {
    const row = byTarget.get(target);
    const name = nameOf(run, target);
    const th = document.createElement("th");
    th.setAttribute("scope", "col");
    const b = document.createElement("button");
    b.type = "button";
    b.className = "sg-dev " + (row.ok ? "ok" : "fail");
    // R2-14: columns are narrow, so the header is the short agent ID;
    // the device name is in the tooltip.
    b.textContent = target;
    b.setAttribute("dir", "auto");
    b.title = name + (name === target ? "" : " · " + target) + " · " + (row.ok ? "passed" : "failed") + ". Show its result.";
    b.onclick = () => revealResult(target);
    th.append(b);
    headRow.append(th);
  }
  head.append(headRow);
  const body = document.createElement("tbody");
  run.args.steps.forEach((step, i) => {
    const tr = document.createElement("tr");
    const th = document.createElement("th");
    th.setAttribute("scope", "row");
    th.title = "Step " + (i + 1) + " · " + step.name;
    const num = document.createElement("span");
    num.className = "sg-num";
    num.textContent = String(i + 1);
    const label = document.createElement("span");
    label.className = "sg-step";
    // R2-14: a step that runs on some devices only names them ("Launch app · Android").
    const scope = step.only && order.some((t) => !step.only.includes(t)) ? scopeWord(run, step.only) : "";
    label.textContent = stepLabel(run, i, step.name, "todo") + (scope ? " · " + scope : "");
    if (scope) th.title += " · runs on " + scope;
    label.setAttribute("dir", "auto");
    th.append(num, label);
    tr.append(th);
    for (const target of order) {
      const cell = stepCell(run, byTarget.get(target), i);
      const td = document.createElement("td");
      td.className = "sg-cell " + cell.state;
      td.title = nameOf(run, target) + " · " + CELL_WORDS[cell.state] + (cell.time ? " · " + cell.time : "");
      const ico = document.createElement("span");
      ico.className = "sg-ico";
      ico.setAttribute("aria-hidden", "true");
      ico.innerHTML = cell.state === "ok" ? ICONS.check : cell.state === "fail" ? ICONS.close : cell.state === "skip" ? ICONS.dash : "";
      const words = document.createElement("span");
      words.className = "sr-only";
      words.textContent = CELL_WORDS[cell.state];
      const time = document.createElement("span");
      time.className = "sg-time";
      time.textContent = cell.time;
      td.append(ico, words, time);
      tr.append(td);
    }
    body.append(tr);
  });
  table.append(caption, head, body);
  wrap.append(table);
}
// Draws a finished run into #matrixReport. Failures come first.
function renderResult(run) {
  const res = run.res;
  const passed = res.results.filter((r) => r.ok).length;
  const total = res.results.length;
  const summary = passed + " of " + total + (total === 1 ? " device" : " devices") + " passed · " + elapsedText(run.elapsed);
  const list = $("matrixRows");
  list.replaceChildren();
  runSteps.clear();
  for (const entry of run.files.values()) entry.views = [];
  const ordered = [...res.results.filter((r) => !r.ok), ...res.results.filter((r) => r.ok)];
  for (const row of ordered) {
    const name = nameOf(run, row.target);
    const detail = document.createElement("details");
    detail.className = "matrix-result " + (row.ok ? "is-passed" : "is-failed");
    detail.dataset.target = row.target;
    const head = document.createElement("summary");
    const target = document.createElement("strong");
    target.className = row.ok ? "test-passed" : "test-failed";
    target.textContent = (row.ok ? "Passed · " : "Failed · ") + name;
    // R2-04: the device's own step count, and its total time said as such
    // (the tool name is in Details and the step's tooltip).
    const info = document.createElement("span");
    const failedAt = row.failed_step ? failedAtText(run, row.target, row.failed_step) : "";
    info.textContent = [
      row.ok ? row.completed + (row.completed === 1 ? " step" : " steps") :
        failedAt ? failedAt.charAt(0).toUpperCase() + failedAt.slice(1) : "",
      row.phase === "admission" ? "Not started" : "",
      Number.isFinite(row.boot_ms) ? "boot " + duration(row.boot_ms) : "",
      Number.isFinite(row.duration_ms) ? "ran " + duration(row.duration_ms) : "",
      Number.isFinite(row.stop_ms) ? "stop " + duration(row.stop_ms) : "",
    ].filter(Boolean).join(" · ");
    if (row.tool) info.title = "Scenario step " + (row.failed_step || "?") + " · " + row.tool;
    const id = document.createElement("code");
    id.className = "res-id";
    id.textContent = row.target;
    id.hidden = name === row.target;
    const ico = document.createElement("i");
    ico.className = "res-ico " + (row.ok ? "ok" : "fail");
    ico.innerHTML = row.ok ? ICONS.passed : ICONS.failed;
    ico.setAttribute("aria-hidden", "true");
    head.append(target, info, id, ico);
    detail.append(head);
    const line = (text, className) => {
      const p = document.createElement("p");
      p.textContent = text;
      if (className) p.className = className;
      detail.append(p);
    };
    if (!row.ok) line(failureSentence(row, run), "result-sentence");
    if (row.error) {
      // The runner's error, verbatim, with a copy button in its corner.
      const box = document.createElement("div");
      box.className = "result-error";
      const text = document.createElement("p");
      text.className = "test-failed";
      text.textContent = row.error;
      const copy = iconBtn("copy", "Copy error", () => copyText(row.error, copy), "result-copy");
      box.append(text, copy);
      detail.append(box);
    }
    if (row.stop_error && row.stop_error !== row.error) line(row.stop_error, "test-failed");
    const files = row.evidence || {};
    // I2-3: the screenshot as a thumbnail and the log tail, inline. Failed
    // rows load at once; a passed row loads when it is opened.
    const shown = run.res.report_error ? null : evidenceBlock(run, row, !row.ok);
    if (shown) detail.append(shown);
    else
      for (const [key, label] of [["screenshot", "Screenshot"], ["log", "Device log"]]) {
        if (files[key]) line(label + " · " + files[key], "evidence");
        if (files[key + "_error"]) line(label + " unavailable · " + files[key + "_error"], "evidence test-failed");
      }
    const steps = stepList(row, run);
    if (steps) detail.append(steps);
    detail.open = !row.ok || !!(files.screenshot_error || files.log_error);
    // C36: a passed row that starts open (a capture failed) loads now too.
    if (shown && detail.open) shown.load();
    else if (shown) detail.ontoggle = () => detail.open && shown.load();
    if (detail.children.length > 1) {
      if (!row.ok) {
        const actions = resultActions(row, run);
        if (actions.children.length) detail.append(actions);
      }
      list.append(detail);
    } else {
      const plain = document.createElement("div");
      plain.className = "matrix-result matrix-head is-passed";
      plain.dataset.target = row.target;
      plain.append(target, info, id, ico);
      list.append(plain);
    }
  }
  renderStepGrid(run);
  $("matrixSummary").textContent = summary;
  $("matrixSummary").className = res.ok ? "test-passed" : "test-failed";
  $("matrixReportIcon").className = "report-ico " + (res.ok ? "test-passed" : "test-failed");
  $("matrixReportIcon").innerHTML = res.ok ? ICONS.check : ICONS.close;
  $("matrixRunMeta").textContent = [clockTime(run.at), scenarioLine(run)].filter(Boolean).join(" · ");
  $("matrixReportPath").textContent = res.report || "";
  $("matrixReportPath").title = res.report || "";
  $("matrixPath").hidden = !res.report;
  $("matrixReportError").textContent = res.report_error ? "Report unavailable · " + res.report_error : "";
  $("matrixReportError").hidden = !res.report_error;
  $("matrixRawResult").textContent = JSON.stringify(res, null, 2);
  $("matrixDetails").open = false;
  $("matrixDetails").hidden = false;
  viewedRun = run;
  run.seen = run.seen || $("matrixDialog").open;
  setTestView("result");
  focusTestSummary();
  return summary;
}
// The submit button disappears with the form: keep keyboard users in the
// panel instead of on <body>. Focus elsewhere on the page is left alone.
function focusTestSummary() {
  if (!$("matrixDialog").open || testTabName !== "test") return;
  const active = document.activeElement;
  if (!active || active === document.body || active.closest?.("#inspector")) $("matrixSummary").focus();
}
// The running view: one row per device. run_matrix answers once at the end;
// newer runners report real step progress (sessions[].progress and
// GET /matrix-status). Without it a row says "Running · m:ss": nothing is guessed.
function renderRunning(run) {
  const n = run.args.targets.length;
  $("matrixSummary").className = "test-running";
  $("matrixReportIcon").className = "report-ico test-running";
  $("matrixReportIcon").replaceChildren();
  $("matrixRunMeta").textContent = scenarioLine(run);
  $("matrixGrid").hidden = true;
  $("matrixGrid").replaceChildren();
  const list = $("matrixRows");
  list.replaceChildren();
  runSteps.clear();
  for (const target of run.args.targets) {
    const row = document.createElement("div");
    row.className = "run-target";
    row.dataset.target = target;
    const ico = document.createElement("i");
    ico.className = "res-ico spin";
    ico.setAttribute("aria-hidden", "true");
    const name = document.createElement("strong");
    name.textContent = nameOf(run, target);
    name.setAttribute("dir", "auto");
    const step = document.createElement("span");
    step.className = "run-step";
    step.setAttribute("dir", "auto");
    const id = document.createElement("code");
    id.className = "res-id";
    id.textContent = target;
    id.hidden = name.textContent === target;
    const track = document.createElement("div");
    track.className = "run-track";
    track.hidden = true;
    row.append(name, step, id, ico, track);
    list.append(row);
    runSteps.set(target, { row, ico, step, track, key: "" });
    paintProgress(run, target);
  }
  $("matrixPath").hidden = $("matrixReportError").hidden = $("matrixDetails").hidden = true;
  viewedRun = null;
  setTestView("running");
  updateRunClock(n);
  focusTestSummary();
}
function updateRunClock() {
  if (!currentRun) return;
  const text = "Running on " + devicesText(currentRun.args.targets.length) + " · " +
    clock(performance.now() - currentRun.started);
  if (testView === "running") $("matrixSummary").textContent = text;
  for (const target of currentRun.args.targets) paintProgress(currentRun, target);
  renderRunChip();
  if (testTabName === "runs" && $("matrixDialog").open) renderRuns();
}
function tickRun() {
  runTick = null;
  if (!currentRun || linkExpired) return;
  updateRunClock();
  // SEC-04: no reads while the page is hidden; one at once when it shows.
  if (!document.hidden) pollMatrix();
  runTick = setTimeout(tickRun, 1000);
}
document.addEventListener("visibilitychange", () => {
  if (document.hidden) return;
  if (currentRun) pollMatrix();
  if (hostWanted()) readHost();
});
