// A file stays in this tab until an explicit install. Pin every checked
// session so a recreated device cannot receive an earlier selection.
let groupUploading = false;
// Selecting a count replaces the checks once. Membership must never follow
// a change in the live list, even if the new list has the same length.
function uploadRecipients(file) {
  const ext = /\.(apk|ipa)$/i.exec(file?.name || "")?.[1].toLowerCase();
  if (!ext) return null;
  const rows = [...$("matrixTargets").querySelectorAll("input")]
    .filter((i) => uploadExtension(i.dataset.engine) === ext).slice(0, 64);
  if (rows.length < 2) return null;
  const key = JSON.stringify([ext, ...rows.map((i) => [i.value, i.dataset.session])]);
  return { rows, key, label: ext === "apk" ? "Android device" : "IPA recipient" };
}
function renderRecipientCount(file) {
  const field = $("groupCount");
  const choices = uploadRecipients(file);
  $("groupCountField").hidden = !choices;
  field.disabled = !choices || groupMeter.busy;
  if (field.dataset.key === (choices?.key || "")) return;
  field.dataset.key = choices?.key || "";
  const options = choices ? choices.rows.map((_, i) => [
    String(i + 1), i ? "First " + (i + 1) + " " + choices.label + "s" : "First " + choices.label,
  ]) : [];
  xOptions(field, [["", "Use checked devices"], ...options], "");
}
$("groupCount").onchange = () => {
  const field = $("groupCount");
  const count = Number(field.value);
  field.value = "";
  if (groupUploading || matrixBusy || farmState.enabled || groupMeter.busy) return;
  const choices = uploadRecipients($("groupBuild").files?.[0]);
  if (!choices || choices.key !== field.dataset.key || !Number.isInteger(count) ||
      count < 1 || count > choices.rows.length) return;
  const chosen = new Set(choices.rows.slice(0, count));
  for (const item of chosen) {
    if (cards.get(item.value)?.session !== Number(item.dataset.session)) return;
  }
  for (const item of $("matrixTargets").querySelectorAll("input")) item.checked = chosen.has(item);
  updateMatrixFields();
  announce("Selected " + devicesText(count) + " in list order. Review the checks before installing.");
};
function liveSelection() {
  const members = [...$("matrixTargets").querySelectorAll("input")].filter((i) => i.checked);
  const sessions = members.map((i) => Number(i.dataset.session));
  const targets = members.map((i) => i.value);
  const kind = uploadExtension(members[0]?.dataset.engine);
  const ext = members.every((i) => uploadExtension(i.dataset.engine) === kind) ? kind : "";
  const pinned = !!members.length && members.length <= 64 && members.every((i, j) => {
    const card = cards.get(i.value);
    return Number.isSafeInteger(sessions[j]) && sessions[j] > 0 &&
      card?.session === sessions[j];
  });
  const ready = pinned && !targets.some((t) => cards.get(t)?.testing);
  return { targets, sessions, ext, ready, pinned };
}
function apkToCompare() {
  return $("groupSkipField").hidden ? "" : $("groupSkipPackage").value.trim();
}
$("groupSkipPackage").oninput = () => renderGroupInstall();

function renderGroupInstall(selection = liveSelection()) {
  const panel = $("groupInstall");
  panel.hidden = farmState.enabled || !cards.size;
  if (panel.hidden || groupUploading) return;
  const { targets, ready, ext } = selection;
  const file = $("groupBuild").files?.[0];
  renderRecipientCount(file);
  $("groupSkipField").hidden = ext !== "apk" || !file?.name.toLowerCase().endsWith(".apk");
  const check = apkToCompare();
  const button = $("groupSend");
  $("groupBuild").accept = ext ? "." + ext : ".apk,.ipa";
  button.textContent = targets.length ? "Install on " + devicesText(targets.length) : "Install on selected";
  let reason = "";
  if (!targets.length) reason = "Select the devices that should receive this app.";
  else if (!ext) reason = "Select only Android devices for an APK, or x86Sim and iPhone VMs for an IPA.";
  else if (!ready) reason = "A selected session changed or is busy. Check the selection.";
  else if (file && !file.name.toLowerCase().endsWith("." + ext)) reason = "Choose an ." + ext + " for the selected devices.";
  else if (file && (!file.size || file.size > 256 * 1024 * 1024)) reason = "Choose a non-empty file up to 256 MiB.";
  else if (check && (check.length > 255 || !check.split(".").every((s) => /^[A-Za-z][A-Za-z0-9_]*$/.test(s))))
    reason = "Enter a valid Android package name or leave it blank to reinstall.";
  button.disabled = !!reason || !file || groupMeter.busy;
  $("groupHint").textContent = reason || (check
    ? "Skip an installation only when the installed APK matches by SHA-256. Missing or unreadable APKs install as usual."
    : "Upload once. Each device installs its own copy and keeps its own app data.");
}

function openGroupInstaller(source) {
  if (matrixBusy || farmState.launching) return;
  if (source && !groupUploading) {
    if (cards.get(source.target) !== source) return;
    testDevice(source.target, source.session);
  } else {
    if (!groupUploading) {
      if (!$("matrixDialog").open) prepareTestForm();
      if (farmState.enabled) setFarmMode(false);
      showTestTab("test");
      setTestView("form");
    }
    openTestPanel();
  }
  $("groupInstall").open = true;
  $("groupBuild").focus();
}

async function installGroupBuild() {
  if (groupUploading || farmState.enabled || matrixBusy || farmState.launching) return;
  renderGroupInstall();
  if ($("groupSend").disabled) return;
  const selection = liveSelection();
  const { sessions, targets } = selection;
  renderGroupMemory(selection);
  const revision = groupMeter.revision;
  const file = $("groupBuild").files[0];
  const ext = file.name.split(".").pop().toLowerCase();
  const output = $("groupResults");
  const comparePackage = apkToCompare();
  groupUploading = $("matrixInputs").disabled = $("copyScenario").disabled = $("submitMatrix").disabled = true;
  $("groupReadings").textContent = "";
  rememberGroupApk(file, null);
  groupMeter.beforeTrim = null;
  let before;
  try {
    if ($("groupCompare").checked) {
      output.textContent = "Reading memory before install…";
      // The session numbers are pinned again by the server before dispatch.
      before = await sampleGroup(selection).catch(() => null);
      if (revision !== groupMeter.revision || groupMeter.key !== groupMemoryKey(liveSelection()))
        throw new Error("Selection changed. No file was sent.");
      if (before?.cost == null) before = null;
      $("groupReadings").textContent = before ? "Before install\n" + before.text : "Before-install memory unavailable.";
    }
    output.textContent = "Installing " + file.name + " on " + devicesText(targets.length) + "…";
    const response = await authFetch("/upload-group", {
      method: "POST",
      headers: { "X-Mobile-Ext": ext, "X-Mobile-Sessions": JSON.stringify(sessions),
        ...(comparePackage ? { "X-Mobile-Skip-Matching-Apk": comparePackage } : {}) },
      body: file,
    });
    if (!response.ok) throw new Error(await response.text());
    const result = await response.json();
    if (result.results?.length !== targets.length || result.results.some((r, i) => r.target !== targets[i]))
      throw new Error("Missing device results. Check each device before retrying.");
    if (ext === "apk") rememberGroupApk(file, result.apk_sha256);
    const kept = (row) => row.ok && row.unchanged_apk_steps?.includes(1);
    for (const [i, row] of result.results.entries()) {
      const card = cards.get(row.target);
      if (row.ok && !kept(row) && card?.session === sessions[i]) {
        card.onFileInstalled?.();
        card.requestPreview?.();
      }
    }
    const success = result.results.filter((r) => r.ok).length;
    const same = result.results.filter(kept).length;
    const message = same
      ? file.name + " · " + (success - same) + " installed, " + same + " unchanged, " + (targets.length - success) + " failed."
      : file.name + " installed on " + success + " of " + targets.length + ".";
    const lines = result.results.map((r) => r.target + " · " +
      (kept(r) ? "Identical APK · unchanged" : r.ok ? "Installed" : scrubSecrets(r.error || "Install failed")));
    const receipt = groupBuildDigest(result[ext + "_sha256"]);
    if (receipt) lines.push("Uploaded " + ext.toUpperCase() + " · SHA-256 " + receipt);
    output.textContent = [message, ...lines].join("\n");
    if (!$("matrixDialog").open) notify(message, success !== targets.length);
    else announce(message);
    if (before) await compareAfterUpload(selection, before, revision);
  } catch (error) {
    output.textContent = scrubSecrets(error.message);
    if (!$("matrixDialog").open) notify(output.textContent, true);
  } finally {
    groupUploading = $("matrixInputs").disabled = $("copyScenario").disabled = $("submitMatrix").disabled = false;
    $("groupBuild").value = "";
    renderGroupMemory(liveSelection());
    renderGroupInstall();
  }
}
$("groupSend").onclick = installGroupBuild;
$("groupBuild").onchange = () => {
  $("groupResults").textContent = "";
  $("groupSkipPackage").value = "";
  renderGroupInstall();
};
