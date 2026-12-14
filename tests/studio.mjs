// Run with node --test tests/studio.mjs. No browser, device or npm packages required.
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import test from "node:test";
import { setImmediate } from "node:timers/promises";
import vm from "node:vm";

const html = readFileSync(new URL("../studio/index.html", import.meta.url), "utf8");
const source = html.split("<script>")[1].split("</script>")[0];

class Element {
  constructor(tag) { this.tag = tag; }
  children = [];
  value = "";
  dataset = {};
  clientWidth = 301;
  classList = { add() {}, toggle() {}, remove() {} };
  style = { setProperty() {} };
  append(...items) {
    if (items[0]?.tag === "option" && !this.children.length) this.value = items[0].value;
    this.children.push(...items);
  }
  replaceChildren(...items) {
    if (this.children[0]?.tag === "option") this.value = "";
    this.children = items;
  }
  querySelector(name) { return this[name] ??= new Element(); }
  querySelectorAll(name) {
    if (name === "input")
      return this.children.flatMap((child) =>
        child.tag === "input" ? [child] : child.querySelectorAll?.(name) ?? []);
    return [new Element(), new Element()];
  }
  showModal() { this.open = true; }
  close() { this.open = false; }
  getBoundingClientRect() { return { left: 0, top: 0, width: 300, height: 600 }; }
  setAttribute() {}
  removeAttribute() {}
  setPointerCapture() {}
  focus() {}
  select() {}
  scrollIntoView() {}
  remove() {}
}

// Run the actual inline Studio script with a virtual clock and controllable HTTP replies.
async function studio(rate, reply, devices = {}, sessions = []) {
  let now = 0;
  const timers = new Map(), requests = [], urls = new Set();
  const clipboard = { async writeText(value) { this.text = value; } };
  const root = new Element();
  root.querySelector("fBackend").value = "boot_vphone";
  root.querySelector("fps").value = String(rate);
  const document = {
    hidden: false,
    createElement: (tag) => new Element(tag),
    createTextNode: (text) => text,
    getElementById: (name) => root.querySelector(name),
    querySelector: (name) => name === ".main" ? root : null,
    querySelectorAll: () => [],
    addEventListener() {},
  };
  const ctx = vm.createContext({
    document, location: { hash: "#test" }, devicePixelRatio: 1, navigator: { clipboard },
    confirm: (message) => document.confirm(message),
    matchMedia: () => ({ addEventListener() {} }),
    IntersectionObserver: class {
      constructor(cb) { this.cb = cb; }
      observe(node) { node.show = (isIntersecting) => this.cb([{ isIntersecting }]); }
      disconnect() {}
    },
    URL: {
      createObjectURL() { const id = Symbol(); urls.add(id); return id; },
      revokeObjectURL(id) { urls.delete(id); },
    },
    performance: { now: () => now },
    setTimeout(cb, delay) { timers.set(cb, now + delay); return cb; },
    clearTimeout(cb) { timers.delete(cb); },
    setInterval() {},
    fetch(url, { body }) {
      const data = JSON.parse(body);
      if (data.name === "sessions" || data.name === "devices")
        return Response.json(data.name === "sessions" ? sessions : devices);
      requests.push({ ...data, url, now });
      return reply(data);
    },
  });
  const api = vm.runInContext(source + "\n({cards, createCard, setPolling, refresh})", ctx);
  await setImmediate();
  function add(target) {
    const c = api.createCard({ target, engine: "Android" });
    api.cards.set(target, c);
    return c;
  }
  async function tick(ms = 0) {
    const end = now + ms;
    await setImmediate();
    for (;;) {
      const next = [...timers.entries()].sort((a, b) => a[1] - b[1])[0];
      if (!next || next[1] > end) break;
      const [cb, when] = next;
      timers.delete(cb);
      now = when;
      cb();
      await setImmediate();
    }
    now = end;
  }
  return { add, tick, requests, urls, clipboard, document, ...api };
}

const unchanged = () => new Response(null, { status: 204 });
const thumbnail = () => new Response("png", { headers: {
  "Content-Type": "image/png", "X-Mobile-Frame": "frame",
  "X-Mobile-Width": "1200", "X-Mobile-Height": "2400",
} });

const prepared = {
  host: { os: "windows" }, avds: { ok: true, output: "Pixel\n" },
  x86sim_configured: true, x86sim_phone: "qa",
};
const submit = { preventDefault() {} };
const pairResult = () => Response.json({ results: [{ ok: true }, { ok: true }] });

const matrixSessions = [
  { engine: "Android", target: "qa <build>" },
  { engine: "isim", target: "__proto__" },
  { engine: "vphone", target: "standby" },
];

test("Pasting a CLI build fills the guided iOS fields and prevents mixing engines", async () => {
  const ui = await studio(0, pairResult, {}, matrixSessions);
  const $ = ui.document.getElementById;
  $("matrixBtn").onclick();
  const [android, , standby] = $("matrixTargets").querySelectorAll("input");
  android.checked = false;
  android.onchange();
  const field = $("matrixIosPath");
  const build = { engine: "isim", id: "org.test.demo", path: "C:\\QA λ\\Sample.app", elapsed_ms: 123 };
  field.value = JSON.stringify(build);
  field.oninput();
  assert.equal(field.value, build.path);
  assert.equal($("matrixIosId").value, build.id);
  await $("matrixForm").onsubmit(submit);
  assert.match($("matrixStatus").textContent, /targets isim/);
  assert.equal(ui.requests.length, 0);
  standby.checked = false;
  standby.onchange();
  await $("copyScenario").onclick();
  const [run] = JSON.parse(ui.clipboard.text);
  assert.equal(run.arguments.steps[1].arguments.path, build.path);
  assert.equal(run.arguments.steps[2].arguments.id, build.id);
  field.value = JSON.stringify({ ...build, engine: "xcode" });
  field.oninput();
  await $("matrixForm").onsubmit(submit);
  assert.match($("matrixStatus").textContent, /targets Appium/);
  field.value = "manual.app";
  field.oninput();
  assert.equal(field.dataset.buildEngine, undefined);
  field.value = '{"engine":"isim"}';
  field.oninput();
  await $("matrixForm").onsubmit(submit);
  assert.match($("matrixStatus").textContent, /complete build-ios/);
  assert.equal(ui.requests.length, 0);
});

test("Guided tests copy and run the same platform-scoped scenario, then show local evidence", async () => {
  const report = "C:\\QA files\\report.json";
  const result = { ok: false, report, results: [
    { target: "qa <build>", ok: true, completed: 6, duration_ms: 1789,
      steps: [{ step: 1, tool: "wait_ready", ok: true, duration_ms: 70 }] },
    { target: "__proto__", ok: false, failed_step: 7, tool: "tap_element", error: "<missing>",
      duration_ms: 33, steps: [{ step: 7, tool: "tap_element", ok: false, duration_ms: 18 }],
      evidence: { screenshot: "target-2.png", log_error: "logs not available" } },
  ] };
  const ui = await studio(0, () => Response.json(result), {}, matrixSessions);
  const $ = ui.document.getElementById;
  $("matrixBtn").onclick();
  const [android, ios, standby] = $("matrixTargets").querySelectorAll("input");
  assert.equal(android.checked && ios.checked, true);
  standby.checked = false;
  standby.onchange();
  assert.match($("matrixIosHint").textContent, /isim.*\.app/);
  assert.doesNotMatch($("matrixIosHint").textContent, /vphone/);
  assert.equal($("matrixEvidence").value, "failure");
  assert.equal($("matrixLogs").checked, false);
  $("matrixAndroidId").value = " org.demo.a ";
  $("matrixAndroidPath").value = "C:\\Builds\\App 1.apk";
  $("matrixIosId").value = "org.demo.ios";
  $("matrixIosPath").value = "counter.app";
  $("matrixBefore").value = "Count 0";
  $("matrixTap").value = "Count 0";
  $("matrixExpected").value = "Count 1";
  await $("copyScenario").onclick();
  const args = {
    targets: ["qa <build>", "__proto__"],
    steps: [
      { name: "wait_ready", arguments: { android: "package_manager", timeout_ms: 60000 } },
      { name: "install", arguments: { path: "C:\\Builds\\App 1.apk" }, only: ["qa <build>"] },
      { name: "launch", arguments: { id: "org.demo.a" }, only: ["qa <build>"] },
      { name: "install", arguments: { path: "counter.app" }, only: ["__proto__"] },
      { name: "launch", arguments: { id: "org.demo.ios" }, only: ["__proto__"] },
      { name: "wait_for", arguments: { label: "Count 0", timeout_ms: 30000 } },
      { name: "tap_element", arguments: { label: "Count 0" } },
      { name: "wait_for", arguments: { label: "Count 1", timeout_ms: 30000 } },
    ],
    evidence: { when: "failure", logs: false },
  };
  assert.deepEqual(JSON.parse(ui.clipboard.text), [{ name: "run_matrix", arguments: args }]);
  assert.equal(ui.requests.length, 0);
  await $("matrixForm").onsubmit(submit);
  assert.equal(ui.requests.length, 1);
  assert.equal(ui.requests[0].name, "run_matrix");
  assert.deepEqual(ui.requests[0].arguments, args);
  assert.match($("matrixSummary").textContent, /1 of 2 passed/);
  assert.equal($("matrixReportPath").textContent, report);
  const [ok, fail] = $("matrixRows").children;
  assert.equal(ok.children[0].children[0].textContent, "Passed · qa <build>");
  assert.match(ok.children[0].children[1].textContent, /1\.79 s/);
  assert.equal(fail.open, true);
  assert.match(fail.children[0].children[1].textContent, /Step 7.*tap_element.*33 ms/);
  assert.match(fail.children.map((c) => c.textContent).join(" "), /<missing>.*target-2.png.*logs not available.*18 ms/);
  await $("copyReportPath").onclick();
  assert.equal(ui.clipboard.text, report);
});

test("Guided tests can wait for a stable tap target on Android only", async () => {
  const sessions = [...matrixSessions, { engine: "Android", target: "second" }];
  const ui = await studio(0, () => Response.json({
    ok: true, results: sessions.map(({ target }) => ({ target, ok: true, completed: 5 })),
  }), {}, sessions);
  const $ = ui.document.getElementById;
  $("matrixBtn").onclick();
  const [android, ios, standby, second] = $("matrixTargets").querySelectorAll("input");
  const field = $("matrixStableTapField");
  assert.equal(field.hidden, false);
  assert.equal($("matrixStableTap").checked, false);
  $("matrixAdvanced").onclick();
  assert.equal(field.hidden, true);
  $("matrixGuided").onclick();
  assert.equal(field.hidden, false);
  $("matrixAndroidId").value = $("matrixIosId").value = "org.demo.app";
  $("matrixStableTap").checked = true;
  $("matrixBefore").value = "Save";
  $("matrixTap").value = " Save ";
  $("matrixExpected").value = "Saved";
  const copy = async () => {
    await $("copyScenario").onclick();
    return JSON.parse(ui.clipboard.text)[0].arguments;
  };
  const wait = (label) => ({ name: "wait_for", arguments: { label, timeout_ms: 30000 } });
  const stable = { name: "wait_for", only: [android.value, second.value],
    arguments: { label: "Save", timeout_ms: 30000, actionable: true, stable_ms: 400 } };
  const tap = { name: "tap_element", arguments: { label: "Save" } };
  const args = await copy();
  assert.deepEqual(args.steps.slice(3), [
    { ...wait("Save"), only: [ios.value, standby.value] }, stable, tap, wait("Saved"),
  ]);
  await $("matrixForm").onsubmit(submit);
  assert.deepEqual(ui.requests[0].arguments, args);

  android.checked = second.checked = false;
  android.onchange();
  assert.equal(field.hidden, true);
  assert.deepEqual((await copy()).steps.slice(2), [wait("Save"), tap, wait("Saved")]);
  android.checked = second.checked = true;
  ios.checked = standby.checked = false;
  ios.onchange();
  assert.deepEqual((await copy()).steps.slice(2), [stable, tap, wait("Saved")]);
  $("matrixBefore").value = "Draft";
  assert.deepEqual((await copy()).steps.slice(2), [wait("Draft"), stable, tap, wait("Saved")]);
  $("matrixTap").value = "";
  assert.deepEqual((await copy()).steps.slice(2), [wait("Draft"), wait("Saved")]);
});

test("Guided tests budget the vphone readiness wait only when selected", async () => {
  const sessions = [matrixSessions[0], matrixSessions[2]];
  const ui = await studio(0, () => Response.json({
    ok: true, results: sessions.map(({ target }) => ({ target, ok: true, completed: 2 })),
  }), {}, sessions);
  const $ = ui.document.getElementById;
  $("matrixBtn").onclick();
  const [, phone] = $("matrixTargets").querySelectorAll("input");
  $("matrixAndroidId").value = $("matrixIosId").value = "org.demo.app";
  const minutes = $("matrixReadyMinutes");
  assert.equal($("matrixReadyField").hidden, false);
  assert.equal(minutes.disabled, false);
  assert.equal(minutes.value, "10");
  for (const invalid of ["", "0", "1.5", "91"]) {
    minutes.value = invalid;
    await $("copyScenario").onclick();
    assert.match($("matrixStatus").textContent, /1 to 90/);
    await $("matrixForm").onsubmit(submit);
  }
  assert.equal(ui.requests.length, 0);
  assert.equal(ui.clipboard.text, undefined);
  for (const limit of [1, 90]) {
    minutes.value = String(limit);
    await $("copyScenario").onclick();
    const args = JSON.parse(ui.clipboard.text)[0].arguments;
    assert.deepEqual(args.steps[0], { name: "wait_ready", arguments: { timeout_ms: limit * 60000 } });
    await $("matrixForm").onsubmit(submit);
    assert.deepEqual(ui.requests.at(-1).arguments, args);
  }
  $("matrixAndroidPath").value = "build/demo.apk";
  await $("copyScenario").onclick();
  const withApk = JSON.parse(ui.clipboard.text)[0].arguments;
  assert.deepEqual(withApk.steps.slice(0, 3), [
    { name: "wait_ready", arguments: { timeout_ms: 5400000 }, only: [sessions[1].target] },
    { name: "wait_ready", arguments: { android: "package_manager", timeout_ms: 60000 }, only: [sessions[0].target] },
    { name: "install", arguments: { path: "build/demo.apk" }, only: [sessions[0].target] },
  ]);
  await $("matrixForm").onsubmit(submit);
  assert.deepEqual(ui.requests.at(-1).arguments, withApk);
  $("matrixAndroidPath").value = "";
  minutes.value = "91";
  $("matrixAdvanced").onclick();
  assert.equal(minutes.disabled, true);
  $("matrixGuided").onclick();
  assert.equal(minutes.disabled, false);
  phone.checked = false;
  phone.onchange();
  assert.equal(minutes.disabled, true);
  assert.equal($("matrixReadyField").hidden, true);
  await $("copyScenario").onclick();
  assert.deepEqual(JSON.parse(ui.clipboard.text)[0].arguments.steps[0], { name: "wait_ready", arguments: {} });
});

test("Guided tests validate selected engines, launch installed apps, and scope log consent", async () => {
  const ui = await studio(0, () => Response.json({
    ok: true, report_error: "disk full", results: [{ target: "standby", ok: true, completed: 2 }],
  }), {}, matrixSessions);
  const $ = ui.document.getElementById;
  $("matrixBtn").onclick();
  const [android, ios, standby] = $("matrixTargets").querySelectorAll("input");
  android.checked = ios.checked = standby.checked = false;
  android.onchange();
  await $("matrixForm").onsubmit(submit);
  assert.match($("matrixStatus").textContent, /Select 1/);
  assert.equal($("matrixAndroid").hidden, true);
  ios.checked = true;
  ios.onchange();
  await $("matrixForm").onsubmit(submit);
  assert.match($("matrixStatus").textContent, /bundle ID/);
  $("matrixIosId").value = "com.example.demo";
  $("matrixIosPath").value = "wrong.ipa";
  await $("matrixForm").onsubmit(submit);
  assert.match($("matrixStatus").textContent, /built with isim/);
  $("matrixIosPath").value = "";
  ios.checked = false;
  standby.checked = true;
  standby.onchange();
  $("matrixEvidence").value = "always";
  $("matrixLogs").checked = true;
  $("matrixLogs").onchange();
  assert.equal($("matrixProcessField").hidden, false);
  await $("matrixForm").onsubmit(submit);
  assert.match($("matrixStatus").textContent, /process name/);
  assert.equal(ui.requests.length, 0);
  $("matrixProcess").value = "MyApp";
  await $("matrixForm").onsubmit(submit);
  assert.deepEqual(ui.requests[0].arguments, {
    targets: ["standby"],
    steps: [
      { name: "wait_ready", arguments: { timeout_ms: 600000 } },
      { name: "launch", arguments: { id: "com.example.demo" }, only: ["standby"] },
    ],
    evidence: { when: "always", logs: true, process: "MyApp" },
  });
  assert.match($("matrixReportError").textContent, /disk full/);
  assert.equal($("matrixPath").hidden, true);
  $("matrixEvidence").value = "off";
  $("matrixEvidence").onchange();
  assert.equal($("matrixLogs").checked, false);
  assert.equal($("matrixProcessField").hidden, true);
  await $("copyScenario").onclick();
  assert.equal(JSON.parse(ui.clipboard.text)[0].arguments.evidence, undefined);
});

test("Advanced steps remain editable and opt out of evidence by default, with no duplicate run", async () => {
  let resolve;
  const ui = await studio(0, () => new Promise((done) => { resolve = done; }), {}, [matrixSessions[0]]);
  const $ = ui.document.getElementById;
  $("matrixBtn").onclick();
  $("matrixAdvanced").onclick();
  assert.equal($("matrixJson").hidden, false);
  assert.equal($("matrixEvidence").value, "off");
  assert.equal($("matrixLogs").disabled, true);
  $("matrixSteps").value = "[]";
  await $("matrixForm").onsubmit(submit);
  assert.equal(ui.requests.length, 0);
  const steps = [{ name: "press_key", arguments: { key: "home" } }];
  $("matrixSteps").value = JSON.stringify(steps);
  ui.clipboard.writeText = async () => { throw new Error("blocked"); };
  await $("copyScenario").onclick();
  assert.equal($("matrixManualCopy").hidden, false);
  const args = { targets: ["qa <build>"], steps };
  assert.deepEqual(JSON.parse($("matrixScenario").value), [{ name: "run_matrix", arguments: args }]);
  const running = $("matrixForm").onsubmit(submit);
  assert.equal($("submitMatrix").disabled, true);
  await $("matrixForm").onsubmit(submit);
  assert.equal(ui.requests.length, 1);
  assert.deepEqual(ui.requests[0].arguments, args);
  resolve(new Response("not connected", { status: 500 }));
  await running;
  assert.equal($("submitMatrix").disabled, false);
  assert.equal($("matrixStatus").textContent, "not connected");
  $("matrixGuided").onclick();
  assert.equal($("matrixEvidence").value, "failure");
  assert.equal($("matrixSteps").value, JSON.stringify(steps));
  ui.cards.clear();
  await $("matrixForm").onsubmit(submit);
  assert.match($("matrixStatus").textContent, /device changed/);
  assert.equal(ui.requests.length, 1);
});

async function openAndroidCatalog(images, variant = "default") {
  const android = {
    profiles: [{ id: "pixel_7_pro", name: "Pixel 7 Pro" }],
    available_apis: images,
  };
  const ui = await studio(0, () => Response.json({ android }));
  const $ = ui.document.getElementById;
  $("cVariant").value = variant;
  $("cAutoStart").checked = false;
  await $("emptyAdd").onclick();
  return { $, requests: ui.requests };
}

test("Android chooses the newest installed variant and preserves manual API and device names", async () => {
  const { $, requests } = await openAndroidCatalog([
    { api: 37, api_minor: 0, label: "Android 17 (API 37.0)", installed_variants: ["google_apis"] },
    { api: 36, label: "Android 16 (API 36)", installed_variants: ["default"] },
    { api: 36, api_minor: 1, label: "Android 16 (API 36.1)", installed_variants: ["default"] },
    { api: 35, label: "Android 15 (API 35)", installed_variants: ["default", "google_apis"] },
  ]);
  assert.equal($("cApi").value, "36.1");
  assert.equal($("cName").value, "pixel_7_pro_API36.1");
  assert.equal($("cDownload").disabled, true);
  assert.equal($("cApi").children[0].value, "37");
  assert.match($("cApi").children[0].textContent, /Android 17 \(API 37\.0\)/);
  $("cVariant").value = "google_apis";
  $("cVariant").onchange();
  assert.equal($("cApi").value, "37");
  assert.match($("cAndroidHint").textContent, /4 GiB/);
  assert.doesNotMatch($("cAndroidHint").textContent, /download/i);
  $("cName").value = "Regression";
  $("cApi").value = "36.1";
  $("cApi").onchange();
  $("cVariant").value = "default";
  $("cVariant").onchange();
  assert.equal($("cApi").value, "36.1");
  $("cVariant").value = "google_apis";
  $("cVariant").onchange();
  assert.equal($("cApi").value, "36.1");
  assert.equal($("cName").value, "Regression");
  $("cVariant").value = "default";
  $("cVariant").onchange();
  await $("createAndroidForm").onsubmit(submit);
  assert.deepEqual(requests.at(-1).arguments, {
    name: "Regression", device: "pixel_7_pro", api: 36, api_minor: 1, variant: "default", download: false,
  });
});

test("Android falls back to the newest installed API and requires opt-in per missing image", async () => {
  const images = [
    { api: 37, api_minor: 0, label: "Android 17 (API 37.0)", installed_variants: [] },
    { api: 36, label: "Android 16 (API 36)", installed_variants: ["default"] },
    { api: 35, label: "Android 15 (API 35)", installed_variants: ["google_apis"] },
  ];
  const fallback = await openAndroidCatalog(images, "google_apis_playstore");
  assert.equal(fallback.$("cApi").value, "36");
  const { $, requests } = await openAndroidCatalog(
    images.map((image) => ({ ...image, installed_variants: [] })), "google_apis");
  assert.equal($("cApi").value, "37");
  assert.equal($("cDownload").checked, false);
  assert.equal($("cDownload").required, true);
  assert.match($("cAndroidHint").textContent, /license.*4 GiB/);
  assert.doesNotMatch($("cAndroidHint").textContent, /\d GB/);
  $("cDownload").checked = true;
  $("cApi").value = "35";
  $("cApi").onchange();
  assert.equal($("cDownload").checked, false);
  assert.doesNotMatch($("cAndroidHint").textContent, /4 GiB|2\.14 GB/);
  $("cApi").value = "37";
  $("cApi").onchange();
  $("cDownload").checked = true;
  await $("createAndroidForm").onsubmit(submit);
  assert.deepEqual(requests.at(-1).arguments, {
    name: "pixel_7_pro_API37", device: "pixel_7_pro", api: 37, variant: "google_apis", download: true,
  });
});

const pages16k = ["google_apis_ps16k", "google_apis_playstore_ps16k"];
const androidPreview = {
  api: 38, api_minor: 0, preview: "beta1", label: "Android 18 Beta 1 (API 38.0)",
  variants: pages16k, installed_variants: ["google_apis_ps16k"],
};
const qpr = (minor, installed = []) => ({
  api: 37, api_minor: minor, label: "Android 17 QPR" + minor + " (API 37." + minor + ")",
  variants: pages16k, installed_variants: installed,
});

test("QPR images preserve the chosen Google image family and send exact SDK package variants", async () => {
  const firstOpen = await openAndroidCatalog([
    androidPreview, qpr(2, ["google_apis_ps16k"]),
    { api: 37, label: "Android 17", variants: ["google_apis","google_apis_ps16k","default"],
      installed_variants: ["google_apis","default"] },
  ], "");
  assert.equal(firstOpen.$("cApi").value, "37.2");
  assert.equal(firstOpen.$("cVariant").value, "google_apis_ps16k");
  assert.equal(firstOpen.$("cDownload").disabled, true);
  firstOpen.$("cApi").value = "37";
  firstOpen.$("cApi").onchange();
  assert.equal(firstOpen.$("cVariant").value, "google_apis");
  assert.equal(firstOpen.$("cDownload").disabled, true);
  firstOpen.$("cVariant").value = "google_apis_ps16k";
  firstOpen.$("cVariant").onchange();
  assert.equal(firstOpen.$("cVariant").value, "google_apis_ps16k");
  assert.equal(firstOpen.$("cDownload").required, true);
  const { $, requests } = await openAndroidCatalog([
    androidPreview, qpr(2), qpr(1, ["google_apis_playstore_ps16k"]),
    { api: 37, label: "Android 17 (API 37.0)", variants: ["google_apis", "google_apis_playstore", "default"],
      installed_variants: ["google_apis_playstore"] },
  ], "google_apis_playstore");
  assert.equal($("cApi").value, "37.1");
  assert.equal($("cVariant").value, "google_apis_playstore_ps16k");
  assert.equal($("cDownload").disabled, true);
  assert.match($("cAndroidHint").textContent, /16 KB.*4 GiB/);
  $("cApi").value = "37";
  $("cApi").onchange();
  assert.equal($("cVariant").value, "google_apis_playstore");
  $("cVariant").value = "google_apis";
  $("cVariant").onchange();
  $("cDownload").checked = true;
  $("cApi").value = "37.2";
  $("cApi").onchange();
  assert.equal($("cVariant").value, "google_apis_ps16k");
  assert.deepEqual($("cVariant").children.map((o) => o.value), pages16k);
  assert.equal($("cDownload").checked, false);
  $("cVariant").value = "default";
  await $("createAndroidForm").onsubmit(submit);
  assert.equal(requests.length, 1);
  $("cVariant").value = "google_apis_ps16k";
  $("cDownload").checked = true;
  await $("createAndroidForm").onsubmit(submit);
  assert.deepEqual(requests.at(-1).arguments, {
    name: "pixel_7_pro_API37.2", device: "pixel_7_pro", api: 37, api_minor: 2,
    variant: "google_apis_ps16k", download: true,
  });
});

test("Android 18 Beta 1 always requires an explicit selection, even after reopening", async () => {
  const { $, requests } = await openAndroidCatalog([androidPreview, qpr(2), qpr(1)], "google_apis");
  assert.equal($("cApi").value, "37.2");
  assert.equal($("cVariant").value, "google_apis_ps16k");
  assert.match($("cApi").children[0].textContent, /Android 18 Beta 1/);
  $("cApi").value = "38.0-beta1";
  $("cApi").onchange();
  assert.match($("cAndroidHint").textContent, /preview.*16 KB.*4 GiB/);
  assert.equal($("cDownload").disabled, true);
  await $("createAndroidForm").onsubmit(submit);
  assert.deepEqual(requests.at(-1).arguments, {
    name: "pixel_7_pro_API38.0-beta1", device: "pixel_7_pro", api: 38, preview: "beta1",
    variant: "google_apis_ps16k", download: false,
  });
  await $("emptyAdd").onclick();
  assert.equal($("cApi").value, "37.2");
  assert.equal($("cName").value, "pixel_7_pro_API37.2");
  const previewOnly = await openAndroidCatalog([androidPreview]);
  assert.equal(previewOnly.$("cApi").value, "");
  assert.equal(previewOnly.$("submitCreateA").disabled, true);
  await previewOnly.$("createAndroidForm").onsubmit(submit);
  assert.equal(previewOnly.requests.length, 1);
  previewOnly.$("cApi").value = "38.0-beta1";
  previewOnly.$("cApi").onchange();
  assert.equal(previewOnly.$("submitCreateA").disabled, false);
});

test("Appium sends preinstalled WDA settings only with a UDID and both strings", async () => {
  const ui = await studio(0, () => Response.json({}), prepared);
  const $ = ui.document.getElementById;
  const fields = () => Object.fromEntries($("fFields").querySelectorAll("input").map((i) => [i.name, i]));
  $("setupRemote").onclick();
  const f = fields();
  const settings = { udid: "00008110-0011223344556677", platform_version: "18.5",
    preinstalled_wda_bundle_id: "org.example.WebDriverAgentRunner" };
  for (const [key, value] of Object.entries(settings)) {
    assert.equal(f[key].required, false);
    f[key].value = " " + value + " ";
  }
  for (const key of Object.keys(settings)) {
    f[key].value = "  ";
    await $("addForm").onsubmit(submit);
    assert.equal(ui.requests.length, 0);
    assert.equal($("addDialog").open, true);
    assert.match($("toast").textContent, /UDID.*iOS version.*WDA base bundle ID/);
    f[key].value = " " + settings[key] + " ";
  }
  await $("addForm").onsubmit(submit);
  assert.equal(ui.requests[0].name, "connect_ios");
  assert.deepEqual(ui.requests[0].arguments, { target: "iphone-1", device: "iPhone 16", ...settings });
  $("setupRemote").onclick();
  fields().udid.value = "simulator-udid";
  fields().wda_local_port.value = "8102";
  await $("addForm").onsubmit(submit);
  assert.deepEqual(ui.requests[1].arguments, {
    target: "iphone-1", device: "iPhone 16", udid: "simulator-udid", wda_local_port: 8102,
  });
});

test("USB Android uses the supplied ADB serial and hides its hint on engine change", async () => {
  const ui = await studio(0, () => Response.json({}), prepared);
  const $ = ui.document.getElementById;
  $("setupAdb").onclick();
  assert.equal($("fAdbHint").hidden, false);
  $("fFields").querySelectorAll("input")[0].value = "ABC123";
  await $("addForm").onsubmit(submit);
  assert.equal(ui.requests[0].name, "attach_android");
  assert.deepEqual(ui.requests[0].arguments, { target: "pixel-1", serial: "ABC123" });
  $("setupRemote").onclick();
  assert.equal($("fAdbHint").hidden, true);
});

test("A saved WSL phone starts locally once and shows the x86Sim actions", async () => {
  const sessions = [];
  const ui = await studio(0, (req) => {
    if (req.name === "start_ios") sessions.push({ target: req.arguments.target, engine: "x86Sim", profile: "qa" });
    return Response.json({});
  }, prepared, sessions);
  const $ = ui.document.getElementById;
  const savedPhones = () => $("catalog").children.flatMap((g) => g.children)
    .filter((row) => row[".dev-name"].textContent === "qa");
  assert.equal(savedPhones().length, 1);
  const row = savedPhones()[0];
  assert.match(row[".dev-sub"].textContent, /x86Sim.*WSL 2/);
  await row[".row-actions"].children[0].onclick();
  assert.equal(ui.requests.length, 1);
  assert.equal(ui.requests[0].name, "start_ios");
  assert.deepEqual(ui.requests[0].arguments, { target: "iphone-1", x86sim: "qa" });
  assert.equal(savedPhones().length, 0);
  const el = ui.cards.get("iphone-1").el;
  const actions = el[".action-list"].children.map((b) => b.title);
  assert.ok(actions.includes("Launch app") && actions.includes("Inspect visible elements"));
  assert.ok(!actions.includes("Unlock screen") && !actions.includes("UI tree"));
  await el.onkeydown({ key: "λ", target: el, preventDefault() {} });
  assert.equal(ui.requests[1].name, "type_text");
  assert.deepEqual(ui.requests[1].arguments, { target: "iphone-1", text: "λ" });
});

test("Add device uses a prepared Linux x86Sim phone and rejects blank names", async () => {
  const ui = await studio(0, () => Response.json({}), { ...prepared, host: { os: "linux" } });
  const $ = ui.document.getElementById;
  $("setupX86sim").onclick();
  assert.equal($("fBackend").value, "start_ios");
  assert.equal($("x86simBackend").disabled, false);
  const [field] = $("fFields").querySelectorAll("input");
  assert.equal(field.value, "qa");
  field.value = "   ";
  await $("addForm").onsubmit(submit);
  assert.equal(ui.requests.length, 0);
  assert.equal($("addDialog").open, true);
  field.value = "  qa2 ";
  await $("addForm").onsubmit(submit);
  assert.equal(ui.requests[0].name, "start_ios");
  assert.deepEqual(ui.requests[0].arguments, { target: "iphone-1", x86sim: "qa2" });
});

test("Start both keeps vphone selectable and passes only the selected iOS engine", async () => {
  const ui = await studio(0, pairResult, {
    ...prepared, vphone_launcher: true, vphone_vms: [{ name: "Main", path: "C:/phones/main" }],
  });
  const $ = ui.document.getElementById;
  await $("pairBtn").onclick();
  assert.equal($("pairPhoneField").hidden, true);
  await $("pairForm").onsubmit(submit);
  assert.deepEqual(ui.requests[0].arguments.ios, { path: "C:/phones/main" });
  await $("pairBtn").onclick();
  const option = $("pairIos").children.find((o) => o.textContent.includes("x86Sim"));
  $("pairIos").value = option.value;
  $("pairIos").onchange();
  assert.equal($("pairPhoneField").hidden, false);
  assert.equal($("pairPhone").value, "qa");
  await $("pairForm").onsubmit(submit);
  assert.equal(ui.requests[1].name, "start_pair");
  assert.deepEqual(ui.requests[1].arguments, {
    avd: "Pixel", android_target: "pixel-1", ios_target: "iphone-1", ios: { x86sim: "qa" },
  });
});

function checkVphoneHint(field, os) {
  if (os === "linux") assert.match(field.textContent, /qemu-img.*QEMU.*VSOCK=uds.*\/dev\/vhost-vsock.*mobile-runner setup ios.*managed launcher/);
  else assert.doesNotMatch(field.textContent, /qemu-img|VSOCK=uds/);
}

async function temporaryVphone(os) {
  const path = os === "windows" ? "C:/phones/VM 1" : "/data/phones/VM 1";
  const sessions = [];
  const ui = await studio(0, (req) => {
    const { target, disposable } = req.arguments;
    if (req.name === "boot_vphone") sessions.push({ target, engine: "vphone", profile: path, disposable });
    if (req.name === "stop") sessions.splice(sessions.findIndex((s) => s.target === target), 1);
    return Response.json({});
  }, { ...prepared, host: { os }, vphone_launcher: true, vphone_vms: [{ name: "VM 1", path }] }, sessions);
  const $ = ui.document.getElementById;
  $("setupIphone").onclick();
  assert.equal($("linuxVphoneHint").hidden, os !== "linux");
  checkVphoneHint($("linuxVphoneHint"), os);
  $("vphoneBootBtn").onclick();
  assert.equal($("fDisposableField").hidden, false);
  assert.equal($("fDisposable").checked, false);
  assert.match($("fDisposableHint").textContent, /powered-off.*exiting Mobile Runner discards/);
  checkVphoneHint($("fDisposableHint"), os);
  $("fDisposable").checked = true;
  const [folder, port] = $("fFields").querySelectorAll("input");
  folder.value = "   ";
  await $("addForm").onsubmit(submit);
  assert.equal(ui.requests.length, 0);
  folder.value = " " + path + " ";
  port.value = "4480";
  await $("addForm").onsubmit(submit);
  assert.equal(ui.requests[0].name, "boot_vphone");
  assert.deepEqual(ui.requests[0].arguments, { target: "iphone-1", path, disposable: true, port: 4480 });
  const card = () => ui.cards.get("iphone-1").el;
  const action = (title) => card()[".action-list"].children.find((b) => b.title === title);
  assert.match(card()[".model"].textContent, /Temporary/);
  assert.equal(action("Disconnect"), undefined);
  assert.equal(action("New copy from original").hidden, false);
  await action("New copy from original").onclick();
  assert.equal(ui.requests[1].name, "boot_vphone");
  assert.deepEqual(ui.requests[1].arguments, { target: "iphone-2", path, disposable: true });
  assert.equal(ui.cards.size, 2);
  ui.document.confirm = (text) => { assert.match(text, /iphone-1.*discard/); return false; };
  await action("Stop and discard copy").onclick();
  assert.equal(ui.requests.length, 2);
  ui.document.confirm = () => true;
  await action("Stop and discard copy").onclick();
  assert.equal(ui.requests[2].name, "stop");
  assert.deepEqual(ui.requests[2].arguments, { target: "iphone-1" });
  assert.deepEqual([...ui.cards.keys()], ["iphone-2"]);
  $("vphoneBootBtn").onclick();
  assert.equal($("fDisposable").checked, false);
  $("fDisposable").checked = true;
  $("fBackend").value = "attach_vphone";
  $("fBackend").onchange();
  assert.equal($("fDisposableField").hidden, true);
  assert.equal($("fDisposable").checked, false);
  await $("addForm").onsubmit(submit);
  assert.equal(ui.requests[3].name, "attach_vphone");
  assert.equal(ui.requests[3].arguments.disposable, undefined);
}

async function temporaryPair(os) {
  const path = os === "windows" ? "C:/phones/base" : "/data/phones/base";
  const ui = await studio(0, pairResult, {
    ...prepared, host: { os }, vphone_launcher: true, vphone_vms: [{ name: "Base", path }],
  });
  const $ = ui.document.getElementById;
  await $("pairBtn").onclick();
  assert.equal($("pairDisposableField").hidden, false);
  assert.equal($("pairDisposable").checked, false);
  checkVphoneHint($("pairHint"), os);
  $("pairDisposable").checked = true;
  $("pairDisposable").onchange();
  checkVphoneHint($("pairHint"), os);
  assert.match($("pairHint").textContent, /exiting Mobile Runner discards/);
  assert.doesNotMatch($("pairHint").textContent, /persist/);
  await $("pairForm").onsubmit(submit);
  assert.equal(ui.requests[0].name, "start_pair");
  assert.deepEqual(ui.requests[0].arguments, {
    avd: "Pixel", android_target: "pixel-1", ios_target: "iphone-1", ios: { path, disposable: true },
  });
  await $("pairBtn").onclick();
  assert.equal($("pairDisposable").checked, false);
  $("pairDisposable").checked = true;
  $("pairIos").value = "x86sim";
  $("pairIos").onchange();
  assert.equal($("pairDisposableField").hidden, true);
  assert.equal($("pairDisposable").checked, false);
  assert.doesNotMatch($("pairHint").textContent, /qemu-img|VSOCK=uds/);
  await $("pairForm").onsubmit(submit);
  assert.deepEqual(ui.requests[1].arguments.ios, { x86sim: "qa" });
}

for (const os of ["windows", "linux"]) {
  test(`Temporary vphone copies are opt-in and use distinct targets on ${os}`, () => temporaryVphone(os));
  test(`Pairs on ${os} keep temporary copies specific to vphone`, () => temporaryPair(os));
}

test("Persistent vphones disconnect normally and unsupported hosts omit disposable copies", async () => {
  for (const os of ["windows", "linux", "macos", undefined]) {
    const unsupported = os !== "windows" && os !== "linux";
    const path = "/data/phones/base";
    const ui = await studio(0, pairResult, {
      ...prepared, host: { os }, vphone_launcher: true, vphone_vms: [{ name: "Base", path }],
    }, [{ target: "permanent", engine: "vphone", profile: path }]);
    const $ = ui.document.getElementById;
    const actions = ui.cards.get("permanent").el[".action-list"].children.map((b) => b.title);
    assert.ok(actions.includes("Disconnect"));
    assert.ok(!actions.some((title) => /copy|discard/.test(title)));
    $("vphoneBootBtn").onclick();
    assert.equal($("fDisposable").disabled, unsupported);
    assert.equal($("fDisposableField").hidden, unsupported);
    $("fFields").querySelectorAll("input")[0].value = path;
    if (unsupported) $("fDisposable").checked = true;
    await $("addForm").onsubmit(submit);
    assert.deepEqual(ui.requests[0].arguments, { target: "iphone-1", path });
    await $("pairBtn").onclick();
    assert.equal($("pairDisposable").disabled, unsupported);
    assert.equal($("pairDisposableField").hidden, unsupported);
    if (unsupported) $("pairDisposable").checked = true;
    await $("pairForm").onsubmit(submit);
    assert.deepEqual(ui.requests[1].arguments.ios, { path });
  }
});

test("Pairing with x86Sim needs a phone name and an AVD, without requiring vphone", async () => {
  for (const avds of [undefined, prepared.avds]) {
    const ui = await studio(0, pairResult, {
      ...prepared, host: { os: "linux" }, avds, x86sim_phone: null,
    });
    const $ = ui.document.getElementById;
    await $("pairBtn").onclick();
    assert.equal($("pairPhone").disabled, false);
    assert.equal($("submitPair").disabled, true);
    $("pairPhone").value = "  other  ";
    $("pairPhone").oninput();
    assert.equal($("submitPair").disabled, !avds);
    await $("pairForm").onsubmit(submit);
    if (avds) assert.deepEqual(ui.requests[0].arguments.ios, { x86sim: "other" });
    else assert.equal(ui.requests.length, 0);
  }
});

test("Only Find starts local phone discovery, and the user chooses the requested phone", async () => {
  for (const pair of [false, true]) {
    const ui = await studio(0, (req) => req.name === "list_x86sim" ? Response.json({
      schema: 1, phones: [
        { name: "incomplete", installed: false },
        { name: "busy", installed: true, state: "running" },
        { name: "qa", installed: true, model: "iPhone 16", state: "off" },
      ],
    }) : pairResult(), { ...prepared, x86sim_phone: null });
    const $ = ui.document.getElementById;
    await $(pair ? "pairBtn" : "setupX86sim").onclick();
    assert.equal(ui.requests.length, 0);
    const picker = $(pair ? "pairPhoneOptions" : "fFields").children.at(-1);
    const [find, list] = picker.children;
    await find.onclick();
    assert.equal(ui.requests[0].name, "list_x86sim");
    assert.deepEqual(ui.requests[0].arguments, {});
    assert.deepEqual(list.children.map((b) => b.textContent), ["busy · running", "qa · iPhone 16 · off"]);
    list.children[1].onclick();
    await $(pair ? "pairForm" : "addForm").onsubmit(submit);
    assert.equal(ui.requests[1].name, pair ? "start_pair" : "start_ios");
    const args = ui.requests[1].arguments;
    assert.equal((pair ? args.ios : args).x86sim, "qa");
  }
});

test("vphone checks run only on request, and the selected VM is scoped to the current path", async () => {
  const path = "C:/phones/VM 1";
  const ui = await studio(0, () => Response.json({
    ready: false, phones: [{ name: "VM 1", level: "fail", detail: "missing Disk.img" }], checks: [],
  }), { ...prepared, vphone_launcher: true, vphone_vms: [{ name: "VM 1", path }] });
  const $ = ui.document.getElementById;
  await $("setupIphone").onclick();
  assert.equal(ui.requests.length, 0);
  await $("vphoneCheck").children[0].onclick();
  assert.deepEqual(ui.requests[0].arguments, {});
  assert.match($("vphoneCheck").children[1].children[1].children[0].textContent, /Missing · VM 1/);
  $("vphoneBootBtn").onclick();
  const [field] = $("fFields").querySelectorAll("input");
  field.value = path;
  field.oninput();
  const box = $("fFields").children[1];
  await box.children[0].onclick();
  assert.deepEqual(ui.requests[1].arguments, { path });
  field.value = "D:/somewhere";
  field.oninput();
  assert.equal(box.children[1].hidden, true);
  await $("pairBtn").onclick();
  assert.equal($("pairVphoneCheck").hidden, false);
  await $("pairVphoneCheck").children[0].onclick();
  assert.deepEqual(ui.requests[2].arguments, { path });
  $("pairIos").value = "x86sim";
  $("pairIos").onchange();
  assert.equal($("pairVphoneCheck").hidden, true);
  assert.deepEqual(ui.requests.map((req) => req.name), Array(3).fill("check_vphone"));
});

test("vphone file readiness and Linux shared memory are separate checks", async () => {
  for (const sufficient of [true, false, null]) {
    const ui = await studio(0, () => Response.json({
      ready: true, shared_memory_sufficient: sufficient, checks: [], phones: [],
    }), { ...prepared, vphone_launcher: true });
    const $ = ui.document.getElementById;
    await $("setupIphone").onclick();
    const [check, report] = $("vphoneCheck").children;
    await check.onclick();
    const message = report.children[0].textContent;
    assert.match(message, /File checks passed/);
    assert.equal(message.includes("/dev/shm"), sufficient === false);
  }
});

test("x86Sim can inspect a build with no active phone and ignores stale responses", async () => {
  let release;
  const ui = await studio(0, () => new Promise(resolve => { release = resolve; }), prepared);
  const $ = ui.document.getElementById;
  const response = () => Response.json({
    kind: "ipa", format: "zip", target_platform: "ios_simulator", binary_count: 1,
    binaries: [{path:"Counter", platform_name:"iOS Simulator",extra_architectures:["x86_64"]}], notes: [],
  });
  assert.equal($("inspectBuildBtn").hidden, false);
  $("inspectBuildBtn").onclick();
  const field = $("inspectBuildPath"), report = $("inspectBuildReport");
  field.value = "https://localhost/app.zip";
  await $("inspectBuildForm").onsubmit(submit);
  assert.equal(ui.requests.length, 0);
  field.value = '"C:\\My apps\\Demo λ.ipa"';
  const first = $("inspectBuildForm").onsubmit(submit);
  assert.deepEqual(ui.requests[0].arguments, {path: "C:\\My apps\\Demo λ.ipa"});
  field.value = "Sample.zip";
  field.oninput();
  release(response());
  await first;
  assert.equal(report.hidden, true);
  const second = $("inspectBuildForm").onsubmit(submit);
  release(response());
  await second;
  assert.equal(report.hidden, false);
  assert.match(report.children[0].textContent, /iOS Simulator · \.zip/);
  assert.match(report.children[1].textContent, /Counter · iOS Simulator.*x86_64/);
  assert.match(report.children[2].textContent, /Metadata only/);
  assert.deepEqual(ui.requests.map((req) => req.name), ["inspect_x86sim","inspect_x86sim"]);
});

test("x86Sim guided testing keeps local archives intact and refuses URLs", async () => {
  const ui = await studio(0, pairResult, {}, [{ engine: "x86Sim", target: "test" }]);
  const $ = ui.document.getElementById;
  $("matrixBtn").onclick();
  $("matrixIosId").value = "org.test.demo";
  for (const ext of ["app", "xcarchive/", "ipa", "zip", "tar.gz", "tgz", "tar"]) {
    const path = "C:/CI artifacts/My App." + ext;
    $("matrixIosPath").value = path;
    await $("copyScenario").onclick();
    const [run] = JSON.parse(ui.clipboard.text);
    assert.equal(run.arguments.steps[1].arguments.path, path);
  }
  for (const path of ["https://example.org/demo.zip", "demo.gz", "demo.zip/"]) {
    $("matrixIosPath").value = path;
    await $("matrixForm").onsubmit(submit);
    assert.match($("matrixStatus").textContent, /x86Sim needs/);
  }
  assert.equal(ui.requests.length, 0);
});

test("x86Sim host diagnostics require a click and do not start a phone", async () => {
  const ui = await studio(0, () => Response.json({
    ready: false, phones: [], checks: [
      {name: "Processor", level: "ok", detail: "cpu"},
      {name: "Runtimes", level: "fail", detail: "none installed", fix: "Review SDK terms"},
    ],
  }), prepared);
  const $ = ui.document.getElementById;
  await $("pairBtn").onclick();
  const [, , check, report] = $("pairPhoneOptions").children.at(-1).children;
  assert.equal(ui.requests.length, 0);
  await check.onclick();
  assert.deepEqual(ui.requests.map((req) => req.name), ["check_x86sim"]);
  assert.equal(report.hidden, false);
  assert.match(report.children[0].textContent, /requirements are missing/);
  assert.match(report.children[1].children[0].textContent, /Missing · Runtimes/);
  assert.equal(check.disabled, false);
});

test("A failed or empty x86Sim scan leaves the manually entered name available", async () => {
  const replies = [
    new Response("WSL unavailable", { status: 500 }),
    Response.json({ schema: 1, phones: [] }),
    pairResult(),
  ];
  const ui = await studio(0, () => replies.shift(), prepared);
  const $ = ui.document.getElementById;
  await $("pairBtn").onclick();
  $("pairPhone").value = "manual";
  $("pairPhone").oninput();
  const [find, list] = $("pairPhoneOptions").children[0].children;
  await find.onclick();
  assert.equal(list.textContent, "WSL unavailable");
  assert.equal(find.disabled, false);
  await find.onclick();
  assert.match(list.textContent, /No installed/);
  await $("pairForm").onsubmit(submit);
  assert.deepEqual(ui.requests[2].arguments.ios, { x86sim: "manual" });
});

test("Unconfigured x86Sim offers setup guidance on Windows and leaves Xcode unchanged", async () => {
  const win = await studio(0, pairResult, { ...prepared, x86sim_configured: false });
  const $ = win.document.getElementById;
  assert.equal($("x86simBackend").disabled, true);
  assert.equal($("isimBackend").disabled, true);
  $("setupX86sim").onclick();
  assert.match($("toast").textContent, /mobile-runner setup x86sim/);
  assert.match($("toast").textContent, /MOBILE_X86SIM_BIN/);
  await $("pairBtn").onclick();
  assert.equal($("submitPair").disabled, true);
  const mac = await studio(0, pairResult, {
    ...prepared, host: { os: "macos" }, local_ios: "simulator", isim_configured: true,
    ios_simulators: [{ device: "iPhone", version: "18.5", udid: "abc" }],
  });
  const get = mac.document.getElementById;
  assert.equal(get("setupX86sim").hidden, true);
  assert.equal(get("x86simBackend").hidden, true);
  assert.equal(get("setupIsim").hidden, true);
  assert.equal(get("isimBackend").hidden, true);
  await get("pairBtn").onclick();
  assert.equal(get("pairIos").children.length, 1);
  await get("pairForm").onsubmit(submit);
  assert.deepEqual(mac.requests[0].arguments.ios, { udid: "abc" });
});

test("isim presets send only the selected source compatibility engine on Windows and Linux", async () => {
  for (const os of ["windows", "linux"]) {
    const ui = await studio(0, pairResult, { ...prepared, host: { os }, isim_configured: true });
    const $ = ui.document.getElementById;
    $("setupIsim").onclick();
    assert.equal($("fIsimField").hidden, false);
    assert.equal($("fIsim").value, "iphone15");
    for (const id of ["fIsim", "pairIsim"])
      assert.deepEqual($(id).children.map((option) => option.value),
        ["iphone15", "iphonese", "iphone13mini", "iphone15promax", "iphone16pro"]);
    assert.match($("fIsimHint").textContent, /does not run iOS/);
    await $("addForm").onsubmit(submit);
    assert.equal(ui.requests[0].name, "start_ios");
    assert.deepEqual(ui.requests[0].arguments, { target: "iphone-1", isim: "iphone15" });
    await $("pairBtn").onclick();
    assert.equal($("pairIos").value, "x86sim");
    $("pairIos").value = $("pairIos").children.find((o) => o.value === "isim").value;
    $("pairIos").onchange();
    assert.equal($("pairPhoneField").hidden, true);
    assert.equal($("pairIsimField").hidden, false);
    $("pairIsim").value = $("pairIsim").children.find((o) => o.textContent === "iPhone 15 Pro Max").value;
    $("pairStagger").checked = os === "windows";
    await $("pairForm").onsubmit(submit);
    assert.equal(ui.requests[1].name, "start_pair");
    assert.equal(ui.requests[1].arguments.stagger_boot, os === "windows" ? true : undefined);
    assert.deepEqual(ui.requests[1].arguments.ios, { isim: "iphone15promax" });
  }
});

test("isim waits for a successful .app install and launch before previewing", async () => {
  const session = { target: "demo", engine: "isim", profile: "iphone15", screen_ready: false };
  const ui = await studio(250, (req) => {
    if (req.name === "launch") {
      if (req.arguments.id !== "test.demo") return new Response("No app", { status: 400 });
      session.screen_ready = true;
    }
    return req.name ? Response.json({}) : thumbnail();
  }, {}, [session]);
  const $ = ui.document.getElementById;
  const c = ui.cards.get("demo");
  const viewport = c.el[".viewport"];
  const guide = viewport.children[0];
  const [, install, launch] = guide.children;
  const enter = async (button, value) => {
    button.onclick();
    $("promptInput").value = value;
    await $("promptForm").onsubmit(submit);
  };
  viewport.show(true);
  await c.shot();
  await ui.tick(10000);
  assert.equal(guide.hidden, false);
  assert.equal(ui.requests.length, 0);
  await enter(install, "C:/build/demo.ipa");
  assert.equal(ui.requests.length, 0);
  await enter(install, "C:/build/demo.app");
  assert.deepEqual(ui.requests[0].arguments, { target: "demo", path: "C:/build/demo.app" });
  await enter(launch, "unknown");
  await ui.tick(10000);
  assert.deepEqual(ui.requests.map((req) => req.name), ["install", "launch"]);
  await enter(launch, "test.demo");
  await ui.tick();
  assert.equal(guide.hidden, true);
  assert.equal(ui.requests[3].url, "/preview");
  session.screen_ready = false;
  await ui.refresh(false);
  await ui.tick(10000);
  assert.equal(ui.requests.length, 4);
  assert.equal(guide.hidden, false);
  session.screen_ready = true;
  await ui.refresh(false);
  await ui.tick();
  assert.equal(ui.requests[4].url, "/preview");
  assert.equal(ui.requests[4].previous, null);
});

test("Adaptive shares an 8 fps budget, skips hidden/paused cards and releases frames", async () => {
  const ui = await studio(-1, thumbnail);
  const cards = Array.from({ length: 10 }, (_, n) => ui.add(n));
  cards[8].setPaused(true);
  for (const c of cards.slice(0, 9)) c.el[".viewport"].show(true);
  await ui.tick(999);
  assert.deepEqual(ui.requests.map((r) => r.target), [0, 1, 2, 3, 4, 5, 6, 7]);
  assert.ok(ui.requests.every((r) => r.live === false));
  ui.document.hidden = true;
  ui.setPolling();
  await ui.tick(5000);
  assert.equal(ui.requests.length, 8);
  assert.equal(ui.urls.size, 8);
  cards.forEach((c) => c.dispose());
  assert.equal(ui.urls.size, 0);
});

test("Live limits background captures, coalesces manual shots and drops stale jobs", async () => {
  const releases = [];
  const ui = await studio(250, () => new Promise((resolve) => releases.push(resolve)));
  const cards = [0, 1, 2, 3].map(ui.add);
  for (const c of cards) c.el[".viewport"].show(true);
  await ui.tick(500);
  assert.equal(ui.requests.length, 2);
  assert.ok(ui.requests.every((r) => r.live === true));
  cards[2].el[".viewport"].show(false);
  cards[3].shot();
  cards[3].shot();
  await ui.tick();
  assert.equal(ui.requests.length, 3);
  assert.equal(ui.requests[2].name, "screenshot");
  cards.forEach((c) => c.dispose());
  releases.forEach((resolve) => resolve(thumbnail()));
  await ui.tick(2000);
  assert.equal(ui.requests.length, 3);
  assert.equal(ui.urls.size, 0);
});

test("Identical previews back off and send the new width after resizing", async () => {
  const ui = await studio(-1, (req) => req.previous ? unchanged() : thumbnail());
  const c = ui.add("test");
  c.el[".viewport"].show(true);
  await ui.tick(2000);
  assert.deepEqual(ui.requests.map((r) => r.now), [0, 220, 660, 1540]);
  assert.equal(ui.requests[1].previous, "frame");
  c.el.img.clientWidth = 400;
  await ui.tick(1500);
  assert.equal(ui.requests.at(-1).previous, "frame");
  assert.equal(ui.requests.at(-1).max_width, 448);
  assert.equal(ui.urls.size, 1);
});

test("Manual mode loads once on visibility and maps taps to native pixels", async () => {
  const ui = await studio(0, thumbnail);
  const c = ui.add("test");
  await ui.tick(1000);
  assert.equal(ui.requests.length, 0);
  c.el[".viewport"].show(true);
  await ui.tick(5000);
  assert.equal(ui.requests.length, 1);
  assert.equal(ui.requests[0].max_width, 320);
  const img = c.el.img;
  img.onload();
  const point = { clientX: 150, clientY: 300 };
  img.onpointerdown(point);
  await img.onpointerup(point);
  await ui.tick();
  assert.equal(ui.requests[1].name, "tap");
  assert.deepEqual(ui.requests[1].arguments, { target: "test", x: 600, y: 1200 });
  assert.equal(ui.requests[2].url, "/preview");
  assert.equal(ui.requests[2].previous, "frame");
});

test("Queued typing preserves order per device and redraws only once", async () => {
  const keys = [];
  const ui = await studio(0, (req) => req.name === "type_text"
    ? new Promise((resolve) => keys.push(resolve)) : thumbnail());
  const c = ui.add("test");
  c.el[".viewport"].show(true);
  await ui.tick();
  const typing = ["a", "b", "c"].map((key) =>
    c.el.onkeydown({ key, target: c.el, preventDefault() {} }));
  for (const [i, letter] of ["a", "b", "c"].entries()) {
    await ui.tick(100);
    assert.equal(ui.requests.length, i + 2);
    assert.equal(ui.requests.at(-1).arguments.text, letter);
    keys[i](new Response("ok"));
  }
  await Promise.all(typing);
  await ui.tick(5000);
  assert.equal(ui.requests.length, 5);
  assert.equal(ui.requests.at(-1).url, "/preview");
});

test("Ten seconds of changing Android frames share the budget fairly", async () => {
  for (const n of [1, 4, 8]) {
    const ui = await studio(-1, thumbnail);
    for (let i = 0; i < n; i++) ui.add(i).el[".viewport"].show(true);
    await ui.tick(9999);
    const perDevice = n === 1 ? 46 : 80 / n;
    for (const id of ui.cards.keys()) {
      assert.equal(ui.requests.filter((r) => r.target === id).length, perDevice);
    }
  }
});
