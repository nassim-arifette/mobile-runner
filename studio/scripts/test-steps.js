// C29: a label read by the inspector is kept exactly (spaces and line
// breaks included) while the field still shows it; the single-line
// field itself cannot hold a line break. Typed text is trimmed as before.
function setGuidedLabel(id, text) {
  const field = $(id);
  const shown = text.replace(/[\r\n]/g, "");
  field.value = shown;
  if (text && text !== shown.trim()) {
    field.dataset.exact = text;
    field.dataset.shown = shown;
  } else {
    delete field.dataset.exact;
    delete field.dataset.shown;
  }
}
function guidedLabel(id) {
  const field = $(id);
  const exact = field.dataset.exact;
  return typeof exact === "string" && field.value === field.dataset.shown ? exact : field.value.trim();
}
function guidedSteps(choices) {
  const ready = {};
  if (choices.some((i) => i.dataset.engine === "vphone")) {
    const minutes = Number($("matrixReadyMinutes").value);
    if (!Number.isInteger(minutes) || minutes < 1 || minutes > 90)
      throw new Error("Enter a whole number from 1 to 90 for the vphone wait in minutes.");
    ready.timeout_ms = minutes * 60000;
  }
  const steps = [{ name: "wait_ready", arguments: ready }];
  const targets = { Android: [], Ios: [] };
  for (const platform of ["Android", "Ios"]) {
    const android = platform === "Android";
    const group = choices.filter((i) => (i.dataset.engine === "Android") === android);
    if (!group.length) continue;
    const only = group.map((i) => i.value);
    targets[platform] = only;
    const path = $("matrix" + platform + "Path").value.trim();
    const id = $("matrix" + platform + "Id").value.trim();
    if (!id) throw new Error(android ? "Enter the Android package." : "Enter the iOS bundle ID.");
    // C22: "Local build" with no build would silently test whatever is installed.
    if (appMode[platform] === "build" && !path)
      throw new Error(android ? "Enter the APK file or choose Installed app." : "Enter the build or choose Installed app.");
    if (path) {
      for (const input of group) {
        const engine = input.dataset.engine;
          const builtFor = $("matrixIosPath").dataset.buildEngine;
          if (!android && builtFor && engine !== builtFor)
            throw new Error("This build targets " + builtFor + ". Deselect " + engine + " or use Advanced JSON for separate builds.");
          if (!android && path.startsWith("{"))
            throw new Error("Paste the complete build-ios JSON or a local build path.");
        const format = buildFormats[engine];
        if (format && !format[0].test(path))
          throw new Error(engine + " needs " + format[1] + ". Use Advanced JSON for separate builds.");
      }
      if (android) {
        const installReady = { android: "package_manager", timeout_ms: 60000 };
        if (ready.timeout_ms) {
          // Give the iPhone its own longer wait without extending Android startup.
          steps[0].only = choices.filter((i) => i.dataset.engine !== "Android").map((i) => i.value);
          steps.push({ name: "wait_ready", arguments: installReady, only });
        } else {
          steps[0].arguments = installReady;
        }
      }
      steps.push({ name: "install", arguments: { path }, only });
    }
    steps.push({ name: "launch", arguments: { id }, only });
  }
  const wait = (label, only, options) => {
    if (!label || only?.length === 0) return;
    const step = { name: "wait_for", arguments: { label, timeout_ms: 30000, ...options } };
    if (only) step.only = only;
    steps.push(step);
  };
  const before = guidedLabel("matrixBefore");
  const tap = guidedLabel("matrixTap");
  const stableTap = $("matrixStableTap").checked && targets.Android.length > 0;
  wait(before, stableTap && before === tap ? targets.Ios : undefined);
  if (stableTap) wait(tap, targets.Android, { actionable: true, stable_ms: 400 });
  if (tap) steps.push({ name: "tap_element", arguments: { label: tap } });
  wait(guidedLabel("matrixExpected"));
  if (farmState.enabled) {
    // x86Sim already verified its home screen during the exclusive boot.
    if (targets.Android.length) steps[0].only = targets.Android;
    else steps.shift();
  }
  return steps;
}
function matrixArgs() {
  const choices = farmState.enabled ? farmChoices(true) : matrixChoices();
  if (!choices.length || choices.length > 64) throw new Error("Select 1–64 active devices.");
  if (!farmState.enabled && choices.some((i) => cards.get(i.value)?.engine !== i.dataset.engine))
    throw new Error("A selected device changed. Reopen Run test to refresh the list.");
  const targets = choices.map((i) => i.value);
  const steps = matrixAdvanced ? JSON.parse($("matrixSteps").value) : guidedSteps(choices);
  if (!Array.isArray(steps) || !steps.length) throw new Error("Enter a JSON array of test steps.");
  const args = { targets, steps, ...matrixScheduling(choices) };
  const when = $("matrixEvidence").value;
  if (when !== "off") {
    const logs = $("matrixLogs").checked;
    args.evidence = { when, logs };
    if (logs && choices.some((i) => i.dataset.engine === "vphone")) {
      const processName = $("matrixProcess").value.trim();
      if (!processName) throw new Error("Enter the process name for vphone logs.");
      args.evidence.process = processName;
    }
  }
  return args;
}
$("copyScenario").onclick = async () => {
  let text;
  try {
    text = JSON.stringify([{ name: "run_matrix", arguments: matrixArgs() }], null, 2);
  } catch (err) {
    matrixStatus(err.message, true);
    return focusInvalid(err.message);
  }
  rememberTestFields();
  try {
    await navigator.clipboard.writeText(text);
    matrixStatus("Scenario copied. Save it as test.json and run mobile-runner run --join test.json.");
  } catch {
    $("matrixScenario").value = text;
    $("matrixManualCopy").hidden = false;
    $("matrixScenario").select();
    matrixStatus("Clipboard unavailable. Copy the selected JSON.");
  }
};
$("copyReportPath").onclick = async () => {
  try {
    await navigator.clipboard.writeText($("matrixReportPath").textContent);
    matrixStatus("Report path copied.");
  } catch {
    matrixStatus("Clipboard unavailable. Select the report path to copy it.");
  }
};
// Puts the cursor where a validation message points.
function focusInvalid(message) {
  if (farmState.enabled && (message === GROUP_SIZE_ERROR || message === ANDROID_COPIES_ERROR))
    return ($("farmAvd").value ? $("farmCopies") : $("farmAvd")).focus();
  const field = matrixAdvanced && !/process name|Select 1|device changed/.test(message) ? "matrixSteps"
    : /Select 1/.test(message) ? null
    : /package/i.test(message) ? "matrixAndroidId"
    : /bundle ID/.test(message) ? "matrixIosId"
    : /1 to 90/.test(message) ? "matrixReadyMinutes"
    : /process name/.test(message) ? "matrixProcess"
    : /^Android needs|APK file/.test(message) ? "matrixAndroidPath"
    : /^Enter the build/.test(message) ? "matrixIosPath"
    : /needs|built with|targets|build-ios/.test(message) ? "matrixIosPath"
    : null;
  if (field === "matrixProcess") $("matrixMore").open = true;
  if (field) $(field).focus();
  else if (/Select 1/.test(message)) $("matrixTargets").querySelectorAll("input")[0]?.focus();
}
