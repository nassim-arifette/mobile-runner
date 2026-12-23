// Run test, scoped to one device: the form opens with only it selected.
// ---- element inspector helpers (I2-3; the overlay lives in createCard)
// A snapshot element for the inspector, checked field by field. bounds is
// [x, y, width, height] in native pixels; vphone never sends it.
// C28: the runner sends at most 192 characters (code points) and an
// ellipsis per field (snapshot::field), and a step must match a label
// exactly, so such a field is kept as sent. Anything longer is clipped
// here and marked clipped, so the inspector says it can't match it.
const HUD_FIELD_MAX = 193;
function hudField(v, out) {
  if (typeof v !== "string") return "";
  const n = v.length <= HUD_FIELD_MAX ? v.length : Array.from(v).length;
  if (n <= HUD_FIELD_MAX) return v;
  out.clipped = true;
  return clipText(v, HUD_FIELD_MAX - 1) + "…";
}
function hudElement(e) {
  if (!isRecord(e)) return null;
  const b = e.bounds;
  const bounds = Array.isArray(b) && b.length === 4 &&
    b.every((v) => Number.isSafeInteger(v) && v >= 0 && v <= 65535) && b[2] >= 1 && b[3] >= 1 ? b.slice() : null;
  const out = { role: clipText(e.role, 60), clipped: e.clipped === true };
  out.label = hudField(e.label, out);
  out.value = hudField(e.value, out);
  out.id = hudField(e.id, out);
  out.bounds = bounds;
  out.action = e.action === true;
  out.secure = e.secure === true;
  return out;
}
// C27: the fields each engine's tap_element and wait_for match exactly,
// in the order a step uses them. Android (text, content description,
// resource ID) and isim match all three; x86Sim only an identifier or a
// label; Appium taps by accessibility id (the snapshot's id) but waits
// on name, label or value; vphoned matches the visible text exactly.
const HUD_MATCH = {
  Android: { tap: ["label", "value", "id"], wait: ["label", "value", "id"] },
  isim: { tap: ["label", "value", "id"], wait: ["label", "value", "id"] },
  x86Sim: { tap: ["label", "id"], wait: ["label", "id"] },
  Appium: { tap: ["id"], wait: ["label", "value", "id"] },
  vphone: { tap: ["label", "id", "value"], wait: ["label", "id", "value"] },
};
// The text a step of this kind ("tap" or "wait") on this engine can
// match, or "" when the element has none. Without an engine: Android's rules.
function hudText(e, engine, kind = "tap") {
  if (e.secure) return "";
  const fields = (HUD_MATCH[engine] || HUD_MATCH.Android)[kind] || HUD_MATCH.Android.tap;
  for (const f of fields) if (e[f]) return e[f];
  return "";
}
function hudName(e) {
  return e.secure ? "Secure field" : hudText(e) || "No label";
}
// The smallest element whose rectangle holds the point, or -1.
function hudHit(elements, x, y) {
  let best = -1;
  let area = Infinity;
  elements.forEach((e, i) => {
    const b = e?.bounds;
    if (!b || x < b[0] || y < b[1] || x >= b[0] + b[2] || y >= b[1] + b[3]) return;
    if (b[2] * b[3] < area) {
      best = i;
      area = b[2] * b[3];
    }
  });
  return best;
}
// "Add as …": the element's text goes into a guided step of the Test
// panel's form, with its device selected. Nothing runs until Run test.
const INSPECT_STEPS = {
  tap: ["matrixTap", "Tap step"],
  before: ["matrixBefore", "Wait for step"],
  expect: ["matrixExpected", "Expect step"],
};
function addInspectStep(target, kind, text) {
  const [id, what] = INSPECT_STEPS[kind] || [];
  if (!id || !text || !cards.has(target)) return false;
  if (matrixBusy) {
    notify("A test is running. Add steps when it finishes.");
    return false;
  }
  // F4: a label read on one device belongs to that device. When the form
  // was not already open (so no selection the user made is on screen),
  // only the inspected device is checked; otherwise it is added to the
  // user's choice and the status says how many devices the step runs on.
  const fresh = !$("matrixDialog").open || testView !== "form" || farmState.enabled;
  if (fresh) {
    prepareTestForm();
    showTestTab("test");
    setTestView("form");
  }
  const wasJson = matrixAdvanced;
  if (wasJson) matrixMode(false, true);
  let runsOn = 0;
  for (const input of $("matrixTargets").querySelectorAll("input")) {
    if (input.value === target) input.checked = true;
    else if (fresh) input.checked = false;
    if (input.checked) runsOn++;
  }
  setGuidedLabel(id, text);
  formShows = null;
  updateMatrixFields();
  openTestPanel();
  matrixStatus("Added " + quoted(text) + " as the " + what +
    (runsOn > 1 ? " · runs on " + runsOn + " devices" : "") + "." +
    (wasJson ? " Switched to Guided; your JSON steps are kept." : ""));
  $(id).focus();
  return true;
}
// I: the inspector on the selected device, or the only one.
function inspectShortcut() {
  const target = paletteDevice();
  const c = target && cards.get(target);
  if (!c) return notify(cards.size ? "Select a device first." : "Start a device first.");
  if (!c.toggleInspect) return notify(displayName(c) + " can't list its elements.");
  if (c.testing) return notify("A test is running on " + displayName(c) + ".");
  return c.toggleInspect();
}
function testDevice(target, session) {
  if (!cards.has(target)) return;
  if (matrixBusy) return runCommand("run-test");
  if (!$("matrixDialog").open || testView !== "form" || farmState.enabled) {
    prepareTestForm();
    showTestTab("test");
    setTestView("form");
  }
  for (const input of $("matrixTargets").querySelectorAll("input"))
    input.checked = input.value === target && (session == null || Number(input.dataset.session) === session);
  formShows = null;
  updateMatrixFields();
  openTestPanel();
}
// F: show the selected device large, or go back to the grid when it already is.
function focusLayout(toggle) {
  const target = selectedTarget && cards.has(selectedTarget) ? selectedTarget : null;
  if (toggle && layout === "spotlight" && (!target || target === heroTarget)) return setLayout(gridLayout);
  if (target) heroTarget = target;
  setLayout("spotlight");
}
