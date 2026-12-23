// ------------------------------------------------------------ test panel
// #matrixDialog docks in the inspector. The Test tab shows the guided form,
// the running view or a result; the Runs tab keeps the last 10 runs of this
// page in memory. guidedSteps() and matrixArgs() build every scenario.
const matrixChoices = () => farmState.enabled ? farmChoices() :
  [...$("matrixTargets").querySelectorAll("input")].filter((i) => i.checked);
function matrixStatus(message, failed = false) {
  $("matrixStatus").textContent = message;
  $("matrixStatus").classList.toggle("test-failed", failed);
}
const IOS_ENGINE_NAMES = { vphone: "vphone", x86Sim: "x86Sim", isim: "isim", Appium: "Appium" };
// Installed app or local build, per platform. A path always means a local build.
const appMode = { Android: "installed", Ios: "installed" };
function renderAppModes() {
  for (const platform of ["Android", "Ios"]) {
    if ($("matrix" + platform + "Path").value.trim()) appMode[platform] = "build";
    const build = appMode[platform] === "build";
    $("matrix" + platform + "PathField").hidden = !build;
    $("matrix" + platform + "Installed").setAttribute("aria-pressed", String(!build));
    $("matrix" + platform + "Build").setAttribute("aria-pressed", String(build));
  }
}
function setAppMode(platform, mode, focus) {
  const path = $("matrix" + platform + "Path");
  if (mode === "installed" && path.value) {
    // Keep the path aside so switching back restores it; an installed app sends none.
    path.dataset.stash = path.value;
    if (path.dataset.buildEngine) path.dataset.stashEngine = path.dataset.buildEngine;
    delete path.dataset.buildEngine;
    path.value = "";
  } else if (mode === "build" && !path.value && path.dataset.stash) {
    path.value = path.dataset.stash;
    if (path.dataset.stashEngine) path.dataset.buildEngine = path.dataset.stashEngine;
  }
  if (mode === "build") {
    delete path.dataset.stash;
    delete path.dataset.stashEngine;
  }
  appMode[platform] = mode;
  renderAppModes();
  $("matrixManualCopy").hidden = true;
  if (focus) $(mode === "build" ? "matrix" + platform + "Path" : "matrix" + platform + "Id").focus();
}
for (const platform of ["Android", "Ios"]) {
  $("matrix" + platform + "Installed").onclick = () => setAppMode(platform, "installed", true);
  $("matrix" + platform + "Build").onclick = () => setAppMode(platform, "build", true);
}
$("matrixAndroidPlat").querySelector(".plat-ico").innerHTML = ICONS.android;
$("matrixIosPlat").querySelector(".plat-ico").innerHTML = ICONS.apple;
function evidenceSummary() {
  const when = $("matrixEvidence").value;
  if (when === "off") return "No screenshots or logs";
  return (when === "always" ? "Screenshots on every run" : "Screenshots on failure") +
    " · logs " + ($("matrixLogs").checked ? "on" : "off");
}
// Counts, labels and visibility that follow the form state.
function renderTestChrome() {
  const all = $("matrixTargets").querySelectorAll("input");
  const n = matrixChoices().length;
  $("matrixTargetCount").textContent = farmState.enabled ? n + (n === 1 ? " job" : " jobs")
    : all.length ? n + " of " + all.length + " selected" : "";
  $("matrixLimits").hidden = !farmState.enabled && all.length < 2;
  $("selectionCommands").hidden = farmState.enabled || all.length < 2;
  const mixed = new Set([...all].map((i) => i.dataset.engine === "Android")).size > 1;
  $("selectAndroidLive").hidden = $("selectAppleLive").hidden = !mixed;
  $("submitMatrixLabel").textContent = n ? "Run on " + n + (n === 1 ? " device" : " devices") : "Run test";
  $("matrixEvidenceSummary").textContent = evidenceSummary();
  const selection = liveSelection();
  renderGroupMemory(selection);
  renderGroupInstall(selection);
  renderAppModes();
}
function updateMatrixFields() {
  const engines = new Set(matrixChoices().map((i) => i.dataset.engine));
  $("matrixApps").hidden = !engines.size;
  $("matrixAndroid").hidden = !engines.has("Android");
  $("matrixStableTapField").hidden = matrixAdvanced || !engines.has("Android");
  $("matrixReadyMinutes").disabled = $("matrixReadyField").hidden = matrixAdvanced || !engines.has("vphone");
  engines.delete("Android");
  $("matrixIos").hidden = !engines.size;
  const hints = {
    isim: "For isim, install a local .app directory built with the isim SDK before the first launch.",
    vphone: "vphone uses a local .ipa file.",
    x86Sim: "For x86Sim, select a local .app or .xcarchive directory, or a .ipa, .zip, .tar, .tar.gz or .tgz file with one compatible app.",
    Appium: "Use a build path accessible to the Appium server.",
  };
  const help = [...engines].map((e) => hints[e]);
  if ([...engines].some((e) => e !== "vphone")) {
    help.push("Paste the JSON from mobile-runner build-ios into the path field to fill both fields.");
  }
  $("matrixIosHint").textContent = help.join(" ");
  $("matrixIosPath").placeholder = engines.has("vphone") ? "MyApp.ipa" : "MyApp.app";
  $("matrixIosEngines").textContent = [...engines].map((e) => IOS_ENGINE_NAMES[e] || e).join(" · ");
  const logs = $("matrixLogs");
  logs.disabled = $("matrixEvidence").value === "off";
  if (logs.disabled) logs.checked = false;
  $("matrixProcessField").hidden = !logs.checked || !engines.has("vphone");
  $("matrixManualCopy").hidden = true;
  renderTestChrome();
}
  $("matrixIosPath").oninput = () => {
    const field = $("matrixIosPath");
    delete field.dataset.buildEngine;
    if (!field.value.trimStart().startsWith("{")) return;
    let build;
    try { build = JSON.parse(field.value); }
    catch { return; }
    const engines = new Map([["isim", "isim"], ["xcode", "Appium"], ["x86sim", "x86Sim"]]);
    if (!engines.has(build.engine) || typeof build.id !== "string" ||
        !/^[a-zA-Z0-9-]+(?:\.[a-zA-Z0-9-]+)*$/.test(build.id) ||
        typeof build.path !== "string" || !/\.app$/i.test(build.path) ||
        /[\x00-\x1f]/.test(build.path)) return;
    field.value = build.path;
    field.dataset.buildEngine = engines.get(build.engine);
    $("matrixIosId").value = build.id;
    matrixStatus("Loaded " + build.id + " for " + field.dataset.buildEngine + ".");
  };
// keepEvidence (F4): switching for the inspector keeps the Evidence choices.
function matrixMode(advanced, keepEvidence) {
  matrixAdvanced = advanced;
  $("matrixGuided").classList.toggle("on", !advanced);
  $("matrixAdvanced").classList.toggle("on", advanced);
  $("matrixGuided").setAttribute("aria-pressed", String(!advanced));
  $("matrixAdvanced").setAttribute("aria-pressed", String(advanced));
  $("matrixBuilds").hidden = advanced;
  $("matrixJson").hidden = !advanced;
  if (!keepEvidence) {
    $("matrixEvidence").value = advanced ? "off" : "failure";
    $("matrixLogs").checked = false;
  }
  matrixStatus("");
  updateMatrixFields();
}
$("matrixGuided").onclick = () => { if (matrixAdvanced) matrixMode(false); };
$("matrixAdvanced").onclick = () => {
  if (matrixAdvanced) return;
  matrixMode(true);
  $("matrixSteps").focus();
};
$("matrixJsonBack").onclick = () => {
  matrixMode(false);
  $("matrixBefore").focus();
};
$("matrixEvidence").onchange = $("matrixLogs").onchange = updateMatrixFields;
$("matrixInputs").oninput = () => {
  $("matrixManualCopy").hidden = true;
  renderTestChrome();
};
function selectLiveDevices(mode) {
  if (matrixBusy || farmState.enabled || groupUploading) return;
  for (const item of $("matrixTargets").querySelectorAll("input")) {
    const android = item.dataset.engine === "Android";
    item.checked = mode === "all" || (mode === "android" && android) || (mode === "ios" && !android);
  }
  updateMatrixFields();
}
$("selectAllLive").onclick = () => selectLiveDevices("all");
$("clearLive").onclick = () => selectLiveDevices("none");
$("selectAndroidLive").onclick = () => selectLiveDevices("android");
$("selectAppleLive").onclick = () => selectLiveDevices("ios");

// Device rows: display name, platform mark and agent ID. Choices made in
// this page are kept. Select the first eight new devices by default.
const targetNames = new Map();
function buildTargetList(reason) {
  const box = $("matrixTargets");
  const before = new Map([...box.querySelectorAll("input")].map((i) => [i.value, i]));
  box.replaceChildren();
  targetNames.clear();
  let checked = 0;
  for (const [key, card] of cards) {
    const l = document.createElement("label");
    l.className = "target-row";
    const i = document.createElement("input");
    i.type = "checkbox";
    i.value = key;
    i.dataset.engine = card.engine;
    i.dataset.session = String(card.session ?? "");
    const previous = before.get(key);
    i.checked = previous ? previous.checked && previous.dataset.session === i.dataset.session
      : reason === "open" && checked < 8;
    if (i.checked) checked++;
    i.onchange = updateMatrixFields;
    const ico = document.createElement("span");
    ico.className = "target-ico";
    ico.innerHTML = card.engine === "Android" ? ICONS.android : ICONS.apple;
    const name = document.createElement("span");
    name.className = "target-name";
    name.textContent = displayName(card);
    name.setAttribute("dir", "auto");
    const id = document.createElement("code");
    id.className = "target-id";
    id.textContent = key;
    l.title = displayName(card) + " · " + key + " · " + card.platform;
    l.append(i, ico, name, id);
    box.append(l);
    targetNames.set(key, name);
  }
}
// Display names change on rename; the agent ID never does.
function refreshTargetNames() {
  for (const [key, span] of targetNames) {
    const c = cards.get(key);
    if (c) span.textContent = displayName(c);
  }
}
// ---- remembered fields (prefs key "test"; never evidence, logs, report
// paths or the JSON steps, C01)
let testRestored = false;
// The fields as prefs keys. C23: iosEngine is the engine a pasted
// build-ios JSON named; it only counts together with its path.
function testFieldValues() {
  const out = {};
  for (const [key, id] of Object.entries(TEST_PREF_FIELDS)) out[key] = String($(id).value ?? "");
  out.iosEngine = out.iosPath.trim() ? $("matrixIosPath").dataset.buildEngine || "" : "";
  return out;
}
// C23: the engine is put back only with the very path it was saved with.
function applySavedEngine(saved) {
  const field = $("matrixIosPath");
  if (TEST_ENGINES.includes(saved.iosEngine) && saved.iosPath && field.value === saved.iosPath)
    field.dataset.buildEngine = saved.iosEngine;
  else delete field.dataset.buildEngine;
}
// C31: what each field held when this tab last restored, saved or
// adopted it. A field that still holds it was not changed here: it
// follows other tabs (adoptTestFields) and is never sent back.
const testBase = testFieldValues();
function setTestField(key, value) {
  const field = $(TEST_PREF_FIELDS[key]);
  field.value = value;
  delete field.dataset.exact;
  delete field.dataset.shown;
}
function restoreTestFields() {
  testRestored = true;
  const saved = prefs.data.test || {};
  for (const [key, id] of Object.entries(TEST_PREF_FIELDS))
    if (typeof saved[key] === "string" && !$(id).value) setTestField(key, saved[key]);
  if (!$("matrixIosPath").dataset.buildEngine) applySavedEngine(saved);
  Object.assign(testBase, testFieldValues());
}
// A value prefs can keep: not blank, within its limit and without the
// session token (C01: a pasted Studio URL).
const storableTestValue = (key, value) =>
  !!value.trim() && value.length <= TEST_PREF_LIMITS[key] && !holdsToken(value);
// Saves only the fields changed in this tab since it last saw them.
// C01: a value that cannot be stored is not saved, and the value saved
// before it is forgotten (once: no repeated delete).
function rememberTestFields() {
  const now = testFieldValues();
  const test = isRecord(prefs.data.test) ? { ...prefs.data.test } : {};
  let changed = false;
  for (const [key, value] of Object.entries(now)) {
    if (value === testBase[key]) continue;
    testBase[key] = value;
    if (storableTestValue(key, value)) {
      if (test[key] === value) continue;
      test[key] = value;
      changed = true;
    } else if (key in test) {
      delete test[key];
      changed = true;
    }
  }
  if (!changed) return;
  // Re-review F14: only the fields that changed are sent, also when none
  // is left here ({"test":{"tap":null}}): another tab's fields stay.
  setPref("test", test);
}
// C31: after a merged store arrives, fields this tab has not changed
// show the stored values (another tab may have changed them). A field
// whose value this tab could not store (too long, blank text or the
// Studio URL) keeps it: the store has nothing for it, and the next Run
// must still use what the form shows.
function adoptTestFields() {
  if (!testRestored) return;
  const saved = prefs.data.test || {};
  const now = testFieldValues();
  let moved = false;
  for (const key of Object.keys(TEST_PREF_FIELDS)) {
    if (now[key] !== testBase[key]) continue;
    if (now[key] !== "" && !storableTestValue(key, now[key])) continue;
    const value = typeof saved[key] === "string" ? saved[key] : "";
    if (value === now[key]) continue;
    setTestField(key, value);
    testBase[key] = value;
    moved = true;
  }
  if (now.iosEngine === testBase.iosEngine) {
    applySavedEngine(saved);
    testBase.iosEngine = testFieldValues().iosEngine;
  }
  if (moved) renderAppModes();
}
// ---- views and tabs
let testView = "form";
let testTabName = "test";
const midWidth = matchMedia("(max-width: 1279px)");
let sidebarAuto = false;
function setTestView(view) {
  const changed = testView !== view;
  testView = view;
  // The form and the result share one scroller: a new view starts at the top.
  if (changed) $("testView").scrollTop = 0;
  const d = $("matrixDialog");
  d.dataset.view = view;
  d.classList.toggle("running", view === "running");
  $("matrixInputs").hidden = view !== "form";
  $("matrixReport").hidden = view === "form";
  $("matrixRunNote").hidden = view !== "running";
  $("copyScenario").hidden = view === "result";
  $("editTest").hidden = view !== "result";
  $("submitMatrix").hidden = view === "result";
  if (view !== "form") $("matrixManualCopy").hidden = true;
  renderResultActions();
}
function showTestTab(name, focus) {
  testTabName = name;
  const runsTab = name === "runs";
  $("testTab").setAttribute("aria-selected", String(!runsTab));
  $("runsTab").setAttribute("aria-selected", String(runsTab));
  $("testTab").tabIndex = runsTab ? -1 : 0;
  $("runsTab").tabIndex = runsTab ? 0 : -1;
  $("testView").hidden = runsTab;
  $("runsView").hidden = !runsTab;
  $("matrixFoot").hidden = runsTab;
  $("matrixStatus").hidden = runsTab;
  if (runsTab) renderRuns();
  if (focus) $(runsTab ? "runsTab" : "testTab").focus();
}
$("testTab").onclick = () => showTestTab("test");
$("runsTab").onclick = () => showTestTab("runs");
$("testTabs").onkeydown = (e) => {
  if (!["ArrowLeft", "ArrowRight", "Home", "End"].includes(e.key)) return;
  e.preventDefault();
  const next = e.key === "Home" ? "test" : e.key === "End" ? "runs" : testTabName === "test" ? "runs" : "test";
  showTestTab(next, true);
};
function openTestPanel() {
  const d = $("matrixDialog");
  // Between 971 and 1279 px the sidebar makes room for the panel and comes back on close.
  if (!d.open && !narrow.matches && midWidth.matches && libraryOpen) {
    setLibrary(false);
    sidebarAuto = true;
  }
  if (d.open && !matrixBusy && testView === "form") {
    buildTargetList("live");
    updateMatrixFields();
  }
  openPanel("matrixDialog", $("matrixBtn"));
  $("matrixBtn").setAttribute("aria-expanded", "true");
  renderRunChip();
}
// The form as Run test opens it: devices refreshed, guided mode, evidence
// on failure and logs off (consent is asked again every time).
function prepareTestForm(farm = false) {
  buildTargetList("open");
  setFarmMode(farm);
  if (!testRestored && prefs.ready) restoreTestFields();
  $("matrixStableTap").checked = false;
  $("matrixReadyMinutes").value = "10";
  matrixMode(false);
  // Re-review F20: the form is reset, so it no longer holds any run;
  // Edit test on a run restores that run again.
  formShows = null;
}
$("matrixBtn").onclick = () => {
  if ($("matrixDialog").open) return $("matrixDialog").close();
  if (farmState.launching || groupUploading) return openTestPanel();
  if (matrixBusy) {
    showTestTab("test");
    openRun(currentRun);
    return openTestPanel();
  }
  prepareTestForm(!cards.size && canFarm());
  showTestTab("test");
  // A result that finished while the panel was closed comes first.
  if (runs[0] && !runs[0].seen) openRun(runs[0]);
  else setTestView("form");
  openTestPanel();
};
$("cancelMatrix").onclick = () => $("matrixDialog").close();
$("matrixDialog").onclose = () => {
  panelClosed("matrixDialog");
  $("matrixBtn").setAttribute("aria-expanded", "false");
  if (sidebarAuto) {
    sidebarAuto = false;
    if (!narrow.matches) setLibrary(true);
  }
  renderRunChip();
};
$("matrixDialog").onkeydown = (e) => {
  if (e.key !== "Enter" || !(e.ctrlKey || e.metaKey) || e.altKey || e.shiftKey) return;
  e.preventDefault();
  if (matrixBusy || testTabName !== "test") return;
  if (testView === "form") $("matrixForm").requestSubmit();
  else if (testView === "result" && viewedRun) rerunRun(viewedRun, viewedRun.args.targets);
};
$("editTest").onclick = () => {
  const run = viewedRun;
  setTestView("form");
  if (run && run !== formShows) restoreRun(run);
  else {
    buildTargetList("live");
    updateMatrixFields();
  }
  $("testTab").focus();
};
// C21: Edit test on an older run puts that run's own scenario back in
// the form: mode, steps, apps and builds, and the devices that are still
// the same devices (C03). Evidence choices stay; log consent is asked
// again (logs off). Nothing is saved to prefs until the next Run or Copy.
// pick: the targets to select (all of the run's by default).
function restoreRun(run, pick = run.args.targets) {
  const m = run.meta || {};
  setFarmMode(!!run.args.farm, run.args);
  if (m.mode === "guided") {
    matrixMode(false, true);
    const isAndroid = (t) => {
      if (run.args.farm) return !!run.args.farm.devices[t]?.avd;
      const was = run.idents?.get(t);
      return (was ? JSON.parse(was)[0] : cards.get(t)?.engine) === "Android";
    };
    for (const platform of ["Android", "Ios"]) {
      const ours = (s) => (s.only || run.args.targets).some((t) => isAndroid(t) === (platform === "Android"));
      const launch = run.args.steps.find((s) => s.name === "launch" && ours(s));
      if (!launch) continue;
      const install = run.args.steps.find((s) => s.name === "install" && ours(s));
      const path = $("matrix" + platform + "Path");
      path.value = typeof install?.arguments?.path === "string" ? install.arguments.path : "";
      for (const key of ["stash", "stashEngine", "buildEngine"]) delete path.dataset[key];
      if (platform === "Ios" && path.value && m.buildEngine) path.dataset.buildEngine = m.buildEngine;
      $("matrix" + platform + "Id").value = typeof launch.arguments?.id === "string" ? launch.arguments.id : "";
      appMode[platform] = path.value ? "build" : "installed";
    }
    setGuidedLabel("matrixBefore", m.before || "");
    setGuidedLabel("matrixTap", m.tap || "");
    setGuidedLabel("matrixExpected", m.expected || "");
    $("matrixStableTap").checked = !!m.stableTap;
    if (m.readyMinutes) $("matrixReadyMinutes").value = String(m.readyMinutes);
  } else {
    matrixMode(true, true);
    $("matrixSteps").value = JSON.stringify(run.args.steps, null, 2);
  }
  buildTargetList("live");
  for (const input of $("matrixTargets").querySelectorAll("input"))
    input.checked = pick.includes(input.value) && sameDevice(run, input.value);
  $("matrixLogs").checked = false;
  updateMatrixFields();
  formShows = run;
}
