// Device sources are per test. Keep profiles and generated jobs out of saved
// preferences. Loading the x86Sim inventory is opt-in because it may start WSL.
const farmState = { enabled: false, revision: 0, loading: false, launching: false, pending: null, retry: null, saved: null };
const compactRamSizes = () => [512, 544, 576, 640, 768, 896].map((n) => [String(n), n + " MiB"]);
function farmGuestRam(name) {
  const image = discovered.avdDetails?.[name];
  if (image?.image_tag === "aosp_atd") {
    if (image.api === 30) return "512";
    if (image.api === 35) return "640";
  }
  return isAutomatedTestDevice(name) ? "768" : "1024";
}
const canFarm = () => !!(discovered.avds?.length || discovered.x86sim);

function refreshFarmEntry() {
  const available = canFarm();
  $("emptyFarm").hidden = !available;
  $("matrixBtn").disabled = !cards.size && !available && !matrixBusy;
  $("matrixBtn").title = cards.size ? "Run a test across devices"
    : available ? "Run a test on a device group" : "Start a device to run a test";
}

function farmSelect(id, items, selected) {
  const field = $(id);
  xOptions(field, items, selected);
  field.value = items.some(([value]) => value === selected) ? selected : items[0][0];
}

function setFarmMode(enabled, saved = null) {
  farmState.enabled = enabled;
  farmState.saved = saved;
  $("farmClone").open = false;
  $("farmCloneStatus").textContent = "";
  $("farmCloneName").value = "";
  $("farmCloneSource").value = "";
  $("farmShared").checked = false;
  $("farmTrim").checked = false;
  $("matrixLive").setAttribute("aria-pressed", String(!enabled));
  $("matrixFarm").setAttribute("aria-pressed", String(enabled));
  $("matrixTargets").hidden = enabled;
  $("farmControls").hidden = $("farmReserveField").hidden = $("farmIdleField").hidden = $("farmEstimate").hidden = !enabled;
  $("matrixLimits").hidden = !enabled && cards.size < 2;
  const widths = Array.from({ length: 8 }, (_, i) => [String(i + 1), String(i + 1)]);
  farmSelect("matrixParallelism", [["", enabled ? "Auto · 1" : "Auto · up to 8"], ...widths],
    String(saved?.parallelism ?? ""));
  if (enabled) {
    const devices = Object.values(saved?.farm?.devices || {});
    const copies = devices.filter((d) => d.avd);
    const avds = discovered.avds || [];
    const selected = copies[0]?.avd || (saved ? "" : avds.find(isAutomatedTestDevice) || avds[0] || "");
    const templates = avds.map((name) => [name, name + (isAutomatedTestDevice(name) ? " · ATD" : "") +
      (discovered.avdDetails?.[name]?.quick_boot ? " · Snapshot" : "")]);
    farmSelect("farmAvd", [["", "No Android copies"], ...templates], selected);
    $("farmCopies").value = String(copies.length || 2);
    const sizes = [1, 1.25, 1.5, 2, 3, 4].map((n) => [String(n * 1024), n + " GiB"]);
    const settings = copies[0]?.options;
    farmSelect("farmMemory", [...compactRamSizes(), ...sizes], String(settings?.memory_mb ?? farmGuestRam(selected)));
    $("farmBoot").value = settings?.quick_boot ? "quick" : settings?.compact === false ? "standard" : "compact";
    farmSelect("farmGpu", [["", "Use preset"], ["software", "Software"], ["host", "Host GPU"], ["auto", "Automatic"],
      ["swiftshader", "SwiftShader"], ["lavapipe", "Lavapipe"], ["swangle", "SwANGLE"]], settings?.gpu ?? "");
    const scales = [25, 30, 40, 50, 75, 100].map((n) => [String(n / 100), n + "%"]);
    farmSelect("farmScale", [["", "Use preset"], ...scales], String(settings?.scale ?? ""));
    $("farmRendering").open = !!(settings?.gpu || settings?.scale);
    farmSelect("farmIosMemory", [["", "Use saved settings"], ["low", "Lower RAM"],
      ["normal", "Launcher default"]], "");
    farmSelect("farmReserve", [512, 768, 1024, 2048, 4096, 5120, 8192, 16384].map((mib) => [String(mib),
      mib < 1024 ? mib + " MiB" : mib / 1024 + " GiB"]), String(saved?.farm?.reserve_mib ?? 768));
    farmSelect("farmWait", [["", "4 s (default)"], ["0", "Don’t wait"], ["15000", "15 s"],
      ["30000", "30 s"], ["60000", "60 s"]], "");
    paintFarmIdle();
    // The runner's own idle delay is the default until the user picks one.
    if (hostInfo.supported === null) readHost();
    $("farmApple").hidden = !discovered.x86sim;
    paintFarmPhones(devices.map((d) => d.x86sim).filter(Boolean));
  }
  refreshFarm();
}

// A live group sleeps like any single device unless the user chose otherwise.
// MOBILE_IDLE_PAUSE_SECS=0 on the runner keeps groups awake by default as well.
const GROUP_IDLE_SECS = 20;
// The longest delay a group accepts. The runner's own one has no limit.
const GROUP_IDLE_MAX = 86400;
const idleDelay = (secs) => (secs % 60 ? secs + " s" : secs % 3600 ? secs / 60 + " min" : secs / 3600 + " h");
function paintFarmIdle() {
  if (!farmState.enabled || farmState.launching) return;
  const runner = hostInfo.supported ? hostHeadroom(hostInfo.data)?.idlePauseSecs : null;
  const chosen = prefs.data.groupIdle ?? Math.min(runner ?? GROUP_IDLE_SECS, GROUP_IDLE_MAX);
  // Host reads repeat while a device starts. Leave an open list alone.
  if ($("farmIdle").value === String(chosen)) return;
  const delays = [...new Set([0, 20, 60, 300, chosen])].sort((a, b) => a - b);
  farmSelect("farmIdle", delays.map((n) => [String(n), n ? "Pause after " + idleDelay(n) : "Stay awake"]), String(chosen));
}

function incrementalFarmCost() {
  const { x86simEstimate: first, x86simAdditional: next } = discovered;
  return Number.isSafeInteger(first) && Number.isSafeInteger(next) && next > 0 && next < first;
}

function farmMemoryHint() {
  const estimate = discovered.x86simEstimate;
  if (estimate === null)
    return "Check the host’s x86Sim memory estimates before starting the group.";
  if (!Number.isSafeInteger(estimate))
    return "3 GiB is a soft target per profile. Startup can use more RAM or take longer.";
  const mib = (n) => n.toLocaleString("en-US") + " MiB";
  if (incrementalFarmCost())
    return "A live group budgets " + mib(estimate) + " for the first low-RAM profile and " +
      mib(discovered.x86simAdditional) + " for each profile sharing its launcher. Separate jobs use the first estimate.";
  return "The group budgets " + mib(estimate) + " per low-RAM profile. Actual usage can be higher.";
}

function farmPhoneLowRam(phone) {
  const setting = $("farmIosMemory").value;
  if (setting) return setting === "low";
  const recipe = Object.values(farmState.saved?.farm?.devices || {}).find((d) => d.x86sim === phone);
  return recipe?.x86sim_low_ram ?? defaultLowRamForX86Sim();
}

const GROUP_SIZE_ERROR = "Select 1–64 devices for the group.";
const ANDROID_COPIES_ERROR = "Choose 1–64 Android copies.";
function farmChoices(strict = false) {
  const choices = [];
  const avd = $("farmAvd").value;
  const count = avd ? Number($("farmCopies").value) : 0;
  const phones = farmPhones();
  if (avd && (!Number.isInteger(count) || count < 1 || count > 64)) {
    if (strict) throw new Error(ANDROID_COPIES_ERROR);
    return choices;
  }
  if (strict && (!count && !phones.length || count + phones.length > 64))
    throw new Error(GROUP_SIZE_ERROR);
  const saved = farmState.saved?.farm?.devices || {};
  const oldAndroid = Object.keys(saved).filter((t) => saved[t].avd === avd);
  const names = new Set();
  function add(name, engine, device, prefix) {
    let i = 1;
    if (!name) {
      do { name = prefix + i++; } while (names.has(name) || cards.has(name) || Object.hasOwn(saved, name));
    }
    if (strict && cards.has(name)) throw new Error("Target " + name + " is already running.");
    names.add(name);
    choices.push({ value: name, dataset: { engine }, device });
  }
  for (let i = 0; i < count; i++) {
    const boot = $("farmBoot").value;
    const options = { memory_mb: Number($("farmMemory").value), compact: boot !== "standard",
      low_ram: boot === "compact", quick_boot: boot === "quick" };
    if ($("farmGpu").value) options.gpu = $("farmGpu").value;
    if ($("farmScale").value) options.scale = Number($("farmScale").value);
    add(oldAndroid[i], "Android", { avd, options }, "group-android-");
  }
  for (const phone of phones) {
    const name = Object.keys(saved).find((t) => saved[t].x86sim === phone);
    add(name, "x86Sim", { x86sim: phone, x86sim_low_ram: farmPhoneLowRam(phone) }, "group-ios-");
  }
  return choices;
}

function matrixScheduling(choices) {
  const result = {};
  const width = Number($("matrixParallelism").value);
  if (width) result.parallelism = width;
  if (farmState.enabled) {
    result.farm = {
      devices: Object.fromEntries(choices.map((i) => [i.value, i.device])),
      reserve_mib: Number($("farmReserve").value),
    };
  }
  return result;
}

function compactSnapshot(avd) {
  const info = discovered.avdDetails?.[avd];
  return info?.image_tag === "aosp_atd" &&
    [30, 35].includes(info.api) && info.quick_boot === true && info.quick_boot_file_backed !== false &&
    $("farmBoot").value === "quick" &&
    $("farmMemory").value === farmGuestRam(avd) && info.quick_boot_memory_mb === Number($("farmMemory").value) &&
    ["", "software"].includes($("farmGpu").value) && ["", "0.3"].includes($("farmScale").value);
}

function canTrimFarmCopies(avd) {
  return discovered.os === "windows" && compactSnapshot(avd);
}

function canBudgetSharedRam(avd, count, hasPhones) {
  return discovered.os === "linux" && !hasPhones && count >= 3 && compactSnapshot(avd) &&
    discovered.avdDetails[avd].quick_boot_file_backed === true;
}

// Live group preparation is separate from tests and saved scenarios.
function farmLaunch(choices, preview = false) {
  const args = { targets: choices.map((i) => i.value), steps: [], ...matrixScheduling(choices) };
  if ($("farmTrim").checked && canTrimFarmCopies($("farmAvd").value))
    args.farm.trim_after_boot = true;
  if ($("farmShared").checked && canBudgetSharedRam($("farmAvd").value, choices.length, farmPhones().length))
    args.farm.budget_shared_ram = true;
  if (!preview || args.farm.trim_after_boot || args.farm.budget_shared_ram || incrementalFarmCost() && farmPhones().some(farmPhoneLowRam)) {
    args.parallelism = 1;
    args.farm.keep_running = true;
    const wait = $("farmWait").value;
    if (choices.length > 1 && wait !== "") args.farm.pressure_wait_ms = Number(wait);
    const idle = Number($("farmIdle").value);
    if (idle > 0) args.farm.idle_pause_secs = idle;
  }
  if (preview) args.farm.plan_only = true;
  return args;
}

// A retry is a new, explicit live start. Keep its exact target names so
// that another session claiming one of them will block the request.
function pendingFarmStarts(args, report) {
  const targets = report.farm?.retry_targets;
  const rows = report.results;
  if (!Array.isArray(targets) || !targets.length || !report.farm.keep_running ||
      rows.length !== args.targets.length || rows.some((r, i) => r.target !== args.targets[i] || r.stop_error))
    return null;
  const failed = rows.filter((r) => !r.ok);
  if (failed.length !== targets.length || failed.some((r, i) => r.ok !== false || r.target !== targets[i] ||
      r.completed !== 0 || r.session != null || r.kept_awake || !["boot", "admission"].includes(r.phase)))
    return null;
  const devices = Object.fromEntries(targets.map((t) => [t, args.farm.devices[t]]));
  const farm = { ...args.farm, devices };
  if (!Object.values(devices).some((d) => d.avd)) delete farm.trim_after_boot;
  if (targets.length < 3) delete farm.budget_shared_ram;
  if (targets.length < 2) delete farm.pressure_wait_ms;
  return { targets, steps: [], parallelism: 1, farm };
}

function liveFarmRequest(preview = false) {
  const retry = farmState.retry;
  if (!retry) return farmLaunch(farmChoices(true), preview);
  if (retry.targets.some((t) => cards.has(t)))
    throw new Error("A failed target is now in use. Review running devices before starting another group.");
  return preview ? { ...retry, farm: { ...retry.farm, plan_only: true } } : retry;
}

function updateFarmStart() {
  const names = farmState.retry?.targets;
  const button = $("farmStart");
  button.textContent = names ? "Retry " + names.length + (names.length === 1 ? " failed start" : " failed starts")
    : "Start live group";
  button.title = names ? "Start only " + names.join(", ") + ". Change the device settings to start a new group." : "";
}

function refreshFarm() {
  farmState.revision++;
  farmState.retry = null;
  if (!farmState.launching) updateFarmStart();
  $("farmSummary").textContent = "";
  $("farmCheck").disabled = false;
  const avd = $("farmAvd").value;
  const large = discovered.avdDetails?.[avd]?.api >= 37;
  $("farmAndroid").hidden = $("farmBootField").hidden = $("farmRendering").hidden = !avd;
  const phones = farmPhones();
  const members = phones.length + (avd ? Number($("farmCopies").value) : 0);
  $("farmWaitField").hidden = !farmState.enabled || !Number.isInteger(members) || members < 2;
  if ($("farmWaitField").hidden) $("farmWait").value = "";
  $("farmTrimField").hidden = !farmState.enabled || !canTrimFarmCopies(avd);
  if ($("farmTrimField").hidden) $("farmTrim").checked = false;
  $("farmSharedField").hidden = !farmState.enabled || !canBudgetSharedRam(avd, members, phones.length);
  if ($("farmSharedField").hidden) $("farmShared").checked = false;
  $("farmIosMemoryField").hidden = $("farmCode").hidden = !phones.length;
  $("farmCodeReport").textContent = "";
  const note = $("farmIosMemoryNote");
  note.hidden = !phones.some(farmPhoneLowRam);
  note.textContent = farmMemoryHint();
  if (discovered.x86simDensity === true)
    note.textContent += " Density preset reduces system logging, limits speech services and closes idle apps sooner.";
  if (discovered.x86simDensity === null)
    note.textContent = "Set MOBILE_X86SIM_DENSITY to 0 or 1 on the host before starting low-RAM profiles.";
  $("farmCopies").disabled = !farmState.enabled || !avd;
  $("farmMemory").disabled = !avd || large;
  if (large) $("farmMemory").value = "4096";
  const warnings = [];
  if (large) warnings.push("API 37+ needs at least 4 GiB.");
  else if (Number($("farmMemory").value) < Number(farmGuestRam(avd))) warnings.push("Experimental RAM size. Android may fail to start.");
  if (isAutomatedTestDevice(avd)) warnings.push(ATD_PREVIEW_NOTE);
  if ($("farmBoot").value === "quick") {
    const info = discovered.avdDetails?.[avd];
    const saved = info?.quick_boot_memory_mb;
    if (info?.quick_boot === false)
      warnings.push("No saved snapshot. Prepare a clean template with Compact · Quick Boot and Disposable copy off, then stop it cleanly.");
    else if (Number.isSafeInteger(saved) && saved > 0 && saved !== Number($("farmMemory").value))
      warnings.push("The snapshot records " + saved + " MiB. Match its RAM and display settings or use a cold boot.");
    else if (info?.quick_boot_file_backed === false)
      warnings.push("This snapshot restores each copy into separate RAM. The SDK may fall back to a cold boot.");
    else
      warnings.push("Matching copies can share snapshot memory. Each keeps its own changes. The SDK may fall back to a cold boot.");
  }
  if ($("farmBoot").value !== "standard") {
    const percent = Math.round(Number($("farmScale").value || 0.3) * 100);
    warnings.push(percent + "% display scale, Vulkan off.");
  }
  warnings.push("Each copy discards changes on stop.");
  $("farmAndroidNote").textContent = avd ? warnings.join(" ") : "Choose an Android template or select x86Sim devices below.";
  updateMatrixFields();
}
$("farmAvd").onchange = () => {
  $("farmShared").checked = false;
  $("farmTrim").checked = false;
  $("farmMemory").value = farmGuestRam($("farmAvd").value);
  refreshFarm();
};
for (const id of ["farmBoot", "farmCopies", "farmMemory", "farmGpu", "farmScale", "farmTrim", "farmShared", "farmIosMemory", "farmReserve", "farmWait", "matrixParallelism"])
  $(id).onchange = refreshFarm;
$("farmCopies").oninput = refreshFarm;
$("farmIdle").onchange = () => {
  setPref("groupIdle", Number($("farmIdle").value));
  refreshFarm();
};
$("matrixFarm").onclick = () => setFarmMode(true);
$("matrixLive").onclick = () => setFarmMode(false);

$("farmCheck").onclick = async () => {
  const revision = ++farmState.revision;
  const label = $("farmSummary");
  label.dataset.warning = "false";
  label.textContent = "Checking available memory…";
  $("farmCheck").disabled = true;
  try {
    const args = liveFarmRequest(true);
    const result = JSON.parse(await call("run_matrix", args));
    if (revision !== farmState.revision) return;
    const { available_mib: free, reserve_mib: reserve, parallelism: width } = result.farm;
    const costs = result.results.map((r) => r.estimated_mib);
    if (free == null) {
      label.textContent = "Free memory is unavailable. Jobs will run one at a time.";
      return;
    }
    const blocked = costs.filter((mib) => mib + reserve > free).length;
    const largest = Math.max(...costs);
    const capacity = Math.max(0, Math.min(costs.length, Math.floor((free - reserve) / largest)));
    const tests = Math.min(width, capacity);
    const concurrency = tests === 1 ? "Tests run one at a time." : "Up to " + tests + " parallel tests.";
    const planned = result.results.every((r) => typeof r.fits_live_group === "boolean")
      ? result.results.filter((r) => r.fits_live_group).length : null;
    label.dataset.warning = String(blocked > 0 || (planned !== null && planned < costs.length));
    const live = planned === null ? "" : planned + " of " + costs.length +
      " may fit in a live group. Memory is checked again before each start. ";
    if (args.farm.budget_shared_ram && planned !== null) {
      label.textContent = planned + " of " + costs.length + " may fit without sharing. " +
        "Live starts check for shared pages before counting any savings. The host reserve stays unchanged.";
      return;
    }
    if (args.farm.trim_after_boot && planned !== null) {
      const copy = result.results.find((r) => args.farm.devices[r.target]?.avd);
      const mixed = Object.values(args.farm.devices).some((d) => d.x86sim);
      label.textContent = live + gibText(free) + " GiB available. Each verified trim budgets " +
        copy.retained_mib + " MiB of RAM and " + result.farm.commit_per_copy_mib +
        " MiB of commit per Android copy. A cold boot keeps the full RAM estimate." +
        (mixed ? " x86Sim profiles keep their own budgets." : "");
      return;
    }
    label.textContent = gibText(free) + " GiB available · " + gibText(largest) + " GiB estimated for the largest job. " + live +
      (blocked ? blocked + (blocked === 1 ? " job may need" : " jobs may need") + " more memory."
        : "Up to " + capacity + " at once at that size. " + concurrency);
  } catch (error) {
    if (revision !== farmState.revision) return;
    label.dataset.warning = "true";
    label.textContent = scrubSecrets(error.message);
  } finally {
    if (revision === farmState.revision) $("farmCheck").disabled = false;
  }
};

// Normal session polling is enough to count ready devices. Do not fetch a
// single preview until the live group is released for interactive use.
function showFarmProgress(sessions) {
  const group = farmState.pending;
  if (!group || !farmState.enabled) return;
  const members = sessions.filter((s) => s.farm_reserved && group.has(s.target));
  if (!members.length) return;
  // A ready member is briefly busy while it goes to sleep. Only a start has progress.
  const booting = members.find((s) => s.engine === "Busy" && s.progress);
  const ready = members.filter((s) => s.engine !== "Busy" || !s.progress).length;
  $("farmSummary").textContent = ready + " of " + group.size + " ready." +
    (booting ? " Starting " + booting.target + "…" : " Checking memory…");
}

// Launch controls do not submit or retain the form's test steps, evidence,
// or typed app settings. The live sessions are managed like ordinary cards.
function farmWaitSummary(farm) {
  const ms = farm?.pressure_waited_ms;
  if (!(ms > 0)) return "";
  const cpu = farm.x86sim_load_waited_ms || 0;
  const reason = !cpu ? "free memory" : cpu === ms ? "x86Sim CPU load" : "free memory and x86Sim CPU load";
  return " Waited " + (ms / 1000).toFixed(2) + " s for " + reason + " between starts.";
}

async function startFarmGroup() {
  if (farmState.launching || matrixBusy || groupUploading || !farmState.enabled) return;
  const label = $("farmSummary");
  const button = $("farmStart");
  const revision = ++farmState.revision;
  farmState.launching = $("matrixInputs").disabled = $("copyScenario").disabled = $("submitMatrix").disabled = true;
  $("farmCheck").disabled = button.disabled = true;
  button.textContent = "Starting…";
  label.dataset.warning = "false";
  try {
    const args = liveFarmRequest();
    const { targets } = args;
    const idle = args.farm.idle_pause_secs;
    label.textContent = "Starting " + devicesText(targets.length) + " in order. Each " +
      (idle ? "pauses after " + idleDelay(idle) + " without activity." : "will stay awake.");
    farmState.pending = new Set(targets);
    const result = JSON.parse(await call("run_matrix", args));
    farmState.pending = null;
    const failed = result.results.filter((r) => !r.ok);
    const live = result.results.filter((r) => r.ok && (idle || r.kept_awake));
    const started = live.length;
    const trims = result.farm?.trimmed;
    const shared = live.filter((r) => r.shared_allowance_mib > 0).length;
    const copies = live.filter((r) => args.farm.devices[r.target]?.avd).length;
    const message = started + " of " + targets.length + (idle
      ? " started. Idle devices pause after " + idleDelay(idle) + " and wake on their next action."
      : " started and kept awake.") +
      (Number.isInteger(trims) && copies ? " Trimmed " + trims + " of " + copies + " Android " +
        (copies === 1 ? "copy" : "copies") + " after boot." +
        (trims < copies ? " Other copies kept the full RAM estimate." : "") : "") +
      (shared ? " " + shared + (shared === 1 ? " start" : " starts") + " used verified shared RAM." : "") +
      farmWaitSummary(result.farm) +
      (failed.length ? " " + scrubSecrets(failed[0].error || "Check the device and available memory.") : "");
    await refresh(false);
    if (revision === farmState.revision) farmState.retry = pendingFarmStarts(args, result);
    if (revision === farmState.revision && $("matrixDialog").open && !failed.length)
      $("matrixDialog").close();
    if (revision === farmState.revision && $("matrixDialog").open) {
      label.dataset.warning = String(failed.length > 0);
      label.textContent = message + (farmState.retry ? " Retry starts only the missing devices." : "");
    } else notify(message, failed.length > 0);
  } catch (error) {
    if (revision === farmState.revision && $("matrixDialog").open) {
      label.dataset.warning = "true";
      label.textContent = scrubSecrets(error.message);
    } else notify(error, true);
  } finally {
    farmState.pending = null;
    farmState.launching = $("matrixInputs").disabled = $("copyScenario").disabled = $("submitMatrix").disabled = false;
    $("farmCheck").disabled = button.disabled = false;
    updateFarmStart();
    refreshFarmEntry();
  }
}
$("farmStart").onclick = startFarmGroup;

$("emptyFarm").onclick = () => {
  if (farmState.launching) return openTestPanel();
  if (matrixBusy) return $("matrixBtn").onclick();
  prepareTestForm(true);
  showTestTab("test");
  setTestView("form");
  openTestPanel();
};
