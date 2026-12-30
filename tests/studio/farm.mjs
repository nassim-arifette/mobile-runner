// Device group flows share the real Studio page and its JSON transport.
import assert from "node:assert/strict";
import test from "node:test";
import { studio, submit, settle, deepText, thumbnail, unchanged, action } from "./harness.mjs";

const devices = {
  host: { os: "windows" },
  avds: { ok: true, output: "Pixel\nXR" },
  avd_details: [{ name: "XR", api: 37 }],
  x86sim_configured: true,
};
const inventory = { phones: [
  { name: "Test phone λ", model: "iPhone", installed: true, state: "off" },
  { name: "Busy", installed: true, state: "running" },
  { name: "Paired Watch", installed: true, state: "off", paired_boot: true },
  { name: "Retail test", installed: true, state: "off", kind: "retail" },
  { name: "Unconfirmed type", installed: true, state: "off", kind: null },
  { name: "Unavailable", installed: true, state: "off", unavailable: true },
] };

test("Profile copies use a stopped template and stay outside saved tests and installs", async () => {
  const name = "Fresh 東京";
  const copy = { name, id: "device-a64-copy", installed: true, kind: "simulator", state: "off" };
  let created = false;
  const ui = await studio(0, ({ name: tool, arguments: args }) => {
    if (tool === "list_x86sim") {
      assert.deepEqual(args, { live: true });
      const phones = created ? [...inventory.phones, copy] : inventory.phones;
      return Response.json({ phones, supports_clone: true });
    }
    assert.equal(tool, "clone_x86sim");
    assert.deepEqual(args, { source: "Test phone λ", name });
    created = true;
    return Response.json(copy);
  }, devices);
  const $ = ui.document.getElementById;
  $("emptyFarm").onclick();
  assert.equal($("farmClone").hidden, true);
  await $("farmLoadPhones").onclick();
  assert.equal($("farmClone").hidden, false);
  assert.deepEqual([...$("farmCloneSource").children].map((o) => o.value), ["", "Test phone λ"]);
  const selected = $("farmPhones").querySelectorAll("input")[0];
  selected.checked = true;
  selected.onchange();
  $("farmCloneSource").value = selected.value;
  $("farmCloneSource").onchange();
  let prevented = false;
  $("farmCloneName").onkeydown({ key: "Enter", preventDefault() { prevented = true; } });
  assert.equal(prevented, true);
  for (const invalid of ["", "name ", "TEST PHONE λ", "busy", "a/b"]) {
    $("farmCloneName").value = invalid;
    $("farmCloneName").oninput();
    assert.equal($("farmCloneBtn").disabled, true);
  }
  $("farmCloneName").value = name;
  $("farmCloneName").oninput();
  assert.equal($("farmCloneBtn").disabled, false);
  const pending = $("farmCloneBtn").onclick();
  assert.equal($("farmCloneBtn").disabled, true);
  await $("farmCloneBtn").onclick();
  await pending;
  assert.deepEqual(ui.requests.map((r) => r.name), ["list_x86sim", "clone_x86sim", "list_x86sim"]);
  const rows = [...$("farmPhones").querySelectorAll("input")];
  assert.deepEqual(rows.map((i) => [i.value, i.checked]), [["Test phone λ", true], [name, false]]);
  assert.match($("farmCloneStatus").textContent, /Created Fresh 東京/);
  assert.equal($("farmCloneName").value, "");
  $("matrixAndroidId").value = "com.test.android";
  $("matrixIosId").value = "com.test.apple";
  await $("copyScenario").onclick();
  assert.doesNotMatch(ui.clipboard.text, /Fresh 東京|clone_x86sim/);
});

test("An inventory refresh failure does not repeat a successful copy", async () => {
  let copied = false;
  const ui = await studio(0, ({ name }) => {
    if (name === "list_x86sim") return Response.json(copied ? {} : { ...inventory, supports_clone: true });
    assert.equal(name, "clone_x86sim");
    copied = true;
    return Response.json({ id: "new", name: "Copy λ" });
  }, devices);
  const $ = ui.document.getElementById;
  $("emptyFarm").onclick();
  await $("farmLoadPhones").onclick();
  $("farmCloneSource").value = "Test phone λ";
  $("farmCloneName").value = "Copy λ";
  await $("farmCloneBtn").onclick();
  assert.match($("farmCloneStatus").textContent, /Created Copy λ.*before retrying/);
  assert.equal($("farmCloneBtn").disabled, true);
  assert.equal($("farmLoadPhones").disabled, false);
  assert.equal(ui.requests.filter((r) => r.name === "clone_x86sim").length, 1);
});

test("The Device groups command opens the group editor only on supported hosts", async () => {
  const available = (ui) => ui.paletteSections("device groups").some((section) =>
    section.items.some((item) => item.label === "Device groups…"));
  const empty = await studio(0, () => Response.json({}), {});
  assert.equal(available(empty), false);
  const ui = await studio(0, () => Response.json({}), devices);
  assert.equal(available(ui), true);
  ui.runCommand("device-groups");
  assert.equal(ui.document.getElementById("matrixDialog").open, true);
  assert.equal(ui.document.getElementById("farmControls").hidden, false);
  assert.equal(available(ui), false);
  assert.equal(ui.requests.length, 0);
});

test("The empty Studio can plan 64 jobs without a device, test, or guest boot", async () => {
  const ui = await studio(0, ({ name, arguments: args }) => {
    assert.equal(name, "run_matrix");
    assert.equal(args.farm.plan_only, true);
    assert.deepEqual(args.steps, []);
    return Response.json({
      ok: true, farm: { available_mib: 4608, reserve_mib: 768, parallelism: 3 },
      results: args.targets.map((target) => ({ target, ok: true, estimated_mib: 1792 })),
    });
  }, devices);
  const $ = ui.document.getElementById;
  assert.equal($("emptyFarm").hidden, false);
  assert.equal($("matrixBtn").title, "Run a test on a device group");
  assert.equal($("matrixBtn").disabled, false);
  $("emptyFarm").onclick();
  assert.equal($("matrixTargets").hidden, true);
  assert.equal($("farmControls").hidden, false);
  assert.equal($("farmCopies").value, "2");
  assert.equal($("matrixTargetCount").textContent, "2 jobs");
  $("farmCopies").value = "65";
  await $("farmCheck").onclick();
  assert.match($("farmSummary").textContent, /1–64/);
  assert.equal(ui.requests.length, 0);
  $("farmCopies").value = "64";
  $("matrixParallelism").value = "3";
  await $("farmCheck").onclick();
  assert.match($("farmSummary").textContent, /Up to 2 at once/);
  const args = ui.requests[0].arguments;
  assert.equal(args.parallelism, 3);
  assert.equal(args.targets.length, 64);
  assert.equal(args.farm.reserve_mib, 768);
  assert.deepEqual(args.farm.devices["group-android-64"], {
    avd: "Pixel", options: { compact: true, low_ram: true, memory_mb: 1024, quick_boot: false },
  });
  $("farmAvd").value = "XR";
  $("farmAvd").onchange();
  assert.equal($("farmSummary").textContent, "");
  assert.equal($("farmMemory").value, "4096");
  assert.equal($("farmMemory").disabled, true);
});

test("Editing a saved group keeps its original target names when adding a copy", async () => {
  const ui = await studio(0, ({ name }) => {
    assert.equal(name, "list_x86sim");
    return Response.json(inventory);
  }, devices);
  const $ = ui.document.getElementById;
  $("emptyFarm").onclick();
  await $("farmLoadPhones").onclick();
  const saved = { "farm-android-1": { avd: "Pixel" }, "farm-ios-1": { x86sim: "Test phone λ" } };
  ui.setFarmMode(true, { farm: { devices: saved } });
  $("farmCopies").value = "2";
  $("farmCopies").onchange();
  $("matrixAndroidId").value = "com.test.android";
  $("matrixIosId").value = "com.test.apple";
  await $("copyScenario").onclick();
  const args = JSON.parse(ui.clipboard.text)[0].arguments;
  assert.deepEqual(args.targets, ["farm-android-1", "group-android-1", "farm-ios-1"]);
  assert.deepEqual(Object.keys(args.farm.devices), args.targets);
  assert.equal(args.farm.devices["farm-ios-1"].x86sim, "Test phone λ");
});

test("Mixed device groups scope Android waits, preserve Unicode, and rerun only failed profiles", async () => {
  const ui = await studio(0, ({ name, arguments: args }) => {
    if (name === "list_x86sim") return Response.json(inventory);
    const results = args.targets.map((target) => target === "group-ios-1"
      ? { target, ok: false, phase: "admission", code: "FARM_LOW_MEMORY", error: "Need more memory" }
      : { target, ok: true, completed: 2, boot_ms: 500, stop_ms: 40 });
    return Response.json({ ok: false, farm: { peak_active: 1 }, results });
  }, devices);
  const $ = ui.document.getElementById;
  $("matrixBtn").onclick();
  assert.equal(ui.requests.length, 0);
  await $("farmLoadPhones").onclick();
  const inputs = $("farmPhones").querySelectorAll("input");
  assert.equal(inputs.length, 1);
  assert.match($("farmPhoneHint").textContent, /Retail firmware/);
  assert.equal(inputs[0].checked, false);
  inputs[0].checked = true;
  inputs[0].onchange();
  $("matrixAndroidId").value = "com.test.android";
  $("matrixIosId").value = "com.test.apple";
  await $("copyScenario").onclick();
  const args = JSON.parse(ui.clipboard.text)[0].arguments;
  assert.deepEqual(args.targets, ["group-android-1", "group-android-2", "group-ios-1"]);
  assert.equal(args.farm.devices["group-ios-1"].x86sim, "Test phone λ");
  assert.equal(args.farm.plan_only, undefined);
  assert.equal(args.parallelism, undefined);
  assert.equal(args.sessions, undefined);
  assert.equal(args.steps[0].name, "wait_ready");
  assert.deepEqual(args.steps[0].only, args.targets.slice(0, 2));
  await $("matrixForm").onsubmit(submit);
  assert.deepEqual(ui.requests[1].arguments, args);
  assert.match($("matrixRunMeta").textContent, /Device group · peak 1 active/);
  assert.match(deepText($("matrixRows")), /Need more memory/);
  $("rerunFailed").onclick();
  await settle(ui);
  const retry = ui.requests.at(-1).arguments;
  assert.deepEqual(retry.targets, ["group-ios-1"]);
  assert.deepEqual(Object.keys(retry.farm.devices), retry.targets);
  assert.deepEqual(retry.steps.map((s) => s.name), ["launch"]);
  assert.equal(retry.sessions, undefined);
  $("editTest").onclick();
  assert.equal($("farmAvd").value, "");
  assert.equal($("farmPhones").querySelectorAll("input")[0].checked, true);
  assert.equal($("matrixTargetCount").textContent, "1 job");
});

test("Switching to live sessions drops the group configuration and keeps an explicit concurrency bound", async () => {
  const sessions = Array.from({ length: 10 }, (_, n) => ({ target: "test-" + n, engine: "Android" }));
  const ui = await studio(0, () => Response.json({}), devices, sessions);
  const $ = ui.document.getElementById;
  $("matrixBtn").onclick();
  assert.equal($("farmControls").hidden, true);
  $("matrixFarm").onclick();
  assert.equal($("farmControls").hidden, false);
  $("matrixLive").onclick();
  const checks = $("matrixTargets").querySelectorAll("input");
  assert.equal(checks.filter((c) => c.checked).length, 8);
  checks.forEach((c) => { c.checked = true; });
  $("matrixParallelism").value = "2";
  $("matrixAndroidId").value = "com.test.android";
  await $("copyScenario").onclick();
  const args = JSON.parse(ui.clipboard.text)[0].arguments;
  assert.equal(args.targets.length, 10);
  assert.equal(args.parallelism, 2);
  assert.equal(args.farm, undefined);
});

test("Report x86Sim CPU delays separately from RAM and count each delay once", async () => {
  for (const [load, reason] of [[750, "x86Sim CPU load"], [500, "free memory and x86Sim CPU load"]]) {
    const ui = await studio(0, ({ arguments: args }) => Response.json({
      ok: false, farm: { started: 0, keep_running: true, pressure_waited_ms: 750, x86sim_load_waited_ms: load },
      results: args.targets.map((target) => ({ target, ok: false, error: "Host busy" })),
    }), devices);
    const $ = ui.document.getElementById;
    $("emptyFarm").onclick();
    await $("farmStart").onclick();
    assert.ok($("farmSummary").textContent.includes("Waited 0.75 s for " + reason + " between starts."));
  }
});

test("Only a live group can change the total time spent waiting for RAM", async () => {
  for (const wait of ["0", "15000", "30000", "60000"]) {
    const ui = await studio(0, ({ arguments: args }) => Response.json({
      ok: false, farm: { started: 0, keep_running: true },
      results: args.targets.map((target) => ({ target, ok: false, error: "Memory unavailable" })),
    }), devices);
    const $ = ui.document.getElementById;
    $("emptyFarm").onclick();
    assert.equal($("farmWaitField").hidden, false);
    assert.equal($("farmWait").value, "");
    $("farmWait").value = wait;
    $("farmWait").onchange();
    $("matrixAndroidId").value = "com.test.android";
    await $("copyScenario").onclick();
    const saved = JSON.parse(ui.clipboard.text)[0].arguments;
    assert.equal(saved.farm.pressure_wait_ms, undefined);
    await $("farmStart").onclick();
    assert.equal(ui.requests[0].arguments.farm.pressure_wait_ms, Number(wait));
    $("farmCopies").value = "1";
    $("farmCopies").oninput();
    assert.equal($("farmWaitField").hidden, true);
    assert.equal($("farmWait").value, "");
    await $("farmStart").onclick();
    assert.equal(ui.requests[1].arguments.farm.pressure_wait_ms, undefined);
  }
});

test("A live group pauses idle devices after a delay that follows the runner or the saved choice", async () => {
  const started = ({ arguments: args }) => Response.json({
    ok: true, farm: { started: args.targets.length, keep_running: true },
    results: args.targets.map((target, i) =>
      ({ target, ok: true, session: i + 1, kept_awake: !args.farm.idle_pause_secs })),
  });
  const host = (idle_pause_secs) => ({ host: () => ({ os: "linux", idle_pause_secs }) });
  for (const [extra, stored, delays, chosen] of [
    [{}, undefined, ["0", "20", "60", "300"], "20"],
    [host(45), undefined, ["0", "20", "45", "60", "300"], "45"],
    // The runner's own switch also keeps groups awake, until the user asks for a delay.
    [host(0), undefined, ["0", "20", "60", "300"], "0"],
    [host(0), { groupIdle: 60 }, ["0", "20", "60", "300"], "60"],
    [host(20), { groupIdle: 0 }, ["0", "20", "60", "300"], "0"],
    [host(20), { groupIdle: -5 }, ["0", "20", "60", "300"], "20"],
    // A runner that practically never pauses. A group accepts a day at most.
    [host(999999), {}, ["0", "20", "60", "300", "86400"], "86400"],
  ]) {
    const ui = await studio(0, started, devices, [], { stored }, extra);
    const $ = ui.document.getElementById;
    $("emptyFarm").onclick();
    await settle(ui);
    assert.equal($("farmIdleField").hidden, false);
    assert.deepEqual([...$("farmIdle").children].map((o) => o.value), delays);
    assert.equal($("farmIdle").value, chosen);
    await $("farmStart").onclick();
    assert.equal(ui.requests[0].arguments.farm.idle_pause_secs, Number(chosen) || undefined);
    const message = $("toast").textContent;
    assert.match(message, chosen === "0" ? /^2 of 2 started and kept awake\./
      : /^2 of 2 started\. Idle devices pause after (45 s|20 s|1 min|24 h) and wake on their next action\./);
  }
});

test("Changing the idle delay is remembered, and only live groups send it", async () => {
  const prefs = { stored: {}, patch: true };
  const ui = await studio(0, ({ arguments: args }) => Response.json({
    ok: false, farm: { started: 1, keep_running: true, retry_targets: args.targets.slice(1) },
    results: args.targets.map((target, i) => !i
      ? { target, ok: true, session: 3, kept_awake: false }
      : { target, ok: false, completed: 0, phase: "admission", code: "FARM_LOW_MEMORY", error: "Memory is low" }),
  }), devices, [], prefs, { host: () => ({ os: "linux", idle_pause_secs: 20 }) });
  const $ = ui.document.getElementById;
  $("emptyFarm").onclick();
  await settle(ui);
  $("farmIdle").value = "300";
  $("farmIdle").onchange();
  await ui.tick(2000);
  assert.deepEqual(ui.prefsPatches.at(-1).body, { groupIdle: 300 });
  $("matrixAndroidId").value = "com.test.android";
  await $("copyScenario").onclick();
  assert.equal(JSON.parse(ui.clipboard.text)[0].arguments.farm.idle_pause_secs, undefined);
  await $("farmStart").onclick();
  assert.match($("farmSummary").textContent, /^1 of 2 started\. Idle devices pause after 5 min/);
  // A retry joins the same group, so it sleeps after the same delay.
  await $("farmStart").onclick();
  assert.deepEqual(ui.requests.map((r) => [r.arguments.targets.length, r.arguments.farm.idle_pause_secs]),
    [[2, 300], [1, 300]]);
  $("matrixLive").onclick();
  assert.equal($("farmIdleField").hidden, true);
});

test("A phone that fell asleep before its first preview shows the screen the runner kept", async () => {
  const phone = { target: "group-ios-1", engine: "x86Sim", profile: "Test phone λ", session: 4,
    paused: true, sleeping: true, keep_awake: false, idle_pause_secs: 60 };
  for (const kept of [true, false]) {
    const sessions = [{ ...phone }];
    const ui = await studio(-1, () => kept ? thumbnail() : unchanged(), devices, sessions, {},
      { host: () => ({ os: "linux", idle_pause_secs: 0 }), keepAwake: () => ({ ok: true }) });
    const c = ui.cards.get(phone.target);
    const previews = () => ui.requests.filter((r) => r.url === "/preview").length;
    c.el[".viewport"].show(true);
    await ui.tick(20000);
    // One read, whether or not there is a screen to show. The phone stays asleep.
    assert.equal(previews(), 1);
    assert.equal(!!c.url, kept);
    assert.deepEqual([c.paused, c.sleeping], [true, true]);
    assert.ok(ui.requests.every((r) => r.url === "/preview"));
    // The card names its group's delay, and Keep awake applies although the runner's default is off.
    assert.match(c.el[".screen-wrap"].title, /paused it after 60 s without activity/);
    assert.equal(action(c, "Keep awake").hidden, false);
    Object.assign(sessions[0], { paused: false, sleeping: false });
    await ui.refresh(false);
    await ui.tick(1000);
    const awake = previews();
    assert.ok(awake > 1);
    Object.assign(sessions[0], { paused: true, sleeping: kept });
    await ui.refresh(false);
    await ui.tick(20000);
    // Asleep again with a frame on screen, or paused on purpose: nothing to ask.
    assert.equal(previews(), awake);
  }
});

test("A ready member that falls asleep during the start still counts as ready", async () => {
  let answer;
  const sessions = [];
  const ui = await studio(0, () => new Promise((resolve) => { answer = resolve; }), devices, sessions);
  const $ = ui.document.getElementById;
  $("emptyFarm").onclick();
  $("farmCopies").value = "3";
  $("farmCopies").oninput();
  const pending = $("farmStart").onclick();
  await settle(ui);
  assert.equal($("farmSummary").textContent,
    "Starting 3 devices in order. Each pauses after 20 s without activity.");
  const member = (i, more) => ({ target: "group-android-" + i, engine: "Android", session: i,
    farm_reserved: true, idle_pause_secs: 20, ...more });
  const boot = member(2, { engine: "Busy", progress: { state: "running", phase: "boot" } });
  for (const ready of [{}, { engine: "Busy" }, { paused: true, sleeping: true }]) {
    sessions.splice(0, sessions.length, member(1, ready), boot);
    await ui.refresh(false);
    assert.equal($("farmSummary").textContent, "1 of 3 ready. Starting group-android-2…");
  }
  // No card or preview before the group is handed over.
  assert.equal(ui.cards.size, 0);
  assert.equal(ui.requests.filter((r) => r.url === "/preview").length, 0);
  answer(Response.json({ ok: false, farm: { started: 0, keep_running: true }, results: [] }));
  await pending;
});

test("Studio says once why a group cannot sleep", async () => {
  const why = "x86Sim: qa runs without its own systemd scope: it cannot be paused";
  const row = (i, more) => ({ target: "group-ios-" + i, engine: "x86Sim", session: i, paused: false,
    sleeping: false, keep_awake: false, idle_pause_secs: 20, ...more });
  const sessions = [row(1, { idle_pause_error: why }), row(2, { idle_pause_error: why })];
  const ui = await studio(0, () => Response.json({}), devices, sessions);
  const $ = ui.document.getElementById;
  assert.equal($("toast").textContent, "Idle devices stay awake. " + why);
  $("toastClose").onclick();
  await ui.refresh(false);
  assert.equal($("toast").textContent, "");
  sessions.splice(0, 2, row(1), row(2));
  await ui.refresh(false);
  sessions[1].idle_pause_error = why;
  await ui.refresh(false);
  assert.equal($("toast").textContent, "Idle devices stay awake. " + why);
});

test("A live group uses ATD defaults, keeps existing sessions and sends no application inputs", async () => {
  const ui = await studio(0, () => Response.json({
    ok: false, farm: { started: 1, keep_running: true, pressure_waited_ms: 750 }, results: [
      { target: "group-android-2", ok: true, session: 11, kept_awake: true },
      { target: "group-android-3", ok: false, code: "FARM_LOW_MEMORY", error: "Need more memory" },
    ],
  }), { ...devices, avd_details: [{ name: "XR", api: 35, image_tag: "aosp_atd" }] },
    [{ target: "group-android-1", engine: "Android", session: 3 }]);
  const $ = ui.document.getElementById;
  $("matrixBtn").onclick();
  $("matrixFarm").onclick();
  assert.equal($("farmAvd").value, "XR");
  assert.equal($("farmMemory").value, "640");
  assert.match($("farmAndroidNote").textContent, /ATD.*blank.*Google APIs/);
  $("matrixAndroidId").value = "com.ignored";
  $("farmMemory").value = "640";
  $("farmBoot").value = "quick";
  $("matrixParallelism").value = "8";
  await $("farmStart").onclick();
  const args = ui.requests[0].arguments;
  assert.equal(args.parallelism, 1);
  assert.deepEqual(args.targets, ["group-android-2", "group-android-3"]);
  assert.deepEqual(args.steps, []);
  assert.equal(args.evidence, undefined);
  assert.equal(args.farm.keep_running, true);
  assert.equal(args.farm.pressure_wait_ms, undefined);
  assert.deepEqual(args.farm.devices["group-android-3"].options, {
    memory_mb: 640, compact: true, low_ram: false, quick_boot: true,
  });
  assert.match($("farmSummary").textContent, /1 of 2 started.*0\.75 s for free memory.*Need more memory/);
  assert.equal($("farmStart").disabled, false);
  assert.equal($("matrixInputs").disabled, false);
});


test("A partial live group can check and retry only the missing iPhone", async () => {
  const ui = await studio(0, ({ name, arguments: args }) => {
    if (name === "list_x86sim") return Response.json(inventory);
    if (args.farm.plan_only) {
      return Response.json({
        farm: { available_mib: 5730, reserve_mib: 2048, parallelism: 1 },
        results: args.targets.map((target) => ({ target, fits_live_group: true, estimated_mib: 1792 })),
      });
    }
    const partial = args.targets.length !== 1;
    return Response.json({
      ok: !partial,
      farm: { keep_running: true, started: partial ? 2 : 1,
        retry_targets: partial ? ["group-ios-1"] : undefined },
      results: args.targets.map((target, i) => partial && target === "group-ios-1"
        ? { target, ok: false, phase: "boot", code: "FARM_BOOT_FAILED", completed: 0, stop_ms: 15, error: "Boot stopped" }
        : { target, ok: true, kept_awake: true, session: i + 10 }),
    });
  }, { ...devices, avds: { ok: true, output: "Tiny" },
    avd_details: [{ name: "Tiny", api: 30, image_tag: "aosp_atd", quick_boot: true, quick_boot_memory_mb: 512 }] });
  const $ = ui.document.getElementById;
  $("emptyFarm").onclick();
  $("farmBoot").value = "quick";
  $("farmBoot").onchange();
  $("farmTrim").checked = true;
  $("farmTrim").onchange();
  await $("farmLoadPhones").onclick();
  const phone = $("farmPhones").querySelectorAll("input")[0];
  phone.checked = true;
  phone.onchange();
  $("farmReserve").value = "2048";
  $("farmWait").value = "15000";
  $("matrixAndroidId").value = "com.ignored";
  await $("farmStart").onclick();
  const calls = () => ui.requests.filter((r) => r.name === "run_matrix").map((r) => r.arguments);
  assert.equal(calls().length, 1);
  assert.equal(calls()[0].farm.trim_after_boot, true);
  assert.equal($("farmStart").textContent, "Retry 1 failed start");
  assert.match($("farmSummary").textContent, /2 of 3.*Boot stopped/);
  await $("farmCheck").onclick();
  assert.equal(calls()[1].farm.plan_only, true);
  assert.match($("farmSummary").textContent, /1 of 1/);
  await $("farmStart").onclick();
  assert.equal(calls().length, 3);
  assert.equal(calls()[2].farm.plan_only, undefined);
  for (const args of calls().slice(1)) {
    assert.deepEqual(args.targets, ["group-ios-1"]);
    assert.deepEqual(args.farm.devices, { "group-ios-1": calls()[0].farm.devices["group-ios-1"] });
    assert.equal(args.farm.devices["group-ios-1"].x86sim, "Test phone λ");
    assert.equal(args.farm.reserve_mib, 2048);
    assert.equal(args.farm.pressure_wait_ms, undefined);
    assert.equal(args.farm.trim_after_boot, undefined);
    assert.equal(args.farm.keep_running, true);
    assert.equal(args.parallelism, 1);
    assert.deepEqual(args.steps, []);
    assert.equal(args.sessions, undefined);
  }
  assert.equal($("farmStart").textContent, "Start live group");
});

test("Changing the group settings discards retries and incomplete cleanup never offers one", async () => {
  for (const fault of ["none", "stopping", "mismatch", "unconfirmed", "malformed"]) {
    const ui = await studio(0, ({ arguments: args }) => Response.json({
      ok: false, farm: { keep_running: true, started: 1,
        retry_targets: fault === "mismatch" ? args.targets.slice(0, 1) : args.targets.slice(1) },
      results: args.targets.map((target, i) => !i
        ? { target, ok: true, session: 11, kept_awake: true }
        : { target, ok: false, completed: 0, phase: "admission", code: "FARM_LOW_MEMORY",
            error: "Memory is low", stop_error: fault === "stopping" ? "Still running" : undefined,
            session: fault === "unconfirmed" ? 9 : undefined,
            kept_awake: fault === "malformed" ? true : undefined }),
    }), devices);
    const $ = ui.document.getElementById;
    $("emptyFarm").onclick();
    $("farmCopies").value = "3";
    await $("farmStart").onclick();
    assert.equal($("farmStart").textContent, fault === "none" ? "Retry 2 failed starts" : "Start live group");
    $("farmCopies").value = "2";
    $("farmCopies").oninput();
    assert.equal($("farmStart").textContent, "Start live group");
    assert.equal(ui.requests.length, 1);
  }
});

test("Studio ignores a stale capacity response after a selection change", async () => {
  let answer;
  const ui = await studio(0, () => new Promise((resolve) => { answer = resolve; }), devices);
  const $ = ui.document.getElementById;
  $("emptyFarm").onclick();
  const response = $("farmCheck").onclick();
  await settle(ui);
  $("farmAvd").value = "";
  $("farmAvd").onchange();
  answer(Response.json({ ok: true, farm: { available_mib: 800, reserve_mib: 768, parallelism: 1 },
    results: [{ estimated_mib: 1792 }] }));
  await response;
  assert.equal($("farmSummary").textContent, "");
  assert.equal($("farmCheck").disabled, false);
  assert.equal($("matrixTargetCount").textContent, "0 jobs");
  await $("farmStart").onclick();
  assert.match($("farmSummary").textContent, /Select 1–64/);
  assert.equal(ui.requests.length, 1);
});

test("One upload goes only to the selected live sessions and partial results stay visible", async () => {
  const sessions = ["Test phone λ", "Pixel", "Not selected"].map((target, i) =>
    ({ target, engine: "Android", session: i + 21 }));
  const file = { name: "test.APK", size: 1024 };
  const sent = [];
  const ui = await studio(0, () => Response.json({}), devices, sessions, {}, {
    install(init) {
      sent.push(init);
      return Response.json({ ok: false, results: [
        { target: "Test phone λ", ok: true },
        { target: "Pixel", ok: false, error: "No space left" },
      ] });
    },
  });
  const $ = ui.document.getElementById;
  $("matrixBtn").onclick();
  const inputs = $("matrixTargets").querySelectorAll("input");
  inputs[2].checked = false;
  inputs[2].onchange();
  $("groupBuild").files = [file];
  $("groupBuild").onchange();
  assert.equal($("groupSend").disabled, false);
  assert.match($("groupSend").textContent, /2 devices/);
  await $("groupSend").onclick();
  assert.equal(sent.length, 1);
  assert.equal(sent[0].body, file);
  assert.equal(sent[0].headers["X-Mobile-Ext"], "apk");
  assert.deepEqual(JSON.parse(sent[0].headers["X-Mobile-Sessions"]), [21, 22]);
  assert.equal(sent[0].headers["X-Mobile-Skip-Matching-Apk"], undefined);
  assert.match($("groupResults").textContent, /1 of 2.*\nTest phone λ · Installed\nPixel · No space left/);
  assert.equal($("matrixInputs").disabled, false);
});

test("A group IPA receipt identifies the upload and never enables an installed APK check", async () => {
  const sessions = ["iPhone λ", "iPhone Β", "Control"].map((target, i) =>
    ({ target, engine: "x86Sim", session: i + 81 }));
  const digest = "f1".repeat(32);
  const transfers = [];
  let receipt = digest;
  const ui = await studio(0, () => Response.json({}), devices, sessions, {}, {
    install(init) {
      transfers.push(init);
      return Response.json({ ok: true, ipa_sha256: receipt,
        results: sessions.slice(0, 2).map(({ target }) => ({ target, ok: true })) });
    },
  });
  const $ = ui.document.getElementById;
  $("matrixBtn").onclick();
  const control = $("matrixTargets").querySelectorAll("input")[2];
  control.checked = false;
  control.onchange();
  const file = { name: "Trial λ.IPA", size: 512 };
  for (receipt of [digest, undefined, "malformed"]) {
    $("groupBuild").files = [file];
    $("groupBuild").onchange();
    await $("groupSend").onclick();
    const message = $("groupResults").textContent;
    assert.match(message, /installed on 2 of 2/);
    if (receipt === digest) assert.ok(message.includes("Uploaded IPA · SHA-256 " + digest));
    else assert.doesNotMatch(message, /SHA-256|malformed/);
    assert.equal($("groupApkVerification").hidden, true);
    assert.equal($("groupVerifyApk").checked, false);
  }
  assert.equal(transfers.length, 3);
  assert.ok(transfers.every((r) => r.body === file && r.headers["X-Mobile-Ext"] === "ipa"));
  assert.deepEqual(JSON.parse(transfers[0].headers["X-Mobile-Sessions"]), [81, 82]);
});

test("An incompatible, stale or mixed selection cannot receive an upload", async () => {
  const ui = await studio(0, () => Response.json({}), devices,
    [{ target: "A", engine: "Android", session: 31 }, { target: "B", engine: "x86Sim", session: 32 }]);
  const $ = ui.document.getElementById;
  $("matrixBtn").onclick();
  $("groupBuild").files = [{ name: "trial.ipa", size: 100 }];
  $("groupBuild").onchange();
  assert.equal($("groupSend").disabled, true);
  const fields = $("matrixTargets").querySelectorAll("input");
  fields[0].checked = false;
  fields[0].onchange();
  assert.equal($("groupSend").disabled, false);
  fields[1].dataset.session = "20";
  fields[1].onchange();
  await $("groupSend").onclick();
  assert.equal($("groupSend").disabled, true);
  assert.ok(!ui.fetches.some((r) => r.url === "/upload-group"));
  $("matrixFarm").onclick();
  assert.equal($("groupInstall").hidden, true);
});
test("Bulk selection changes only live checkboxes and never adds devices during an upload", async () => {
  const sessions = ["Android", "x86Sim", "Android", "vphone"].map((engine, i) =>
    ({ target: "cell-" + i, engine, session: i + 41 }));
  const requests = [];
  let finish;
  const ui = await studio(0, () => Response.json({}), devices, sessions, {}, {
    install(init) {
      requests.push(JSON.parse(init.headers["X-Mobile-Sessions"]));
      return new Promise((resolve) => { finish = resolve; });
    },
  });
  const $ = ui.document.getElementById;
  $("matrixBtn").onclick();
  const checked = () => $("matrixTargets").querySelectorAll("input")
    .filter((i) => i.checked).map((i) => i.value);
  $("clearLive").onclick();
  assert.deepEqual(checked(), []);
  $("selectAppleLive").onclick();
  assert.deepEqual(checked(), ["cell-1", "cell-3"]);
  $("selectAllLive").onclick();
  assert.equal(checked().length, 4);
  $("selectAndroidLive").onclick();
  assert.deepEqual(checked(), ["cell-0", "cell-2"]);
  $("groupBuild").files = [{ name: "démo.apk", size: 8192 }];
  $("groupBuild").onchange();
  const upload = $("groupSend").onclick();
  await settle(ui);
  $("selectAllLive").onclick();
  await $("groupSend").onclick();
  assert.deepEqual(checked(), ["cell-0", "cell-2"]);
  assert.deepEqual(requests, [[41, 43]]);
  finish(Response.json({ results: [{ target: "cell-2", ok: true }, { target: "cell-0", ok: true }] }));
  await upload;
  assert.match($("groupResults").textContent, /Check each device before retrying/);
  assert.equal($("matrixInputs").disabled, false);
});

test("The group reads only pinned guests and apportions shared pages once", async () => {
  const members = ["Farm λ", "other", "Farm 3"].map((target, i) =>
    ({ target, engine: "Android", session: i + 1 }));
  const seen = [];
  const ui = await studio(0, ({ name, arguments: args }) => {
    seen.push([name, args]);
    return Response.json(members.map((row) => ({ ...row, performance: {
      state: "ready", memory_kind: "working_set", memory_mib: 500,
      private_commit_mib: 768, snapshot_overlap_mib: 47,
      resident: { private_mib: 400, shared_mib: 100, proportional_mib: 450 },
    } })));
  }, devices, members);
  const $ = ui.document.getElementById;
  $("matrixBtn").onclick();
  const inputs = $("matrixTargets").querySelectorAll("input");
  inputs[1].checked = false;
  inputs[1].onchange();
  assert.equal(seen.length, 0);
  await $("groupMeasure").onclick();
  assert.deepEqual(seen, [["sessions", { measure: { "Farm λ": 1, "Farm 3": 3 } }]]);
  const text = $("groupReadings").textContent;
  assert.match(text, /900 MiB estimated for 2 of 2/);
  assert.match(text, /1.50 GiB private commit · Windows/);
  assert.match(text, /Farm λ · 450 MiB proportional · 768 MiB private commit/);
  assert.match(text, /800 MiB private · 100 MiB share of common pages/);
  assert.match(text, /47 MiB of Quick Boot pages marked shared/);
  assert.doesNotMatch(text, /94 MiB/);
  assert.doesNotMatch(text, /other ·/);
  $("clearLive").onclick();
  assert.equal($("groupReadings").textContent, "");
  assert.equal($("groupMeasure").disabled, true);
});

test("Translated code is a single group overlap and needs agreement from every iPhone", async () => {
  const members = ["iPhone λ", "iPhone B"].map((target, i) =>
    ({ target, engine: "x86Sim", session: i + 1 }));
  let second = 22;
  const ui = await studio(0, () => Response.json(members.map((row, i) => ({
    ...row, performance: {
      state: "ready", memory_kind: "pss", memory_mib: 250,
      translated_overlap_mib: i ? second : 22,
    },
  }))), devices, members);
  const $ = ui.document.getElementById;
  $("matrixBtn").onclick();
  await $("groupMeasure").onclick();
  assert.match($("groupReadings").textContent, /22 MiB of translated code and indexes/);
  assert.match($("groupReadings").textContent, /500 MiB estimated/);
  for (second of [null, 23, -1]) {
    await $("groupMeasure").onclick();
    assert.doesNotMatch($("groupReadings").textContent, /translated code/);
  }
});

test("SpringBoard-only evidence is kept separate from full guest sharing", async () => {
  const members = ["iPhone λ", "iPhone 東京"].map((target, i) =>
    ({ target, engine: "x86Sim", session: i + 1 }));
  let second = 13;
  const ui = await studio(0, () => Response.json(members.map((row, i) => ({
    ...row, performance: {
      state: "ready", memory_kind: "pss", memory_mib: 250,
      springboard_overlap_mib: i ? second : 13,
    },
  }))), devices, members);
  const $ = ui.document.getElementById;
  $("matrixBtn").onclick();
  await $("groupMeasure").onclick();
  const text = $("groupReadings").textContent;
  assert.match(text, /13 MiB of shared code and indexes in SpringBoard only/);
  assert.match(text, /500 MiB estimated/);
  assert.doesNotMatch(text, /26 MiB|of translated code and indexes/);
  for (second of [null, 14, -1]) {
    await $("groupMeasure").onclick();
    assert.doesNotMatch($("groupReadings").textContent, /SpringBoard/);
  }
});

test("GPU helpers are apportioned across all users, including unselected phones", async () => {
  const members = ["iPhone A", "iPhone B", "iPhone C"].map((target, i) =>
    ({ target, engine: "x86Sim", session: i + 1 }));
  const ui = await studio(0, () => Response.json(members.map((row, i) => ({
    ...row, performance: {
      state: "ready", memory_kind: "pss", memory_mib: 250,
      gpu_helper_mib: 120, gpu_shared_by: i < 2 ? 3 : null,
      ksm_mapped_mib: [48, null, 0.125][i], swap_pss_mib: i === 0 ? 0 : null,
      processes: 3, ksm_merge_any_processes: [2, null, 0][i],
    },
  }))), devices, members);
  const $ = ui.document.getElementById;
  $("matrixBtn").onclick();
  await $("groupMeasure").onclick();
  const text = $("groupReadings").textContent;
  assert.match(text, /750 MiB estimated for 3 of 3/);
  assert.match(text, /80 MiB attributed to 2 devices/);
  assert.match(text, /iPhone A · 250 MiB proportional · 48 MiB KSM mappings .* · 0 MiB proportional swap/);
  assert.match(text, /iPhone A .*Process-wide KSM enabled for 2 of 3 processes/);
  assert.doesNotMatch(text, /iPhone B .*KSM/);
  assert.match(text, /iPhone C .*128 KiB KSM mappings .*Process-wide KSM enabled for 0 of 3 processes/);
  assert.doesNotMatch(text, /private commit/);
  assert.match(text, /GPU helper sharing unknown for one device\./);
});

test("An incomplete group reading cannot inflate the total or replace a new selection", async () => {
  const members = ["A", "B"].map((target, i) => ({ target, engine: "Android", session: i + 4 }));
  let finish;
  const ui = await studio(0, () => new Promise((resolve) => { finish = resolve; }), devices, members);
  const $ = ui.document.getElementById;
  $("matrixBtn").onclick();
  const response = () => Response.json([
    { ...members[0], performance: { state: "ready", memory_mib: 1024, memory_kind: "pss" } },
    { ...members[1], performance: { state: "ready", memory_mib: 4000, memory_kind: "rss" } },
  ]);
  let reading = $("groupMeasure").onclick();
  await settle(ui);
  finish(response());
  await reading;
  assert.match($("groupReadings").textContent, /1.00 GiB estimated for 1 of 2/);
  assert.match($("groupReadings").textContent, /B · No proportional reading/);
  reading = $("groupMeasure").onclick();
  await settle(ui);
  $("clearLive").onclick();
  $("selectAllLive").onclick();
  finish(response());
  await reading;
  assert.equal($("groupReadings").textContent, "");
  assert.equal($("groupMeasure").disabled, false);
});

test("Only a live group can use the calibrated cost of another low-RAM profile", async () => {
  const ui = await studio(0, ({ name, arguments: args }) => {
    if (name === "list_x86sim") return Response.json({ phones: [...inventory.phones,
      { name: "Second", installed: true, state: "off", kind: "simulator" }] });
    return Response.json({
      ok: true, farm: { available_mib: 3900, reserve_mib: 768, parallelism: 1 },
      results: args.targets.map((target, i) => ({ target, ok: true, estimated_mib: i ? 512 : 2048, fits_live_group: true })),
    });
  }, { ...devices, x86sim_low_ram: true, x86sim_low_ram_estimate_mib: 2048, x86sim_low_ram_additional_mib: 512 });
  const $ = ui.document.getElementById;
  $("emptyFarm").onclick();
  $("farmAvd").value = "";
  $("farmAvd").onchange();
  await $("farmLoadPhones").onclick();
  for (const phone of $("farmPhones").querySelectorAll("input")) {
    phone.checked = true;
    phone.onchange();
  }
  assert.match($("farmIosMemoryNote").textContent, /2,048 MiB.*512 MiB/);
  assert.doesNotMatch($("farmIosMemoryNote").textContent, /Density preset/);
  await $("farmCheck").onclick();
  const plan = ui.requests.at(-1).arguments;
  assert.equal(plan.farm.keep_running, true);
  assert.equal(plan.farm.plan_only, true);
  assert.equal(plan.parallelism, 1);
  assert.match($("farmSummary").textContent, /2 of 2/);
  assert.equal(plan.farm.devices["group-ios-2"].x86sim_low_ram, true);
});

test("A tuned x86Sim launcher supplies the group default and exposes its estimate without changing the reserve", async () => {
  const ui = await studio(0, ({ name, arguments: args }) => {
    if (name === "list_x86sim") return Response.json(inventory);
    assert.equal(args.farm.plan_only, true);
    return Response.json({
      ok: true, farm: { available_mib: 7200, reserve_mib: 768, parallelism: 1 },
      results: args.targets.map((target) => ({ target, ok: true, estimated_mib: 1280 })),
    });
  }, { ...devices, avds: { ok: true, output: "" }, x86sim_density: true, x86sim_low_ram: true, x86sim_low_ram_estimate_mib: 1280 });
  const $ = ui.document.getElementById;
  $("emptyFarm").onclick();
  await $("farmLoadPhones").onclick();
  const phone = $("farmPhones").querySelectorAll("input")[0];
  phone.checked = true;
  phone.onchange();
  assert.equal($("farmIosMemoryNote").hidden, false);
  assert.match($("farmIosMemoryNote").textContent, /1,280 MiB per low-RAM profile/);
  assert.match($("farmIosMemoryNote").textContent, /Density preset.*logging.*speech/);
  await $("farmCheck").onclick();
  const plan = ui.requests.at(-1).arguments.farm;
  assert.equal(plan.reserve_mib, 768);
  assert.deepEqual(plan.devices, { "group-ios-1": { x86sim: "Test phone λ", x86sim_low_ram: true } });
  $("farmIosMemory").value = "normal";
  $("farmIosMemory").onchange();
  assert.equal($("farmIosMemoryNote").hidden, true);
  await $("farmCheck").onclick();
  assert.equal(ui.requests.at(-1).arguments.farm.devices["group-ios-1"].x86sim_low_ram, false);
});

test("Rendering overrides and the x86Sim soft target apply only to the matching engines in the group", async () => {
  const ui = await studio(0, ({ name, arguments: args }) => {
    if (name === "list_x86sim") return Response.json(inventory);
    assert.equal(args.farm.plan_only, true);
    return Response.json({
      ok: true, farm: { available_mib: 7200, reserve_mib: 768, parallelism: 1 },
      results: args.targets.map((target) => ({ target, ok: true, estimated_mib: 1280 })),
    });
  }, devices);
  const $ = ui.document.getElementById;
  $("emptyFarm").onclick();
  $("farmScale").value = "0.25";
  $("farmScale").onchange();
  $("farmGpu").value = "host";
  $("farmGpu").onchange();
  $("farmMemory").value = "544";
  $("farmMemory").onchange();
  assert.match($("farmAndroidNote").textContent, /25% display/);
  assert.match($("farmAndroidNote").textContent, /Experimental/);
  assert.equal($("farmIosMemoryField").hidden, true);
  await $("farmLoadPhones").onclick();
  const phone = $("farmPhones").querySelectorAll("input")[0];
  phone.checked = true;
  phone.onchange();
  assert.equal($("farmIosMemoryField").hidden, false);
  $("farmIosMemory").value = "low";
  $("farmIosMemory").onchange();
  assert.equal($("farmIosMemoryNote").hidden, false);
  await $("farmCheck").onclick();
  const jobs = ui.requests.at(-1).arguments.farm.devices;
  assert.deepEqual(jobs["group-android-1"].options, {
    memory_mb: 544, compact: true, low_ram: true, quick_boot: false, gpu: "host", scale: 0.25,
  });
  assert.deepEqual(jobs["group-ios-1"], { x86sim: "Test phone λ", x86sim_low_ram: true });
  $("farmAvd").value = "";
  $("farmAvd").onchange();
  assert.equal($("farmRendering").hidden, true);
  $("farmIosMemory").value = "normal";
  $("farmIosMemory").onchange();
  assert.equal($("farmIosMemoryNote").hidden, true);
  await $("farmCheck").onclick();
  assert.deepEqual(ui.requests.at(-1).arguments.farm.devices, {
    "group-ios-1": { x86sim: "Test phone λ", x86sim_low_ram: false },
  });
});

test("The shared code check asks only about chosen profiles and drops outdated answers", async () => {
  let reply;
  const ui = await studio(0, ({ arguments: args }) => {
    if (!args.cache_for) return Response.json({ phones: [...inventory.phones,
      { name: "QA B", model: "iPhone", installed: true, state: "off" }] });
    return new Promise((resolve) => { reply = resolve; });
  }, devices);
  const $ = ui.document.getElementById;
  $("emptyFarm").onclick();
  await $("farmLoadPhones").onclick();
  const phones = $("farmPhones").querySelectorAll("input");
  assert.equal($("farmCode").hidden, true);
  for (const input of phones) {
    input.checked = true;
    input.onchange();
  }
  assert.equal($("farmCode").hidden, false);
  assert.equal(ui.requests.length, 1);
  const status = () => Response.json({ code_groups: [{
    profiles: ["Test phone λ", "QA B"], code_mib: 284, current_profiles: 2, room_low: false,
  }] });
  const first = $("farmCheckCode").onclick();
  await ui.tick();
  assert.equal(ui.requests.at(-1).name, "list_x86sim");
  assert.deepEqual(ui.requests.at(-1).arguments, { cache_for: ["Test phone λ", "QA B"] });
  reply(status());
  await first;
  assert.match($("farmCodeReport").textContent, /Test phone λ, QA B · 284 MiB of matching code/);
  const second = $("farmCheckCode").onclick();
  await ui.tick();
  phones[0].checked = false;
  phones[0].onchange();
  reply(status());
  await second;
  assert.equal($("farmCodeReport").textContent, "");
  assert.equal($("farmCheckCode").disabled, false);
});
async function comparisonDialog(reply) {
  const members = ["Pilot λ", "Control", "Pilot 3"].map((target, i) =>
    ({ target, engine: "Android", session: i + 41 }));
  const events = [];
  const ui = await studio(0, ({ name, arguments: args }) => {
    events.push([name, args]);
    return reply(members, events.length);
  }, devices, members, {}, {
    install(init) {
      events.push(["install", JSON.parse(init.headers["X-Mobile-Sessions"])]);
      return Response.json({ results: [{ target: "Pilot λ", ok: true }, { target: "Pilot 3", ok: true }] });
    },
  });
  const $ = ui.document.getElementById;
  $("matrixBtn").onclick();
  const inputs = $("matrixTargets").querySelectorAll("input");
  inputs[1].checked = false;
  inputs[1].onchange();
  $("groupBuild").files = [{ name: "test.apk", size: 1024 }];
  $("groupBuild").onchange();
  $("groupCompare").checked = true;
  return { ui, $, inputs, events };
}

function comparisonSample(members, index) {
  return Response.json(members.map((row) => ({
    ...row, performance: {
      state: "ready", memory_kind: "working_set", memory_mib: 500,
      private_commit_mib: index === 1 ? 1024 : 1088,
      snapshot_overlap_mib: index === 1 ? 32 : 30.5,
      ksm_mapped_mib: index === 1 ? 12 : 14, swap_pss_mib: index === 1 ? 30 : 0,
      resident: index === 1 ? { private_mib: 400, shared_mib: 100, proportional_mib: 450 }
        : { private_mib: 401.5, shared_mib: 98.5, proportional_mib: 450.25 },
    },
  })));
}

test("An opt-in RAM comparison measures the same recipients on both sides of one upload", async () => {
  const { ui, $, events } = await comparisonDialog(comparisonSample);
  const upload = $("groupSend").onclick();
  await settle(ui);
  const read = ["sessions", { measure: { "Pilot λ": 41, "Pilot 3": 43 } }];
  assert.deepEqual(events, [read, ["install", [41, 43]]]);
  assert.match($("groupResults").textContent, /installed on 2 of 2/);
  await ui.tick(1100);
  await upload;
  assert.deepEqual(events, [read, ["install", [41, 43]], read]);
  const text = $("groupReadings").textContent;
  assert.match(text, /Proportional 900.0 → 900.5 MiB \(\+0.5\)/);
  assert.match(text, /Private 800.0 → 803.0 MiB \(\+3.0\)/);
  assert.match(text, /Share of common pages 100.0 → 97.5 MiB \(-2.5\)/);
  assert.match(text, /Quick Boot overlap across all selected devices 32.0 → 30.5 MiB/);
  assert.match(text, /KSM mappings counted in full 24.0 → 28.0 MiB/);
  assert.match(text, /Proportional swap 60.0 → 0.0 MiB/);
  assert.match(text, /Private commit \(separate\) 2048.0 → 2176.0 MiB \(\+128.0\)/);
  assert.equal($("matrixInputs").disabled, false);
  $("clearLive").onclick();
  assert.equal($("groupReadings").textContent, "");
});

test("Replacing a recipient during the pre-install sample cancels delivery", async () => {
  let finish;
  const { $, inputs, events } = await comparisonDialog((rows) =>
    new Promise((resolve) => { finish = () => resolve(comparisonSample(rows, 1)); }));
  const upload = $("groupSend").onclick();
  inputs[0].dataset.session = "89";
  inputs[0].onchange();
  finish();
  await upload;
  assert.equal(events.length, 1);
  assert.match($("groupResults").textContent, /Selection changed. No file was sent/);
  assert.equal($("groupReadings").textContent, "");
});

test("Missing after-install readings preserve delivery results without replay or partial totals", async () => {
  for (const broken of ["missing", "partial"]) {
    const { ui, $, events } = await comparisonDialog((rows, index) => {
      if (index === 1) return comparisonSample(rows, index);
      return Response.json(broken === "missing" ? [] : rows.map((row, i) => ({
        ...row, performance: { state: i ? "unavailable" : "ready", memory_kind: "pss", memory_mib: 420 },
      })));
    });
    const upload = $("groupSend").onclick();
    await settle(ui);
    await ui.tick(1100);
    await upload;
    assert.equal(events.filter(([event]) => event === "install").length, 1);
    assert.match($("groupResults").textContent, /installed on 2 of 2/);
    assert.match($("groupReadings").textContent, /unavailable|Incomplete readings/);
    assert.doesNotMatch($("groupReadings").textContent, / → /);
  }
});
test("An unavailable baseline does not hide an install or reuse earlier measurements", async () => {
  const { $, events } = await comparisonDialog((rows) =>
    Response.json(rows.map((row) => ({ ...row, performance: { state: "pending" } }))));
  await $("groupSend").onclick();
  assert.match($("groupResults").textContent, /installed on 2 of 2/);
  assert.match($("groupReadings").textContent, /Before-install memory unavailable/);
  assert.deepEqual(events.map(([action]) => action), ["sessions", "install"]);
  $("groupCompare").checked = false;
  $("groupBuild").files = [{ name: "next.apk", size: 1024 }];
  $("groupBuild").onchange();
  await $("groupSend").onclick();
  assert.deepEqual(events.map(([action]) => action), ["sessions", "install", "install"]);
  assert.equal($("groupReadings").textContent, "");
});

test("Selecting a count checks the first matching live sessions without uploading or replacing them", async () => {
  const sessions = ["isim", "Android", "x86Sim", "Android", "vphone", "Android"].map((engine, i) =>
    ({ target: "cell-" + i, engine, session: i + 71 }));
  const requests = [];
  const ui = await studio(0, () => Response.json({}), devices, sessions, {}, {
    install(init) {
      requests.push(JSON.parse(init.headers["X-Mobile-Sessions"]));
      return Response.json({ results: [{ target: "cell-1", ok: true }, { target: "cell-5", ok: true }] });
    },
  });
  const $ = ui.document.getElementById;
  $("matrixBtn").onclick();
  const inputs = $("matrixTargets").querySelectorAll("input");
  const checked = () => inputs.filter((i) => i.checked).map((i) => i.value);
  const select = (value) => {
    $("groupCount").value = value;
    $("groupCount").onchange();
    assert.equal($("groupCount").value, "");
  };
  assert.equal($("groupCountField").hidden, true);
  $("groupBuild").files = [{ name: "Essai Ω.IPA", size: 77 }];
  $("groupBuild").onchange();
  assert.equal($("groupCountField").hidden, false);
  assert.match(deepText($("groupCount")), /First 2 IPA recipients/);
  select("2");
  assert.deepEqual(checked(), ["cell-2", "cell-4"]);
  $("groupBuild").files = [{ name: "résumé.APK", size: 128 }];
  $("groupBuild").onchange();
  assert.deepEqual(checked(), ["cell-2", "cell-4"]);
  assert.equal($("groupSend").disabled, true);
  assert.match(deepText($("groupCount")), /First 3 Android devices/);
  for (const invalid of ["4", "0", "1.5", ""]) select(invalid);
  assert.deepEqual(checked(), ["cell-2", "cell-4"]);
  select("2");
  assert.deepEqual(checked(), ["cell-1", "cell-3"]);
  inputs[3].checked = false;
  inputs[5].checked = true;
  inputs[5].onchange();
  assert.deepEqual(requests, []);
  assert.equal($("groupSend").disabled, false);
  await $("groupSend").onclick();
  assert.deepEqual(requests, [[72, 76]]);
});

test("Choosing a count rejects a changed list and does not skip a stale session", async () => {
  const sessions = [1, 2, 3].map((session) => ({ target: "cell-" + session, engine: "Android", session }));
  const ui = await studio(0, () => Response.json({}), devices, sessions);
  const $ = ui.document.getElementById;
  $("matrixBtn").onclick();
  $("clearLive").onclick();
  $("groupBuild").files = [{ name: "browser.apk", size: 112 }];
  $("groupBuild").onchange();
  const inputs = $("matrixTargets").querySelectorAll("input");
  inputs[0].dataset.session = "77";
  for (let i = 0; i < 2; i++) {
    $("groupCount").value = "2";
    $("groupCount").onchange();
    assert.ok(inputs.every((item) => !item.checked));
    $("groupBuild").onchange();
  }
  $("groupBuild").files = [];
  $("groupBuild").onchange();
  assert.equal($("groupCountField").hidden, true);
});

test("An app check contacts only the selected live sessions and distinguishes guest PSS from host RSS", async () => {
  const members = [
    {target:"A λ", engine:"Android", session:2},
    {target:"Control", engine:"Android", session:6},
    {target:"東京", engine:"x86Sim", session:8},
    {target:"Off", engine:"Android", session:11},
    {target:"Idle", engine:"Android", session:15},
  ];
  const seen = [];
  const ui = await studio(0, ({ name, arguments: args }) => {
    seen.push([name, args.target, args.session, args.id]);
    const id = args.id;
    if (args.target==="Off") return Response.json({id, paused:true});
    if (args.target==="Idle") return Response.json({id, paused:false, installed:false, running:false});
    const android = args.target==="A λ";
    return Response.json({ id, paused:false, installed:true, running:true,
      memory_kind:android?"guest_pss":"process_rss", memory_mib:android?16.25:120,
      swap_pss_mib:android?0:null });
  },devices,members);
  const $ = ui.document.getElementById;
  $("matrixBtn").onclick();
  const inputs = $("matrixTargets").querySelectorAll("input");
  inputs[1].checked = false;
  inputs[1].onchange();
  const field = $("groupAppId");
  field.value = "x; foo";
  field.oninput();
  assert.equal($("groupCheckApp").disabled, true);
  field.value = "org.example.demo";
  field.oninput();
  assert.deepEqual(seen, []);
  await $("groupCheckApp").onclick();
  assert.deepEqual(seen, members.filter((_,i)=>i!==1).map((m)=>["app_status",m.target,m.session,field.value]));
  const text = $("groupAppResults").textContent;
  assert.match(text,/A λ · Installed · Running · 16.3 MiB Android main process PSS · 0.0 MiB swap PSS/);
  assert.match(text,/東京 · Installed · Running · 120.0 MiB x86Sim process RSS/);
  assert.match(text,/Off · Paused · skipped/);
  assert.match(text,/Idle · Not installed/);
  assert.doesNotMatch(text,/Control/);
  field.value = "org.example.other";
  field.oninput();
  assert.equal($("groupAppResults").textContent,"");
});

test("Changing the live selection cancels queued app checks and clears late results", async () => {
  const members = ["A","B","C","D"].map((target,i)=>({target,engine:"Android",session:i+1}));
  const pending = [];
  const ui = await studio(0, () => new Promise((resolve) => pending.push(resolve)),devices,members);
  const $ = ui.document.getElementById;
  $("matrixBtn").onclick();
  $("groupAppId").value = "com.example.demo";
  $("groupAppId").oninput();
  const running = $("groupCheckApp").onclick();
  await settle(ui);
  assert.equal(pending.length,2);
  assert.equal($("groupMeasure").disabled,true);
  $("clearLive").onclick();
  for (const complete of pending) complete(Response.json({id:"com.example.demo",paused:false,installed:true,running:false}));
  await running;
  assert.equal(pending.length,2);
  assert.equal($("groupAppResults").textContent,"");
  assert.equal($("groupCheckApp").disabled,true);
});

test("Only an explicit Android check compares each selected APK with the latest group upload", async () => {
  const digest = "a4".repeat(32);
  const sessions = ["Match", "Other", "Split", "Control"].map((target, i) =>
    ({ target, engine: "Android", session: i + 21 }));
  const requests = [];
  const ui = await studio(0, ({ name, arguments: args }) => {
    assert.equal(name, "app_status");
    requests.push(args);
    const matches = { Match: true, Other: false }[args.target];
    return Response.json({ id: args.id, paused: false, installed: true, running: false, apk_matches: matches });
  }, devices, sessions, {}, {
    install() {
      return Response.json({ ok: true, apk_sha256: digest,
        results: sessions.slice(0, 3).map(({ target }) => ({ target, ok: true })) });
    },
  });
  const $ = ui.document.getElementById;
  $("matrixBtn").onclick();
  const inputs = $("matrixTargets").querySelectorAll("input");
  inputs[3].checked = false;
  inputs[3].onchange();
  assert.equal($("groupApkVerification").hidden, true);
  $("groupBuild").files = [{ name: "test λ.apk", size: 15 }];
  $("groupBuild").onchange();
  await $("groupSend").onclick();
  assert.equal($("groupApkVerification").hidden, false);
  assert.match($("groupVerifyLabel").textContent, /test λ\.apk · SHA-256 a4a4a4a4a4a4/);
  assert.equal($("groupVerifyApk").checked, false);
  $("groupAppId").value = "org.example.test";
  $("groupAppId").oninput();
  assert.equal(requests.length, 0);
  await $("groupCheckApp").onclick();
  assert.equal(requests.length, 3);
  assert.ok(requests.every((r) => !("verify_apk_sha256" in r)));
  assert.doesNotMatch($("groupAppResults").textContent, /APK/);
  requests.length = 0;
  $("groupVerifyApk").checked = true;
  $("groupVerifyApk").onchange();
  await $("groupCheckApp").onclick();
  assert.deepEqual(requests.map((r) => [r.session, r.verify_apk_sha256]).sort(), [[21, digest], [22, digest], [23, digest]]);
  const result = $("groupAppResults").textContent;
  assert.match(result, /Match · Installed · Not running · APK matches/);
  assert.match(result, /Other · Installed · Not running · Different APK/);
  assert.match(result, /Split · Installed · Not running · APK comparison unavailable/);
  assert.doesNotMatch(result, /Control/);
  $("groupVerifyApk").checked = false;
  $("groupVerifyApk").onchange();
  assert.equal($("groupAppResults").textContent, "");
});
test("A serialized Quick Boot state can restore without shared RAM or a Windows trim", async () => {
  const ui = await studio(0, () => Response.json({}), {
    ...devices, avds: { ok: true, output: "Template" }, avd_details: [
      { name: "Template", image_tag: "aosp_atd", api: 35, quick_boot: true,
        quick_boot_memory_mb: 640, quick_boot_file_backed: false },
    ],
  });
  const $ = ui.document.getElementById;
  $("emptyFarm").onclick();
  $("farmBoot").value = "quick";
  $("farmBoot").onchange();
  assert.match($("farmAndroidNote").textContent, /separate RAM/);
  assert.doesNotMatch($("farmAndroidNote").textContent, /can share|No saved snapshot/);
  assert.equal($("farmTrimField").hidden, true);
  $("farmMemory").value = "512";
  $("farmMemory").onchange();
  assert.match($("farmAndroidNote").textContent, /snapshot records 640 MiB/);
});
test("Studio identifies snapshot RAM mismatches without assuming that sharing will work", async () => {
  const ui = await studio(0, () => Response.json({}), {
    ...devices, avds: { ok:true, output:"Ready\nClean" }, avd_details: [
      { name:"Ready", image_tag:"aosp_atd", api:35, quick_boot:true, quick_boot_memory_mb:640 },
      { name:"Clean", image_tag:"aosp_atd", api:30, quick_boot:false },
    ],
  });
  const $ = ui.document.getElementById;
  $("emptyFarm").onclick();
  $("farmBoot").value = "quick";
  $("farmBoot").onchange();
  assert.match($("farmAndroidNote").textContent, /can share snapshot memory/);
  $("farmMemory").value = "512";
  $("farmMemory").onchange();
  assert.match($("farmAndroidNote").textContent, /snapshot records 640 MiB/);
  $("farmAvd").value = "Clean";
  $("farmAvd").onchange();
  assert.match($("farmAndroidNote").textContent, /No saved snapshot/);
  $("farmBoot").value = "compact";
  $("farmBoot").onchange();
  assert.doesNotMatch($("farmAndroidNote").textContent, /snapshot/);
});
const trimSessions = ["Live λ", "Control", "東京"].map((target, i) =>
  ({ target, engine: "Android", session: 31 + i, can_trim_memory: true }));
function trimReadings(working, commit = 640) {
  return Response.json(trimSessions.map((row) => ({ ...row, performance: {
    state: "ready", private_commit_mib: commit,
    resident: { private_mib: working, shared_mib: 90, proportional_mib: working + 30 },
  } })));
}

test("A live trim pins Android recipients and waits for a new manual reading", async () => {
  const calls = [];
  const ui = await studio(0, ({ name, arguments: args }) => {
    calls.push([name, args]);
    if (name === "sessions") return trimReadings(calls.length === 1 ? 400 : 220);
    return Response.json({ action: "trim_memory" });
  }, devices, trimSessions);
  const $ = ui.document.getElementById;
  $("matrixBtn").onclick();
  const inputs = $("matrixTargets").querySelectorAll("input");
  inputs[1].checked = false;
  inputs[1].onchange();
  assert.equal($("groupTrim").hidden, false);
  assert.equal($("groupTrim").disabled, false);
  await $("groupTrim").onclick();
  const sample = ["sessions", { measure: { "Live λ": 31, "東京": 33 } }];
  assert.deepEqual(calls, [
    sample,
    ["android_action", { action: "trim_memory", target: "Live λ", session: 31 }],
    ["android_action", { action: "trim_memory", target: "東京", session: 33 }],
  ]);
  assert.match($("groupReadings").textContent, /Trim confirmed on 2 of 2/);
  await $("groupMeasure").onclick();
  assert.deepEqual(calls.at(-1), sample);
  const text = $("groupReadings").textContent;
  assert.match(text, /Before trim → now/);
  assert.match(text, /Private 800.0 → 440.0 MiB \(-360.0\)/);
  assert.match(text, /Private commit \(separate\) 1280.0 → 1280.0 MiB \(0.0\)/);
  await $("groupMeasure").onclick();
  assert.doesNotMatch($("groupReadings").textContent, /Before trim/);
});

test("Attached, mixed, paused and unmeasured devices never receive a trim", async () => {
  const calls = [];
  const rows = [...trimSessions, {target:"USB",engine:"Android",attached:true,session:11,can_trim_memory:true},
    {target:"iPad",engine:"x86Sim",session:12}, {target:"Asleep",engine:"Android",session:13,paused:true,can_trim_memory:true}];
  const ui = await studio(0, ({ name }) => {
    calls.push(name);
    return trimReadings(420, null);
  }, devices, rows);
  const $ = ui.document.getElementById;
  $("matrixBtn").onclick();
  const inputs = $("matrixTargets").querySelectorAll("input");
  assert.equal($("groupTrim").hidden, true);
  inputs[4].checked = false;
  inputs[4].onchange();
  assert.equal($("groupTrim").hidden, true);
  inputs[3].checked = false;
  inputs[3].onchange();
  assert.equal($("groupTrim").disabled, true);
  await $("groupTrim").onclick();
  assert.deepEqual(calls, []);
  inputs[5].checked = false;
  inputs[5].onchange();
  await $("groupTrim").onclick();
  assert.deepEqual(calls, ["sessions"]);
  assert.match($("groupReadings").textContent, /Incomplete Windows/);
});

test("A changed selection cancels remaining trims and invalidates the comparison", async () => {
  const requests = [];
  let release;
  const ui = await studio(0, ({ name, arguments: args }) => {
    if (name === "sessions") return trimReadings(400);
    requests.push(args);
    return new Promise((resolve) => { release = resolve; });
  }, devices, trimSessions);
  const $ = ui.document.getElementById;
  $("matrixBtn").onclick();
  const pending = $("groupTrim").onclick();
  await settle(ui);
  assert.equal($("groupTrim").disabled, true);
  const inputs = $("matrixTargets").querySelectorAll("input");
  inputs[2].checked = false;
  inputs[2].onchange();
  release(Response.json({ action: "trim_memory" }));
  await pending;
  assert.equal(requests.length, 1);
  assert.equal($("groupReadings").textContent, "");
  await $("groupMeasure").onclick();
  assert.doesNotMatch($("groupReadings").textContent, /Before trim/);
});

test("A lost Windows trim response is reported once and never retried", async () => {
  const calls = [];
  const ui = await studio(0, ({ name, arguments: args }) => {
    if (name === "sessions") return trimReadings(410);
    calls.push(args.target);
    return Response.json({ action: args.target === "Control" ? "unknown" : "trim_memory" });
  }, devices, trimSessions);
  const $ = ui.document.getElementById;
  $("matrixBtn").onclick();
  await $("groupTrim").onclick();
  assert.deepEqual(calls, ["Live λ", "Control", "東京"]);
  assert.match($("groupReadings").textContent, /confirmed on 2 of 3.*\nUnconfirmed · Control/);
});
test("Linux can budget measured sharing only for live copies of a file-backed ATD", async () => {
  const ui = await studio(0, ({ arguments: args }) => {
    const plan = args.farm.plan_only;
    return Response.json({
      ok: !!plan, farm: { available_mib: 7500, reserve_mib: 5120, parallelism: 1, keep_running: true,
        budget_shared_ram: true, retry_targets: plan ? undefined : [args.targets.at(-1)] },
      results: args.targets.map((target, i) => plan
        ? { target, ok: true, estimated_mib: 1280, retained_mib: 768, fits_live_group: i < 2 }
        : i === 3 ? { target, ok: false, completed: 0, phase: "admission", error: "Host reserve" }
          : { target, ok: true, kept_awake: true, shared_allowance_mib: i === 2 ? 56 : undefined }),
    });
  }, { ...devices, host: { os: "linux" }, avds: { ok: true, output: "Tiny\nSerial" },
    avd_details: ["Tiny", "Serial"].map((name) => ({ name, api: 35, image_tag: "aosp_atd",
      quick_boot: true, quick_boot_memory_mb: 640, quick_boot_file_backed: name === "Tiny" })) });
  const $ = ui.document.getElementById;
  $("emptyFarm").onclick();
  $("farmAvd").value = "Tiny";
  $("farmAvd").onchange();
  $("farmBoot").value = "quick";
  $("farmBoot").onchange();
  $("farmCopies").value = "2";
  $("farmCopies").oninput();
  assert.equal($("farmSharedField").hidden, true);
  $("farmCopies").value = "4";
  $("farmCopies").oninput();
  assert.equal($("farmSharedField").hidden, false);
  assert.equal($("farmTrimField").hidden, true);
  assert.equal($("farmShared").checked, false);
  $("farmShared").checked = true;
  $("farmShared").onchange();
  $("farmReserve").value = "5120";
  $("farmReserve").onchange();
  await $("farmCheck").onclick();
  assert.match($("farmSummary").textContent, /2 of 4.*without.*sharing/i);
  await $("farmStart").onclick();
  assert.match($("farmSummary").textContent, /1 start.*shared RAM.*Host reserve/);
  await $("farmCheck").onclick();
  const [preview, start, retry] = ui.requests.map((r) => r.arguments);
  for (const args of [preview, start]) {
    assert.equal(args.parallelism, 1);
    assert.equal(args.farm.budget_shared_ram, true);
    assert.equal(args.farm.keep_running, true);
    assert.equal(args.farm.reserve_mib, 5120);
    assert.equal(args.farm.trim_after_boot, undefined);
  }
  assert.deepEqual(retry.targets, [start.targets.at(-1)]);
  assert.equal(retry.farm.budget_shared_ram, undefined);
  $("farmAvd").value = "Serial";
  $("farmAvd").onchange();
  assert.equal($("farmSharedField").hidden, true);
  assert.equal($("farmShared").checked, false);
});

test("Only a prepared compact ATD can opt into live Windows trims", async () => {
  const ui = await studio(0, ({ arguments: args }) => {
    const plan = args.farm.plan_only;
    return Response.json({
      ok: !!plan, farm: { available_mib: 5730, reserve_mib: 768, parallelism: 1,
        commit_per_copy_mib: 1152, trim_after_boot: true, trimmed: plan ? undefined : 1 },
      results: args.targets.map((target, i) => plan
        ? { target, ok: true, estimated_mib: 1152, retained_mib: 320, fits_live_group: true }
        : { target, ok: i < 2, kept_awake: i < 2, error: i === 2 ? "No more commit" : undefined }),
    });
  }, { ...devices, avds: { ok: true, output: "Tiny" },
    avd_details: [{ name: "Tiny", api: 30, image_tag: "aosp_atd", quick_boot: true, quick_boot_memory_mb: 512 }] });
  const $ = ui.document.getElementById;
  $("emptyFarm").onclick();
  assert.equal($("farmTrimField").hidden, true);
  $("farmBoot").value = "quick";
  $("farmBoot").onchange();
  assert.equal($("farmTrimField").hidden, false);
  assert.equal($("farmTrim").checked, false);
  $("farmTrim").checked = true;
  $("farmTrim").onchange();
  $("farmWait").value = "15000";
  $("farmWait").onchange();
  $("farmCopies").value = "3";
  $("matrixParallelism").value = "8";
  await $("farmCheck").onclick();
  assert.match($("farmSummary").textContent, /3 of 3.*320 MiB.*1152 MiB of commit/);
  await $("farmStart").onclick();
  assert.match($("farmSummary").textContent, /Trimmed 1 of 2.*full RAM estimate.*No more commit/);
  const [preview, start] = ui.requests.map((r) => r.arguments);
  assert.equal(preview.farm.plan_only, true);
  assert.equal(start.farm.plan_only, undefined);
  for (const args of [preview, start]) {
    assert.equal(args.parallelism, 1);
    assert.equal(args.farm.trim_after_boot, true);
    assert.equal(args.farm.pressure_wait_ms, 15000);
    assert.equal(args.farm.keep_running, true);
  }
  $("farmGpu").value = "host";
  $("farmGpu").onchange();
  assert.equal($("farmTrimField").hidden, true);
  assert.equal($("farmTrim").checked, false);
  $("farmGpu").value = "";
  $("farmGpu").onchange();
  assert.equal($("farmTrimField").hidden, false);
  assert.equal($("farmTrim").checked, false);
});

test("A mixed live group trims only restored Android copies and keeps each iPhone budget", async () => {
  const ui = await studio(0, ({ name, arguments: args }) => {
    if (name === "list_x86sim") return Response.json(inventory);
    const plan = args.farm.plan_only;
    return Response.json({
      ok: !!plan, farm: { available_mib: 5730, reserve_mib: 768, parallelism: 1,
        commit_per_copy_mib: 1152, trim_after_boot: true, trimmed: plan ? undefined : 1 },
      results: args.targets.map((target, i) => {
        const apple = !!args.farm.devices[target].x86sim;
        return plan
          ? { target, engine: apple ? "x86Sim" : "Android", ok: true, fits_live_group: true,
            estimated_mib: apple ? 1792 : 1152, retained_mib: apple ? 1792 : 320 }
          : { target, engine: apple ? "x86Sim" : "Android", ok: i !== 1, kept_awake: i !== 1,
            error: i === 1 ? "Full commit" : undefined };
      }),
    });
  }, { ...devices, avds: { ok: true, output: "Tiny" },
    avd_details: [{ name: "Tiny", api: 30, image_tag: "aosp_atd", quick_boot: true, quick_boot_memory_mb: 512 }] });
  const $ = ui.document.getElementById;
  $("emptyFarm").onclick();
  $("farmBoot").value = "quick";
  $("farmBoot").onchange();
  $("farmTrim").checked = true;
  $("farmTrim").onchange();
  await $("farmLoadPhones").onclick();
  const phone = $("farmPhones").querySelectorAll("input")[0];
  phone.checked = true;
  phone.onchange();
  assert.equal($("farmTrimField").hidden, false);
  assert.equal($("farmTrim").checked, true);
  await $("farmCheck").onclick();
  assert.match($("farmSummary").textContent, /3 of 3.*320 MiB.*1152 MiB of commit.*Android.*x86Sim/);
  await $("farmStart").onclick();
  assert.match($("farmSummary").textContent, /2 of 3.*Trimmed 1 of 1 Android.*Full commit/);
  assert.doesNotMatch($("farmSummary").textContent, /Other copies/);
  for (const { arguments: args } of ui.requests.filter((r) => r.name === "run_matrix")) {
    assert.equal(args.parallelism, 1);
    assert.equal(args.farm.trim_after_boot, true);
    assert.equal(args.farm.keep_running, true);
    assert.equal(args.farm.devices["group-ios-1"].x86sim, "Test phone λ");
  }
  $("farmAvd").value = "";
  $("farmAvd").onchange();
  assert.equal($("farmTrimField").hidden, true);
  assert.equal($("farmTrim").checked, false);
});

test("An unsupported host or mismatched saved RAM hides the live trim option", async () => {
  for (const [os, ram] of [["linux", 640], ["macos", 640], ["windows", 512], ["windows", null]]) {
    const ui = await studio(0, () => Response.json({}), { ...devices, host: { os },
      avds: { ok: true, output: "Tiny" },
      avd_details: [{ name: "Tiny", api: 35, image_tag: "aosp_atd", quick_boot: true, quick_boot_memory_mb: ram }] });
    const $ = ui.document.getElementById;
    $("emptyFarm").onclick();
    $("farmBoot").value = "quick";
    $("farmBoot").onchange();
    assert.equal($("farmTrimField").hidden, true);
  }
});

test("Only an explicit package enables matching APK checks and unchanged copies stay distinct", async () => {
  const sessions = ["First λ", "Next"].map((target, i) => ({ target, engine: "Android", session: i + 41 }));
  const posted = [];
  const ui = await studio(0, () => Response.json({}), devices, sessions, {}, {
    install(init) {
      posted.push(init);
      return Response.json({ ok: true, apk_sha256: "ab".repeat(32), results: [
        { target: "First λ", ok: true, unchanged_apk_steps: [1] },
        { target: "Next", ok: true },
      ] });
    },
  });
  const $ = ui.document.getElementById;
  $("matrixBtn").onclick();
  $("groupBuild").files = [{ name: "test.APK", size: 1024 }];
  $("groupBuild").onchange();
  assert.equal($("groupSkipField").hidden, false);
  $("groupSkipPackage").value = "bad package";
  $("groupSkipPackage").oninput();
  assert.equal($("groupSend").disabled, true);
  await $("groupSend").onclick();
  assert.equal(posted.length, 0);
  $("groupSkipPackage").value = " org.example.apk ";
  $("groupSkipPackage").oninput();
  await $("groupSend").onclick();
  assert.equal(posted.length, 1);
  assert.equal(posted[0].headers["X-Mobile-Skip-Matching-Apk"], "org.example.apk");
  assert.match($("groupResults").textContent, /1 installed, 1 unchanged, 0 failed/);
  assert.match($("groupResults").textContent, /First λ · Identical APK · unchanged/);
  $("groupBuild").files = [{ name: "another.ipa", size: 11 }];
  $("groupBuild").onchange();
  assert.equal($("groupSkipField").hidden, true);
  assert.equal($("groupSkipPackage").value, "");
});
