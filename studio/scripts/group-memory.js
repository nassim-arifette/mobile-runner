// One sample per explicit click. Repeated session polling never samples the host.
const groupMeter = { key: "", busy: false, revision: 0 };
function renderGroupMemory(selection) {
  $("groupMemory").hidden = farmState.enabled || !cards.size;
  const key = !farmState.enabled && selection.pinned ? JSON.stringify(selection.sessions) : "";
  if (groupMeter.key !== key) {
    groupMeter.key = key;
    groupMeter.revision++;
    $("groupReadings").textContent = "";
  }
  $("groupMeasure").disabled = !key || groupMeter.busy;
}

function formatGroupMemory(samples) {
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
    lines.push(sample.target + " · " + perfMibText(part) + " proportional");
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
  return [...header, ...lines].join("\n");
}

$("groupMeasure").onclick = async () => {
  const selection = liveSelection();
  renderGroupMemory(selection);
  if ($("groupMeasure").disabled || groupUploading) return;
  const { targets, sessions } = selection;
  const revision = groupMeter.revision;
  const output = $("groupReadings");
  const measure = Object.fromEntries(targets.map((t, i) => [t, sessions[i]]));
  groupMeter.busy = $("groupMeasure").disabled = true;
  output.textContent = "Reading host memory…";
  try {
    const rows = JSON.parse(await call("sessions", { measure }));
    if (revision !== groupMeter.revision) return;
    const readings = targets.map((target, i) => {
      const session = sessions[i];
      const row = rows.find((r) => r.target === target && r.session === session);
      if (!row?.performance || cards.get(target)?.session !== session)
        throw new Error("Session changed or no measurements returned. Refresh the selection.");
      return perfReading({ ...row.performance, target, session });
    });
    output.textContent = formatGroupMemory(readings);
  } catch (e) {
    if (revision === groupMeter.revision) output.textContent = scrubSecrets(e.message);
  } finally {
    groupMeter.busy = false;
    renderGroupMemory(liveSelection());
  }
};
