// A check reads only the selected, pinned sessions. Retargeting or changing
// the identifier discards late replies and cancels any checks still queued.
let appCheckRevision = 0;
let lastGroupApk = null;
function groupBuildDigest(digest) {
  return typeof digest === "string" && /^[a-f0-9]{64}$/.test(digest) ? digest : null;
}
function rememberGroupApk(file, digest) {
  lastGroupApk = groupBuildDigest(digest);
  $("groupVerifyApk").checked = false;
  $("groupVerifyLabel").textContent = lastGroupApk
    ? "Compare with " + file.name + " · SHA-256 " + digest.slice(0, 12) + "…"
    : "Compare with the last uploaded APK";
  resetAppCheck();
}
$("groupVerifyApk").onchange = () => {
  resetAppCheck();
  renderAppCheck(liveSelection());
};
function resetAppCheck() {
  appCheckRevision++;
  $("groupAppResults").textContent = "";
}

function renderAppCheck({ ready, targets }) {
  const panel = $("groupAppStatus");
  panel.hidden = farmState.enabled || ![...cards.values()].some((c) => ["Android", "x86Sim"].includes(c.engine));
  const engines = targets.map((t) => cards.get(t)?.engine);
  const id = $("groupAppId").value.trim();
  const canVerify = !!lastGroupApk && engines.length > 0 && engines.every((e) => e === "Android");
  $("groupApkVerification").hidden = !canVerify;
  if (!canVerify) $("groupVerifyApk").checked = false;
  let reason = "";
  if (!ready || engines.some((e) => !["Android", "x86Sim"].includes(e)))
    reason = "Select available Android or x86Sim devices.";
  else if (id.length > 255 || !id.split(".").every((s) => /^[A-Za-z0-9_-]+$/.test(s)))
    reason = "Enter the exact package or bundle ID.";
  else if (engines.includes("Android") && !id.split(".").every((s) => /^[A-Za-z][A-Za-z0-9_]*$/.test(s)))
    reason = "Enter a valid Android package name.";
  $("groupAppHint").textContent = reason || ($("groupVerifyApk").checked
    ? "Reads one installed APK per device without opening the app. Split APKs cannot be compared."
    : "Checks installation and memory without opening the app. App memory is already part of device usage.");
  $("groupCheckApp").disabled = !!reason || panel.hidden || groupMeter.busy;
}

function appCheckText(reply, id, verify) {
  if (reply?.id !== id) return "Status unavailable";
  if (reply.paused === true) return "Paused · skipped";
  if (reply.paused !== false || typeof reply.installed !== "boolean") return "Status unavailable";
  const parts = [reply.installed ? "Installed" : "Not installed"];
  if (reply.running === true) {
    parts.push("Running");
    const kind = { guest_pss: "Android main process PSS", process_rss: "x86Sim process RSS" }[reply.memory_kind];
    if (typeof kind === "string" && Number.isFinite(reply.memory_mib) && reply.memory_mib >= 0)
      parts.push(reply.memory_mib.toFixed(1) + " MiB " + kind);
    if (Number.isFinite(reply.swap_pss_mib) && reply.swap_pss_mib >= 0)
      parts.push(reply.swap_pss_mib.toFixed(1) + " MiB swap PSS");
  } else if (reply.installed) parts.push(reply.running === false ? "Not running" : "Process state unknown");
  if (verify && reply.installed) parts.push(reply.apk_matches === true ? "APK matches"
    : reply.apk_matches === false ? "Different APK" : "APK comparison unavailable");
  return parts.join(" · ");
}

$("groupAppId").oninput = () => {
  resetAppCheck();
  renderAppCheck(liveSelection());
};

$("groupCheckApp").onclick = async () => {
  const selection = liveSelection();
  renderGroupMemory(selection);
  if ($("groupCheckApp").disabled || matrixBusy || groupUploading || farmState.launching) return;
  const { targets, sessions } = selection;
  const id = $("groupAppId").value.trim();
  const verify = $("groupVerifyApk").checked ? lastGroupApk : null;
  const output = $("groupAppResults");
  const revision = ++appCheckRevision;
  const key = groupMeter.key;
  const valid = () => revision === appCheckRevision && id === $("groupAppId").value.trim() &&
    key === groupMemoryKey(liveSelection()) && !matrixBusy && !groupUploading;
  const rows = new Array(targets.length);
  let next = 0;
  async function check() {
    while (next < targets.length && valid()) {
      const i = next++, target = targets[i];
      try {
        const args = { target, session: sessions[i], id };
        if (verify) args.verify_apk_sha256 = verify;
        const data = await call("app_status", args);
        rows[i] = appCheckText(JSON.parse(data), id, verify);
      } catch {
        rows[i] = "Status unavailable";
      }
    }
  }
  output.textContent = "Checking " + devicesText(targets.length) + "…";
  try {
    groupMeter.busy = true;
    renderGroupMemory(selection);
    renderGroupInstall(selection);
    await Promise.all([check(), check()]);
    if (valid()) output.textContent = rows.map((s, i) => targets[i] + " · " + s).join("\n");
    else if (revision === appCheckRevision) resetAppCheck();
  } finally {
    groupMeter.busy = false;
    renderGroupMemory(liveSelection());
    renderGroupInstall();
  }
};
