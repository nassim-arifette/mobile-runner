// Device sources are per test. Keep profiles and generated jobs out of saved
// preferences. Loading the x86Sim inventory is opt-in because it may start WSL.
const farmState = { enabled: false, revision: 0, loading: false, launching: false, pending: null, saved: null };
const compactRamSizes = () => [512, 544, 576, 640, 768, 896].map((n) => [String(n), n + " MiB"]);
const farmATD = (name) => ["google_atd", "aosp_atd"].includes(discovered.avdDetails?.[name]?.image_tag);
function farmGuestRam(name) {
  const image = discovered.avdDetails?.[name];
  if (image?.image_tag === "aosp_atd") {
    if (image.api === 30) return "512";
    if (image.api === 35) return "640";
  }
  return farmATD(name) ? "768" : "1024";
}
const canFarm = () => !!(discovered.avds?.length || discovered.x86sim);

function refreshFarmEntry() {
  const available = canFarm();
  $("emptyFarm").hidden = !available;
  $("matrixBtn").disabled = !cards.size && !available && !matrixBusy;
  $("matrixBtn").title = cards.size ? "Run a test across devices"
    : available ? "Run a test in a device farm" : "Start a device to run a test";
}

function farmSelect(id, items, selected) {
  const field = $(id);
  xOptions(field, items, selected);
  field.value = items.some(([value]) => value === selected) ? selected : items[0][0];
}

function setFarmMode(enabled, saved = null) {
  farmState.enabled = enabled;
  farmState.saved = saved;
  $("farmTrim").checked = false;
  $("matrixLive").setAttribute("aria-pressed", String(!enabled));
  $("matrixFarm").setAttribute("aria-pressed", String(enabled));
  $("matrixTargets").hidden = enabled;
  $("farmControls").hidden = $("farmReserveField").hidden = $("farmEstimate").hidden = !enabled;
  $("matrixLimits").hidden = !enabled && cards.size < 2;
  const widths = Array.from({ length: 8 }, (_, i) => [String(i + 1), String(i + 1)]);
  farmSelect("matrixParallelism", [["", enabled ? "Auto · 1" : "Auto · up to 8"], ...widths],
    String(saved?.parallelism ?? ""));
  if (enabled) {
    const devices = Object.values(saved?.farm?.devices || {});
    const copies = devices.filter((d) => d.avd);
    const avds = discovered.avds || [];
    const selected = copies[0]?.avd || (saved ? "" : avds.find(farmATD) || avds[0] || "");
    const templates = avds.map((name) => [name, name + (farmATD(name) ? " · ATD" : "") +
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
    farmSelect("farmIosMemory", [["", "Use saved settings"], ["low", "Lower RAM · 3 GiB target"],
      ["normal", "Launcher default"]], "");
    farmSelect("farmReserve", [512, 768, 1024, 2048, 4096].map((mib) => [String(mib),
      mib < 1024 ? mib + " MiB" : mib / 1024 + " GiB"]), String(saved?.farm?.reserve_mib ?? 768));
    farmSelect("farmWait", [["", "4 s (default)"], ["0", "Don’t wait"], ["15000", "15 s"],
      ["30000", "30 s"], ["60000", "60 s"]], "");
    $("farmApple").hidden = !discovered.x86sim;
    paintFarmPhones(devices.map((d) => d.x86sim).filter(Boolean));
  }
  refreshFarm();
}

function paintFarmPhones(selected) {
  const box = $("farmPhones");
  box.replaceChildren();
  const phones = x86.inventory?.phones || [];
  const simulator = (d) => d.kind === undefined || d.kind === "simulator";
  const available = phones.filter((d) =>
    simulator(d) && xUsable(d) && d.state === "off" && !d.paired_boot && !xCard(d.name));
  for (const phone of available) {
    const input = xNode("input");
    input.type = "checkbox";
    input.value = phone.name;
    input.checked = selected.includes(phone.name);
    input.onchange = refreshFarm;
    const label = xNode("label", undefined, "target-row");
    const text = xNode("span", phone.name, "target-name");
    text.title = [phone.name, phone.model, phone.os].filter(Boolean).join(" · ");
    label.append(input, text);
    box.append(label);
  }
  $("farmPhoneHint").textContent = (phones.some((d) => Object.hasOwn(d, "state")) && !available.length
    ? "No powered-off profiles available. " : "Choose powered-off test profiles. ") +
    "Apps and data stay on each profile." +
    (phones.some((d) => d.paired_boot) ? " Pairs configured to start together are excluded." : "") +
    (phones.some((d) => d.kind === "retail") ? " Retail firmware needs more memory. Start it separately in Devices." : "");
}

function farmPhones() {
  return [...$("farmPhones").querySelectorAll("input")].filter((i) => i.checked).map((i) => i.value);
}

$("farmLoadPhones").onclick = async () => {
  if (farmState.loading) return;
  farmState.loading = $("farmLoadPhones").disabled = true;
  $("farmPhoneHint").textContent = "Reading x86Sim…";
  try {
    const inventory = JSON.parse(await call("list_x86sim", { live: true }));
    if (!Array.isArray(inventory.phones)) throw new Error("Missing x86Sim inventory.");
    xInventory(inventory);
    if (farmState.enabled && !matrixBusy && !farmState.launching) {
      paintFarmPhones(farmPhones());
      refreshFarm();
    }
  } catch (e) {
    $("farmPhoneHint").textContent = scrubSecrets(e.message);
  } finally {
    farmState.loading = $("farmLoadPhones").disabled = false;
  }
};

$("farmCheckCode").onclick = async () => {
  const button = $("farmCheckCode");
  const names = farmPhones();
  if (!farmState.enabled || button.disabled || !names.length || matrixBusy || farmState.launching) return;
  const report = $("farmCodeReport");
  const revision = farmState.revision;
  button.disabled = true;
  report.textContent = "Checking prepared code…";
  try {
    const { code_groups: groups } = JSON.parse(await call("list_x86sim", { cache_for: names }));
    if (!farmState.enabled || farmState.revision !== revision) return;
    if (!Array.isArray(groups) || !groups.length) throw new Error("The launcher did not report prepared code.");
    const lines = groups.map((group) => {
      const profiles = group.profiles.join(", ");
      if (!group.code_mib) return profiles + " · No prepared code reported.";
      return profiles + " · " + group.code_mib + " MiB of " +
        (group.profiles.length > 1 ? "matching code" : "prepared code") +
        " · " + group.current_profiles + " of " + group.profiles.length + " current." +
        (group.room_low ? " Little room left for app code." : "");
    });
    lines.push("Matching code can be reused. Measure live sessions to check actual RAM usage.");
    report.textContent = lines.join("\n");
  } catch (error) {
    if (farmState.enabled && farmState.revision === revision) report.textContent = scrubSecrets(error.message);
  } finally {
    button.disabled = false;
  }
};

function farmPhoneLowRam(phone) {
  const setting = $("farmIosMemory").value;
  if (setting) return setting === "low";
  const recipe = Object.values(farmState.saved?.farm?.devices || {}).find((d) => d.x86sim === phone);
  return recipe?.x86sim_low_ram ?? (prefs.data.lowRam === true);
}

function farmChoices(strict = false) {
  const choices = [];
  const avd = $("farmAvd").value;
  const count = avd ? Number($("farmCopies").value) : 0;
  const phones = farmPhones();
  if (avd && (!Number.isInteger(count) || count < 1 || count > 64)) {
    if (strict) throw new Error("Choose 1–64 Android copies.");
    return choices;
  }
  if (strict && (!count && !phones.length || count + phones.length > 64))
    throw new Error("Select 1–64 farm jobs in total.");
  const saved = farmState.saved?.farm?.devices || {};
  const oldAndroid = Object.keys(saved).filter((t) => saved[t].avd === avd);
  const names = new Set();
  function add(name, engine, device, prefix) {
    let i = 1;
    if (!name) {
      do { name = prefix + i++; } while (names.has(name) || cards.has(name) || Object.hasOwn(saved, name));
    }
    if (strict && cards.has(name)) throw new Error("Farm target " + name + " is already running.");
    names.add(name);
    choices.push({ value: name, dataset: { engine }, device });
  }
  for (let i = 0; i < count; i++) {
    const boot = $("farmBoot").value;
    const options = { memory_mb: Number($("farmMemory").value), compact: boot !== "standard",
      low_ram: boot === "compact", quick_boot: boot === "quick" };
    if ($("farmGpu").value) options.gpu = $("farmGpu").value;
    if ($("farmScale").value) options.scale = Number($("farmScale").value);
    add(oldAndroid[i], "Android", { avd, options }, "farm-android-");
  }
  for (const phone of phones) {
    const name = Object.keys(saved).find((t) => saved[t].x86sim === phone);
    add(name, "x86Sim", { x86sim: phone, x86sim_low_ram: farmPhoneLowRam(phone) }, "farm-ios-");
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

function canTrimFarmCopies(avd, phones) {
  const info = discovered.avdDetails?.[avd];
  return discovered.os === "windows" && !phones.length && info?.image_tag === "aosp_atd" &&
    [30, 35].includes(info.api) && info.quick_boot === true && $("farmBoot").value === "quick" &&
    $("farmMemory").value === farmGuestRam(avd) && info.quick_boot_memory_mb === Number($("farmMemory").value) &&
    ["", "software"].includes($("farmGpu").value) && ["", "0.3"].includes($("farmScale").value);
}

// Live group preparation is separate from tests and saved scenarios.
function farmLaunch(choices, preview = false) {
  const args = { targets: choices.map((i) => i.value), steps: [], ...matrixScheduling(choices) };
  if ($("farmTrim").checked && canTrimFarmCopies($("farmAvd").value, farmPhones()))
    args.farm.trim_after_boot = true;
  if (!preview || args.farm.trim_after_boot) {
    args.parallelism = 1;
    args.farm.keep_running = true;
    const wait = $("farmWait").value;
    if (choices.length > 1 && wait !== "") args.farm.pressure_wait_ms = Number(wait);
  }
  if (preview) args.farm.plan_only = true;
  return args;
}

function refreshFarm() {
  farmState.revision++;
  $("farmSummary").textContent = "";
  $("farmCheck").disabled = false;
  const avd = $("farmAvd").value;
  const large = discovered.avdDetails?.[avd]?.api >= 37;
  $("farmAndroid").hidden = $("farmBootField").hidden = $("farmRendering").hidden = !avd;
  const phones = farmPhones();
  const members = phones.length + (avd ? Number($("farmCopies").value) : 0);
  $("farmWaitField").hidden = !farmState.enabled || !Number.isInteger(members) || members < 2;
  if ($("farmWaitField").hidden) $("farmWait").value = "";
  $("farmTrimField").hidden = !farmState.enabled || !canTrimFarmCopies(avd, phones);
  if ($("farmTrimField").hidden) $("farmTrim").checked = false;
  $("farmIosMemoryField").hidden = $("farmCode").hidden = !phones.length;
  $("farmCodeReport").textContent = "";
  $("farmIosMemoryNote").hidden = !phones.some(farmPhoneLowRam);
  $("farmCopies").disabled = !farmState.enabled || !avd;
  $("farmMemory").disabled = !avd || large;
  if (large) $("farmMemory").value = "4096";
  const warnings = [];
  if (large) warnings.push("API 37+ needs at least 4 GiB.");
  else if (Number($("farmMemory").value) < Number(farmGuestRam(avd))) warnings.push("Experimental RAM size. Android may fail to start.");
  if (farmATD(avd)) warnings.push("ATD omits some services and graphics features.");
  if ($("farmBoot").value === "quick") {
    const info = discovered.avdDetails?.[avd];
    const saved = info?.quick_boot_memory_mb;
    if (info?.quick_boot === false)
      warnings.push("No saved snapshot. Prepare a clean template with Compact · Quick Boot and Disposable copy off, then stop it cleanly.");
    else if (Number.isSafeInteger(saved) && saved > 0 && saved !== Number($("farmMemory").value))
      warnings.push("The snapshot records " + saved + " MiB. Match its RAM and display settings or use a cold boot.");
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
  $("farmTrim").checked = false;
  $("farmMemory").value = farmGuestRam($("farmAvd").value);
  refreshFarm();
};
for (const id of ["farmBoot", "farmCopies", "farmMemory", "farmGpu", "farmScale", "farmTrim", "farmIosMemory", "farmReserve", "farmWait", "matrixParallelism"])
  $(id).onchange = refreshFarm;
$("farmCopies").oninput = refreshFarm;
$("matrixFarm").onclick = () => setFarmMode(true);
$("matrixLive").onclick = () => setFarmMode(false);

$("farmCheck").onclick = async () => {
  const revision = ++farmState.revision;
  const label = $("farmSummary");
  label.dataset.warning = "false";
  label.textContent = "Checking available memory…";
  $("farmCheck").disabled = true;
  try {
    const choices = farmChoices(true);
    const args = farmLaunch(choices, true);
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
    if (args.farm.trim_after_boot && planned !== null) {
      label.textContent = live + gibText(free) + " GiB available. Each verified trim budgets " +
        result.results[0].retained_mib + " MiB of RAM and " + result.farm.commit_per_copy_mib +
        " MiB of commit per copy. A cold boot keeps the full RAM estimate.";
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
  const ready = members.filter((s) => s.engine !== "Busy").length;
  const booting = members.find((s) => s.engine === "Busy");
  $("farmSummary").textContent = ready + " of " + group.size + " ready." +
    (booting ? " Starting " + booting.target + "…" : " Checking memory…");
}

// Launch controls do not submit or retain the form's test steps, evidence,
// or typed app settings. The live sessions are managed like ordinary cards.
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
    const args = farmLaunch(farmChoices(true));
    const { targets } = args;
    label.textContent = "Starting " + devicesText(targets.length) + " in order. Each will stay awake.";
    farmState.pending = new Set(targets);
    const result = JSON.parse(await call("run_matrix", args));
    farmState.pending = null;
    const failed = result.results.filter((r) => !r.ok);
    const started = result.results.filter((r) => r.ok && r.kept_awake).length;
    const waited = result.farm?.pressure_waited_ms;
    const trims = result.farm?.trimmed;
    const message = started + " of " + targets.length + " started and kept awake." +
      (Number.isInteger(trims) && started ? " Trimmed " + trims + " of " + started + " after boot." +
        (trims < started ? " Other copies kept the full RAM estimate." : "") : "") +
      (waited > 0 ? " Waited " + (waited / 1000).toFixed(2) + " s for free memory between starts." : "") +
      (failed.length ? " " + scrubSecrets(failed[0].error || "Check the device and available memory.") : "");
    await refresh(false);
    if (revision === farmState.revision && $("matrixDialog").open && !failed.length)
      $("matrixDialog").close();
    if (revision === farmState.revision && $("matrixDialog").open) {
      label.dataset.warning = String(failed.length > 0);
      label.textContent = message;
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
    button.textContent = "Start live group";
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
