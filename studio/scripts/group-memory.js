// Sample only on demand. A comparison lives as long as its pinned selection.
const groupMeter = { key: "", busy: false, revision: 0 };
function groupMemoryKey({ pinned, targets, sessions }) {
  return !farmState.enabled && pinned ? JSON.stringify([targets, sessions]) : "";
}
function renderGroupMemory(selection) {
  $("groupMemory").hidden = farmState.enabled || !cards.size;
  const key = groupMemoryKey(selection);
  if (groupMeter.key !== key) {
    groupMeter.key = key;
    groupMeter.revision++;
    resetAppCheck();
    $("groupReadings").textContent = "";
  }
  $("groupMeasure").disabled = !key || groupMeter.busy;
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
  const commit = complete("commit");
  if (commit !== null)
    header.push(perfMibText(commit) + " private commit · Windows tracks this separately from resident RAM.");
  if (samples.some((s) => s.ksm !== null))
    header.push("Linux can merge identical pages within one device. KSM totals include repeated mappings.");
  return {
    text: [...header, ...lines].join("\n"),
    commit, ksm: complete("ksm"),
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

function compareGroupMemory(before, after) {
  if (before.cost === null || after.cost === null)
    return "Incomplete readings. No group comparison is available.";
  const change = (a, b) => {
    const delta = Math.round((b - a) * 10) / 10;
    return a.toFixed(1) + " → " + b.toFixed(1) + " MiB (" + (delta > 0 ? "+" : "") + delta.toFixed(1) + ")";
  };
  const lines = ["Before → after install · selected devices",
    "Proportional " + change(before.cost, after.cost)];
  if (before.private !== null && after.private !== null) {
    lines.push("Private " + change(before.private, after.private),
      "Share of common pages " + change(before.cost - before.private, after.cost - after.private));
  }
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

$("groupMeasure").onclick = async () => {
  const selection = liveSelection();
  renderGroupMemory(selection);
  if ($("groupMeasure").disabled || groupUploading) return;
  const revision = groupMeter.revision;
  const output = $("groupReadings");
  groupMeter.busy = $("groupMeasure").disabled = true;
  renderGroupInstall(selection);
  output.textContent = "Reading host memory…";
  try {
    const reading = await sampleGroup(selection);
    if (revision === groupMeter.revision) output.textContent = reading.text;
  } catch (e) {
    if (revision === groupMeter.revision) output.textContent = scrubSecrets(e.message);
  } finally {
    groupMeter.busy = false;
    renderGroupMemory(liveSelection());
    renderGroupInstall();
  }
};
