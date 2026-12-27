// Sample only on demand. A comparison lives as long as its pinned selection.
const groupMeter = { key: "", busy: false, revision: 0, beforeTrim: null };
function groupMemoryKey({ pinned, targets, sessions }) {
  return !farmState.enabled && pinned ? JSON.stringify([targets, sessions]) : "";
}
function renderGroupMemory(selection) {
  $("groupMemory").hidden = farmState.enabled || !cards.size;
  const key = groupMemoryKey(selection);
  if (groupMeter.key !== key) {
    groupMeter.key = key;
    groupMeter.revision++;
    groupMeter.beforeTrim = null;
    resetAppCheck();
    $("groupReadings").textContent = "";
  }
  $("groupMeasure").disabled = !key || groupMeter.busy;
  const canTrim = key && selection.targets.every((t) => cards.get(t)?.canTrimMemory);
  $("groupTrim").hidden = $("groupTrimHelp").hidden = !canTrim;
  $("groupTrim").disabled = !canTrim || !selection.ready || groupMeter.busy || groupUploading ||
    matrixBusy || selection.targets.some((t) => cards.get(t)?.paused);
  renderAppCheck(selection);
}

function summarizeGroupMemory(samples) {
  const lines = [];
  let measured = 0, cost = 0, exclusive = 0, split = 0;
  let helperCost = 0, helpers = 0, unknown = 0;
  for (const sample of samples) {
    const part = sample.proportional ?? (sample.kind === "pss" ? sample.mem : null);
    if (sample.state !== "ready" || part === null) {
      lines.push(sample.target + " · No proportional reading");
      continue;
    }
    cost += part;
    measured++;
    if (sample.private !== null && sample.private <= part) {
      exclusive += sample.private;
      split++;
    }
    // A single x86Sim graphics helper can serve several phones, including
    // phones outside this selection. Charge only each known user's fraction.
    if (sample.gpu !== null) {
      if (sample.sharedBy > 0) {
        helperCost += sample.gpu / sample.sharedBy;
        helpers++;
      } else unknown++;
    }
    lines.push(sample.target + " · " + perfMibText(part) + " proportional" + perfPageText(sample));
  }
  const header = [];
  if (measured) {
    header.push(perfMibText(cost) + " estimated for " + measured + " of " + samples.length + " devices");
    if (split === measured) header.push(perfMibText(exclusive) + " private · " +
      perfMibText(cost - exclusive) + " share of common pages");
    if (helpers) header.push("Separate GPU helpers · " + perfMibText(helperCost) +
      " attributed to " + devicesText(helpers) + " (host RAM)");
    if (unknown) header.push("GPU helper sharing unknown for " + devicesText(unknown) + ".");
    header.push("Device totals exclude separate GPU helpers. Other processes can also share these pages.");
  }
  const complete = (key) => samples.length && samples.every((s) => s.state === "ready" && s[key] !== null)
    ? samples.reduce((sum, s) => sum + s[key], 0) : null;
  // Each row carries the same intersection for the entire selection.
  const intersection = (key) => samples.length >= 2 && samples.every((s) => s.state === "ready" &&
    Number.isFinite(s[key]) && s[key] === samples[0][key]) ? samples[0][key] : null;
  const overlap = intersection("overlap"), translated = intersection("translated");
  const springboard = translated === null ? intersection("springboard") : null;
  if (overlap !== null) header.push(perfMibText(overlap) +
    " of Quick Boot pages marked shared at the same offsets on all selected devices. This includes Android and does not measure RAM saved.");
  if (translated !== null) header.push(perfMibText(translated) +
    " of translated code and indexes resident at matching shared offsets across all selected x86Sim devices. App data stays separate.");
  if (springboard !== null) header.push(perfMibText(springboard) +
    " of shared code and indexes in SpringBoard only, across all selected x86Sim devices. Full device comparison unavailable.");
  const commit = complete("commit");
  if (commit !== null)
    header.push(perfMibText(commit) + " private commit · Windows tracks this separately from resident RAM.");
  if (samples.some((s) => s.ksm !== null))
    header.push("Linux can merge identical pages within one device. KSM totals include repeated mappings.");
  return {
    text: [...header, ...lines].join("\n"),
    commit, overlap, translated, springboard, ksm: complete("ksm"),
    swap: complete("swap"),
    cost: measured === samples.length ? cost : null,
    private: split === samples.length ? exclusive : null,
  };
}

async function sampleGroup({ targets, sessions }) {
  const measure = Object.fromEntries(targets.map((t, i) => [t, sessions[i]]));
  const rows = JSON.parse(await call("sessions", { measure }));
  return summarizeGroupMemory(targets.map((target, i) => {
    const session = sessions[i];
    const row = rows.find((r) => r.target === target && r.session === session);
    if (!row?.performance || cards.get(target)?.session !== session)
      throw new Error("Session changed or no measurements returned. Refresh the selection.");
    return perfReading({ ...row.performance, target, session });
  }));
}

function compareGroupMemory(before, after, label = "Before → after install") {
  if (before.cost === null || after.cost === null)
    return "Incomplete readings. No group comparison is available.";
  const change = (a, b) => {
    const delta = Math.round((b - a) * 10) / 10;
    return a.toFixed(1) + " → " + b.toFixed(1) + " MiB (" + (delta > 0 ? "+" : "") + delta.toFixed(1) + ")";
  };
  const lines = [label + " · selected devices",
    "Proportional " + change(before.cost, after.cost)];
  if (before.private !== null && after.private !== null) {
    lines.push("Private " + change(before.private, after.private),
      "Share of common pages " + change(before.cost - before.private, after.cost - after.private));
  }
  if (Number.isFinite(before.overlap) && Number.isFinite(after.overlap)) {
    lines.push("Quick Boot overlap across all selected devices " + change(before.overlap, after.overlap),
      "This counts shared startup pages, including Android. It does not measure RAM saved by the app.");
  }
  if (Number.isFinite(before.translated) && Number.isFinite(after.translated))
    lines.push("Shared x86Sim code and index overlap " + change(before.translated, after.translated),
      "The overlap covers all selected devices and does not measure app savings.");
  if (Number.isFinite(before.springboard) && Number.isFinite(after.springboard))
    lines.push("Shared x86Sim code and indexes in SpringBoard only " + change(before.springboard, after.springboard));
  if (before.commit !== null && after.commit !== null)
    lines.push("Private commit (separate) " + change(before.commit, after.commit));
  if (before.ksm !== null && after.ksm !== null)
    lines.push("KSM mappings counted in full " + change(before.ksm, after.ksm));
  if (before.swap !== null && after.swap !== null)
    lines.push("Proportional swap " + change(before.swap, after.swap));
  lines.push("Other activity can affect these readings. Separate GPU helpers are excluded.");
  return lines.join("\n");
}

// The upload has its own outcome. A failed profiler call must never turn
// a completed installation into an apparent failure or trigger a retry.
async function compareAfterUpload(selection, before, revision) {
  const valid = () => revision === groupMeter.revision && groupMeter.key === groupMemoryKey(liveSelection());
  if (!valid()) return;
  const output = $("groupReadings");
  output.textContent = "Reading memory after install…";
  try {
    // Let any cached pre-install process sample expire (profile::MIN_INTERVAL).
    await new Promise((resolve) => setTimeout(resolve, 1100));
    if (!valid()) return;
    const after = await sampleGroup(selection);
    if (valid()) output.textContent = compareGroupMemory(before, after);
  } catch {
    if (valid()) output.textContent = "After-install memory unavailable. Check the installation results below.";
  }
}

// Read the baseline first. A measurement immediately after a trim can
// overstate savings, so a later manual measurement finishes the comparison.
async function trimGroup(selection, before, valid) {
  if (before.cost === null || before.commit === null)
    return "Incomplete Windows readings. No working sets were trimmed.";
  const { targets, sessions } = selection;
  groupMeter.beforeTrim = null;
  const failed = [];
  for (const [i, target] of targets.entries()) {
    if (!valid()) return "";
    const card = cards.get(target);
    try {
      if (!card?.canTrimMemory || card.paused || card.testing) {
        failed.push(target);
        continue;
      }
      const result = await call("android_action", { action: "trim_memory", target, session: sessions[i] });
      if (JSON.parse(result)?.action !== "trim_memory") failed.push(target);
    } catch {
      // A lost response is ambiguous. Never retry a host operation.
      failed.push(target);
    }
  }
  if (!valid()) return "";
  const count = targets.length - failed.length;
  const lines = ["Trim confirmed on " + count + " of " + targets.length + "."];
  if (failed.length) lines.push("Unconfirmed · " + failed.join(", "));
  if (count) {
    groupMeter.beforeTrim = before;
    lines.push("Use the app, then measure again. Windows may bring pages back. Private commit can stay high.");
  }
  return lines.join("\n");
}

async function groupMemoryAction(trim) {
  const selection = liveSelection();
  renderGroupMemory(selection);
  if ($(trim ? "groupTrim" : "groupMeasure").disabled || groupUploading || matrixBusy) return;
  const revision = groupMeter.revision;
  const valid = () => revision === groupMeter.revision && groupMeter.key === groupMemoryKey(liveSelection()) &&
    !groupUploading && !matrixBusy && !farmState.launching;
  const output = $("groupReadings");
  groupMeter.busy = true;
  renderGroupMemory(selection);
  renderGroupInstall(selection);
  output.textContent = trim ? "Reading memory before trim…" : "Reading host memory…";
  try {
    const reading = await sampleGroup(selection);
    if (!valid()) return;
    if (trim) {
      const result = await trimGroup(selection, reading, valid);
      if (valid()) output.textContent = result;
    } else {
      const before = groupMeter.beforeTrim;
      if (before && reading.cost !== null) {
        output.textContent = compareGroupMemory(before, reading, "Before trim → now") + "\n" + reading.text;
        groupMeter.beforeTrim = null;
      } else output.textContent = reading.text;
    }
  } catch (e) {
    if (valid()) output.textContent = scrubSecrets(e.message);
  } finally {
    groupMeter.busy = false;
    renderGroupMemory(liveSelection());
    renderGroupInstall();
  }
}
$("groupMeasure").onclick = () => groupMemoryAction(false);
$("groupTrim").onclick = () => groupMemoryAction(true);
