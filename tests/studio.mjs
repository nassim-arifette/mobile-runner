// Run with node --test tests/studio.mjs. No browser, device or npm packages required.
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import test from "node:test";
import { setImmediate } from "node:timers/promises";
import vm from "node:vm";

// Keep this suite runnable without Cargo and compare it with the actual bundle in CI.
function studioSource(path) {
  return readFileSync(new URL(`../studio/${path}`, import.meta.url), "utf8").replaceAll("\r\n", "\n");
}
const html = studioSource("index.html")
  .replace(/^( *)<!-- include ([\w./-]+) -->$/gm, (_, indent, path) =>
    studioSource(path).replace(/\n$/, "").replace(/^(?=.)/gm, indent))
  .replace(/url\(\.\.\/fonts\/([\w-]+\.woff2)\)/g, (_, font) => {
    const bytes = readFileSync(new URL(`../studio/fonts/${font}`, import.meta.url));
    return `url(data:font/woff2;base64,${bytes.toString("base64")})`;
  });
if (process.env.MOBILE_STUDIO_PAGE) {
  test("Studio serves exactly the page under test", () => {
    assert.ok(html === readFileSync(process.env.MOBILE_STUDIO_PAGE, "utf8"));
  });
}
// OWNER-1 / C09: Studio takes only a 48-hex fragment as its session token (in memory).
// The harness used "#test" before; the X-Mobile-Token assertions now expect TOKEN.
const TOKEN = "5f0c".repeat(12);
const source = html.split("<script>")[1].split("</script>")[0];

class Element {
  constructor(tag) { this.tag = tag; }
  children = [];
  value = "";
  dataset = {};
  clientWidth = 301;
  classList = { add() {}, toggle() {}, remove() {} };
  // I2-2: custom properties are recorded (the ghost cursor's place is --x and --y).
  style = { setProperty(name, value) { this[name] = value; } };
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

// PATCH /prefs merge rules of the runner (BACKEND-API.md): null deletes, objects merge one level deep.
function mergePrefs(stored, patch) {
  const out = JSON.parse(JSON.stringify(stored));
  for (const [key, value] of Object.entries(patch)) {
    if (value === null) delete out[key];
    else if (value && typeof value === "object" && !Array.isArray(value)) {
      const into = out[key] && typeof out[key] === "object" && !Array.isArray(out[key]) ? out[key] : {};
      for (const [sub, v] of Object.entries(value)) {
        if (v === null) delete into[sub];
        else into[sub] = v;
      }
      out[key] = into;
    } else out[key] = value;
  }
  return out;
}

// Run the actual inline Studio script with a virtual clock and controllable HTTP replies.
// `prefs` controls GET/PUT /prefs: by default the endpoint is missing (404), as with an older runner.
// Iteration 2: PATCH /prefs answers 405 by default, like a runner from before PATCH, so the tests
// written for PUT keep exercising the PUT fallback. `prefs.patch` emulates the merging runner and
// `prefs.patchStatus` forces an error status; every PATCH body is recorded in `prefsPatches`.
// `extra.mcp` is the GET /mcp-config body (missing by default), added for the agent panel (milestone 2).
// OWNER-1: `extra.hash` replaces the URL fragment (default "#" + TOKEN). sessionStorage is a
// stub that records and refuses every access (`storageTouches`): the token is never stored.
// Review 3: every fetch is recorded in `fetches` as { url, method, name, headers } (name: the
// /call tool), and `extra.refuse(url)` makes the runner answer 403 "Session token required"
// (a restarted runner). The /activity, /control and host handlers may return a Promise.
// Review fixes 4: window listeners are kept (`fireWindow("hashchange")`), and `location` counts
// `reload()` calls in `location.reloads`.
async function studio(rate, reply, devices = {}, sessions = [], prefs = {}, extra = {}) {
  let now = 0;
  const timers = new Map(), requests = [], urls = new Set(), storageTouches = [], fetches = [];
  const prefsReads = [], prefsWrites = [], prefsPatches = [], feedRequests = [], hostRequests = [], profileRequests = [];
  const theme = {}, listeners = {}, windowListeners = {};
  const location = { hash: extra.hash ?? "#" + TOKEN, reloads: 0, reload() { this.reloads++; } };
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
    // I2-2: listeners are kept so a test can fire visibilitychange.
    addEventListener(type, fn) { (listeners[type] ??= []).push(fn); },
    documentElement: {
      setAttribute(name, value) { theme[name] = value; },
      removeAttribute(name) { delete theme[name]; },
    },
  };
  const ctx = vm.createContext({
    document, location, devicePixelRatio: 1, navigator: { clipboard },
    addEventListener(type, fn) { (windowListeners[type] ??= []).push(fn); },
    sessionStorage: new Proxy({}, { get(_, key) { storageTouches.push(String(key)); throw new Error("sessionStorage is off limits"); } }),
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
    fetch(url, init) {
      let name;
      try {
        name = typeof init?.body === "string" ? JSON.parse(init.body)?.name : undefined;
      } catch {}
      fetches.push({ url, method: init?.method || "GET", name, headers: init?.headers, now });
      if (extra.refuse?.(url)) return new Response("Session token required", { status: 403 });
      if (url === "/prefs") {
        if (init.method === "PATCH") {
          const body = JSON.parse(init.body);
          prefsPatches.push({ body, headers: init.headers, now });
          if (!prefs.patch) return new Response("Use GET or PUT for /prefs", { status: 405 });
          if (prefs.patchStatus) return new Response("refused", { status: prefs.patchStatus });
          prefs.stored = mergePrefs(prefs.stored ?? {}, body);
          return Response.json({ ok: true, prefs: prefs.stored });
        }
        if (init.method === "PUT") {
          prefsWrites.push({ body: JSON.parse(init.body), headers: init.headers, now });
          return new Response(null, { status: prefs.putStatus ?? 200 });
        }
        prefsReads.push({ headers: init.headers, now });
        return prefs.stored ? Response.json(prefs.stored) : new Response("Not found", { status: 404 });
      }
      if (url === "/mcp-config")
        return extra.mcp ? Response.json(extra.mcp) : new Response("Not found", { status: 404 });
      if (url === "/x86sim" && extra.x86sim) {
        assert.equal(init.method, "POST");
        assert.equal(init.headers["X-Mobile-Token"], TOKEN);
        assert.equal(init.headers["Content-Type"], "application/json");
        return Response.json(extra.x86sim(JSON.parse(init.body)));
      }
      // I2-2: GET /activity and GET|POST /control answer 404 by default, like a
      // runner from before the activity feed. `extra.activity(url)` and
      // `extra.control(method, body)` emulate the new runner; every request is
      // recorded in `feedRequests` as [method, url, body].
      if (url.startsWith("/activity") || url === "/control") {
        const method = init.method || "GET";
        const body = init.body === undefined ? undefined : JSON.parse(init.body);
        feedRequests.push([method, url, body, now]);
        const handler = url === "/control" ? extra.control : extra.activity;
        if (!handler) return new Response("Not found", { status: 404 });
        const out = url === "/control" ? handler(method, body) : handler(url);
        return out instanceof Promise ? out.then((o) => (o instanceof Response ? o : Response.json(o)))
          : out instanceof Response ? out : Response.json(out);
      }
      // I2-3: GET /matrix-status, GET /host, POST /keep-awake and GET /evidence/… answer
      // 404 by default, like a runner from before them. `extra.matrixStatus()`,
      // `extra.host()`, `extra.keepAwake(body)` and `extra.evidence(url)` emulate the new
      // runner; every request is recorded in `hostRequests` as [method, url, body, now, headers].
      if (url === "/matrix-status" || url === "/host" || url === "/keep-awake" || url.startsWith("/evidence/")) {
        const method = init?.method || "GET";
        const body = init?.body === undefined ? undefined : JSON.parse(init.body);
        hostRequests.push([method, url, body, now, init?.headers]);
        const handler = url === "/matrix-status" ? extra.matrixStatus : url === "/host" ? extra.host
          : url === "/keep-awake" ? extra.keepAwake : extra.evidence;
        if (!handler) return new Response(null, { status: 404 });
        const out = url === "/keep-awake" ? handler(body) : handler(url);
        return out instanceof Promise ? out.then((o) => (o instanceof Response ? o : Response.json(o)))
          : out instanceof Response ? out : Response.json(out);
      }
      // Per-device performance: POST /profile answers 404 by default, like a runner from
      // before it. `extra.profile(body)` emulates the new runner (it may return a Promise);
      // every request is recorded in `profileRequests` as { body, method, now, headers }.
      if (url === "/profile") {
        profileRequests.push({ body: JSON.parse(init.body), method: init.method, now, headers: init.headers });
        if (!extra.profile) return new Response("Not found", { status: 404 });
        const out = extra.profile(JSON.parse(init.body));
        return Promise.resolve(out).then((o) => (o instanceof Response ? o : Response.json(o)));
      }
      // Review 3: POST /upload installs (its body is the file); its headers are in `fetches`.
      if (url === "/upload") return new Response("ok");
      const data = JSON.parse(init.body);
      if (data.name === "sessions" || data.name === "devices")
        return Response.json(data.name === "sessions" ? sessions : devices);
      requests.push({ ...data, url, now });
      return reply(data);
    },
  });
  // Milestone 2 adds the command registry (commands, runCommand) to the exported test API.
  // Milestone 4 adds the command palette (paletteSections, openPalette) and the shortcut handler (onShortcut).
  // I2-1 adds the file drag helpers (dragKind, setDragKind).
  // I2-2 adds agent activity and manual control (activity, holds, pollActivity, mergeActivity, applyHeld,
  // applySessionHolds, setOwner, agentOn, ghostPoint, actorName, showMcpModal, renderActivity).
  // I2-3 adds live progress (cleanProgress, progressNewer, progressText, liveElapsed), inline evidence
  // (evidencePath, evidenceRunDir, evidenceFileOk, tailLines), host headroom (hostHeadroom, hostInfo),
  // keep awake (applyKeepAwake, keepAwake) and the element inspector (hudHit, hudElement).
  // Review 2 adds captureNote, deviceStep, failedAtText, foreignStarts, nextName, targetsInUse,
  // scrubSecrets, displayQuotes, addInspectStep, scopeWord and bootQueue.
  // Review 3 adds hudText, setKeepAwake and clipText.
  // Performance adds perf, perfReading and openPerf.
  const api = vm.runInContext(source + "\n({cards, createCard, setPolling, refresh, nameKeyFor, sanitizeName, setDisplayName, startRename, prefs, commands, runCommand, paletteSections, openPalette, onShortcut, dragKind, setDragKind, activity, holds, pollActivity, mergeActivity, applyHeld, applySessionHolds, setOwner, agentOn, ghostPoint, actorName, showMcpModal, renderActivity, cleanProgress, progressNewer, progressText, liveElapsed, evidencePath, evidenceRunDir, evidenceFileOk, tailLines, hostHeadroom, hostInfo, applyKeepAwake, keepAwake, hudHit, hudElement, captureNote, deviceStep, failedAtText, foreignStarts, nextName, targetsInUse, scrubSecrets, displayQuotes, addInspectStep, scopeWord, bootQueue, hudText, setKeepAwake, clipText, perf, perfReading, openPerf})", ctx);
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
  const fire = (type) => (listeners[type] || []).forEach((fn) => fn({ type }));
  const fireWindow = (type) => (windowListeners[type] || []).forEach((fn) => fn({ type }));
  return { add, tick, fire, fireWindow, location, requests, urls, clipboard, document, prefsReads, prefsWrites, prefsPatches, feedRequests, hostRequests, profileRequests, theme, storageTouches, fetches, ...api };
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
// Review 3: a node's text with all of its descendants', and the first node a test picks.
const deepText = (node) => typeof node === "string" ? node
  : [node.textContent ?? "", ...(node.children ?? []).map(deepText)].filter(Boolean).join(" ");
function findNode(node, pick) {
  if (!node || typeof node !== "object") return null;
  if (pick(node)) return node;
  for (const child of node.children ?? []) {
    const hit = findNode(child, pick);
    if (hit) return hit;
  }
  return null;
}
const LINK_EXPIRED = "This Studio link has expired. Reopen Studio from the terminal.";
const TYPING_FAILED = "Typing failed. Details are hidden because they can contain the typed text.";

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
  // Milestone 3 (UI-only changes, DECISIONS.md "Test panel"): the summary reads
  // "1 of 2 devices passed · <time>", failed devices are listed first (rows are found
  // by their data-target), and a failed row nests its step rows, so its text is read
  // recursively. The evidence and step order inside the row is unchanged.
  assert.match($("matrixSummary").textContent, /1 of 2 devices passed/);
  assert.equal($("matrixReportPath").textContent, report);
  const rows = $("matrixRows").children;
  assert.equal(rows[0].dataset.target, "__proto__");
  const ok = rows.find((row) => row.dataset.target === "qa <build>");
  const fail = rows.find((row) => row.dataset.target === "__proto__");
  assert.equal(ok.children[0].children[0].textContent, "Passed · qa <build>");
  assert.match(ok.children[0].children[1].textContent, /1\.79 s/);
  assert.equal(fail.open, true);
  // Review 2 (R2-04): per-device places count the device's own steps (the iPhone runs 6 of
  // the 8 steps, so request step 7 is its step 5) and label the device total; the tool name
  // and the scenario's step number move to the tooltip.
  assert.equal(fail.children[0].children[1].textContent, "Step 5 of 6 · ran 33 ms");
  assert.equal(fail.children[0].children[1].title, "Scenario step 7 · tap_element");
  const failSteps = fail.children.find((child) => child.className === "step-results").children;
  assert.deepEqual(failSteps.map((li) => [li.children[0].textContent, li.title]),
    [["5", "Scenario step 7 · tap_element"], ["6", "Scenario step 8 · wait_for"]]);
  const text = (node) => typeof node === "string" ? node
    : [node.textContent ?? "", ...(node.children ?? []).map(text)].filter(Boolean).join(" ");
  assert.match(fail.children.map(text).join(" "), /<missing>.*target-2.png.*logs not available.*18 ms/);
  // The failure is explained in plain words before the runner's error.
  assert.equal(fail.children[1].textContent, "Couldn't tap “Count 0”.");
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
  // C22: with the APK path cleared, the Android side goes back to Installed app (a
  // Local build without its build is refused now).
  $("matrixAndroidPath").value = "";
  $("matrixAndroidInstalled").onclick();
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
  // C19: run_matrix is sent once GET /matrix-status has been read first.
  await ui.tick();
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

test("Android library groups profiles, keeps an exact image ID and only queries SDK Manager on demand", async () => {
  const pkg="system-images;android-37.2;android-wear-signed;x86_64";
  const android={abi:"x86_64",profiles:[
    {name:"Pixel 7 Pro",id:"pixel_7_pro",family:"Phone"},
    {name:"Wear OS Square",id:"wearos_square",family:"Wear OS",tag:"android-wear"},
    {name:"XR Headset",id:"xr_headset_device",family:"Android XR"},
  ],installed_images:[{family:"Wear OS",abi:"x86_64",variant:"android-wear-signed",api:37,package:pkg}]};
  const ui=await studio(0,(req)=>Response.json(req.name==="device_catalog"?{android}:
    req.name==="android_images"?{images:android.installed_images.map((i)=>({...i,installed:true}))}:{}),prepared);
  const $=ui.document.getElementById;
  await $("androidLibrary").onclick();
  const view=$("androidView");
  const field=(title)=>findNode(view,(e)=>e.tag==="label" && e.textContent===title).children[0];
  const family=field("Device family");
  const create=findNode(view,(e)=>e.textContent==="Create emulator");
  assert.equal(create.disabled,true);
  family.value="Wear OS";
  family.onchange();
  assert.equal(field("Hardware profile").value,"wearos_square");
  assert.equal(field("Installed system image").value,pkg);
  assert.equal(create.disabled,false);
  assert.deepEqual(ui.requests.map((req)=>req.name),["device_catalog"]);
  await $("androidImages").onclick();
  assert.equal(field("Image family").value,"Wear OS");
  assert.equal(field("Version and variant").value,pkg);
  assert.deepEqual(ui.requests.map((req)=>req.name),["device_catalog","android_images"]);
  await $("androidDevices").onclick();
  field("Emulator name").value="Wear_Test";
  await findNode(view,(e)=>e.textContent==="Create emulator").onclick();
  assert.deepEqual(ui.requests.find((r)=>r.name==="create_android_avd").arguments,{name:"Wear_Test",device:"wearos_square",package:pkg});
});

test("Android launch settings apply to the selected emulator only", async () => {
  const ui=await studio(0,()=>Response.json({}),prepared);
  const $=ui.document.getElementById;
  await $("androidLaunch").onclick();
  const view=$("androidView");
  const field=(title)=>findNode(view,(e)=>e.tag==="label" && e.textContent===title).children[0];
  field("Graphics").value="software";
  field("CPU cores").value="4";
  field("Memory").value="4096";
  field("Display scale").value="0.5";
  field("Startup").value="cold";
  const check=findNode(view,(e)=>e.tag==="label" && deepText(e)==="Open native emulator window");
  check.children[0].checked=true;
  await findNode(view,(e)=>e.textContent==="Start emulator").onclick();
  const request=ui.requests.find((r)=>r.name==="start_android");
  assert.deepEqual(request.arguments,{avd:"Pixel",target:"pixel-1",window:true,read_only:true,options:{
    gpu:"software",cores:4,memory_mb:4096,scale:0.5,quick_boot:false,camera:"none",audio:false,
  }});
});

test("Wear OS rotary input and Android TV keys stay on their selected cards", async () => {
  const devices = {...prepared, avds:{ok:true,output:"TV\nWatch\n"},
    avd_details:[{name:"TV",family:"TV"},{name:"Watch",family:"Wear OS"}]};
  const ui=await studio(0,()=>Response.json({}),devices);
  const tv=ui.createCard({target:"tv",engine:"Android",profile:"TV"});
  const watch=ui.createCard({target:"watch",engine:"Android",profile:"Watch"});
  ui.cards.set("tv",tv);
  ui.cards.set("watch",watch);
  await tv.el.onkeydown({key:"Enter",target:tv.el,preventDefault() {}});
  await watch.el.img.onwheel({deltaY:10,preventDefault() {}});
  assert.deepEqual(ui.requests.map((req)=>[req.name,req.arguments]),[
    ["android_action",{target:"tv",action:"key",value:"DPAD_CENTER"}],
    ["android_action",{target:"watch",action:"rotary",value:"-1"}],
  ]);
});

test("Android controls preserve the selected target, show guest stats and stop polling on close", async () => {
  const sessions=["one","two"].map((target,index)=>({target,engine:"Android",profile:"Watch "+index,serial:"emulator-"+(5554+2*index)}));
  const ui=await studio(0,(req)=>Response.json(req.name==="device_catalog"?{android:{profiles:[],installed_images:[]}}:
    req.name==="android_stats"?{memory_mb:2048,cpu_pct:53,uptime:75,screen:"400x400",battery:76}:
    req.arguments.action==="list"?{emulator:true,actions:[{action:"battery",title:"Battery",input:"Percent (0–100)",section:"Simulate"}]}:
    {output:"Done ✓"}),prepared,sessions);
  const $=ui.document.getElementById;
  await $("androidLibrary").onclick();
  await $("androidControls").onclick();
  await ui.tick();
  const view=$("androidView");
  assert.match(deepText(view),/2.0 GB.*53%.*1 min.*400x400.*76%/);
  const picker=findNode(view,(el)=>el.tag==="select");
  picker.value="two";
  await picker.onchange();
  await ui.tick();
  const fold=findNode(view,(e)=>e.tag==="details" && e.children[0].textContent==="Simulate");
  fold.open=true;
  fold.ontoggle();
  findNode(fold,(e)=>e.tag==="input").value="67";
  await findNode(fold,(e)=>e.textContent==="Run").onclick();
  assert.deepEqual(ui.requests.at(-1).arguments,{target:"two",action:"battery",value:"67"});
  assert.match(deepText(fold),/Done ✓/);
  ui.cards.get("two").testing=true;
  const before=ui.requests.length;
  await findNode(view,(e)=>e.textContent==="Rotate").onclick();
  $("androidDialog").close();
  $("androidDialog").onclose();
  await ui.tick(10000);
  assert.equal(ui.requests.length,before);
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
  // Running rows now show the same display name ("qa"), so only look at the "Ready to start" group.
  const savedPhones = () => $("catalog").children.filter((g) => g.dataset?.group === "saved")
    .flatMap((g) => g.children)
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
  // Review 2 (R2-05): "Inspect visible elements" is now "Show element list".
  assert.ok(actions.includes("Launch app") && actions.includes("Show element list"));
  assert.ok(!actions.includes("Unlock screen") && !actions.includes("UI tree"));
  await el.onkeydown({ key: "λ", target: el, preventDefault() {} });
  assert.equal(ui.requests[1].name, "type_text");
  assert.deepEqual(ui.requests[1].arguments, { target: "iphone-1", text: "λ" });
});

test("x86Sim cards route TV keys, watch scrolling and Vision Pro gaze to their own session", async () => {
  const screens = [["tv","tvOS 27.1","Apple TV 4K"],["watch","watchOS 27.1","Apple Watch Ultra"],
    ["vision","visionOS 27.1","Apple Vision Pro"]].map(([target,os,model]) => ({
    engine:"x86Sim",target,profile:target,detail:os + " · x86Sim · " + model,
  }));
  const ui = await studio(0, (req) => req.name ? Response.json({}) : thumbnail(), prepared, screens);
  const tv = ui.cards.get("tv").el;
  for (const key of ["ArrowRight", "Enter", "Backspace", " "])
    await tv.onkeydown({key, target:tv, preventDefault() {}});
  await ui.cards.get("watch").el.img.onwheel({deltaY:-15, preventDefault() {}});
  const vision = ui.cards.get("vision").el;
  vision[".viewport"].show(true);
  await ui.tick();
  vision.img.onload();
  const point = {clientX:150,clientY:300};
  vision.img.onpointerdown(point);
  await vision.img.onpointerup(point);
  const calls = ui.requests.filter((r) => r.name).map((r) => {
    assert.equal(r.name,"x86sim_action");
    return [r.arguments.target,r.arguments.tool,r.arguments.arguments];
  });
  assert.deepEqual(calls, [
    ["tv","key",{key:"right",after:"none"}],
    ["tv","sim_button",{name:"select"}],
    ["tv","sim_button",{name:"menu"}],
    ["tv","sim_button",{name:"playpause"}],
    ["watch","sim_crown",{delta:-120,steps:1}],
    ["vision","sim_pointer",{action:"at",x:0.5,y:0.5}],
    ["vision","sim_pointer",{action:"click"}],
  ]);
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
    // The stop label now says exactly what happens: a persistent VM is only disconnected.
    assert.ok(actions.includes("Disconnect device"));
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

test("Apple simulators use the live model catalog, choose a matching build and create without starting", async () => {
  const model = "Apple Watch Ultra 3 (49mm)";
  const catalog = {version:"0.18.0", models:["iPhone 17","iPad mini","Apple TV 4K", model,"Apple Vision Pro"],
    phones:[], runtimes:["iOS 27.1 (24A701)","watchOS 27.1 (24R101)"],
    specs:{[model]:{width:422,height:514,scale:"@2x",platform:"watchOS"}}};
  const ui = await studio(0, (req) => {
    if (req.name === "list_x86sim") return Response.json(catalog);
    const row = { ...req.arguments, installed:true, id:"watch-1" };
    catalog.phones.push(row);
    return Response.json(row);
  }, prepared);
  const $ = ui.document.getElementById;
  assert.equal(ui.requests.length, 0);
  await $("x86Library").onclick();
  const field = (text) => findNode($("x86View"), (e) => e.tag === "label" && e.textContent === text).children[0];
  const family = field("Device family");
  assert.equal(family.children.length, 5);
  family.value = "Apple Vision Pro";
  family.onchange();
  const create = findNode($("x86View"), (e) => e.textContent === "Create device");
  assert.equal(create.disabled, true);
  family.value = "Apple Watch";
  family.onchange();
  assert.equal(field("Model").value, model);
  assert.match(deepText($("x86View")), /422 × 514 @2x/);
  assert.deepEqual(field("Runtime").children.map((option) => option.value), ["","24R101"]);
  field("Runtime").value = "24R101";
  field("Name").value = "QA λ";
  assert.equal(create.disabled, false);
  await create.onclick();
  assert.deepEqual(ui.requests.map((req) => req.name), ["list_x86sim","create_x86sim","list_x86sim"]);
  assert.deepEqual(ui.requests[1].arguments, {name:"QA λ", model, runtime:"24R101"});
  assert.ok(findNode($("catalog"), (e) => e[".dev-name"]?.textContent === "QA λ"));
});

test("x86Sim Controls address the selected device and cancel live samples when closed", async () => {
  const native = [];
  const phones = [{name:"Watch λ",model:"Apple Watch Ultra",id:"watch",installed:true},
    {name:"TV",model:"Apple TV 4K",id:"tv",installed:true},{name:"Vision",model:"Apple Vision Pro",id:"vision",installed:true}];
  const ui = await studio(0, () => Response.json({phones}), prepared, [], {}, {
    x86sim: (req) => {
      native.push(req);
      if (req.op === "tools") return {tools:["sim_crown","sim_button","key","sim_pointer"].map((name) => ({name}))};
      if (req.op === "stats") return {phones:phones.map((p) => ({...p, memory_mb:3584, uptime_ms:42000, cpu_pct:60, state:"running"}))};
      return {structuredContent:{ok:true}};
    },
  });
  const $ = ui.document.getElementById;
  await $("x86Library").onclick();
  await $("x86Controls").onclick();
  await ui.tick();
  const view = $("x86View");
  assert.match(deepText(view), /3.5 GB.*60%.*42 s/);
  for (const title of ["Logs","Network","Accessibility","Web Inspector","Performance","Features","GPU",
    "Simulate","Limits","Advanced","Pair","Share","Sound and stream","Keyboard and mouse"])
    assert.ok(findNode(view, (e) => e.tag === "summary" && e.textContent === title), title);
  const press = (label) => findNode(view,(e) => e.textContent === label).onclick();
  await press("Turn down");
  assert.deepEqual(native.at(-1),{op:"call",name:"sim_crown",arguments:{phone:"Watch λ",delta:120,steps:1}});
  for (const [device, label, expected] of [["TV","Select","sim_button"],["Vision","Pinch","sim_pointer"]]) {
    const select = findNode(view,(e) => e.tag === "select");
    select.value = device;
    await select.onchange();
    await press(label);
    assert.equal(native.at(-1).name, expected);
    assert.equal(native.at(-1).arguments.phone,device);
  }
  $("closeX86").onclick();
  $("x86Dialog").onclose();
  const count = native.length;
  await ui.tick(5000);
  assert.equal(native.length,count);
});

test("x86Sim feature switches and renderer choices use the selected device and live engine IDs", async () => {
  const native = [];
  const phones = [{name:"Test iPad",id:"tablet",model:"iPad mini",installed:true}];
  const ui = await studio(0, () => Response.json({phones}), prepared, [], {}, {
    x86sim: (req) => {
      native.push(req);
      if (req.op === "tools") return {tools:["features_list","feature_set","sim_gpu"].map((name) => ({name}))};
      if (req.op === "stats") return {phones};
      if (req.name === "features_list") return {structuredContent:{features:[
        {id:"test-flag",title:"Test feature",enabled:false,cost_mb:10},
      ]}};
      if (req.name === "sim_gpu") return {structuredContent:{gpu:"auto",gpus:[
        {id:"gpu-7",name:"Test renderer",usable:true},{id:"bad",name:"Unavailable renderer",usable:false},
      ]}};
      return {structuredContent:{ok:true}};
    },
  });
  const $ = ui.document.getElementById;
  await $("x86Library").onclick();
  await $("x86Controls").onclick();
  const section = async (label) => {
    const fold = findNode($("x86View"), (e) => e.tag === "details" && e.children[0].textContent === label);
    fold.open = true;
    fold.ontoggle();
    await ui.tick();
    return fold;
  };
  const checkbox = findNode(await section("Features"), (e) => e.type === "checkbox");
  assert.equal(checkbox.checked,false);
  checkbox.checked = true;
  await checkbox.onchange();
  assert.deepEqual(native.at(-1),{op:"call",name:"feature_set",arguments:{phone:"Test iPad",id:"test-flag",enabled:true}});
  const gpu = findNode(await section("GPU"), (e) => e.tag === "select");
  assert.deepEqual(gpu.children.map((o) => o.value),["auto","cpu","gpu-7"]);
  gpu.value = "gpu-7";
  await gpu.onchange();
  assert.deepEqual(native.at(-1),{op:"call",name:"sim_gpu",arguments:{phone:"Test iPad",gpu:"gpu-7"}});
});

test("x86Sim builds a typed form for new engine tools and preserves Unicode input", async () => {
  const native = [];
  const ui = await studio(0, () => Response.json({phones:[]}), prepared, [], {}, {
    x86sim: (req) => {
      native.push(req);
      return req.op === "tools" ? { tools:[{name:"future_tool", inputSchema:{
        properties:{label:{type:"string"},count:{type:"integer"},enabled:{type:"boolean"},extra:{type:"object"}},
        required:["label"],
      }}] } : {content:[{type:"text", text:"Hello ✓"}]};
    },
  });
  const $ = ui.document.getElementById;
  await $("x86Library").onclick();
  await $("x86Tools").onclick();
  const form = findNode($("x86View"), (e) => e.tag === "form");
  const mode = findNode(form,(e) => e.textContent === "Edit JSON");
  const raw = findNode(form,(e) => e.tag === "textarea" && !e.name);
  findNode(form,(e) => e.name === "count").value = "2";
  mode.onclick();
  assert.deepEqual(JSON.parse(raw.value),{count:2});
  raw.value = JSON.stringify({label:"User λ",enabled:false,extra:{key:"value"}});
  mode.onclick();
  assert.equal(findNode(form,(e) => e.name === "label").value,"User λ");
  assert.equal(findNode(form,(e) => e.name === "enabled").value,"false");
  assert.equal(findNode(form,(e) => e.name === "extra").value,'{"key":"value"}');
  for (const [k,v] of Object.entries({label:"☃ ✓",count:"3",enabled:"false",extra:'{"id":"λ"}'}))
    findNode(form,(e) => e.name === k).value = v;
  await form.onsubmit(submit);
  assert.deepEqual(native.at(-1),{op:"call",name:"future_tool",arguments:{label:"☃ ✓",count:3,enabled:false,extra:{id:"λ"}}});
  assert.match(deepText(form),/Hello ✓/);
  assert.equal(JSON.stringify(ui.prefsWrites).includes("☃"),false);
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

test("Live keeps only the focused device awake in a grid, coalesces manual shots and drops stale jobs", async () => {
  const releases = [];
  const ui = await studio(250, () => new Promise((resolve) => releases.push(resolve)));
  const cards = [0, 1, 2, 3].map(ui.add);
  ui.document.activeElement = cards[0].el.img;
  cards[0].el.contains = (node) => node === cards[0].el.img;
  for (const c of cards) c.el[".viewport"].show(true);
  await ui.tick(500);
  assert.equal(ui.requests.length, 2);
  assert.deepEqual(ui.requests.map((r) => [r.target, r.live]), [[0, true], [1, false]]);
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

test("Live keeps a single device awake even when the keyboard focus is elsewhere", async () => {
  const ui = await studio(250, thumbnail);
  const card = ui.add("single");
  card.el[".viewport"].show(true);
  await ui.tick();
  assert.equal(ui.requests[0].live, true);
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

const pixelDetail = "Google Pixel 9 · Android 15 (API 35) · 1080×2424";
const renameKey = (key) => ({ key, preventDefault() {}, stopPropagation() {} });
const text = (node) => typeof node === "string" ? node : node.textContent;

test("Display names are keyed by a stable identity per engine, never by the bare target", async () => {
  const ui = await studio(0, () => Response.json({}), {}, [
    { target: "pixel-1", engine: "Android", profile: "Pixel_9", serial: "emulator-5554", detail: pixelDetail },
    { target: "pixel-2", engine: "Android", profile: "Pixel_9", serial: "emulator-5556", detail: pixelDetail },
  ]);
  const key = ui.nameKeyFor;
  assert.equal(key({ target: "pixel-1", engine: "Android", profile: "Pixel_9", serial: "emulator-5554" }), "avd:Pixel_9");
  assert.equal(key({ target: "pixel-3", engine: "Android", serial: "R5CX21ABCDEF" }), "adb:R5CX21ABCDEF");
  assert.equal(key({ target: "pixel-4", engine: "Android", serial: "emulator-5560" }), "session:pixel-4@Android");
  // C25: an iPhone VM is keyed by its full folder path (was "vphone:Équipe λ", its folder name).
  assert.equal(key({ target: "iphone-1", engine: "vphone", profile: "C:\\phones\\Équipe λ\\" }), "vphone:C:\\phones\\Équipe λ");
  assert.equal(key({ target: "iphone-2", engine: "vphone", profile: "/data/phones/base", disposable: true }), "session:iphone-2@vphone");
  assert.equal(key({ target: "iphone-3", engine: "x86Sim", profile: "qa" }), "x86sim:qa");
  assert.equal(key({ target: "iphone-4", engine: "isim", profile: "iphone15" }), "isim:iphone-4");
  assert.equal(key({ target: "iphone-5", engine: "Appium" }), "session:iphone-5@Appium");
  assert.equal(key({ target: "iphone-6", engine: "Appium", url: "http://127.0.0.1:4723" }), "appium:http://127.0.0.1:4723");
  // Two read-only copies of one AVD must not share a name.
  assert.equal(ui.cards.get("pixel-1").nameKey, "avd:Pixel_9");
  assert.equal(ui.cards.get("pixel-2").nameKey, "session:pixel-2@Android");
  const card = ui.cards.get("pixel-1").el;
  assert.equal(card[".card-name"].textContent, "Google Pixel 9");
  assert.equal(card[".id-text"].textContent, "pixel-1");
  assert.equal(card[".model"].textContent, "Android 15");
  assert.equal(card[".spec-tag"].textContent, "1080×2424");
  const running = ui.document.getElementById("catalog").children.find((g) => g.dataset.group === "running");
  // Same default name twice: each row shows its agent ID as a tag.
  assert.deepEqual(running.children.map((row) => row[".dev-tag"].textContent), ["pixel-1", "pixel-2"]);
  assert.deepEqual(running.children[0][".row-actions"].children.map((b) => b.title),
    ["Rename", "Stop emulator", "More actions"]);
  assert.equal(ui.requests.length, 0);
});

test("Names are trimmed, capped at 60 graphemes and keep Unicode and HTML-like text verbatim", async () => {
  const ui = await studio(0, () => Response.json({}));
  const clean = ui.sanitizeName;
  assert.equal(clean("  Checkout\n\tPixel  "), "Checkout Pixel");
  assert.equal(clean("<img src=x onerror=alert(1)>"), "<img src=x onerror=alert(1)>");
  assert.equal(clean("Kasse 東京 · مختبر 🚀"), "Kasse 東京 · مختبر 🚀");
  const family = "👨‍👩‍👧‍👦";
  assert.equal(clean(family.repeat(70)), family.repeat(60));
  assert.equal(clean("e\u0301".repeat(61)), "e\u0301".repeat(60));
  assert.equal(clean("Équipe \u202eλ\ud800"), "Équipe λ");
  assert.equal(clean("   "), "");
});

test("Inline rename saves on Enter, cancels on Escape and resets when empty, keeping the agent ID", async () => {
  const ui = await studio(0, () => Response.json({}), {}, [
    { target: "pixel-1", engine: "Android", profile: "Pixel_9", serial: "emulator-5554", detail: pixelDetail },
  ]);
  const c = ui.cards.get("pixel-1");
  const editor = () => c.el[".card-meta"].children.at(-1).children;
  await c.el.onkeydown({ key: "F2", target: c.el, preventDefault() {} });
  let [input, hint] = editor();
  assert.equal(input.value, "Google Pixel 9");
  assert.equal(hint.children.map(text).join(""), "Agent ID: pixel-1");
  input.value = "  Caisse <b>東京</b> ";
  input.onkeydown(renameKey("Enter"));
  assert.equal(c.el[".card-name"].textContent, "Caisse <b>東京</b>");
  assert.equal(c.el[".id-text"].textContent, "pixel-1");
  assert.match(ui.document.getElementById("srStatus").textContent, /pixel-1/);
  ui.startRename("pixel-1", "card");
  [input] = editor();
  input.value = "Other";
  input.onkeydown(renameKey("Escape"));
  assert.equal(c.el[".card-name"].textContent, "Caisse <b>東京</b>");
  ui.startRename("pixel-1", "card");
  [input] = editor();
  input.value = "   ";
  input.onkeydown(renameKey("Enter"));
  assert.equal(c.el[".card-name"].textContent, "Google Pixel 9");
  assert.equal(c.target, "pixel-1");
  // Renaming never reaches the device or the runner.
  assert.equal(ui.requests.length, 0);
});

test("Without /prefs, names stay in memory and nothing is retried or saved", async () => {
  const ui = await studio(0, () => Response.json({}), {}, [
    { target: "pixel-1", engine: "Android", profile: "Pixel_9", serial: "emulator-5554", detail: pixelDetail },
  ]);
  assert.equal(ui.prefsReads.length, 1);
  assert.equal(ui.prefsReads[0].headers["X-Mobile-Token"], TOKEN); // OWNER-1: was "test"
  assert.equal(ui.prefs.remote, false);
  const c = ui.cards.get("pixel-1");
  ui.setDisplayName(c.nameKey, "Kiosque d’accueil", c.defaultName());
  c.updateName();
  assert.equal(c.el[".card-name"].textContent, "Kiosque d’accueil");
  await ui.tick(5000);
  assert.equal(ui.prefsReads.length, 1);
  assert.equal(ui.prefsWrites.length, 0);
  assert.ok(!ui.document.getElementById("toast").textContent);
});

test("Stored prefs load once, and renames save the whole object once after a pause", async () => {
  const stored = {
    theme: "dark", layout: "dense", fps: 500, future: { keep: true },
    names: { "avd:Pixel_9": "Caisse 東京", "session:gone@Appium": "Old", "bad key": "x", "x86sim:qa": 42 },
  };
  const ui = await studio(0, () => Response.json({}), {}, [
    { target: "pixel-1", engine: "Android", profile: "Pixel_9", serial: "emulator-5554", detail: pixelDetail },
  ], { stored });
  const $ = ui.document.getElementById;
  const c = ui.cards.get("pixel-1");
  assert.equal(ui.prefs.remote, true);
  assert.equal(c.el[".card-name"].textContent, "Caisse 東京");
  assert.equal(ui.theme["data-theme"], "dark");
  assert.equal($("grid").className, "grid dense");
  assert.equal($("fps").value, "500");
  // Invalid entries are dropped and names of ended sessions are pruned, without writing.
  assert.deepEqual(Object.keys(ui.prefs.data.names), ["avd:Pixel_9"]);
  await ui.tick(5000);
  assert.equal(ui.prefsWrites.length, 0);
  ui.setDisplayName(c.nameKey, "Kasse", c.defaultName());
  ui.setDisplayName(c.nameKey, "Kasse 2", c.defaultName());
  await ui.tick(399);
  assert.equal(ui.prefsWrites.length, 0);
  await ui.tick(1);
  assert.equal(ui.prefsWrites.length, 1);
  assert.equal(ui.prefsWrites[0].headers["X-Mobile-Token"], TOKEN); // OWNER-1: was "test"
  assert.deepEqual(ui.prefsWrites[0].body, {
    theme: "dark", layout: "dense", fps: 500, future: { keep: true }, names: { "avd:Pixel_9": "Kasse 2" },
  });
  assert.doesNotMatch(JSON.stringify(ui.prefsWrites[0].body), /test|mcp|report/i);
  // Resetting to the default name removes the entry.
  ui.setDisplayName(c.nameKey, " Google Pixel 9 ", c.defaultName());
  await ui.tick(400);
  assert.deepEqual(ui.prefsWrites[1].body.names, {});
  assert.equal(ui.requests.length, 0);
});

test("A failing prefs save stays silent and keeps the name in memory", async () => {
  const ui = await studio(0, () => Response.json({}), {}, [
    { target: "iphone-1", engine: "x86Sim", profile: "qa", detail: "iOS · x86Sim · qa" },
  ], { stored: {}, putStatus: 500 });
  const c = ui.cards.get("iphone-1");
  assert.equal(c.nameKey, "x86sim:qa");
  assert.equal(c.stopLabel, "Stop simulator");
  ui.setDisplayName(c.nameKey, "QA ✓", c.defaultName());
  c.updateName();
  await ui.tick(400);
  assert.equal(ui.prefsWrites.length, 1);
  assert.equal(c.el[".card-name"].textContent, "QA ✓");
  assert.ok(!ui.document.getElementById("toast").textContent);
  assert.equal(ui.prefs.remote, true);
});

// ------------------------------------------------------------ Milestone 2: flows
// Rows of the New device sheet, in order, including those under "More ways to start".
const pickRows = (list) => list.children.flatMap((child) =>
  child.className === "pick-list" ? child.children
    : child.className?.includes("more-ways") ? child.children[1].children : []);
const rowTitle = (row) => row[".pick-title"].textContent;
// A start tile is [head, message, actions]; its head is [icon, text, dismiss].
const tileTitle = (tile) => tile.children[0].children[1].children[0].textContent;
const tileButton = (tile, label) => tile.children[2].children.find((b) => b.textContent === label);

test("New device starts a saved device in one click and closes the sheet", async () => {
  const sessions = [];
  const ui = await studio(0, (req) => {
    if (req.name === "start_android") sessions.push({ target: req.arguments.target, engine: "Android", profile: "Pixel" });
    return Response.json({});
  }, prepared, sessions);
  const $ = ui.document.getElementById;
  $("newInst").onclick();
  await ui.tick();
  assert.equal($("newDialog").open, true);
  assert.equal($("newPane").open, true);
  const row = pickRows($("newList")).find((r) => rowTitle(r) === "Pixel");
  assert.equal(row[".pick-go"].textContent, "Start");
  assert.equal(row[".pick-sub"].textContent, "Android emulator");
  await row.onclick();
  assert.equal($("newDialog").open, false);
  assert.equal(ui.requests.length, 1);
  assert.equal(ui.requests[0].name, "start_android");
  assert.deepEqual(ui.requests[0].arguments, { avd: "Pixel", target: "pixel-1" });
  // The tile leaves once the card is on the stage.
  assert.ok(ui.cards.has("pixel-1"));
  assert.equal($("pending").children.length, 0);
  assert.equal($("pending").hidden, true);
});

test("More ways to start opens the engine form in the same sheet, or Setup when not configured", async () => {
  const ui = await studio(0, () => Response.json({}), prepared);
  const $ = ui.document.getElementById;
  $("kindIphone").onclick();
  await ui.tick();
  const more = $("newList").children.find((c) => c.className?.includes("more-ways"));
  const rows = more.children[1].children;
  assert.deepEqual(rows.map(rowTitle), [
    "Start an iPhone VM from a folder", "Attach to a running iPhone VM", "Start an Apple simulator",
    "Run an iOS compatibility check", "Connect an iPhone with Appium",
  ]);
  // Engine names appear only as secondary text.
  assert.equal(rows[2][".pick-sub"].textContent, "Apple simulator · x86Sim (WSL 2)");
  rows[2].onclick();
  assert.equal($("newDialog").open, true);
  assert.equal($("addDialog").open, true);
  assert.equal($("newPane").open, false);
  assert.equal($("fBackend").value, "start_ios");
  assert.equal($("submitAdd").textContent, "Start");
  // isim is not configured: the row says so and leads to its Setup row.
  assert.equal(rows[3][".pick-go"].textContent, "Set up");
  rows[3].onclick();
  assert.equal($("newDialog").open, false);
  assert.equal($("setupDialog").open, true);
  assert.equal(ui.requests.length, 0);
});

test("A failed start stays on the stage with its error until dismissed, and Try again repeats it", async () => {
  const ui = await studio(0, () => new Response("emulator exited with status 1", { status: 500 }), prepared);
  const $ = ui.document.getElementById;
  $("newInst").onclick();
  await ui.tick();
  await pickRows($("newList")).find((r) => rowTitle(r) === "Pixel").onclick();
  assert.equal($("pending").children.length, 1);
  assert.equal($("pending").hidden, false);
  let [tile] = $("pending").children;
  assert.equal(tileTitle(tile), "Couldn't start Pixel");
  assert.equal(tile.children[1].textContent, "emulator exited with status 1");
  await ui.tick(60000);
  assert.equal($("pending").children[0], tile);
  await tileButton(tile, "Copy error").onclick();
  assert.equal(ui.clipboard.text, "emulator exited with status 1");
  await tileButton(tile, "Try again").onclick();
  assert.equal(ui.requests.length, 2);
  assert.equal(ui.requests[1].name, "start_android");
  assert.deepEqual(ui.requests[1].arguments, ui.requests[0].arguments);
  // The retry replaces the tile instead of stacking a second one.
  assert.equal($("pending").children.length, 1);
  [tile] = $("pending").children;
  tile.children[0].children[2].onclick();
  assert.equal($("pending").children.length, 0);
  assert.equal($("pending").hidden, true);
});

test("Start both reports each side on its own tile, with Retry Android and Retry iPhone", async () => {
  const ui = await studio(0, (req) => req.name === "start_pair"
    ? Response.json({ results: [{ ok: false, error: "emulator exited" }, { ok: false, error: "vphone exited" }] })
    : new Response("still failing", { status: 500 }), {
    ...prepared, vphone_launcher: true, vphone_vms: [{ name: "Main", path: "C:/phones/main" }],
  });
  const $ = ui.document.getElementById;
  await $("pairBtn").onclick();
  await $("pairForm").onsubmit(submit);
  assert.equal($("newDialog").open, false);
  const [android, iphone] = $("pending").children;
  assert.equal(tileTitle(android), "Couldn't start Pixel");
  assert.equal(android.children[1].textContent, "emulator exited");
  assert.equal(tileTitle(iphone), "Couldn't start Main");
  assert.equal(iphone.children[1].textContent, "vphone exited");
  // Each retry repeats only its own side, with the payload start_pair used for it.
  await tileButton(iphone, "Retry iPhone").onclick();
  assert.equal(ui.requests[1].name, "start_ios");
  assert.deepEqual(ui.requests[1].arguments, { path: "C:/phones/main", target: "iphone-1" });
  await tileButton(android, "Retry Android").onclick();
  assert.equal(ui.requests[2].name, "start_android");
  assert.deepEqual(ui.requests[2].arguments, { avd: "Pixel", target: "pixel-1", read_only: true });
});

test("Setup shows a state per engine from the last scan and runs no check until asked", async () => {
  const ui = await studio(0, () => Response.json({ ok: true, checks: [] }), {
    ...prepared, adb: { ok: false, error: "adb: program not found" },
  });
  const $ = ui.document.getElementById;
  $("setupBtn").onclick();
  await ui.tick();
  assert.equal($("setupDialog").open, true);
  const state = (name) => [$("row" + name).dataset.state, $("st" + name).textContent, $("sub" + name).textContent];
  assert.deepEqual(state("Android"), ["ready", "Ready", "1 emulator on this computer"]);
  assert.deepEqual(state("Adb"), ["attention", "Needs attention", "ADB not found. It is part of the Android SDK."]);
  assert.equal($("cmdAdb").hidden, false);
  assert.deepEqual(state("Iphone"), ["attention", "Needs attention", "The vphone launcher is not installed."]);
  assert.deepEqual(state("X86sim"), ["ready", "Ready", "Saved device: qa"]);
  assert.deepEqual(state("Isim"), ["unavailable", "Unavailable", "Not set up. Optional."]);
  assert.deepEqual(state("Appium"), ["unchecked", "Not checked", "Optional. Connect to a local or remote Appium server."]);
  assert.equal(ui.requests.length, 0);
  // Inside Setup, an unconfigured engine opens its inline guide instead of a message.
  $("isimGuide").hidden = true;
  $("setupIsim").onclick();
  assert.equal($("isimGuide").hidden, false);
  await $("x86simCheck").children[0].onclick();
  assert.equal(ui.requests.length, 1);
});

test("Agent setup formats the config per client, masks the token and copies the real value", async () => {
  const config = { mcpServers: { "mobile-runner": {
    command: "C:\\bin\\mobile-runner.exe", args: ["mcp", "--join"],
    // OWNER-1: the page's token is a real 48-hex value now (was "#test").
    env: { MOBILE_STUDIO_URL: "http://127.0.0.1:5/#" + TOKEN },
  } } };
  const ui = await studio(0, () => Response.json({}), prepared, [], {}, { mcp: config });
  const $ = ui.document.getElementById;
  ui.add("pixel-1");
  await $("copyMcp").onclick();
  assert.equal($("mcpDialog").open, true);
  const shown = $("mcpCode").textContent;
  assert.ok(!shown.includes(TOKEN));
  assert.deepEqual(JSON.parse(shown.replace("#" + "•".repeat(12), "#" + TOKEN)), config);
  await $("copyMcpBtn").onclick();
  assert.deepEqual(JSON.parse(ui.clipboard.text), config);
  assert.equal($("mcpDialog").open, true);
  // Running devices list the agent ID, and the example prompt uses it.
  assert.equal($("mcpDevices").children[0].children[1].textContent, "pixel-1");
  assert.match($("mcpPrompt").textContent, /screenshot of pixel-1/);
  // Client buttons are found with querySelectorAll, which this fake DOM leaves empty; set the choice directly.
  ui.prefs.data.agentClient = "codex";
  $("mcpReveal").onclick();
  assert.equal($("mcpCode").textContent, [
    "[mcp_servers.mobile-runner]",
    'command = "C:\\\\bin\\\\mobile-runner.exe"',
    'args = ["mcp", "--join"]',
    'env = { MOBILE_STUDIO_URL = "http://127.0.0.1:5/#' + TOKEN + '" }',
  ].join("\n"));
  $("mcpReveal").onclick();
  assert.ok($("mcpCode").textContent.includes("#" + "•".repeat(12)));
  assert.equal(ui.prefsWrites.length, 0);
});

test("The command registry opens the same flows as the buttons", async () => {
  const ui = await studio(0, () => Response.json({}), prepared);
  const $ = ui.document.getElementById;
  for (const id of ["new-device", "new-android", "new-iphone", "new-pair", "create-android", "create-iphone",
    "connect-usb", "connect-appium", "attach-vphone", "boot-vphone", "start-x86sim", "start-isim",
    "setup", "agent", "rescan", "shortcuts"])
    assert.ok(ui.commands.has(id), id);
  for (const entry of ui.commands.values()) assert.ok(entry.label && typeof entry.run === "function");
  ui.runCommand("connect-usb");
  assert.equal($("newDialog").open, true);
  assert.equal($("addDialog").open, true);
  assert.equal($("fBackend").value, "attach_android");
  assert.equal($("submitAdd").textContent, "Connect");
  ui.runCommand("setup");
  assert.equal($("newDialog").open, false);
  assert.equal($("setupDialog").open, true);
  ui.runCommand("shortcuts");
  assert.equal($("keysDialog").open, true);
  assert.equal(ui.runCommand("missing"), undefined);
  assert.equal(ui.requests.length, 0);
});

// ------------------------------------------------------------ Milestone 4: command palette, shortcuts, device tabs
const twoDevices = () => [
  { target: "pixel-1", engine: "Android", profile: "Pixel_9", serial: "emulator-5554", detail: pixelDetail },
  { target: "iphone-1", engine: "x86Sim", profile: "qa", detail: "iOS · x86Sim · qa" },
];
// Arrays made inside the Studio context are copied ([...]) so deepEqual compares plain arrays.
const labels = (section) => [...section.items].map((item) => item.label);
// A keydown on the page body; `prevented` records preventDefault().
const press = (key, extra = {}) => ({ key, target: { tagName: "BODY" }, preventDefault() { this.prevented = true; }, ...extra });
// Palette rows rendered in #paletteList: groups hold a heading and then option rows.
const paletteRows = (list) => list.children.flatMap((group) => group.children.slice(1));
const deviceTabs = (tabs) => tabs.children.filter((tab) => tab.dataset.target);

test("The palette lists each device's own actions and ranks fuzzy matches, without asking the runner", async () => {
  const ui = await studio(0, () => Response.json({}), {}, twoDevices());
  const $ = ui.document.getElementById;
  let sections = ui.paletteSections("");
  assert.deepEqual([...sections].map((s) => s.key), ["Suggested", "Devices", "New device", "Test", "View", "Setup and agent", "Help"]);
  assert.deepEqual(labels(sections[0]), ["Run a test…", "Refresh all screens", "New device…"]);
  assert.deepEqual(labels(sections[1]), ["Go to Google Pixel 9", "Go to qa"]);
  assert.deepEqual([...sections[1].items].map((item) => [[...item.keys], item.sub]), [[["1"], "pixel-1"], [["2"], "iphone-1"]]);
  // Key 1 selects the first device: its actions follow Suggested, in menu order, with their shortcuts.
  ui.onShortcut(press("1"));
  sections = ui.paletteSections("");
  assert.equal(sections[1].key, "device:pixel-1");
  assert.equal(sections[1].title, "Google Pixel 9");
  assert.equal(sections[1].sub, "pixel-1");
  // I2-1: Reload app (Shift R) follows Run a test; Device logs and Copy agent prompt come after Pause.
  assert.deepEqual(labels(sections[1]).slice(0, 7),
    ["Focus this device", "Rename", "Copy agent ID", "Run a test on this device", "Reload app", "Refresh screen", "Pause"]);
  assert.deepEqual([...sections[1].items].slice(0, 3).map((item) => [...(item.keys || [])]), [["F"], ["F2"], []]);
  assert.equal(sections[1].items.at(-1).label, "Stop emulator");
  assert.equal(sections[1].items.at(-1).danger, true);
  // Letters in order from a word start, word initials, other words and accent-free spelling all match.
  sections = ui.paletteSections("rnm");
  assert.deepEqual([...sections].slice(0, 2).map((s) => [s.key, labels(s)[0]]),
    [["device:pixel-1", "Rename"], ["device:iphone-1", "Rename"]]);
  assert.equal(ui.paletteSections("gl")[0].items[0].label, "Grid layout");
  assert.deepEqual(labels(ui.paletteSections("screenshot")[0]), ["Refresh screen"]);
  assert.equal(ui.paletteSections("xyzzy").length, 0);
  const iphone = ui.cards.get("iphone-1");
  ui.setDisplayName(iphone.nameKey, "Équipe <b>東京</b>", iphone.defaultName());
  sections = ui.paletteSections("equipe");
  assert.equal(sections[0].items[0].label, "Go to Équipe <b>東京</b>");
  assert.equal(sections[1].key, "device:iphone-1");
  assert.equal(sections[1].items.at(-1).label, "Stop simulator");
  // Names are rendered as text nodes and <mark> text, never as markup.
  ui.openPalette("equipe");
  assert.equal($("paletteDialog").open, true);
  const row = paletteRows($("paletteList"))[0];
  assert.equal(row.children[1].children.map(text).join(""), "Go to Équipe <b>東京</b>");
  assert.equal(row.children[1].innerHTML, undefined);
  assert.equal(ui.requests.length, 0);
});

test("Unavailable palette commands say why, and Enter on them keeps the palette open", async () => {
  const empty = await studio(0, () => Response.json({}), {});
  const items = empty.paletteSections("").flatMap((s) => s.items);
  const why = (label) => items.find((item) => item.label === label).why;
  assert.equal(why("Run a test…"), "Start a device first");
  assert.equal(why("Refresh all screens"), "No device is running");
  assert.equal(why("Show the last result"), "No test has run yet");
  assert.equal(why("Rerun failed devices"), "No test has run yet");
  assert.equal(why("New device…"), "");
  assert.deepEqual(labels(empty.paletteSections("")[0]), ["New device…", "Open Setup", "Connect an AI agent"]);
  // T says the same instead of doing nothing.
  empty.onShortcut(press("t"));
  assert.equal(empty.document.getElementById("toast").textContent, "Start a device to run a test.");

  const ui = await studio(0, () => Response.json({}), {}, twoDevices().slice(0, 1));
  const $ = ui.document.getElementById;
  const c = ui.cards.get("pixel-1");
  c.setResult("running", "Testing");
  const section = ui.paletteSections("pixel").find((s) => s.key === "device:pixel-1");
  const reason = Object.fromEntries(section.items.map((item) => [item.label, item.why]));
  for (const label of ["Focus this device", "Rename", "Copy agent ID", "Device frame"]) assert.ok(!reason[label], label);
  for (const label of ["Pause", "Refresh screen", "Install from file…", "Stop emulator", "Run a test on this device"])
    assert.equal(reason[label], "A test is running on this device", label);
  ui.openPalette("pause");
  $("paletteInput").onkeydown(press("Enter"));
  assert.equal($("paletteDialog").open, true);
  assert.equal($("paletteStatus").textContent, "A test is running on this device.");
  assert.equal(ui.requests.length, 0);
});

test("Enter in the palette runs the device's own button: copy the agent ID, then pause and resume", async () => {
  const ui = await studio(0, () => Response.json({}), {}, twoDevices().slice(0, 1));
  const $ = ui.document.getElementById;
  ui.openPalette("copy agent");
  $("paletteInput").onkeydown(press("Enter"));
  await ui.tick();
  assert.equal($("paletteDialog").open, false);
  assert.equal(ui.clipboard.text, "pixel-1");
  ui.openPalette("pause");
  const enter = press("Enter");
  $("paletteInput").onkeydown(enter);
  assert.equal(enter.prevented, true);
  await ui.tick();
  assert.deepEqual(ui.requests.map((r) => [r.name, r.arguments]), [["pause_device", { target: "pixel-1" }]]);
  assert.deepEqual(labels(ui.paletteSections("resume")[0]), ["Resume"]);
  ui.openPalette("resume");
  $("paletteInput").onkeydown(press("Enter"));
  await ui.tick();
  assert.deepEqual(ui.requests.map((r) => r.name), ["pause_device", "resume_device"]);
});

test("Device tabs follow the selection and the names, and hide when no device is left", async () => {
  const sessions = twoDevices();
  const ui = await studio(0, () => Response.json({}), {}, sessions);
  const $ = ui.document.getElementById;
  const tabs = () => deviceTabs($("deviceTabs")).map((tab) => [tab.dataset.target, tab.children[1].textContent, tab.tabIndex]);
  assert.equal($("deviceTabs").hidden, false);
  assert.deepEqual(tabs(), [["pixel-1", "Google Pixel 9", 0], ["iphone-1", "qa", -1]]);
  assert.equal($("deviceTabs").children.at(-1).title, "New device");
  deviceTabs($("deviceTabs"))[1].onclick();
  assert.deepEqual(tabs().map((tab) => tab[2]), [-1, 0]);
  const c = ui.cards.get("iphone-1");
  await c.el.onkeydown({ key: "F2", target: c.el, preventDefault() {} });
  const [input] = c.el[".card-meta"].children.at(-1).children;
  input.value = "Caisse <b>東京</b>";
  input.onkeydown(renameKey("Enter"));
  assert.deepEqual(tabs()[1], ["iphone-1", "Caisse <b>東京</b>", 0]);
  sessions.length = 0;
  await ui.refresh();
  assert.equal(ui.cards.size, 0);
  assert.equal($("deviceTabs").hidden, true);
  assert.equal($("deviceTabs").children.length, 0);
  assert.equal(ui.requests.length, 0);
});

test("Single keys act outside fields and devices, Ctrl K works everywhere and Ctrl N is left to the browser", async () => {
  const ui = await studio(0, () => Response.json({}), prepared, twoDevices());
  const $ = ui.document.getElementById;
  const inCard = { tagName: "DIV", closest: (selector) => selector === ".card" ? {} : null };
  for (const ignored of [
    press("n", { ctrlKey: true }), press("n", { metaKey: true }), press("n", { target: { tagName: "INPUT" } }),
    press("n", { target: { tagName: "DIV", isContentEditable: true } }), press("n", { target: inCard }),
    press("n", { isComposing: true }), press("n", { altKey: true }),
  ]) {
    ui.onShortcut(ignored);
    assert.equal(ignored.prevented, undefined);
    assert.ok(!$("newDialog").open);
  }
  let e = press("n");
  ui.onShortcut(e);
  assert.equal(e.prevented, true);
  assert.equal($("newDialog").open, true);
  $("newDialog").close();
  ui.onShortcut(press("?"));
  assert.equal($("keysDialog").open, true);
  $("keysDialog").close();
  ui.onShortcut(press("2"));
  assert.deepEqual(deviceTabs($("deviceTabs")).map((tab) => tab.tabIndex), [-1, 0]);
  ui.onShortcut(press("9"));
  assert.deepEqual(deviceTabs($("deviceTabs")).map((tab) => tab.tabIndex), [-1, 0]);
  ui.onShortcut(press("f"));
  assert.equal($("grid").className, "grid spotlight");
  ui.onShortcut(press("F"));
  assert.equal($("grid").className, "grid");
  ui.onShortcut(press("f"));
  ui.onShortcut(press("g"));
  assert.equal($("grid").className, "grid");
  ui.onShortcut(press("t"));
  assert.equal($("matrixDialog").open, true);
  // Ctrl K from a focused device opens the palette; nothing is typed into the device.
  e = press("k", { ctrlKey: true, target: inCard });
  ui.onShortcut(e);
  assert.equal(e.prevented, true);
  assert.equal($("paletteDialog").open, true);
  assert.equal($("paletteInput").value, "");
  assert.equal(ui.requests.length, 0);
});
// ------------------------------------------------------------ Review fix pass (2026-12-14)
const group = ($, kind) => $("catalog").children.find((g) => g.dataset?.group === kind);
const rowNames = (g) => (g?.children || []).map((row) => row[".dev-name"].textContent);

test("Saved rows rename on double-click without starting, and a single click starts only after a pause", async () => {
  const ui = await studio(0, () => Response.json({}), prepared, [], { stored: {} });
  const $ = ui.document.getElementById;
  await ui.tick();
  const saved = (name) => group($, "saved").children.find((row) => row[".dev-name"].textContent === name);
  let row = saved("Pixel");
  // A double-click is two clicks and a dblclick: nothing may boot.
  row.onclick({ detail: 1, target: row });
  row.onclick({ detail: 2, target: row });
  row.ondblclick({ target: row });
  await ui.tick(2000);
  assert.equal(ui.requests.length, 0);
  const [input, hint] = row[".dev-meta"].children;
  assert.equal(input.value, "Pixel");
  assert.equal(hint.children.map(text).join(""), "Saved as Pixel");
  input.value = "Kasse 決済 <b>";
  input.onkeydown(renameKey("Enter"));
  // Stored under the stable AVD key, so the running card uses it later.
  assert.equal(ui.prefs.data.names["avd:Pixel"], "Kasse 決済 <b>");
  row = saved("Kasse 決済 <b>");
  assert.ok(row);
  // A single click waits for a possible second click, then starts the device.
  row.onclick({ detail: 1, target: row });
  await ui.tick(100);
  assert.equal(ui.requests.length, 0);
  await ui.tick(400);
  assert.equal(ui.requests.length, 1);
  assert.equal(ui.requests[0].name, "start_android");
  assert.deepEqual(ui.requests[0].arguments, { avd: "Pixel", target: "pixel-1" });
  // Enter and Space (a click with detail 0) start at once.
  saved("qa").onclick({ detail: 0, target: saved("qa")[".dev-main"] });
  await ui.tick();
  assert.equal(ui.requests[1].name, "start_ios");
  assert.deepEqual(ui.requests[1].arguments, { target: "iphone-1", x86sim: "qa" });
});

test("Start both shows each side as a Starting… row under Running, with its Start button disabled", async () => {
  let release;
  const ui = await studio(0, (req) => req.name === "start_pair"
    ? new Promise((resolve) => { release = () => resolve(pairResult()); })
    : Response.json({}), { ...prepared, vphone_launcher: true, vphone_vms: [{ name: "Main", path: "C:/phones/main" }] });
  const $ = ui.document.getElementById;
  await $("pairBtn").onclick();
  const done = $("pairForm").onsubmit(submit);
  await ui.tick();
  const running = group($, "running").children;
  assert.deepEqual(running.map((row) => [row[".dev-name"].textContent, row[".dev-ver"].textContent]),
    [["Pixel", "Starting…"], ["Main", "Starting…"]]);
  assert.deepEqual(running.map((row) => row[".row-actions"].children[0].disabled), [true, true]);
  assert.deepEqual(rowNames(group($, "saved")), ["qa"]);
  release();
  await done;
  assert.equal(group($, "running"), undefined);
  assert.deepEqual(rowNames(group($, "saved")), ["Pixel", "Main", "qa"]);
  assert.deepEqual(ui.requests.map((r) => r.name), ["start_pair"]);
});

test("The empty stage offers Android, vphone and x86Sim separately as well as a pair", async () => {
  const ui = await studio(0, () => Response.json({}), {
    ...prepared, avds: { ok: true, output: "Pixel\nPixel_2\nPixel_3\n" },
    vphone_launcher: true, vphone_vms: [{ name: "Main", path: "C:/phones/main" }],
  });
  const $ = ui.document.getElementById;
  await ui.tick();
  assert.deepEqual($("emptyQuick").children.map(rowTitle), ["Pixel", "Main", "qa", "Android and iPhone together"]);
  assert.match($("emptyQuick").children[1][".pick-sub"].textContent, /vphone/);
  assert.match($("emptyQuick").children[2][".pick-sub"].textContent, /x86Sim/);
  await $("emptyQuick").children[3].onclick();
  assert.equal($("newDialog").open, true);
  assert.equal($("pairDialog").open, true);
  assert.equal(ui.requests.length, 0);
});

test("Home opens the in-page x86Sim library before the first runtime, without a hub or automatic WSL scan", async () => {
  const devices = { ...prepared, x86sim_phone: null, vphone_launcher: true, vphone_vms: [{ name: "phone" }] };
  const ui = await studio(0, () => Response.json({ phones: [], runtimes: [], models: ["iPhone 17"] }), devices);
  const $ = ui.document.getElementById;
  assert.deepEqual($("emptyQuick").children.map(rowTitle),
    ["Pixel", "phone", "Apple simulators · x86Sim", "Android and iPhone together"]);
  assert.equal(ui.requests.length, 0);
  await $("emptyQuick").children[2].onclick();
  assert.equal($("x86Dialog").open, true);
  assert.equal(findNode($("x86View"), (e) => e.textContent === "Create device").disabled, true);
  assert.match(deepText($("x86View")), /Get runtimes/);
  assert.deepEqual(ui.requests.map((req) => req.name), ["list_x86sim"]);
  assert.equal(ui.fetches.some((req) => req.url === "/x86sim"), false);
  const other = await studio(0, pairResult, { ...devices, x86sim_configured: false });
  assert.deepEqual(other.document.getElementById("emptyQuick").children.map(rowTitle),
    ["Pixel", "phone", "Android and iPhone together"]);
});

test("Create an x86Sim from Home, reopen Studio and start that simulator next to a saved VM", async () => {
  const devices = { ...prepared, x86sim_phone: null, vphone_launcher: true, vphone_vms: [{ name: "phone" }] };
  const prefs = { stored: {}, patch: true };
  const catalog = { phones: [{ name: "Older", installed: true }], runtimes: ["iOS 27.1 (24A701)"], models: ["iPhone 17"] };
  const name = "iPhone 東京";
  const ui = await studio(0, (req) => {
    if (req.name === "list_x86sim") return Response.json(catalog);
    assert.equal(req.name, "create_x86sim");
    const row = { ...req.arguments, installed: true };
    catalog.phones.push(row);
    return Response.json(row);
  }, devices, [], prefs);
  const $ = ui.document.getElementById;
  await $("emptyQuick").children[2].onclick();
  findNode($("x86View"), (e) => e.tag === "label" && e.textContent === "Name").children[0].value = name;
  await findNode($("x86View"), (e) => e.textContent === "Create device").onclick();
  assert.equal(rowTitle($("emptyQuick").children[2]), name);
  assert.match(deepText($("x86View")), /Start in Studio/);
  await ui.tick(500);
  assert.deepEqual(prefs.stored, { lastX86Sim: name });
  const sessions = [];
  const reopened = await studio(0, (req) => {
    sessions.push({ target: req.arguments.target, engine: "x86Sim", profile: req.arguments.x86sim });
    return Response.json({});
  }, devices, sessions, prefs);
  const rows = reopened.document.getElementById("emptyQuick").children;
  assert.deepEqual(rows.map(rowTitle), ["Pixel", "phone", name, "Android and iPhone together"]);
  assert.equal(reopened.requests.length, 0);
  await rows[2].onclick();
  assert.deepEqual(reopened.requests.map((req) => req.name), ["start_ios"]);
  assert.deepEqual(reopened.requests[0].arguments, { target: "iphone-1", x86sim: name });
  assert.equal(reopened.cards.get("iphone-1").engine, "x86Sim");
});

test("A manual scan retires a remembered x86Sim if it has been deleted or lost its runtime", async () => {
  for (const phones of [[], [{ name: "Old", installed: false }]]) {
    const prefs = { stored: { lastX86Sim: "Old" }, patch: true };
    const ui = await studio(0, () => Response.json({ phones }), { ...prepared, x86sim_phone: null }, [], prefs);
    const $ = ui.document.getElementById;
    assert.equal(rowTitle($("emptyQuick").children[1]), "Old");
    await $("x86Library").onclick();
    assert.equal(rowTitle($("emptyQuick").children[1]), "Apple simulators · x86Sim");
    await ui.tick(500);
    assert.deepEqual(prefs.stored, {});
  }
});

test("Number keys select a typing device without typing the next keys into it", async () => {
  const ui = await studio(0, () => Response.json({}), {}, twoDevices());
  const pixel = ui.cards.get("pixel-1").el;
  const focused = [];
  pixel.focus = () => focused.push("card");
  pixel[".id-chip"].focus = () => focused.push("chip");
  ui.onShortcut(press("1"));
  // Android cards type every key they get, so the agent ID chip takes focus instead.
  assert.deepEqual(focused, ["chip"]);
  const inHead = { tagName: "BUTTON", closest: (s) => (s === ".card" || s === ".card-head, .card-tools" ? {} : null) };
  const e = press("2", { target: inHead });
  ui.onShortcut(e);
  assert.equal(e.prevented, true);
  assert.deepEqual(deviceTabs(ui.document.getElementById("deviceTabs")).map((tab) => tab.tabIndex), [-1, 0]);
  assert.equal(ui.requests.length, 0);
  // A focused typing screen keeps its keys; an iPhone VM screen never types,
  // so shortcuts still work there.
  const card = (typing) => ({ tagName: "ARTICLE", closest: (s) => (s === ".card" ? { classList: { contains: (c) => c === "typing" && typing } } : null) });
  const typed = press("n", { target: card(true) });
  ui.onShortcut(typed);
  assert.equal(typed.prevented, undefined);
  assert.ok(!ui.document.getElementById("newDialog").open);
  const iphone = press("n", { target: card(false) });
  ui.onShortcut(iphone);
  assert.equal(iphone.prevented, true);
  assert.equal(ui.document.getElementById("newDialog").open, true);
});

test("Single keys stay inside the docked panel, except ?", async () => {
  const ui = await studio(0, () => Response.json({}), prepared, twoDevices());
  const $ = ui.document.getElementById;
  const inPanel = { tagName: "BUTTON", closest: (s) => (s === "#inspector" ? {} : null) };
  for (const key of ["n", "t", "g", "f", "1"]) {
    const e = press(key, { target: inPanel });
    ui.onShortcut(e);
    assert.equal(e.prevented, undefined, key);
  }
  assert.equal($("newDialog").open, undefined);
  assert.equal($("matrixDialog").open, undefined);
  ui.onShortcut(press("?", { target: inPanel }));
  assert.equal($("keysDialog").open, true);
});

test("Result step rows keep the scenario's own step numbers, and the run is announced", async () => {
  const result = { ok: false, report: "r.json", results: [
    { target: "qa <build>", ok: false, failed_step: 3, tool: "wait_for", error: "timed out", duration_ms: 40,
      steps: [{ step: 1, tool: "wait_ready", ok: true, duration_ms: 10 }, { step: 3, tool: "wait_for", ok: false, duration_ms: 30 }] },
  ] };
  const ui = await studio(0, () => Response.json(result), {}, [{ engine: "Android", target: "qa <build>" }]);
  const $ = ui.document.getElementById;
  $("matrixBtn").onclick();
  $("matrixAndroidId").value = "org.demo";
  $("matrixExpected").value = "Count 1";
  await $("matrixForm").onsubmit(submit);
  const [row] = $("matrixRows").children;
  const steps = row.children.find((child) => child.className === "step-results").children;
  assert.deepEqual(steps.map((li) => li.children[0].textContent), ["1", "3"]);
  // Review 2 (R2-04): the summary line counts this device's steps and labels its total time;
  // the tool name is in the tooltip.
  assert.equal(row.children[0].children[1].textContent, "Step 3 of 3 · ran 40 ms");
  assert.match(row.children[0].children[1].title, /wait_for/);
  assert.match($("srStatus").textContent, /^Test finished\. 0 of 1 device passed/);
});

// ------------------------------------------------------------ I2-1: prefs merge, tools and craft pack
// A card's More menu item (or toolbar button) by its label.
const action = (c, label) => c.actions.find((a) => a.id.endsWith(":" + label))?.button;
const oneAndroid = () => twoDevices().slice(0, 1);
const cardNote = (c) => c.el[".card-note"].textContent;
// Objects made inside the Studio context, as plain objects of this one.
const plain = (value) => JSON.parse(JSON.stringify(value));

test("PATCH /prefs sends only this tab's changes and adopts the merged store it gets back", async () => {
  const p = { stored: { theme: "dark", future: { keep: true }, names: { "avd:Pixel_9": "Caisse" } }, patch: true };
  const ui = await studio(0, () => Response.json({}), {}, oneAndroid(), p);
  const c = ui.cards.get("pixel-1");
  // Another tab switches the theme and names another device meanwhile.
  p.stored = { ...p.stored, theme: "light", names: { ...p.stored.names, "x86sim:qa": "QA" } };
  ui.setDisplayName(c.nameKey, "Kasse", c.defaultName());
  await ui.tick(400);
  assert.equal(ui.prefsPatches.length, 1);
  assert.equal(ui.prefsPatches[0].headers["X-Mobile-Token"], TOKEN); // OWNER-1: was "test"
  assert.deepEqual(ui.prefsPatches[0].body, { names: { "avd:Pixel_9": "Kasse" } });
  assert.equal(ui.prefsWrites.length, 0);
  // The reply is the merged store: the other tab's values arrive and this tab's stay.
  assert.equal(ui.prefs.data.theme, "light");
  assert.equal(ui.theme["data-theme"], "light");
  assert.deepEqual(plain(ui.prefs.data.names), { "avd:Pixel_9": "Kasse", "x86sim:qa": "QA" });
  // Back to the default name: null deletes that one entry.
  ui.setDisplayName(c.nameKey, c.defaultName(), c.defaultName());
  await ui.tick(400);
  assert.deepEqual(ui.prefsPatches[1].body, { names: { "avd:Pixel_9": null } });
  assert.deepEqual(p.stored, { theme: "light", future: { keep: true }, names: { "x86sim:qa": "QA" } });
  assert.equal(ui.requests.length, 0);
});

test("Without PATCH, prefs fall back to PUT for good; a 500 is retried with the next change and a 400 is dropped", async () => {
  // 405: a runner from before PATCH gets the whole object with PUT, now and from then on.
  let ui = await studio(0, () => Response.json({}), {}, oneAndroid(), { stored: { theme: "dark" } });
  ui.runCommand("density-compact");
  await ui.tick(400);
  assert.deepEqual(ui.prefsPatches.map((x) => x.body), [{ density: "compact" }]);
  assert.deepEqual(ui.prefsWrites.map((x) => x.body), [{ theme: "dark", names: {}, density: "compact" }]);
  ui.runCommand("density-comfortable");
  await ui.tick(400);
  assert.equal(ui.prefsPatches.length, 1);
  assert.equal(ui.prefsWrites.length, 2);
  assert.equal(ui.prefsWrites[1].body.density, "comfortable");

  // 500: kept and sent again with the next change, never on a timer of its own.
  const failing = { stored: {}, patch: true, patchStatus: 500 };
  ui = await studio(0, () => Response.json({}), {}, oneAndroid(), failing);
  let c = ui.cards.get("pixel-1");
  ui.runCommand("density-compact");
  await ui.tick(5000);
  assert.equal(ui.prefsPatches.length, 1);
  delete failing.patchStatus;
  ui.setDisplayName(c.nameKey, "Kasse", c.defaultName());
  await ui.tick(400);
  assert.deepEqual(ui.prefsPatches[1].body, { density: "compact", names: { "avd:Pixel_9": "Kasse" } });
  assert.deepEqual(failing.stored, { density: "compact", names: { "avd:Pixel_9": "Kasse" } });

  // 400: the runner refused these keys; they are not sent again.
  const refused = { stored: {}, patch: true, patchStatus: 400 };
  ui = await studio(0, () => Response.json({}), {}, oneAndroid(), refused);
  c = ui.cards.get("pixel-1");
  ui.runCommand("density-compact");
  await ui.tick(400);
  delete refused.patchStatus;
  ui.setDisplayName(c.nameKey, "Kasse", c.defaultName());
  await ui.tick(400);
  assert.deepEqual(ui.prefsPatches.map((x) => x.body), [{ density: "compact" }, { names: { "avd:Pixel_9": "Kasse" } }]);
  assert.equal(ui.prefsWrites.length, 0);
});

test("Density comes from prefs, changes from the palette and is saved once; an unknown value is dropped", async () => {
  let ui = await studio(0, () => Response.json({}), {}, [], { stored: { density: "compact" }, patch: true });
  let $ = ui.document.getElementById;
  assert.equal($("app").dataset.density, "compact");
  ui.runCommand("density-comfortable");
  assert.equal($("app").dataset.density, "comfortable");
  ui.runCommand("density-comfortable");
  await ui.tick(400);
  assert.deepEqual(ui.prefsPatches.map((x) => x.body), [{ density: "comfortable" }]);
  ui = await studio(0, () => Response.json({}), {}, [], { stored: { density: "huge" }, patch: true });
  $ = ui.document.getElementById;
  assert.equal($("app").dataset.density, "comfortable");
  assert.equal(ui.prefs.data.density, undefined);
  await ui.tick(1000);
  assert.equal(ui.prefsPatches.length, 0);
});

test("Reload app asks once for the build, keeps it per device and Shift R reloads without asking", async () => {
  const ui = await studio(0, () => Response.json({}), {}, oneAndroid(), { stored: {}, patch: true });
  const $ = ui.document.getElementById;
  const c = ui.cards.get("pixel-1");
  const reloads = () => ui.requests.filter((r) => r.name === "reload_app").map((r) => r.arguments);
  const build = "C:\\builds\\app-debug.apk";
  action(c, "Reload app").onclick();
  assert.equal($("promptDialog").open, true);
  assert.equal($("promptTitle").textContent, "Reload app");
  assert.equal($("promptLabel").textContent, "Local APK path");
  assert.equal($("promptField2").hidden, false);
  assert.equal($("promptInput2").required, true);
  assert.equal($("promptLabel2").textContent, "Android package");
  assert.equal($("promptSubmit").textContent, "Reload");
  // Both fields are needed: a blank package sends nothing.
  $("promptInput").value = build;
  $("promptInput2").value = " ";
  await $("promptForm").onsubmit(submit);
  assert.equal(reloads().length, 0);
  action(c, "Reload app").onclick();
  $("promptInput").value = build;
  $("promptInput2").value = "org.demo";
  await $("promptForm").onsubmit(submit);
  assert.deepEqual(reloads(), [{ path: build, id: "org.demo", target: "pixel-1" }]);
  assert.equal(cardNote(c), "Reloaded org.demo.");
  assert.deepEqual(plain(ui.prefs.data.lastApp), { "avd:Pixel_9": { path: build, id: "org.demo" } });
  await ui.tick(400);
  assert.deepEqual(ui.prefsPatches.map((x) => x.body), [{ lastApp: { "avd:Pixel_9": { path: build, id: "org.demo" } } }]);
  // Shift R reloads the known build at once.
  ui.onShortcut(press("1"));
  const e = press("R", { shiftKey: true });
  ui.onShortcut(e);
  assert.equal(e.prevented, true);
  await ui.tick();
  assert.equal($("promptDialog").open, false);
  assert.equal(reloads().length, 2);
  // A new build installed from a path is not paired with a package until it is launched:
  // Reload asks again, prefilled.
  action(c, "Install from path…").onclick();
  assert.equal($("promptField2").hidden, true);
  $("promptInput").value = "C:\\builds\\app-2.apk";
  await $("promptForm").onsubmit(submit);
  ui.onShortcut(press("R", { shiftKey: true }));
  assert.equal($("promptDialog").open, true);
  assert.equal($("promptInput").value, "C:\\builds\\app-2.apk");
  assert.equal($("promptInput2").value, "org.demo");
  assert.equal(reloads().length, 2);
  $("promptDialog").close();
  // Launching it pairs the two, and that pair is kept.
  action(c, "Launch app").onclick();
  $("promptInput").value = "org.demo";
  await $("promptForm").onsubmit(submit);
  assert.deepEqual(plain(ui.prefs.data.lastApp), { "avd:Pixel_9": { path: "C:\\builds\\app-2.apk", id: "org.demo" } });
});

test("Device logs show the latest lines as text, filter and copy them, and need a process on an iPhone VM", async () => {
  const log = "I/Activity: start <img src=x onerror=alert(1)>\nE/App: crash in Équipe\nI/Other: fine\n";
  const ui = await studio(0, (req) => (req.name === "device_logs" ? Response.json({ engine: "Android", log }) : Response.json({})), {}, [
    ...oneAndroid(), { target: "vm-1", engine: "vphone", profile: "C:/vms/main" },
  ]);
  const $ = ui.document.getElementById;
  const reads = () => ui.requests.filter((r) => r.name === "device_logs").map((r) => r.arguments);
  await action(ui.cards.get("pixel-1"), "Device logs").onclick();
  assert.equal($("logsDialog").open, true);
  assert.equal($("logsTarget").textContent, "pixel-1");
  assert.equal($("logsProcessField").hidden, true);
  assert.deepEqual(reads(), [{ target: "pixel-1", lines: 80 }]);
  assert.deepEqual($("logsBox").children.map(text), ["I/Activity: start <img src=x onerror=alert(1)>", "E/App: crash in Équipe", "I/Other: fine"]);
  assert.ok($("logsBox").children.every((row) => row.innerHTML === undefined));
  assert.match($("logsStatus").textContent, /^3 lines/);
  // The filter ignores case and accents, and Copy takes the matching lines only.
  $("logsFilter").value = "equipe";
  $("logsFilter").oninput();
  assert.deepEqual($("logsBox").children.map(text), ["E/App: crash in Équipe"]);
  assert.equal($("logsStatus").textContent, "1 of 3 lines match");
  await $("logsCopy").onclick();
  assert.equal(ui.clipboard.text, "E/App: crash in Équipe");
  $("logsFilter").value = "nothing";
  $("logsFilter").oninput();
  assert.equal($("logsEmpty").hidden, false);
  assert.equal($("logsEmpty").textContent, "No line contains “nothing”.");
  assert.equal($("logsCopy").disabled, true);
  // Escape clears the filter before it may close the panel.
  const esc = { key: "Escape", preventDefault() {}, stopPropagation() { this.stopped = true; } };
  $("logsFilter").onkeydown(esc);
  assert.equal(esc.stopped, true);
  assert.equal($("logsBox").children.length, 3);
  // An iPhone VM samples one app process: nothing is read until it is named.
  await action(ui.cards.get("vm-1"), "Device logs").onclick();
  assert.equal($("logsProcessField").hidden, false);
  assert.equal($("logsStatus").textContent, "Enter the app's process name, then press Enter.");
  assert.equal(reads().length, 1);
  $("logsProcess").value = "SpringBoard";
  $("logsProcess").onkeydown({ key: "Enter", preventDefault() {} });
  await ui.tick();
  assert.deepEqual(reads()[1], { target: "vm-1", lines: 80, process: "SpringBoard" });
});

test("Trim background services runs only after the confirm sheet, and never on a temporary iPhone VM", async () => {
  const ui = await studio(0, (req) => (req.name === "vphone_trim_services"
    ? Response.json({ disabled: 137, already_disabled: 0, reboot_required: true }) : Response.json({})), {}, [
    { target: "vm-1", engine: "vphone", profile: "C:/vms/main" },
    { target: "vm-2", engine: "vphone", profile: "C:/vms/main", disposable: true },
  ]);
  const $ = ui.document.getElementById;
  const trims = () => ui.requests.filter((r) => r.name === "vphone_trim_services").map((r) => r.arguments);
  assert.equal(action(ui.cards.get("vm-2"), "Trim background services…"), undefined);
  const c = ui.cards.get("vm-1");
  action(c, "Trim background services…").onclick();
  assert.equal($("confirmDialog").open, true);
  assert.equal($("confirmTitle").textContent, "Trim background services?");
  assert.equal($("confirmSubmit").textContent, "Trim services");
  assert.match($("confirmText").children[1].textContent, /Studio cannot turn the services back on/);
  $("cancelConfirm").onclick();
  assert.equal($("confirmDialog").open, false);
  await ui.tick();
  assert.equal(trims().length, 0);
  action(c, "Trim background services…").onclick();
  await $("confirmForm").onsubmit(submit);
  assert.deepEqual(trims(), [{ target: "vm-1" }]);
  assert.equal(cardNote(c), "137 services turned off. Restart the VM to apply.");
});

test("The smoke test waits for each running device with a screenshot saved; two results get a step grid and an agent prompt", async () => {
  const secret = "0123456789abcdef".repeat(3);
  const result = { ok: false, report: "C:/runs/report.json", results: [
    { target: "pixel-1", ok: true, completed: 1, duration_ms: 900,
      steps: [{ step: 1, tool: "wait_ready", ok: true, duration_ms: 900 }], evidence: { screenshot: "C:/runs/pixel-1.png" } },
    { target: "iphone-1", ok: false, failed_step: 1, tool: "wait_ready", duration_ms: 60000,
      error: "not ready after 60 s (http://127.0.0.1:5/#abcdefghijklmnop, key " + secret + ")",
      steps: [{ step: 1, tool: "wait_ready", ok: false, duration_ms: 60000 }], evidence: { screenshot: "C:/runs/iphone-1.png" } },
  ] };
  const ui = await studio(0, (req) => (req.name === "run_matrix" ? Response.json(result) : Response.json({})), {}, twoDevices());
  const $ = ui.document.getElementById;
  assert.equal($("smokeTest").disabled, false);
  assert.match($("smokeHint").textContent, /^Checks that the 2 running devices are ready and saves a screenshot of each\./);
  await $("smokeTest").onclick();
  assert.deepEqual(ui.requests.filter((r) => r.name === "run_matrix").map((r) => r.arguments), [{
    targets: ["pixel-1", "iphone-1"], steps: [{ name: "wait_ready", arguments: { timeout_ms: 60000 } }],
    evidence: { when: "always", logs: false },
  }]);
  // Step × device grid: a header per device, a cell per step.
  assert.equal($("matrixGrid").hidden, false);
  const [, head, body] = $("matrixGrid").children[0].children;
  // Review 2 (R2-14): headers are the short agent IDs; the device name is in the tooltip.
  assert.deepEqual(head.children[0].children.slice(1).map((th) => [th.children[0].className, th.children[0].textContent]),
    [["sg-dev ok", "pixel-1"], ["sg-dev fail", "iphone-1"]]);
  assert.match(head.children[0].children[2].children[0].title, /^qa · iphone-1 · failed/);
  assert.deepEqual(body.children.map((tr) => tr.children.slice(1).map((td) => [td.className, td.children[1].textContent])),
    [[["sg-cell ok", "Passed"], ["sg-cell fail", "Failed"]]]);
  // The failed device's agent prompt says what failed, with secrets masked.
  const failed = $("matrixRows").children[0];
  assert.equal(failed.dataset.target, "iphone-1");
  const box = failed.children.find((child) => child.className === "result-actions");
  await box.children.find((b) => b.textContent === "Copy agent prompt").onclick();
  const brief = ui.clipboard.text;
  assert.match(brief, /^Use the mobile-runner MCP tools with target "iphone-1" \(qa, /);
  assert.match(brief, /\nTest: Smoke test · device ready, screenshot saved\n/);
  assert.match(brief, /\nFailed step: 1 of 1 · /);
  assert.match(brief, /\nError: not ready after 60 s /);
  assert.match(brief, /\nReport: C:\/runs\/report\.json\n/);
  assert.match(brief, /\nScreenshot: C:\/runs\/iphone-1\.png\n/);
  assert.ok(!brief.includes(secret) && !brief.includes("abcdefghijklmnop"));
  // Review 3 (C11): the result row, Copy error and the raw JSON are masked the same way.
  for (const shown of [deepText(failed), $("matrixRawResult").textContent])
    assert.ok(!shown.includes(secret) && !shown.includes("abcdefghijklmnop"));
  await findNode(failed, (n) => n.title === "Copy error").onclick();
  assert.equal(ui.clipboard.text, "not ready after 60 s (http://127.0.0.1:5/#••••••••••••, key ••••••••••••)");
  // From the card menu: the same brief for the failed device, a plain one for the other.
  await action(ui.cards.get("iphone-1"), "Copy agent prompt").onclick();
  assert.equal(ui.clipboard.text, brief);
  const pixel = ui.cards.get("pixel-1");
  await action(pixel, "Copy agent prompt").onclick();
  assert.match(ui.clipboard.text, /^Use the mobile-runner MCP tools with target "pixel-1" \(Google Pixel 9, Android[^)]*\)\.\nTake a screenshot of it, read the screen and tell me what you see\.$/);
  assert.equal(cardNote(pixel), "Agent prompt copied. Paste it into your AI agent.");

  // One device: no grid.
  const single = await studio(0, (req) => (req.name === "run_matrix"
    ? Response.json({ ok: true, results: [result.results[0]] }) : Response.json({})), {}, oneAndroid());
  assert.match(single.document.getElementById("smokeHint").textContent, /^Checks that the running device is ready/);
  await single.document.getElementById("smokeTest").onclick();
  assert.equal(single.document.getElementById("matrixGrid").hidden, true);
});

test("The Setup badge counts a failed check as one to fix until the check passes", async () => {
  let ready = false;
  const ui = await studio(0, (req) => (req.name === "check_x86sim"
    ? Response.json({ ready, checks: [{ level: ready ? "ok" : "fail", name: "WSL 2", detail: "WSL is off." }], phones: [] })
    : Response.json({})), prepared);
  const $ = ui.document.getElementById;
  await ui.tick();
  const badge = () => [$("setupBadge").className, $("setupBadge").textContent];
  assert.deepEqual(badge(), ["badge ok", "Ready"]);
  await $("x86simCheck").children[0].onclick();
  assert.deepEqual(badge(), ["badge warn", "1 to fix"]);
  $("setupBtn").onclick();
  await ui.tick();
  assert.equal($("rowX86sim").dataset.state, "attention");
  assert.equal($("subX86sim").textContent, "The last requirements check found a problem. Check again after fixing it.");
  ready = true;
  await $("x86simCheck").children[0].onclick();
  assert.deepEqual(badge(), ["badge ok", "Ready"]);
  assert.equal($("rowX86sim").dataset.state, "ready");
});

test("The palette renames a saved device in its sidebar row, listed only when searching", async () => {
  const ui = await studio(0, () => Response.json({}), prepared, [], { stored: {} });
  const $ = ui.document.getElementById;
  await ui.tick();
  const items = (query) => ui.paletteSections(query).flatMap((s) => [...s.items]);
  assert.ok(!items("").some((item) => item.label.startsWith("Rename ")));
  const found = items("pixel").map((item) => item.label);
  assert.ok(found.includes("Rename Pixel"));
  // Starting stays the first answer for a device's name.
  assert.ok(found.findIndex((label) => label.endsWith(" Pixel") && !label.startsWith("Rename")) < found.indexOf("Rename Pixel"));
  $("search").value = "qa";
  items("rename pixel").find((item) => item.label === "Rename Pixel").run();
  assert.equal($("search").value, "");
  const row = group($, "saved").children.find((r) => r[".dev-name"].textContent === "Pixel");
  const [input] = row[".dev-meta"].children;
  assert.equal(input.value, "Pixel");
  input.value = "Kasse";
  input.onkeydown(renameKey("Enter"));
  assert.equal(ui.prefs.data.names["avd:Pixel"], "Kasse");
  assert.equal(ui.requests.length, 0);
});

test("A sidebar row selects its device without switching to Focus, and F focuses the selected device", async () => {
  const ui = await studio(0, () => Response.json({}), prepared, twoDevices());
  const $ = ui.document.getElementById;
  await ui.tick();
  const rows = group($, "running").children;
  assert.deepEqual(rowNames(group($, "running")), ["Google Pixel 9", "qa"]);
  rows[1].onclick({ target: rows[1] });
  assert.equal($("grid").className, "grid");
  assert.deepEqual(deviceTabs($("deviceTabs")).map((tab) => tab.tabIndex), [-1, 0]);
  ui.onShortcut(press("f"));
  assert.equal($("grid").className, "grid spotlight");
  // In Focus, a row click moves the spotlight and keeps Focus.
  rows[0].onclick({ target: rows[0] });
  assert.equal($("grid").className, "grid spotlight");
  assert.deepEqual(deviceTabs($("deviceTabs")).map((tab) => tab.tabIndex), [0, -1]);
  assert.equal(ui.requests.length, 0);
});

test("Dragged files light up only the devices that install them, and a wrong file is refused before upload", async () => {
  const ui = await studio(0, () => Response.json({}), {}, [
    ...oneAndroid(), { target: "vm-1", engine: "vphone", profile: "C:/vms/main" }, twoDevices()[1],
  ]);
  const $ = ui.document.getElementById;
  const apk = "application/vnd.android.package-archive";
  const files = (type) => ({ types: ["Files"], items: [{ kind: "file", type }] });
  assert.equal(ui.dragKind(undefined), "");
  assert.equal(ui.dragKind({ types: ["text/plain"], items: [] }), "");
  assert.equal(ui.dragKind(files(apk)), "apk");
  assert.equal(ui.dragKind(files("application/x-itunes-ipa")), "ipa");
  assert.equal(ui.dragKind(files("")), "any");
  const over = (target, type) => {
    const e = { dataTransfer: files(type), preventDefault() { this.prevented = true; } };
    ui.cards.get(target).el.ondragover(e);
    return !!e.prevented;
  };
  assert.deepEqual(["pixel-1", "vm-1", "iphone-1"].map((t) => over(t, apk)), [true, false, false]);
  assert.deepEqual(["pixel-1", "vm-1", "iphone-1"].map((t) => over(t, "")), [true, true, false]);
  // The page marks the drag for the CSS and forgets it once dragover stops.
  ui.setDragKind("apk");
  assert.equal($("app").dataset.drag, "apk");
  await ui.tick(400);
  assert.equal($("app").dataset.drag, undefined);
  // An .ipa dropped on Android is refused with the reason; nothing is uploaded.
  ui.setDragKind("any");
  const pixel = ui.cards.get("pixel-1");
  await pixel.el.ondrop({ preventDefault() {}, dataTransfer: { files: [{ name: "Demo.IPA" }] } });
  assert.equal($("app").dataset.drag, undefined);
  assert.equal(cardNote(pixel), "An .ipa installs on an iPhone VM only. Drop an .apk file to install it on this Android device.");
  assert.equal(pixel.el[".card-note"].className, "card-note show err");
  const iphone = ui.cards.get("iphone-1");
  await iphone.el.ondrop({ preventDefault() {}, dataTransfer: { files: [{ name: "Demo.ipa" }] } });
  assert.equal(cardNote(iphone), "Dropping a file installs it on Android and iPhone VM screens only.");
  assert.equal(ui.requests.length, 0);
});

test("Copying the agent ID turns the chip into a check and announces it, with no note over the screen", async () => {
  const ui = await studio(0, () => Response.json({}), {}, oneAndroid());
  const c = ui.cards.get("pixel-1");
  const chip = c.el[".id-chip"];
  const changes = [];
  chip.classList = { add: (name) => changes.push("+" + name), remove: (name) => changes.push("-" + name), toggle() {} };
  await chip.onclick();
  assert.equal(ui.clipboard.text, "pixel-1");
  assert.ok(!cardNote(c));
  assert.equal(ui.document.getElementById("srStatus").textContent, "Agent ID pixel-1 copied.");
  await ui.tick(1500);
  assert.deepEqual(changes, ["+copied", "-copied"]);
});

// ------------------------------------------------------------ I2-2: agent activity, presence and manual control
const AGENT = "mcp:Claude Code";
// One GET /activity event as the runner sends it (BACKEND-API.md).
const agentEvent = (id, more = {}) => ({
  id, ts_ms: 10_000 + id, actor: AGENT, target: "pixel-1", tool: "tap", summary: "Tap at 100, 200",
  x: 100, y: 200, ok: true, duration_ms: 40, ...more,
});
const feed = (events, next, more = {}) => ({ events, next, truncated: false, agents: [], running: [], now_ms: 20_000, ...more });
const connected = { agents: [{ actor: AGENT, last_seen_ms: 19_000, calls: 3 }] };
// A runner with the activity feed. Replies are served in order and the last one repeats;
// GET and POST /control keep a held list the way the runner does.
function agentRunner(replies, held = []) {
  const runner = {
    replies, held, urls: [],
    activity(url) {
      runner.urls.push(url);
      return runner.replies.length > 1 ? runner.replies.shift() : runner.replies[0];
    },
    control(method, body) {
      if (method === "POST") {
        runner.held = runner.held.filter((h) => h.target !== body.target);
        if (body.owner === "human")
          runner.held.push({ target: body.target, since_ms: 20_000, expires_ms: 20_000 + 30 * 60_000 });
        return { ok: true, target: body.target, owner: body.owner, held: runner.held };
      }
      return { held: runner.held };
    },
  };
  return runner;
}
const idsOf = (ui) => [...ui.activity.events].map((e) => e.id);
const posts = (ui) => ui.feedRequests.filter(([method]) => method === "POST").map(([, , body]) => body);
// The Activity list as lines: "# heading", "--- gap" or "<row classes>: summary | meta".
const activityLines = (list) => list.children.map((node) =>
  node.className === "act-group" ? "# " + node.children.map(text).join(" · ")
    : node.className === "activity-gap" ? "--- " + node.textContent
      : node.className + ": " + node.children[1].children[0].children[0].textContent + " | " +
        node.children[1].children[1].children.map(text).join(" · "));

test("Agent activity follows the since cursor, drops repeats, marks gaps, keeps 200 and starts over after a restart", async () => {
  const runner = agentRunner([
    feed([agentEvent(1), agentEvent(2), agentEvent(3)], 3),
    feed([agentEvent(3, { summary: "Repeated" }), agentEvent(4)], 4),
    feed([agentEvent(10), agentEvent(9)], 10, { truncated: true }),
    feed([agentEvent(1, { summary: "After restart" })], 1),
  ]);
  const ui = await studio(0, () => Response.json({}), {}, [], {}, { activity: runner.activity });
  await ui.tick();
  assert.deepEqual(runner.urls, ["/activity?since=0&limit=200"]);
  assert.deepEqual(idsOf(ui), [1, 2, 3]);
  // No agent connected: the feed is read every 2 s, with sessions, headers only.
  await ui.tick(2000);
  assert.equal(runner.urls[1], "/activity?since=3&limit=200");
  assert.deepEqual(idsOf(ui), [1, 2, 3, 4]);
  assert.equal(ui.activity.events[2].summary, "Tap at 100, 200");
  assert.deepEqual(ui.feedRequests.map(([method, , body]) => [method, body]), [["GET", undefined], ["GET", undefined]]);
  // truncated: activity is missing below the oldest new event.
  await ui.tick(2000);
  assert.equal(runner.urls[2], "/activity?since=4&limit=200");
  assert.deepEqual(idsOf(ui), [1, 2, 3, 4, 9, 10]);
  assert.deepEqual([...ui.activity.gaps], [9]);
  // A `next` below the cursor: Studio restarted, so the feed starts over.
  await ui.tick(2000);
  assert.equal(runner.urls[3], "/activity?since=10&limit=200");
  assert.deepEqual(idsOf(ui), [1]);
  assert.equal(ui.activity.events[0].summary, "After restart");
  assert.equal(ui.activity.gaps.size, 0);
  assert.equal(ui.activity.since, 1);
  // The page keeps the latest 200 calls and marks the cut.
  const fresh = ui.mergeActivity(feed(Array.from({ length: 250 }, (_, n) => agentEvent(n + 2)), 251));
  assert.equal(fresh.length, 250);
  assert.equal(ui.activity.events.length, 200);
  assert.deepEqual([idsOf(ui)[0], idsOf(ui).at(-1)], [52, 251]);
  assert.deepEqual([...ui.activity.gaps], [52]);
  // Fields are checked one by one: no id, no event; text is capped; coordinates must be pixels.
  const kept = ui.mergeActivity(feed([{ id: "300" }, null, { id: 0 }, agentEvent(300, {
    actor: 5, summary: "x".repeat(500), x: -1, y: 70_000, x2: 1.5, duration_ms: "slow", blocked: "yes",
  })], 300));
  assert.deepEqual([...kept].map((e) => [e.id, e.actor, e.summary.length, e.x, e.y, e.x2, e.ms, e.blocked]),
    [[300, "agent", 200, null, null, null, 0, false]]);
  assert.deepEqual([AGENT, "mcp", "run", "agent", "studio", "mcp:", ""].map(ui.actorName),
    ["Claude Code", "AI agent", "Test scenario", "Unknown agent", "You", "mcp:", "Unknown agent"]);
});

test("Activity polling backs off on errors up to 30 s and stops while the page is hidden", async () => {
  let fail = true;
  const ui = await studio(0, () => Response.json({}), {}, [], {}, {
    activity: () => fail ? new Response("busy", { status: 500 }) : feed([], 0),
  });
  const $ = ui.document.getElementById;
  await ui.tick(60_000);
  assert.deepEqual(ui.feedRequests.map((r) => r[3]), [0, 4000, 12_000, 28_000, 58_000]);
  assert.equal(ui.activity.supported, null);
  assert.equal($("activityStatus").textContent, "Couldn't refresh the activity. Trying again…");
  fail = false;
  await ui.tick(28_000);
  assert.deepEqual(ui.feedRequests.map((r) => r[3]).slice(5), [88_000]);
  assert.equal(ui.activity.supported, true);
  await ui.tick(2000);
  assert.deepEqual(ui.feedRequests.map((r) => r[3]).slice(5), [88_000, 90_000]);
  // Hidden: the next turn reads nothing and nothing is scheduled until the page shows again.
  ui.document.hidden = true;
  await ui.tick(30_000);
  assert.equal(ui.feedRequests.length, 7);
  ui.document.hidden = false;
  ui.fire("visibilitychange");
  await ui.tick();
  assert.deepEqual(ui.feedRequests.map((r) => r[3]).slice(7), [120_000]);
});

test("A runner without /activity gets one request, then no agent UI, polling or control", async () => {
  const ui = await studio(0, () => Response.json({}), {}, oneAndroid());
  const $ = ui.document.getElementById;
  await ui.tick(60_000);
  ui.fire("visibilitychange");
  await ui.tick(60_000);
  assert.deepEqual(ui.feedRequests.map(([method, url]) => [method, url]), [["GET", "/activity?since=0&limit=200"]]);
  assert.equal(ui.activity.supported, false);
  assert.equal($("mcpLabel").textContent, "Ready to connect");
  assert.equal($("mcpLabel").dataset.agentStatus, "ready");
  assert.equal($("mcpRowLabel").textContent, "Connect an AI agent");
  assert.equal($("agentTabs").hidden, true);
  const c = ui.cards.get("pixel-1");
  assert.equal(c.el[".agent-banner"].hidden, true);
  assert.equal(c.el[".held-strip"].hidden, true);
  assert.equal(action(c, "Take over").hidden, true);
  assert.equal(action(c, "Hand back").hidden, true);
  const everything = [...ui.paletteSections("")].flatMap(labels);
  assert.ok(everything.includes("Connect an AI agent"));
  assert.ok(!everything.includes("Show agent activity"));
  assert.ok(![...ui.paletteSections("take over")].flatMap(labels).includes("Take over"));
  // Asking for the Activity tab opens Connect, with no extra request.
  await ui.showMcpModal("activity");
  assert.equal($("mcpDialog").dataset.tab, "connect");
  assert.equal($("activityView").hidden, true);
  assert.equal($("connectView").hidden, false);
  await ui.tick(10_000);
  assert.equal(ui.feedRequests.length, 1);
  // A runner with /activity but no /control: Take over says why and goes away.
  const running = { actor: AGENT, target: "pixel-1", tool: "tap", summary: "Tap at 1, 2", since_ms: 19_500 };
  const newer = await studio(0, () => Response.json({}), {}, oneAndroid(), {}, {
    activity: () => feed([], 0, { ...connected, running: [running] }),
  });
  const card = newer.cards.get("pixel-1");
  assert.equal(card.el[".agent-banner"].hidden, false);
  await card.el[".agent-banner"][".take-over"].onclick();
  assert.deepEqual(posts(newer), [{ target: "pixel-1", owner: "human" }]);
  assert.equal(newer.document.getElementById("toast").textContent,
    "This runner can't pause agents on a device. Update mobile-runner to use Take over.");
  assert.equal(newer.holds.size, 0);
  assert.equal(card.el[".agent-banner"][".take-over"].hidden, true);
  assert.equal(action(card, "Take over").hidden, true);
  await newer.tick(10_000);
  assert.ok(!newer.feedRequests.some(([method, url]) => method === "GET" && url === "/control"));
});

test("A running agent call shows its banner; Take over and Hand back post the owner and the runner's holds win", async () => {
  const sessions = oneAndroid();
  const running = { actor: AGENT, target: "pixel-1", tool: "tap_element", summary: 'Tap "Increment"', since_ms: 19_500 };
  const runner = agentRunner([feed([], 0, { ...connected, running: [running] })]);
  const ui = await studio(0, () => Response.json({}), {}, sessions, {}, runner);
  const $ = ui.document.getElementById;
  const c = ui.cards.get("pixel-1");
  const banner = c.el[".agent-banner"], strip = c.el[".held-strip"];
  assert.equal($("mcpLabel").textContent, "Connected · Claude Code");
  assert.equal($("mcpLabel").dataset.agentStatus, "working");
  assert.equal($("mcpRowLabel").textContent, "AI agent");
  assert.match($("copyMcp").title, /^Claude Code · last seen just now\n/);
  assert.equal(banner.hidden, false);
  assert.equal(banner[".presence-who"].textContent, "Claude Code");
  // Review 2 (R2-19, R2-25): runner labels are shown with Studio's curly quotes, and the
  // banner keeps the agent ID (its chip, and first in the tooltip).
  assert.equal(banner[".presence-what"].textContent, "Tap “Increment”");
  assert.equal(banner[".presence-id"].textContent, "pixel-1");
  assert.equal(banner[".presence-verb"].textContent, " is using this device: ");
  assert.equal(banner.title, "pixel-1 · Claude Code is using this device: Tap “Increment”");
  assert.equal(banner[".take-over"].hidden, false);
  assert.equal(strip.hidden, true);
  assert.deepEqual([action(c, "Take over").hidden, action(c, "Hand back").hidden], [false, true]);
  // Phones show one device at a time: its tab says the same.
  const tab = () => deviceTabs($("deviceTabs"))[0];
  assert.equal(tab().title, "Google Pixel 9 · pixel-1 · Claude Code is using this device");
  assert.equal(tab()[".tab-held"].hidden, true);
  // Take over from the banner.
  await banner[".take-over"].onclick();
  assert.deepEqual(posts(ui), [{ target: "pixel-1", owner: "human" }]);
  assert.deepEqual([...ui.holds.keys()], ["pixel-1"]);
  assert.equal(c.el.dataset.held, "true");
  assert.equal(banner.hidden, true);
  assert.equal(strip.hidden, false);
  assert.equal(strip[".presence-what"].textContent, "Waiting for Claude Code to finish");
  assert.match(strip.title, /Agents can use it again in 30 minutes, or when you hand it back\.$/);
  assert.deepEqual([action(c, "Take over").hidden, action(c, "Hand back").hidden], [true, false]);
  assert.equal($("srStatus").textContent, "You are in control of Google Pixel 9. Agents are paused on it.");
  assert.equal(tab().title, "Google Pixel 9 · pixel-1 · You are in control. Agents are paused on this device.");
  assert.equal(tab()[".tab-held"].hidden, false);
  // A sessions read or GET /control that started before the Take over cannot undo it.
  assert.equal(ui.applyHeld([], 0), false);
  assert.equal(ui.applySessionHolds([], 0), false);
  assert.equal(ui.holds.size, 1);
  // The agent's refused call shows in the strip; with a hold, each poll reads /control.
  runner.replies = [feed([agentEvent(5, {
    ok: false, blocked: true, error: "pixel-1 is held by a person", ts_ms: 20_000, summary: "Tap at 100, 900",
  })], 5, connected)];
  await ui.tick(1500);
  // Review 2 (R2-10): the strip says whose call was refused and what kind; the
  // coordinates move to its tooltip (and the Activity row).
  assert.equal(strip[".presence-who"].textContent, "You have control");
  assert.equal(strip[".presence-what"].textContent, "Claude Code’s tap was blocked");
  assert.match(strip.title, /^Blocked Claude Code: Tap at 100, 900\. /);
  assert.ok(ui.feedRequests.some(([method, url]) => method === "GET" && url === "/control"));
  assert.equal(banner.hidden, true);
  // The runner lets the hold expire: the next poll reads /control and the strip goes.
  runner.held = [];
  runner.replies = [feed([], 5, { ...connected, now_ms: 26_000 })];
  await ui.tick(1500);
  assert.equal(ui.holds.size, 0);
  assert.equal(strip.hidden, true);
  assert.equal(c.el.dataset.held, undefined);
  assert.deepEqual([action(c, "Take over").hidden, action(c, "Hand back").hidden], [false, true]);
  assert.equal(tab().title, "Google Pixel 9 · pixel-1");
  assert.equal(tab()[".tab-held"].hidden, true);
  // Another tab took over: sessions say held_by_human and the strip shows with no POST from here.
  sessions[0].held_by_human = true;
  runner.held = [{ target: "pixel-1", since_ms: 21_000, expires_ms: 21_000 + 30 * 60_000 }];
  await ui.refresh(false);
  assert.deepEqual([...ui.holds.keys()], ["pixel-1"]);
  assert.equal(strip.hidden, false);
  assert.equal(strip[".presence-what"].textContent, "agents paused here");
  assert.equal(posts(ui).length, 1);
  // The palette offers Hand back for the held device, and the strip's button posts owner: agent.
  assert.ok([...ui.paletteSections("hand back")].flatMap(labels).includes("Hand back"));
  delete sessions[0].held_by_human;
  await strip[".hand-back"].onclick();
  assert.deepEqual(posts(ui).at(-1), { target: "pixel-1", owner: "agent" });
  assert.equal(ui.holds.size, 0);
  assert.equal(strip.hidden, true);
  assert.equal($("srStatus").textContent, "Handed Google Pixel 9 back. Agents can use it again.");
});

test("The Activity tab lists calls newest first by device as text, filters, copies and waits while hovered", async () => {
  const runner = agentRunner([feed([
    agentEvent(1, { tool: "screenshot", summary: "Screenshot", x: undefined, y: undefined, read_only: true }),
    agentEvent(2, { target: "iphone-1", tool: "swipe", summary: "Swipe from 10, 20 to 30, 40", x: 10, y: 20, x2: 30, y2: 40 }),
    agentEvent(3, { ok: false, blocked: true, summary: "<img src=x onerror=alert(1)>", error: "pixel-1 is held by a person" }),
    agentEvent(4, { actor: "studio", tool: "control", summary: "You took over pixel-1", x: undefined, y: undefined, duration_ms: 0 }),
  ], 4, connected)]);
  const ui = await studio(0, () => Response.json({}), {}, twoDevices(), {}, runner);
  const $ = ui.document.getElementById;
  // With an agent connected, the agent panel opens on Activity.
  await ui.showMcpModal();
  await ui.tick();
  assert.equal($("mcpDialog").dataset.tab, "activity");
  assert.equal($("agentTabs").hidden, false);
  assert.equal($("activityView").hidden, false);
  const list = $("activityList");
  // Review 2 (F7, R2-17): calls on several devices name their device in the row instead of a
  // heading per change, and an agent's name shows only when it changes from the row above
  // ("You" always shows).
  assert.deepEqual(activityLines(list), [
    "act-row ok you: You took over pixel-1 | Google Pixel 9 · You",
    "act-row blocked agent: <img src=x onerror=alert(1)> | Google Pixel 9 · Claude Code · 40 ms · Blocked (you have control)",
    "act-row ok agent: Swipe from 10, 20 to 30, 40 | qa · 40 ms",
    "act-row ok agent quiet: Screenshot | Google Pixel 9 · 40 ms",
  ]);
  assert.equal(list.children[1].children[1].children[0].children[0].innerHTML, undefined);
  assert.equal($("activityStatus").textContent, "4 calls · newest first · not saved");
  assert.equal($("activityAgents").children[0].children[0].textContent, "Claude Code");
  // Copy: one line per call, the error below it.
  await list.children[1].children[2].onclick();
  assert.match(ui.clipboard.text,
    /^.+ · Claude Code · pixel-1 · <img src=x onerror=alert\(1\)> · blocked \(you have control\) in 40 ms\npixel-1 is held by a person$/);
  // Filter by device: no headings, just that device's calls.
  const select = $("activityDevice");
  assert.deepEqual(select.children.map((o) => [o.value, o.textContent]),
    [["", "All devices"], ["pixel-1", "Google Pixel 9 · pixel-1"], ["iphone-1", "qa · iphone-1"]]);
  select.value = "iphone-1";
  select.onchange();
  assert.deepEqual(activityLines(list), ["act-row ok agent: Swipe from 10, 20 to 30, 40 | Claude Code · 40 ms"]);
  select.value = "";
  select.onchange();
  assert.equal(list.children.length, 4);
  // A poll with nothing new keeps the same row nodes (focus stays put, SEC-A11Y-06).
  const kept = list.children[0];
  await ui.tick(1500);
  assert.equal(list.children[0], kept);
  // New calls wait while the pointer is on the list.
  $("activityScroll").onmouseenter();
  runner.replies = [feed([agentEvent(5, { summary: "Tap at 5, 6", ts_ms: 20_000 })], 5, connected)];
  await ui.tick(1500);
  assert.equal(list.children.length, 4);
  assert.equal($("activityNew").hidden, false);
  assert.equal($("activityNew").textContent, "1 new call");
  $("activityScroll").onmouseleave();
  assert.equal($("activityNew").hidden, true);
  assert.deepEqual(activityLines(list).slice(0, 3), [
    "act-row ok agent: Tap at 5, 6 | Google Pixel 9 · Claude Code · 40 ms",
    "act-row ok you: You took over pixel-1 | Google Pixel 9 · You",
    "act-row blocked agent: <img src=x onerror=alert(1)> | Google Pixel 9 · Claude Code · 40 ms · Blocked (you have control)",
  ]);
  // A running call leads the list, under In progress, with no Copy button.
  runner.replies = [feed([], 5, { ...connected, running: [
    { actor: AGENT, target: "iphone-1", tool: "wait_for", summary: 'Wait for "Count 1"', since_ms: 18_000 },
  ] })];
  await ui.tick(1500);
  assert.deepEqual(activityLines(list).slice(0, 2),
    ["# In progress", "act-row running agent: Wait for “Count 1” | qa · Claude Code · Running"]);
  assert.equal(list.children[1].children.length, 2);
  assert.equal($("mcpLabel").dataset.agentStatus, "working");
});

test("An agent's taps and swipes leave a ghost at the native pixels Studio's own taps map to", async () => {
  const runner = agentRunner([feed([agentEvent(1, { ts_ms: 20_000 })], 1, connected)]);
  const ui = await studio(0, thumbnail, {}, oneAndroid(), {}, runner);
  const c = ui.cards.get("pixel-1");
  c.el[".viewport"].show(true);
  await ui.tick(1000);
  const img = c.el.img;
  img.onload();
  const ghosts = () => c.el[".screen-wrap"].children.filter((n) => n.className?.startsWith("agent-ghost"));
  // The first read is history: no ghost for it.
  assert.equal(ghosts().length, 0);
  runner.replies = [feed([
    agentEvent(2, { x: 600, y: 1200, ts_ms: 20_000 }),
    agentEvent(3, { tool: "swipe", x: 1199, y: 0, x2: 0, y2: 2399, ts_ms: 20_000, summary: "Swipe" }),
    agentEvent(4, { ok: false, blocked: true, x: 5, y: 5, ts_ms: 20_000 }),
    agentEvent(5, { actor: "studio", x: 7, y: 7, ts_ms: 20_000 }),
    agentEvent(6, { x: 8, y: 8, ts_ms: 14_000 }),
  ], 6, connected)];
  await ui.tick(1500);
  const shown = ghosts();
  assert.deepEqual(shown.map((g) => [g.className, g.dataset.ghost]), [
    ["agent-ghost", "tap"], ["agent-ghost ghost-trail", "swipe"], ["agent-ghost end", "swipe"], ["agent-ghost flip", "swipe"],
  ]);
  assert.equal(shown[0].children[1].textContent, "Claude Code");
  assert.equal(shown[1].innerHTML, '<svg viewBox="0 0 1200 2400" preserveAspectRatio="none"><line class="halo" ' +
    'x1="1199" y1="0" x2="0" y2="2399"/><line x1="1199" y1="0" x2="0" y2="2399"/></svg>');
  // Clicking where each ghost is drawn taps the pixel the agent tapped.
  const taps = [];
  for (const g of [shown[0], shown[3], shown[2]]) {
    const point = { clientX: parseFloat(g.style["--x"]) * 3, clientY: parseFloat(g.style["--y"]) * 6 };
    img.onpointerdown(point);
    await img.onpointerup(point);
    await ui.tick();
    taps.push(ui.requests.filter((r) => r.name === "tap").at(-1).arguments);
  }
  assert.deepEqual(taps.map(({ x, y }) => [x, y]), [[600, 1200], [1199, 0], [0, 2399]]);
  assert.deepEqual([...ui.ghostPoint(0, 2399, 1200, 2400)], [0.5 / 1200 * 100, 2399.5 / 2400 * 100]);
});

// ------------------------------------------------------------ I2-3: live progress, evidence, host, keep awake, inspector
// BACKEND-API.md "Live matrix progress", "/evidence", "/host", "/keep-awake" and snapshot bounds.
// Lets fetch replies and their JSON bodies settle between timers.
async function settle(ui) {
  for (let i = 0; i < 6; i++) await ui.tick();
}
const progress = (more = {}) => ({
  run_id: 4, state: "running", phase: "step", step: 2, index: 3, total: 5, tool: "tap_element",
  label: "Tap \"Increment\"", started_ms: 1000, step_started_ms: 5000,
  completed: [{ step: 1, index: 1, ok: true, duration_ms: 812 }], ...more,
});
const THREE_STEPS = [
  { name: "wait_ready", arguments: {} },
  { name: "tap_element", arguments: { label: "Increment" } },
  { name: "wait_for", arguments: { label: "Count 1" } },
];
// Runs JSON steps on every running device from the Test panel; returns the pending submit.
function runJson(ui, steps) {
  const $ = ui.document.getElementById;
  $("matrixBtn").onclick();
  $("matrixAdvanced").onclick();
  $("matrixSteps").value = JSON.stringify(steps);
  return $("matrixForm").onsubmit(submit);
}
const runRow = ($, target) => $("matrixRows").children.find((r) => r.dataset.target === target);

test("Live progress reads the runner's step, label and step time, and never guesses", async () => {
  const ui = await studio(0, () => Response.json({}));
  const p = (more) => ui.cleanProgress(progress(more));
  // Review 2 (R2-19): without the run, the runner's label is shown with Studio's curly quotes.
  assert.equal(ui.progressText(p(), 7149), "Step 2 of 5 · Tap “Increment” · 2.1 s");
  assert.equal(ui.progressText(p(), 19400), "Step 2 of 5 · Tap “Increment” · 14 s");
  assert.equal(ui.progressText(p(), 69000), "Step 2 of 5 · Tap “Increment” · 1 min 4 s");
  assert.equal(ui.progressText(p({ label: "" }), 5000), "Step 2 of 5 · 0.0 s");
  assert.equal(ui.progressText(p({ phase: "snapshot" }), 7100), "Reading the screen…");
  assert.equal(ui.progressText(p({ phase: "evidence" }), 7100), "Saving evidence…");
  assert.equal(ui.progressText(p({ step: 0, tool: "", label: "" }), 7100), "Starting…");
  assert.equal(ui.progressText(p({ state: "passed", phase: "done", step: 5 }), 0), "Passed · 5 steps");
  assert.equal(ui.progressText(p({ state: "failed", phase: "done",
    completed: [{ step: 1, index: 1, ok: true }, { step: 2, index: 3, ok: false }] }), 0), "Failed at step 2 of 5");
  assert.equal(ui.progressText(p({ state: "failed", phase: "done", step: 5 }), 0), "Failed reading the screen");
  assert.equal(ui.liveElapsed(999), "0.9 s");
  assert.equal(ui.liveElapsed(9999), "9.9 s");
  // The label is device text: clipped to 160 characters, Unicode kept.
  assert.equal(ui.cleanProgress({ total: 1, step: 1, label: "λ".repeat(300) }).label, "λ".repeat(160));
  assert.equal(ui.cleanProgress({ total: 3, step: 9 }).step, 3);
  // Nothing usable, nothing shown.
  for (const bad of [null, [], "Step 2 of 5", { step: 1 }, { total: 0 }, { total: -1 }, { total: 2.5 }])
    assert.equal(ui.cleanProgress(bad), null);
  // sessions and /matrix-status answer out of order: an older report never replaces a newer one.
  assert.equal(ui.progressNewer(p({ step_started_ms: 6000 }), p()), false);
  assert.equal(ui.progressNewer(p(), p({ step_started_ms: 6000 })), true);
  assert.equal(ui.progressNewer(p({ state: "failed", phase: "done" }), p()), false);
  assert.equal(ui.progressNewer(p(), p({ run_id: 5, started_ms: 9000 })), true);
});

test("A running test shows each device's step, ticks and step time from /matrix-status, and an early final badge", async () => {
  let finish;
  const status = { targets: {}, now_ms: 0 };
  const result = { ok: false, report: "C:/runs/report.json", results: [
    { target: "pixel-1", ok: true, completed: 3, duration_ms: 3000 },
    { target: "iphone-1", ok: false, failed_step: 1, tool: "wait_ready", duration_ms: 2000, error: "not ready" },
  ] };
  const ui = await studio(0, (req) => req.name === "run_matrix"
    ? new Promise((resolve) => { finish = () => resolve(Response.json(result)); })
    : Response.json({}), {}, twoDevices(), {}, { matrixStatus: () => status });
  const $ = ui.document.getElementById;
  const done = runJson(ui, THREE_STEPS);
  await settle(ui);
  // No progress yet: the row says so, with the run's own clock.
  assert.equal(runRow($, "pixel-1").children[1].textContent, "Running · 0:00");
  assert.equal(runRow($, "pixel-1").children[4].hidden, true);
  const now = Date.now();
  status.now_ms = now + 2100;
  status.targets = {
    "pixel-1": progress({ step: 2, index: 2, total: 3, started_ms: now, step_started_ms: now }),
    "iphone-1": progress({ state: "failed", phase: "done", step: 1, index: 1, total: 3, tool: "wait_ready",
      label: "Wait until ready", started_ms: now, step_started_ms: now, finished_ms: now + 2000,
      completed: [{ step: 1, index: 1, ok: false, duration_ms: 2000 }] }),
  };
  await ui.tick(1000);
  await settle(ui);
  const row = runRow($, "pixel-1");
  // Review 2 (R2-04): the step is named as the results name it (Studio's stepLabel for progress.index).
  assert.equal(row.children[1].textContent, "Step 2 of 3 · Tap “Increment” · 2.1 s");
  assert.equal(row.dataset.stepProgress, "2/3");
  const ticks = row.children[4].children;
  assert.deepEqual(ticks.map((t) => t.className), ["run-tick ok", "run-tick now", "run-tick todo"]);
  assert.equal(ticks[0].title, "Step 1 · Device ready · 812 ms");
  assert.equal(ticks[2].title, "Step 3 · Wait for “Count 1”");
  const pixel = ui.cards.get("pixel-1");
  assert.equal(pixel.el[".card-result"].textContent, "Testing · 2 of 3");
  assert.match(pixel.el[".card-result"].title, /^Step 2 of 3 · Tap “Increment” · 2\.1 s\. A test is running/);
  assert.equal(pixel.el[".test-wait"].span.textContent, "Step 2 of 3 · Tap “Increment” · 2.1 s");
  assert.equal(pixel.testing, true);
  // A device the runner already released shows its final state now.
  assert.equal(runRow($, "iphone-1").children[1].textContent, "Failed at step 1 of 3");
  assert.equal(runRow($, "iphone-1").children[3].className, "res-ico fail");
  assert.equal(ui.cards.get("iphone-1").el[".card-result"].textContent, "Failed · step 1 of 3");
  assert.equal(ui.cards.get("iphone-1").testing, false);
  // An older answer (an earlier step) does not move the row back.
  status.targets["pixel-1"] = progress({ step: 1, index: 1, total: 3, started_ms: now, step_started_ms: now - 500, completed: [] });
  await ui.tick(1000);
  await settle(ui);
  assert.match(runRow($, "pixel-1").children[1].textContent, /^Step 2 of 3/);
  // Every poll is a GET with the token in a header, never in the URL.
  const polls = ui.hostRequests.filter(([, url]) => url === "/matrix-status");
  assert.ok(polls.length >= 3);
  // OWNER-1: the token was "test".
  assert.ok(polls.every(([method, , body, , headers]) => method === "GET" && body === undefined && headers["X-Mobile-Token"] === TOKEN));
  finish();
  await done;
  assert.match($("matrixSummary").textContent, /^1 of 2 devices passed/);
  assert.equal(pixel.el[".card-result"].textContent, "Passed");
  assert.equal(pixel.el[".test-wait"].span.textContent, "Waiting for test…");
  // No more polls once the run has ended.
  const count = ui.hostRequests.length;
  await ui.tick(5000);
  assert.equal(ui.hostRequests.length, count);
});

test("Without /matrix-status a running row keeps its clock, asks once, and still takes progress from sessions", async () => {
  let finish;
  const sessions = twoDevices();
  const ui = await studio(0, (req) => req.name === "run_matrix"
    ? new Promise((resolve) => { finish = () => resolve(Response.json({ ok: true, results: [] })); })
    : Response.json({}), {}, sessions);
  const $ = ui.document.getElementById;
  const done = runJson(ui, THREE_STEPS);
  await settle(ui);
  await ui.tick(3000);
  await settle(ui);
  assert.equal(runRow($, "pixel-1").children[1].textContent, "Running · 0:03");
  assert.equal(ui.cards.get("pixel-1").el[".card-result"].textContent, "Testing");
  assert.equal(ui.hostRequests.filter(([, url]) => url === "/matrix-status").length, 1);
  // A Busy sessions row carries the same progress object.
  const now = Date.now();
  sessions[0] = { target: "pixel-1", engine: "Busy", detail: null, paused: false,
    progress: progress({ step: 3, index: 3, total: 3, tool: "wait_for", label: "Wait for \"Count 1\"", started_ms: now, step_started_ms: now }) };
  await ui.refresh(false);
  await settle(ui);
  assert.match(runRow($, "pixel-1").children[1].textContent, /^Step 3 of 3 · Wait for “Count 1” · \d+\.\d s$/);
  assert.equal(ui.cards.get("pixel-1").el[".card-result"].textContent, "Testing · 3 of 3");
  // A run that held the device before this one started is someone else's.
  sessions[1] = { target: "iphone-1", engine: "Busy", detail: null, paused: false,
    progress: progress({ step: 1, total: 3, started_ms: now - 60000, step_started_ms: now - 60000 }) };
  await ui.refresh(false);
  assert.match(runRow($, "iphone-1").children[1].textContent, /^Running · /);
  finish();
  await done;
});

test("Evidence paths follow the runner's grammar and come only from a report in a run directory", async () => {
  const ui = await studio(0, () => Response.json({}));
  const report = "C:\\Users\\qa\\AppData\\Local\\mobile-runner\\reports\\run-a1B2_c-3\\report.json";
  const res = { report };
  assert.equal(ui.evidenceRunDir(report), "run-a1B2_c-3");
  assert.equal(ui.evidencePath(res, "target-2.png"), "/evidence/run-a1B2_c-3/target-2.png");
  assert.equal(ui.evidencePath({ report: "/home/qa/.local/share/mobile-runner/reports/run-Z9/report.json" }, "target-1.log"),
    "/evidence/run-Z9/target-1.log");
  assert.equal(ui.evidencePath(res, "report.json"), "/evidence/run-a1B2_c-3/report.json");
  for (const name of ["../target-2.png", ".target.png", "target..png", "CON.png", "con.log", "Com1.txt", "lpt9.json",
    "target-2.PNG", "target 2.png", "target-2.exe", "λ.png", "a/b.png", "a\\b.png", "", "x".repeat(97) + ".png", null])
    assert.equal(ui.evidencePath(res, name), "", String(name));
  for (const r of [{ report: "C:\\QA files\\report.json" }, { report: "C:\\reports\\run-a b\\report.json" },
    { report: "run-abc" }, { report_error: "disk full" }, { report, report_error: "disk full" }, null, "report"])
    assert.equal(ui.evidencePath(r, "target-2.png"), "", JSON.stringify(r));
  assert.equal(ui.tailLines("a\r\nb\nc\n\n", 2), "b\nc");
});

test("A failed device shows its screenshot as a Blob and its log tail as text; old runs give their Blobs back", async () => {
  const report = "C:\\Users\\qa\\AppData\\Local\\mobile-runner\\reports\\run-a1B2_c-3\\report.json";
  const result = { ok: false, report, results: [
    { target: "pixel-1", ok: true, completed: 1, duration_ms: 20, evidence: { screenshot: "target-1.png" } },
    { target: "iphone-1", ok: false, failed_step: 1, tool: "wait_ready", duration_ms: 60, error: "not ready",
      evidence: { screenshot: "target-2.png", log: "target-2.log" } },
  ] };
  const log = Array.from({ length: 60 }, (_, i) => "line " + (i + 1)).join("\r\n") + "\n<b>λ</b> ünïcode 決済\n";
  const ui = await studio(0, (req) => (req.name === "run_matrix" ? Response.json(result) : Response.json({})), {}, twoDevices(), {}, {
    evidence: (url) => url.endsWith(".png")
      ? new Response("png", { headers: { "Content-Type": "image/png" } })
      : new Response(log, { headers: { "Content-Type": "text/plain; charset=utf-8" } }),
  });
  const $ = ui.document.getElementById;
  await $("smokeTest").onclick();
  await settle(ui);
  const fail = runRow($, "iphone-1");
  const ev = fail.children.find((c) => c.className === "ev");
  const [thumb, side] = ev.children;
  const img = thumb.children[0];
  assert.equal(img.className, "evidence-shot");
  assert.equal(img.hidden, false);
  assert.equal(thumb.disabled, false);
  assert.ok(ui.urls.has(img.src));
  assert.equal(side.children[0].textContent, "Screenshot · target-2.png");
  // Only the failed device's file is read now, with the token in a header.
  const reads = () => ui.hostRequests.filter(([, url]) => url.startsWith("/evidence/"));
  assert.deepEqual(reads().map(([method, url]) => [method, url]), [["GET", "/evidence/run-a1B2_c-3/target-2.png"]]);
  // OWNER-1: the token was "test".
  assert.ok(reads().every(([, url, , , headers]) => headers["X-Mobile-Token"] === TOKEN && !url.includes(TOKEN)));
  // The log tail: collapsed, read when opened, the last 40 lines as text.
  const details = side.children.find((c) => c.className === "ev-log");
  assert.equal(details.children[0].textContent, "Device log · target-2.log");
  assert.notEqual(details.open, true);
  details.open = true;
  details.ontoggle();
  await settle(ui);
  const lines = details.children[1].textContent.split("\n");
  assert.equal(lines.length, 40);
  assert.deepEqual([lines[0], lines.at(-1)], ["line 22", "<b>λ</b> ünïcode 決済"]);
  // The lightbox shows the same Blob; arrows step through the screenshots that loaded.
  thumb.onclick();
  assert.equal($("evidenceDialog").open, true);
  assert.equal($("evidenceImg").src, img.src);
  assert.equal($("evidenceTitle").textContent, "qa");
  assert.equal($("evidenceSub").textContent, "Failed at step 1 of 1 · target-2.png");
  assert.equal($("evidenceNext").hidden, true);
  const passed = runRow($, "pixel-1");
  assert.notEqual(passed.open, true);
  passed.open = true;
  passed.ontoggle();
  await settle(ui);
  assert.equal(reads().length, 3);
  thumb.onclick();
  assert.equal($("evidenceNext").hidden, false);
  $("evidenceDialog").onkeydown({ key: "ArrowRight", preventDefault() {} });
  assert.equal($("evidenceTitle").textContent, "Google Pixel 9");
  assert.equal($("evidenceSub").textContent, "Passed · target-1.png · 2 of 2");
  // Ten newer runs push this one out of the list: its Blob URLs are revoked.
  const first = img.src;
  for (let i = 0; i < 10; i++) {
    await $("smokeTest").onclick();
    await settle(ui);
  }
  assert.equal(ui.urls.has(first), false);
  assert.equal($("evidenceDialog").open, false);
  // With a report_error there is no run directory: the names as text, no request.
  const before = reads().length;
  result.report_error = "disk full";
  delete result.report;
  await $("smokeTest").onclick();
  await settle(ui);
  const plain = runRow($, "iphone-1");
  assert.equal(plain.children.find((c) => c.className === "ev"), undefined);
  assert.ok(plain.children.some((c) => c.textContent === "Screenshot · target-2.png"));
  assert.equal(reads().length, before);
});

test("New device shows memory headroom and the boot queue from /host, warns when low and polls only while needed", async () => {
  let host = { os: "windows", total_mib: 16384, available_mib: 11673, commit_limit_mib: 20000, commit_available_mib: 15000,
    boot: { limit: 2, queue_max: 8, running: 1, running_targets: ["pixel-7"], queued: ["pixel-8", "pixel-9"] }, idle_pause_secs: 20 };
  const ui = await studio(0, (req) => req.name === "start_android" ? new Promise(() => {}) : Response.json({}),
    prepared, twoDevices(), {}, { host: () => host });
  const $ = ui.document.getElementById;
  // Units: free memory is the smaller of RAM and commit headroom; low is under 2.5 GiB.
  const h = ui.hostHeadroom(host);
  assert.deepEqual([h.text, h.low, h.queueText, h.commitLimited], ["11.4 of 16.0 GiB free", false, "1 starting · 2 waiting", false]);
  const tight = ui.hostHeadroom({ ...host, available_mib: 6000, commit_available_mib: 2400 });
  assert.deepEqual([tight.freeMib, tight.text, tight.low, tight.commitLimited], [2400, "2.3 of 16.0 GiB free", true, true]);
  assert.equal(ui.hostHeadroom({ ...host, available_mib: 2560, commit_available_mib: null }).low, false);
  assert.equal(ui.hostHeadroom({ ...host, available_mib: 2559, commit_available_mib: null }).low, true);
  const blind = ui.hostHeadroom({ ...host, total_mib: null, available_mib: null, commit_available_mib: null });
  assert.deepEqual([blind.memory, blind.text, blind.low, blind.queueText], [false, "", false, "1 starting · 2 waiting"]);
  // Review 2 (R2-08): nothing starting or queued leaves the queue line empty (and hidden).
  assert.equal(ui.hostHeadroom({ ...host, boot: {} }).queueText, "");
  assert.equal(ui.hostHeadroom({ ...host, total_mib: -5 }).text, "11.4 GiB free");
  assert.equal(ui.hostHeadroom("16 GiB"), null);
  // Nothing is read until New device opens.
  await ui.tick(30000);
  assert.equal(ui.hostRequests.length, 0);
  assert.notEqual($("hostBar").hidden, false);
  ui.runCommand("new-device");
  await settle(ui);
  assert.deepEqual(ui.hostRequests.map(([method, url, body]) => [method, url, body]), [["GET", "/host", undefined]]);
  assert.equal(ui.hostRequests[0][4]["X-Mobile-Token"], TOKEN); // OWNER-1: was "test"
  assert.equal($("hostBar").hidden, false);
  assert.equal($("hostBar").dataset.headroom, "ok");
  assert.equal($("hostFree").textContent, "11.4 of 16.0 GiB free");
  assert.equal($("hostQueue").textContent, "1 starting · 2 waiting");
  assert.match($("hostQueue").title, /up to 2 Android emulators at a time.*Starting: pixel-7\. Waiting: pixel-8, pixel-9\./);
  assert.equal($("hostMeter").style["--free"], "71.2%");
  assert.equal($("hostLow").hidden, true);
  // Every 10 s while the sheet is open.
  host = { ...host, available_mib: 3000, commit_available_mib: 2100 };
  await ui.tick(10000);
  await settle(ui);
  assert.equal(ui.hostRequests.length, 2);
  assert.equal($("hostLow").hidden, false);
  assert.equal($("hostBar").dataset.headroom, "low");
  assert.equal($("hostFree").textContent, "2.1 of 16.0 GiB free");
  // Pause other devices: both Android and x86Sim now support manual pause.
  assert.equal($("hostPause").disabled, false);
  await $("hostPause").onclick();
  assert.deepEqual(ui.requests.filter((r) => r.name === "pause_device").map((r) => r.arguments), [{ target: "pixel-1" }, { target: "iphone-1" }]);
  assert.equal($("toast").textContent, "Paused 2 devices.");
  // Closed: no more reads.
  $("newDialog").close();
  $("newDialog").onclose();
  const count = ui.hostRequests.length;
  await ui.tick(60000);
  assert.equal(ui.hostRequests.length, count);
  // A start from this page waits in Studio's boot queue: its tile and row say where.
  const saved = group($, "saved").children.find((row) => row[".dev-name"].textContent === "Pixel");
  saved.onclick({ detail: 0, target: saved[".dev-main"] });
  await ui.tick();
  const target = ui.requests.find((r) => r.name === "start_android").arguments.target;
  host = { ...host, boot: { limit: 1, queue_max: 8, running: 1, running_targets: ["pixel-7"], queued: ["pixel-8", target] } };
  await ui.tick(800);
  await settle(ui);
  assert.equal(ui.hostRequests.length, count + 1);
  const tile = $("pending").children[0];
  const [, text, queue] = tile.children[0].children;
  assert.deepEqual([queue.hidden, queue.textContent], [false, "Queued · #2"]);
  assert.equal(tile.className, "start-tile starting queued");
  assert.match(text.children[1].textContent, /waiting for pixel-7/);
  const row = group($, "running").children.find((r) => r[".dev-name"].textContent === "Pixel");
  assert.equal(row[".dev-ver"].textContent, "Queued · #2");
  // While it starts, /host is read every 10 s even with the sheet closed.
  await ui.tick(10000);
  await settle(ui);
  assert.equal(ui.hostRequests.length, count + 2);
});

test("Without /host the headroom stays hidden and is asked for once", async () => {
  const ui = await studio(0, () => Response.json({}), prepared, twoDevices());
  const $ = ui.document.getElementById;
  ui.runCommand("new-device");
  await settle(ui);
  assert.equal($("hostBar").hidden, true);
  $("newDialog").close();
  $("newDialog").onclose();
  ui.runCommand("new-device");
  await settle(ui);
  await ui.tick(30000);
  assert.equal(ui.hostRequests.filter(([, url]) => url === "/host").length, 1);
  assert.equal($("hostBar").hidden, true);
});

test("Sleeping and Paused read differently; Keep awake follows sessions, posts /keep-awake and wakes a sleeper", async () => {
  const android = (target, more) => ({ target, engine: "Android", profile: target, serial: "emulator-" + (5550 + 2 * target.at(-1)), ...more });
  const sessions = [
    { ...twoDevices()[0], keep_awake: true, sleeping: false, paused: false },
    android("pixel-2", { keep_awake: false, sleeping: true, paused: true }),
    android("pixel-3", { keep_awake: false, sleeping: false, paused: true }),
    android("pixel-4", { keep_awake: false, sleeping: false, paused: false }),
    android("pixel-5", { keep_awake: false, sleeping: true, paused: true }),
  ];
  let awake = ["pixel-1"];
  let refuse = null;
  let duringPost = null;
  const ui = await studio(0, () => Response.json({}), {}, sessions, {}, {
    keepAwake(body) {
      duringPost = ui.keepAwake.seq;
      if (refuse) return refuse;
      awake = body.on ? [...new Set([...awake, body.target])].sort() : awake.filter((t) => t !== body.target);
      return { ok: true, target: body.target, on: body.on, keep_awake: awake };
    },
  });
  const $ = ui.document.getElementById;
  await settle(ui);
  const card = (t) => ui.cards.get(t);
  const pause = (t) => card(t).actions.find((a) => a.id === "pause").button;
  assert.equal(ui.keepAwake.supported, true);
  assert.equal(card("pixel-1").keepAwake, true);
  assert.equal(card("pixel-1").el[".awake-mark"].hidden, false);
  assert.equal(action(card("pixel-1"), "Keep awake").hidden, false);
  assert.equal(action(card("pixel-1"), "Keep awake").dataset.action, "keep-awake");
  assert.equal(action(card("pixel-2"), "Keep awake").hidden, false);
  assert.equal(card("pixel-2").el[".awake-mark"].hidden, true);
  assert.deepEqual(["pixel-1", "pixel-2", "pixel-3"].map((t) => pause(t).title), ["Pause", "Wake", "Resume"]);
  assert.equal(card("pixel-2").el.dataset.sleeping, "true");
  assert.equal(card("pixel-3").el.dataset.sleeping, undefined);
  // Over the screen, as text: Sleeping or Paused.
  const over = (t) => card(t).el[".screen-wrap"][".screen-state"];
  assert.deepEqual(["pixel-1", "pixel-2", "pixel-3"].map((t) => [over(t).hidden, over(t)[".screen-state-text"].textContent]),
    [[true, "Paused"], [false, "Sleeping"], [false, "Paused"]]);
  assert.equal(card("pixel-2").el[".screen-wrap"].title,
    "Sleeping · Studio paused it while it was idle to save CPU. It wakes on your next action.");
  const pill = (t) => group($, "running").children.find((r) => r.title.includes(t))[".dev-ver"];
  assert.deepEqual([pill("pixel-2").textContent, pill("pixel-3").textContent], ["Sleeping", "Paused"]);
  assert.equal(pill("pixel-2").className, "pill sleeping");
  // The narrow layout's device tabs say it too.
  const tab = (t) => deviceTabs($("deviceTabs")).find((x) => x.dataset.target === t);
  assert.deepEqual([tab("pixel-2").dataset.state, tab("pixel-3").dataset.state], ["sleeping", undefined]);
  assert.match(tab("pixel-2").title, / · Sleeping, wakes on your next action$/);
  assert.match(tab("pixel-3").title, / · Paused$/);
  // Wake is resume_device.
  await pause("pixel-5").onclick();
  assert.deepEqual(ui.requests.filter((r) => r.name === "resume_device").map((r) => r.arguments), [{ target: "pixel-5" }]);
  assert.equal(pause("pixel-5").title, "Pause");
  // Keep awake on a sleeping device: the runner's list is adopted, then it is woken.
  await action(card("pixel-2"), "Keep awake").onclick();
  await settle(ui);
  const posts = ui.hostRequests.filter(([, url]) => url === "/keep-awake");
  assert.deepEqual(posts.map(([method, , body]) => [method, body]), [["POST", { target: "pixel-2", on: true }]]);
  assert.equal(posts[0][4]["X-Mobile-Token"], TOKEN); // OWNER-1: was "test"
  assert.equal(card("pixel-2").keepAwake, true);
  assert.equal(ui.requests.filter((r) => r.name === "resume_device").at(-1).arguments.target, "pixel-2");
  // A sessions read from before the toggle does not undo it; the next one wins.
  const stale = sessions.map((s) => ({ ...s, keep_awake: s.target === "pixel-1" }));
  ui.applyKeepAwake(stale, ui.keepAwake.seq - 1);
  assert.equal(ui.keepAwake.targets.has("pixel-2"), true);
  // Nor does one that started while the POST was on its way.
  ui.applyKeepAwake(stale, duringPost);
  assert.equal(ui.keepAwake.targets.has("pixel-2"), true);
  ui.applyKeepAwake(stale, ui.keepAwake.seq);
  assert.equal(ui.keepAwake.targets.has("pixel-2"), false);
  assert.equal(card("pixel-2").keepAwake, false);
  // The runner now reports pixel-2 kept awake and awake, and pixel-5 awake.
  sessions[1] = { ...sessions[1], keep_awake: true, sleeping: false, paused: false };
  sessions[4] = { ...sessions[4], sleeping: false, paused: false };
  await ui.refresh(false);
  assert.equal(card("pixel-2").keepAwake, true);
  // Pause other devices from pixel-1: only running devices that are not kept awake.
  await action(card("pixel-1"), "Pause other devices").onclick();
  assert.deepEqual(ui.requests.filter((r) => r.name === "pause_device").map((r) => r.arguments.target).sort(), ["pixel-4", "pixel-5"]);
  assert.equal($("toast").textContent, "Paused 2 devices. pixel-2 is kept awake.");
  assert.equal(pause("pixel-4").title, "Resume");
  // The runner refuses: its text is shown; a 404 hides Keep awake everywhere.
  refuse = new Response("pixel-3 has no session", { status: 400 });
  await action(card("pixel-3"), "Keep awake").onclick();
  assert.equal($("toast").textContent, "pixel-3 has no session");
  refuse = new Response(null, { status: 404 });
  await action(card("pixel-3"), "Keep awake").onclick();
  assert.match($("toast").textContent, /^This runner can't keep devices awake/);
  assert.equal(action(card("pixel-1"), "Keep awake").hidden, true);
  assert.equal(card("pixel-1").el[".awake-mark"].hidden, true);
  // The next sessions poll (which still has keep_awake) does not bring it back.
  await ui.refresh(false);
  assert.equal(action(card("pixel-1"), "Keep awake").hidden, true);
  // An older runner: no keep_awake on the rows, so no Keep awake and every pause reads Resume.
  const ui2 = await studio(0, () => Response.json({}), {}, [android("pixel-9", { paused: true })]);
  await settle(ui2);
  assert.equal(action(ui2.cards.get("pixel-9"), "Keep awake").hidden, true);
  assert.equal(ui2.cards.get("pixel-9").actions.find((a) => a.id === "pause").button.title, "Resume");
  assert.equal(ui2.keepAwake.supported, false);
  assert.equal(ui2.hostRequests.length, 0);
});

test("The inspector draws snapshot bounds over the screen, names the element under the pointer and adds it as a guided step", async () => {
  const page = { engine: "android", offset: 0, elements: [
    { role: "FrameLayout", bounds: [0, 0, 1200, 2400] },
    { role: "Button", id: "org.demo:id/increment", label: "Increment", action: true, x: 600, y: 1200, bounds: [400, 1100, 400, 200] },
    { role: "TextView", label: "Count <b>0</b> λ", bounds: [100, 300, 500, 100] },
    { role: "EditText", secure: true, action: true, bounds: [100, 1600, 1000, 120] },
    { role: "TextView", label: "x".repeat(192) + "…", clipped: true, bounds: [100, 2000, 1000, 100] },
    { role: "View", label: "No box" },
    { role: "View", label: "Bad box", bounds: [1, 2, 0, 4] },
  ] };
  const ui = await studio(0, (req) => (req.name === "snapshot" ? Response.json(page) : thumbnail()), {}, oneAndroid());
  const $ = ui.document.getElementById;
  // Units: the smallest box under the point wins; bad rectangles are dropped.
  assert.equal(ui.hudHit([{ bounds: [0, 0, 100, 100] }, { bounds: [10, 10, 20, 20] }, null, { bounds: null }], 15, 15), 1);
  assert.equal(ui.hudHit([{ bounds: [0, 0, 100, 100] }], 100, 50), -1);
  for (const bounds of [[1, 2, 3], [1, 2, 0, 4], [-1, 0, 4, 4], [0.5, 0, 4, 4], [0, 0, 70000, 4], "0,0,4,4"])
    assert.equal(ui.hudElement({ role: "View", bounds }).bounds, null, JSON.stringify(bounds));
  assert.equal(ui.hudElement("Button"), null);
  const c = ui.cards.get("pixel-1");
  c.el[".viewport"].show(true);
  await ui.tick(1000);
  c.el.img.onload();
  const item = action(c, "Inspect on screen");
  assert.equal(item.dataset.action, "inspect");
  item.onclick();
  await settle(ui);
  assert.deepEqual(ui.requests.filter((r) => r.name === "snapshot").map((r) => r.arguments), [{ limit: 250, target: "pixel-1" }]);
  // The overlay sits beside the img (in .screen-wrap), never in .viewport.
  const hud = c.el[".screen-wrap"].children.find((n) => n.className === "inspect-hud");
  assert.equal(hud.hidden, false);
  assert.equal(c.inspecting, true);
  assert.ok(!c.el[".viewport"].children.includes(hud));
  // Boxes are drawn from checked integers only; element text never reaches markup.
  const svg = hud.svg.innerHTML;
  assert.equal(svg.match(/class="hud-box/g).length, 5);
  assert.ok(svg.includes('<rect class="hud-box act" x="400" y="1100" width="400" height="200"/>'));
  assert.ok(!svg.includes("Count") && !svg.includes("<b>") && !svg.includes("λ"));
  const bar = c.el.children.find((n) => n.className === "inspect-bar");
  assert.equal(bar.hidden, false);
  assert.equal(bar[".ib-text"].textContent, "5 elements");
  // Hover names the element under the pointer (300×600 on screen for 1200×2400 pixels).
  const pill = hud[".hud-pill"];
  hud.onpointermove({ clientX: 150, clientY: 300 });
  assert.deepEqual([pill.hidden, pill[".hud-role"].textContent, pill[".hud-name"].textContent], [false, "Button", "Increment"]);
  hud.onpointermove({ clientX: 50, clientY: 87.5 });
  assert.equal(pill[".hud-name"].textContent, "Count <b>0</b> λ");
  // A click offers the element to the Test panel.
  hud.onclick({ clientX: 150, clientY: 300 });
  const menu = c.el.children.find((n) => n.className === "hud-menu");
  // Review 2 (A11Y-08): the items sit in their own role=menu group, after the head.
  const items = () => menu.children.find((n) => n.className === "hud-menu-items").children;
  assert.deepEqual(items().map((b) => [b.textContent, b.disabled]),
    [["Add as Tap step", false], ["Add as Wait for", false], ["Add as Expect", false], ["Copy label", false]]);
  await items()[0].onclick();
  assert.equal($("matrixDialog").open, true);
  assert.equal($("matrixTap").value, "Increment");
  assert.equal($("matrixStatus").textContent, "Added “Increment” as the Tap step.");
  assert.equal($("matrixTargets").querySelectorAll("input")[0].checked, true);
  hud.onclick({ clientX: 50, clientY: 87.5 });
  await items()[2].onclick();
  assert.equal($("matrixExpected").value, "Count <b>0</b> λ");
  hud.onclick({ clientX: 150, clientY: 300 });
  await items()[3].onclick();
  assert.equal(ui.clipboard.text, "Increment");
  // A secure field and a clipped label can't be matched exactly: no steps, a reason instead.
  // Review 2 (A11Y-08): with nothing to offer, no menu opens; the reason is said and shown.
  menu.open = false;
  hud.onclick({ clientX: 100, clientY: 415 });
  assert.equal(menu.open, false);
  assert.equal($("srStatus").textContent, "EditText · Secure field. A secure field has no label a step can match.");
  assert.equal(bar[".ib-text"].textContent, "EditText · Secure field · A secure field has no label a step can match.");
  hud.onclick({ clientX: 100, clientY: 512.5 });
  assert.equal(menu.open, true);
  assert.deepEqual(items().map((b) => b.disabled), [true, true, true, false]);
  assert.equal(menu.children.at(-1).textContent, "This label is clipped, so a step can't match it exactly.");
  // Keys: arrows walk top to bottom (from the clipped label, the last, back to the top), Escape stops.
  const key = (k) => hud.onkeydown({ key: k, preventDefault() {}, stopPropagation() {} });
  key("ArrowDown");
  assert.equal($("srStatus").textContent, "FrameLayout · No label");
  key("ArrowDown");
  assert.equal($("srStatus").textContent, "TextView · Count <b>0</b> λ");
  // Using the device makes the snapshot stale until it is read again.
  await c.actions.find((a) => a.id === "back").button.onclick();
  assert.equal(bar[".ib-text"].textContent, "5 elements · screen changed");
  key("Escape");
  assert.equal(hud.hidden, true);
  assert.equal(bar.hidden, true);
  assert.equal(c.inspecting, false);
  // I toggles it on the selected device; a test stops it and I then explains why.
  ui.onShortcut(press("i"));
  await settle(ui);
  assert.equal(c.inspecting, true);
  assert.equal(ui.requests.filter((r) => r.name === "snapshot").length, 2);
  assert.equal(bar[".ib-text"].textContent, "5 elements");
  c.setResult("running", "Testing");
  assert.equal(c.inspecting, false);
  ui.onShortcut(press("i"));
  assert.equal($("toast").textContent, "A test is running on Google Pixel 9.");
  assert.equal(c.inspecting, false);
});

test("Without element positions (vphone) the inspector lists the elements to choose from", async () => {
  const page = { engine: "vphone", offset: 0, elements: [
    { role: "Button", label: "Checkout", action: true },
    { role: "StaticText", label: "Total \u200e€ 12" },
  ] };
  const ui = await studio(0, (req) => (req.name === "snapshot" ? Response.json(page) : thumbnail()), {},
    [{ target: "iphone-1", engine: "vphone", profile: "C:/vms/main" }]);
  const c = ui.cards.get("iphone-1");
  c.el[".viewport"].show(true);
  await ui.tick(1000);
  c.el.img.onload();
  action(c, "Inspect on screen").onclick();
  await settle(ui);
  const hud = c.el[".screen-wrap"].children.find((n) => n.className === "inspect-hud");
  const list = hud[".hud-list"];
  assert.equal(list.hidden, false);
  assert.match(list[".hud-list-head"].textContent, /without their place on the screen/);
  const rows = list[".hud-items"].children;
  assert.deepEqual(rows.map((b) => [b.children[0].textContent, b.children[1].textContent]),
    [["Button", "Checkout"], ["StaticText", "Total \u200e€ 12"]]);
  assert.equal(hud.svg.innerHTML, '<rect class="hud-hot" x="0" y="0" width="0" height="0"/>');
  rows[0].onclick({ stopPropagation() {} });
  const menu = c.el.children.find((n) => n.className === "hud-menu");
  await menu.children.find((n) => n.className === "hud-menu-items").children[1].onclick();
  assert.equal(ui.document.getElementById("matrixBefore").value, "Checkout");
});

// ------------------------------------------------------------ Review 2 (iteration 2, round 2)
test("Review 2 (R2-01, F1, F5): an agent's boots get read-only tiles and rows, lose Start, and their names are not reused", async () => {
  const calls = [
    { actor: AGENT, target: "pixel-2", tool: "start_android", summary: "Start Android Pixel_7_Pro_API_36", since_ms: 18_000 },
    { actor: AGENT, target: "pixel-3", tool: "start_android", summary: "Start Android Pixel_Tablet_API_36", since_ms: 18_500 },
  ];
  const runner = agentRunner([feed([], 0, { ...connected, running: calls })]);
  const host = { os: "windows", total_mib: 16384, available_mib: 11673,
    boot: { limit: 1, queue_max: 8, running: 1, running_targets: ["pixel-2"], queued: ["pixel-3"] }, idle_pause_secs: 20 };
  const devices = { ...prepared, avds: { ok: true, output: "Pixel_7_Pro_API_36\nPixel_Tablet_API_36\nPixel_9\n" } };
  const sessions = [...oneAndroid(), { target: "pixel-2", engine: "Busy" }];
  const ui = await studio(0, () => new Promise(() => {}), devices, sessions, {}, { ...runner, host: () => host });
  const $ = ui.document.getElementById;
  await settle(ui);
  await ui.tick(800);
  await settle(ui);
  // Both boots are listed once, from the running calls (pixel-2 is also the Busy row).
  assert.deepEqual([...ui.foreignStarts()].map((f) => [f.target, f.profile, f.busy]),
    [["pixel-2", "Pixel_7_Pro_API_36", false], ["pixel-3", "Pixel_Tablet_API_36", false]]);
  // F1: the queued boot waits for the running one, never for itself.
  assert.deepEqual(JSON.parse(JSON.stringify(ui.bootQueue("pixel-3"))), { at: 1, waitingFor: ["pixel-2"] });
  assert.equal(ui.bootQueue("pixel-2"), null);
  // Read-only tiles on the stage say who starts what.
  const titles = $("pending").children.map((tile) => tile.children[0].children[1].children[0].textContent);
  assert.deepEqual(titles, ["Claude Code is starting Pixel_7_Pro_API_36", "Waiting to start Pixel_Tablet_API_36"]);
  // The saved AVDs move out of Ready to start, so neither can be started a second time.
  const savedNames = group($, "saved").children.map((row) => row[".dev-name"].textContent);
  assert.ok(!savedNames.includes("Pixel_7_Pro_API_36") && !savedNames.includes("Pixel_Tablet_API_36"), savedNames.join());
  const row = group($, "running").children.find((r) => r[".dev-name"].textContent === "Pixel_7_Pro_API_36");
  assert.ok(row, "the agent's boot has a sidebar row");
  assert.match(row.title, /Claude Code is starting this device/);
  // R2-07: the top bar counts it.
  assert.equal($("count").textContent, "1 running · 1 starting · 1 waiting");
  // F1: a start from this page never takes a name in use.
  assert.ok(ui.targetsInUse().has("pixel-3"));
  assert.equal(ui.nextName("start_android"), "pixel-4");
});

test("Review 2 (R2-04): per-device step numbers skip steps scoped to other devices", () => {
  return studio(0, () => Response.json({})).then((ui) => {
    const run = { args: { steps: [
      { name: "wait_ready" }, { name: "launch", only: ["pixel-1"] }, { name: "launch", only: ["iphone-1"] }, { name: "tap_element" },
    ] } };
    assert.deepEqual({ ...ui.deviceStep(run, "iphone-1", 3) }, { n: 2, of: 3 });
    assert.deepEqual({ ...ui.deviceStep(run, "pixel-1", 4) }, { n: 3, of: 3 });
    assert.equal(ui.deviceStep(run, "pixel-1", 3), null);
    assert.equal(ui.failedAtText(run, "iphone-1", 4), "step 3 of 3");
    // A step the device does not run falls back to the request number.
    assert.equal(ui.failedAtText(run, "pixel-1", 3), "step 3");
    assert.equal(ui.failedAtText(null, "pixel-1", 0), "");
  });
});

test("Review 2 (R2-05): the device menu has labelled groups, a pinned stop item and no view toggles", async () => {
  const ui = await studio(0, () => Response.json({}), {}, oneAndroid());
  const c = ui.cards.get("pixel-1");
  const menu = c.el[".action-list"].children;
  assert.deepEqual(menu.filter((b) => b.dataset.group).map((b) => b.dataset.group), ["App", "Inspect", "Agent", "Power", "Device"]);
  // Only the first group's label has no rule above it.
  assert.equal(menu[0].className, "icon-btn sm grp");
  assert.match(menu.find((b) => b.dataset.group === "Inspect").className, /\bsep grp$/);
  // Each label sits on an item that is never hidden.
  assert.ok(menu.filter((b) => b.dataset.group).every((b) => !b.hidden));
  assert.equal(menu.at(-1).title, "Stop emulator");
  assert.match(menu.at(-1).className, /\bdanger\b/);
  const titles = menu.map((b) => b.title);
  assert.ok(titles.includes("Show element list") && !titles.includes("Inspect visible elements"));
  // Focus this device and Device frame are palette (and F key) actions only.
  for (const label of ["Focus this device", "Device frame"]) {
    assert.ok(!titles.includes(label), label);
    assert.ok(action(c, label), label);
  }
  assert.ok([...ui.paletteSections("device frame")].flatMap(labels).includes("Device frame"));
});

test("Review 2 (R2-11, F6, R2-12): sleeping text is real and names the idle time; early capture timeouts read calm", async () => {
  let host = null;
  const sessions = [{ ...twoDevices()[0], keep_awake: false, sleeping: true, paused: true }];
  const ui = await studio(0, () => Response.json({}), {}, sessions, {}, {
    keepAwake: () => ({ ok: true }), host: () => host ?? new Response(null, { status: 503 }),
  });
  const $ = ui.document.getElementById;
  await settle(ui);
  const c = ui.cards.get("pixel-1");
  const state = c.el[".screen-wrap"][".screen-state"];
  assert.equal(state[".screen-state-note"].hidden, false);
  assert.equal(state[".screen-state-note"].textContent ?? "Wakes on your next action", "Wakes on your next action");
  assert.match(c.el[".screen-wrap"].title, /while it was idle/);
  // F6: once GET /host gives the idle time, the card and its sidebar row say it.
  host = { os: "windows", total_mib: 16384, available_mib: 11673, boot: {}, idle_pause_secs: 20 };
  ui.runCommand("new-device");
  await settle(ui);
  assert.match(c.el[".screen-wrap"].title, /after 20 s without activity/);
  const row = group($, "running").children.find((r) => r.title.includes("pixel-1"));
  assert.match(row.title, /after 20 s without activity/);
  // Paused on purpose: no wake note.
  c.setSleep(false);
  assert.equal(state[".screen-state-note"].hidden, true);
  // R2-12: a timeout is a calm retry for the first failures, then the runner's message.
  const msg = "capture pixel-1: QMP screendump timed out after 5 s: the guest display may still be starting";
  assert.deepEqual({ ...ui.captureNote(msg, 1) }, { text: "Screen not ready yet · retrying", quiet: true });
  assert.deepEqual({ ...ui.captureNote(msg, 3) }, { text: "Screen not ready yet · retrying", quiet: true });
  assert.deepEqual({ ...ui.captureNote(msg, 4) }, { text: msg, quiet: false });
  assert.deepEqual({ ...ui.captureNote("adb: device offline", 1) }, { text: "adb: device offline", quiet: false });
});

test("Review 2 (R2-14, F4): grid rows name a scoped step's platform; inspector steps run on the inspected device", async () => {
  const ui = await studio(0, () => Response.json({}), prepared, twoDevices());
  const $ = ui.document.getElementById;
  assert.equal(ui.scopeWord(null, ["pixel-1"]), "Android");
  assert.equal(ui.scopeWord(null, ["iphone-1"]), "iPhone");
  assert.equal(ui.scopeWord(null, ["pixel-1", "iphone-1"]), "2 devices");
  assert.equal(ui.scopeWord(null, ["gone-1"]), "gone-1");
  // F4: from a closed Test panel, only the inspected device is checked.
  assert.equal(ui.addInspectStep("pixel-1", "tap", "Increment"), true);
  const boxes = () => $("matrixTargets").querySelectorAll("input").map((i) => [i.value, i.checked]);
  assert.deepEqual(boxes(), [["pixel-1", true], ["iphone-1", false]]);
  assert.equal($("matrixStatus").textContent, "Added “Increment” as the Tap step.");
  // With the form open, the user's choice is kept and the status names the scope.
  $("matrixTargets").querySelectorAll("input")[1].checked = true;
  ui.addInspectStep("pixel-1", "expect", "Count 1");
  assert.deepEqual(boxes(), [["pixel-1", true], ["iphone-1", true]]);
  assert.equal($("matrixStatus").textContent, "Added “Count 1” as the Expect step · runs on 2 devices.");
  // From JSON mode the form says it switched, and the Evidence choice stays.
  $("matrixAdvanced").onclick();
  $("matrixEvidence").value = "always";
  ui.addInspectStep("pixel-1", "before", "Checkout");
  assert.equal($("matrixEvidence").value, "always");
  assert.match($("matrixStatus").textContent, /Switched to Guided; your JSON steps are kept\.$/);
});

test("Review 2 (security): actor names, icon lookups, secret masking and a closed agent panel", async () => {
  // OWNER-1: the page's token is a real 48-hex value now (was "#test").
  const config = { mcpServers: { "mobile-runner": { command: "mr", args: ["mcp"], env: { MOBILE_STUDIO_URL: "http://127.0.0.1:5/#" + TOKEN } } } };
  const ui = await studio(0, () => Response.json({}), prepared, [], {}, { mcp: config });
  const $ = ui.document.getElementById;
  // SEC-10: an agent cannot pass itself off as the person or Studio.
  assert.equal(ui.actorName("mcp:You"), "Agent “You”");
  assert.equal(ui.actorName("mcp:studio"), "Agent “studio”");
  assert.equal(ui.actorName("mcp:Claude Code"), "Claude Code");
  assert.equal(ui.actorName("mcp:"), "mcp:");
  // SEC-12: a tool named after an Object.prototype key draws the neutral icon.
  ui.mergeActivity({ events: [agentEvent(1, { tool: "constructor", summary: "odd" }), agentEvent(2, { tool: "__proto__" })],
    next: 2, truncated: false, agents: [], running: [], now_ms: 20_000 });
  assert.doesNotThrow(() => ui.renderActivity());
  // SEC-13: masking keeps ordinary IDs and hides URL fragments and long hex keys.
  assert.equal(ui.scrubSecrets("tap #login_button_primary"), "tap #login_button_primary");
  assert.equal(ui.scrubSecrets("open http://127.0.0.1:5/#abc"), "open http://127.0.0.1:5/#" + "•".repeat(12));
  assert.equal(ui.scrubSecrets("key " + "ab12".repeat(12)), "key " + "•".repeat(12));
  // R2-19: runner labels get Studio's curly quotes for display only.
  assert.equal(ui.displayQuotes('Tap "OK" then "Done"'), "Tap “OK” then “Done”");
  // SEC-05: closing the agent panel forgets a revealed token.
  await $("copyMcp").onclick();
  $("mcpReveal").onclick();
  assert.ok($("mcpCode").textContent.includes("#" + TOKEN));
  $("mcpDialog").close();
  $("mcpDialog").onclose();
  assert.equal($("mcpCode").textContent, "");
  await $("copyMcp").onclick();
  assert.ok(!$("mcpCode").textContent.includes("#" + TOKEN));
});

test("Review 2 (SEC-A11Y-01, SEC-A11Y-03, R2-16, F3, F2): focus follows Take over, one announcement, an idle agent and stale snapshots", async () => {
  const sessions = oneAndroid();
  const running = { actor: AGENT, target: "pixel-1", tool: "tap_element", summary: 'Tap "Increment"', since_ms: 19_500 };
  const runner = agentRunner([feed([], 0, { ...connected, running: [running] })]);
  const ui = await studio(0, () => Response.json({}), {}, sessions, {}, runner);
  const $ = ui.document.getElementById;
  const said = [];
  const sr = $("srStatus");
  Object.defineProperty(sr, "textContent", { get: () => said.at(-1) ?? "", set: (v) => said.push(v) });
  const c = ui.cards.get("pixel-1");
  const banner = c.el[".agent-banner"], strip = c.el[".held-strip"];
  // SEC-A11Y-01: focus on Take over moves to Hand back, not to the page.
  let focused = null;
  ui.document.activeElement = banner[".take-over"];
  banner.contains = (node) => node === banner[".take-over"];
  strip[".hand-back"].focus = () => { focused = "hand-back"; };
  await banner[".take-over"].onclick();
  assert.equal(strip.hidden, false);
  assert.equal(focused, "hand-back");
  delete ui.document.activeElement;
  // SEC-A11Y-03: an agent's arrival is announced once, however many polls repeat it.
  runner.replies = [feed([], 0, { agents: [], now_ms: 20_500 })];
  await ui.tick(5000);
  await settle(ui);
  runner.replies = [feed([], 0, { ...connected, now_ms: 21_000 })];
  for (let i = 0; i < 4; i++) {
    await ui.tick(1500);
    await settle(ui);
  }
  assert.equal(said.filter((s) => s === "Claude Code connected.").length, 1);
  // R2-16: over a minute since its last request, the footer says how long ago.
  runner.held = [];
  runner.replies = [feed([], 0, { agents: [{ actor: AGENT, last_seen_ms: 19_000, calls: 3 }], now_ms: 19_000 + 4 * 60_000 })];
  await ui.tick(1500);
  await settle(ui);
  assert.equal($("mcpLabel").textContent, "Claude Code · active 4 min ago");
  assert.equal($("mcpLabel").className, "badge agent idle");
  assert.equal($("mcpLabel").dataset.agentStatus, "idle");
  // F3: an agent's input makes an open snapshot stale; a read-only call does not.
  let stale = 0;
  c.onInteract = () => stale++;
  runner.replies = [feed([agentEvent(7, { ts_ms: 260_000 }), agentEvent(8, { tool: "snapshot", summary: "Read the screen", read_only: true, ts_ms: 260_001 })], 8,
    { ...connected, now_ms: 260_002 })];
  await ui.tick(1500);
  await settle(ui);
  assert.equal(stale, 1);
  // Review 3 (C30): a failed tap or test may have changed the screen before it failed, so it
  // makes the snapshot stale too; a refused (blocked) call never ran and a read changes nothing.
  runner.replies = [feed([
    agentEvent(9, { tool: "tap_element", summary: 'Tap "Pay"', ok: false, error: "no element labelled Pay", ts_ms: 260_010 }),
    agentEvent(10, { tool: "run_matrix", target: undefined, targets: ["pixel-1"], summary: "Run a test on 1 device",
      ok: false, error: "step 3 failed", ts_ms: 260_011 }),
    agentEvent(11, { ok: false, blocked: true, error: "pixel-1 is held by a person", ts_ms: 260_012 }),
    agentEvent(12, { tool: "screenshot", summary: "Screenshot", read_only: true, ok: false, error: "timeout", ts_ms: 260_013 }),
  ], 12, { ...connected, now_ms: 260_014 })];
  await ui.tick(1500);
  await settle(ui);
  assert.equal(stale, 3);
  // F2: a click on an Android card's header selects it without typing into it.
  const down = { button: 0, target: c.el[".card-head"], preventDefault() { this.prevented = true; } };
  let chip = false;
  c.el[".id-chip"].focus = () => { chip = true; };
  c.el.onmousedown(down);
  assert.equal(down.prevented, true);
  assert.equal(chip, true);
  const onScreen = { button: 0, target: { closest: () => true }, preventDefault() { this.prevented = true; } };
  c.el.onmousedown(onScreen);
  assert.equal(onScreen.prevented, undefined);
});

test("Review 2 (R2-08, R2-23): the host bar is for local boots and first run has one primary button", async () => {
  const first = await studio(0, () => Response.json({}), { host: { os: "windows" } });
  await settle(first);
  assert.equal(first.document.getElementById("sideNew").className, "btn new-btn");
  const ui = await studio(0, () => Response.json({}), prepared, [], {}, {
    host: () => ({ os: "windows", total_mib: 16384, available_mib: 11673, boot: {}, idle_pause_secs: 20 }),
  });
  const $ = ui.document.getElementById;
  await settle(ui);
  assert.equal($("sideNew").className, "btn new-btn primary");
  ui.runCommand("new-device");
  await settle(ui);
  assert.equal($("hostBar").hidden, false);
  assert.deepEqual([$("hostQueue").textContent, $("hostQueue").hidden], ["", true]);
  assert.notEqual($("newDialog").dataset.kind, "connect");
  $("kindConnect").onclick();
  assert.equal($("newDialog").dataset.kind, "connect");
  // SEC-04: a hidden page reads /host no more; coming back reads it once.
  const count = ui.hostRequests.length;
  ui.document.hidden = true;
  await ui.tick(60000);
  await settle(ui);
  assert.equal(ui.hostRequests.length, count);
  ui.document.hidden = false;
  ui.fire("visibilitychange");
  await settle(ui);
  assert.equal(ui.hostRequests.length, count + 1);
});

// ------------------------------------------------------------ Review 3: UI fixes
// One regression test (or a marked extension of an earlier one) per round 3 finding.

test("Review 3 (OWNER-1, C09): the token stays in memory; a wrong or missing fragment sends nothing and says the link expired", async () => {
  // A valid link: sessionStorage is never touched and the token travels in a header only.
  const ok = await studio(0, () => Response.json({}), {}, oneAndroid(), { stored: {}, patch: true });
  await settle(ok);
  assert.deepEqual(ok.storageTouches, []);
  assert.notEqual(ok.document.getElementById("expiredDialog").open, true);
  assert.ok(ok.fetches.length > 0);
  assert.ok(ok.fetches.every(({ url, headers }) => !url.includes(TOKEN) && headers?.["X-Mobile-Token"] === TOKEN));
  for (const hash of ["#whatever", "", "#" + TOKEN.slice(1), "#" + TOKEN + "0", "#" + TOKEN.slice(1) + "g"]) {
    const ui = await studio(0, () => Response.json({}), {}, oneAndroid(), { stored: {}, patch: true }, { hash });
    const $ = ui.document.getElementById;
    await settle(ui);
    await ui.tick(10000);
    ui.fire("visibilitychange");
    await ui.refresh(false);
    ui.runCommand("density-compact");
    await ui.tick(1000);
    assert.deepEqual(ui.fetches, [], JSON.stringify(hash));
    assert.equal(ui.cards.size, 0);
    assert.equal($("expiredDialog").open, true);
    assert.equal($("expiredTitle").textContent, "Link expired");
    assert.equal($("expiredText").textContent, LINK_EXPIRED);
    assert.equal($("srStatus").textContent, LINK_EXPIRED);
    assert.equal(ui.document.title, "Link expired – Mobile Runner Studio");
    // Escape does not leave it, and a sheet closed another way opens again.
    const esc = { preventDefault() { this.prevented = true; } };
    $("expiredDialog").oncancel(esc);
    assert.equal(esc.prevented, true);
    $("expiredDialog").close();
    $("expiredDialog").onclose();
    assert.equal($("expiredDialog").open, true);
    assert.deepEqual(ui.storageTouches, []);
  }
});

test("Review 3 (OWNER-1, C09): a 403 Session token required stops every poll, timer and request for good", async () => {
  const restarted = { now: false };
  const runner = agentRunner([feed([], 0, connected)]);
  const ui = await studio(0, () => Response.json({}), {}, oneAndroid(), { stored: {}, patch: true },
    { ...runner, refuse: () => restarted.now });
  const $ = ui.document.getElementById;
  await settle(ui);
  const c = ui.cards.get("pixel-1");
  assert.notEqual($("expiredDialog").open, true);
  // The runner restarted with a new token: its next answer is a 403.
  restarted.now = true;
  await ui.tick(1500);
  await settle(ui);
  assert.equal($("expiredDialog").open, true);
  assert.equal($("expiredText").textContent, LINK_EXPIRED);
  const seen = ui.fetches.length;
  // Nothing reaches the runner any more: no poll, preview, prefs save, click or refresh.
  await ui.tick(60000);
  ui.fire("visibilitychange");
  await ui.refresh(false);
  ui.runCommand("density-compact");
  ui.setDisplayName(c.nameKey, "Kasse", c.defaultName());
  await c.actions.find((a) => a.id === "home").button.onclick();
  await ui.tick(5000);
  await settle(ui);
  assert.equal(ui.fetches.length, seen);
  assert.equal(cardNote(c), LINK_EXPIRED);
  assert.deepEqual(ui.storageTouches, []);
});

test("Review 3 (C03): Run again never sends a run's steps to another device that took its name; the same device reruns", async () => {
  const STEPS = [{ name: "type_text", arguments: { text: "hunter2-PW" } }];
  const sessions = oneAndroid();
  const ui = await studio(0, (req) => (req.name === "run_matrix"
    ? Response.json({ ok: true, results: [{ target: "pixel-1", ok: true, completed: 1, duration_ms: 5 }] })
    : Response.json({})), {}, sessions);
  const $ = ui.document.getElementById;
  const runs = () => ui.requests.filter((r) => r.name === "run_matrix").map((r) => r.arguments);
  $("matrixBtn").onclick();
  $("matrixAdvanced").onclick();
  $("matrixSteps").value = JSON.stringify(STEPS);
  $("matrixEvidence").value = "failure";
  $("matrixLogs").checked = true;
  await $("matrixForm").onsubmit(submit);
  assert.deepEqual(runs(), [{ targets: ["pixel-1"], steps: STEPS, evidence: { when: "failure", logs: true } }]);
  // The emulator is gone and a USB phone now has the name pixel-1.
  sessions[0] = { target: "pixel-1", engine: "Android", serial: "R58M123ABC", detail: pixelDetail };
  await ui.refresh(false);
  await $("runAgain").onclick();
  await settle(ui);
  assert.equal(runs().length, 1);
  const message = "pixel-1 is now a different device. Select it again to test it.";
  assert.equal($("matrixStatus").textContent, message);
  assert.equal($("srStatus").textContent, message);
  // The form holds the run's scenario, with that device unselected and logs off.
  assert.deepEqual(JSON.parse($("matrixSteps").value), STEPS);
  const inputs = $("matrixTargets").querySelectorAll("input");
  assert.deepEqual(inputs.map((i) => [i.value, i.checked]), [["pixel-1", false]]);
  assert.equal($("matrixLogs").checked, false);
  // Choosing it again is a new decision.
  inputs[0].checked = true;
  inputs[0].onchange();
  await $("matrixForm").onsubmit(submit);
  assert.deepEqual(runs()[1], { targets: ["pixel-1"], steps: STEPS, evidence: { when: "failure", logs: false } });
  // Control: the same device reruns the exact scenario at once.
  await $("runAgain").onclick();
  assert.equal(runs().length, 3);
  assert.deepEqual(runs()[2], runs()[1]);
});

test("Review 3 (C19): an earlier run's final state, still listed, is never taken for the new run's progress", async () => {
  let pending = false, finish;
  const status = { targets: {}, now_ms: 0 };
  const ui = await studio(0, (req) => req.name !== "run_matrix" ? Response.json({})
    : !pending ? Response.json({ ok: false, results: [{ target: "pixel-1", ok: false, failed_step: 1, tool: "wait_ready", duration_ms: 200, error: "not ready" }] })
      : new Promise((resolve) => { finish = () => resolve(Response.json({ ok: true, results: [{ target: "pixel-1", ok: true, completed: 1, duration_ms: 900 }] })); }),
  {}, oneAndroid(), {}, { matrixStatus: () => status });
  const $ = ui.document.getElementById;
  const c = ui.cards.get("pixel-1");
  await runJson(ui, [{ name: "wait_ready", arguments: {} }]);
  // The runner keeps run 1's final state listed for a minute after it ended.
  const now = Date.now();
  status.now_ms = now;
  status.targets = { "pixel-1": progress({ run_id: 1, state: "failed", phase: "done", step: 1, index: 1, total: 1, tool: "wait_ready",
    label: "Wait until ready", started_ms: now - 300, step_started_ms: now - 300, finished_ms: now - 100,
    completed: [{ step: 1, index: 1, ok: false, duration_ms: 200 }] }) };
  pending = true;
  const done = $("runAgain").onclick();
  await settle(ui);
  // The baseline is read before run_matrix is sent.
  const order = ui.fetches.filter((f) => f.url === "/matrix-status" || f.name === "run_matrix").map((f) => f.name || f.url);
  assert.deepEqual(order.slice(-2), ["/matrix-status", "run_matrix"]);
  await ui.tick(1000);
  await settle(ui);
  assert.equal(c.testing, true);
  assert.equal(c.el[".card-result"].textContent, "Testing");
  assert.match(runRow($, "pixel-1").children[1].textContent, /^Running · /);
  // Run 2 starts on the runner: its running state is the new run's.
  status.targets = { "pixel-1": progress({ run_id: 2, state: "running", phase: "step", step: 1, index: 1, total: 1, tool: "wait_ready",
    label: "Wait until ready", started_ms: now + 50, step_started_ms: now + 50, completed: [] }) };
  await ui.tick(1000);
  await settle(ui);
  assert.match(runRow($, "pixel-1").children[1].textContent, /^Step 1 of 1 · /);
  assert.equal(c.el[".card-result"].textContent, "Testing · 1 of 1");
  assert.equal(c.testing, true);
  finish();
  await done;
  await settle(ui);
  assert.equal(c.el[".card-result"].textContent, "Passed");
});

test("Review 3 (C20): while a test runs on a device, its controls change nothing and say why; afterwards they work", async () => {
  let finish;
  const ui = await studio(0, (req) => req.name === "run_matrix"
    ? new Promise((resolve) => { finish = () => resolve(Response.json({ ok: true, results: [{ target: "pixel-1", ok: true, completed: 3, duration_ms: 900 }] })); })
    : Response.json({}), {}, oneAndroid(), { stored: { lastApp: { "avd:Pixel_9": { path: "C:\\b\\app.apk", id: "org.demo" } } }, patch: true });
  const $ = ui.document.getElementById;
  await settle(ui);
  const c = ui.cards.get("pixel-1");
  const deviceCalls = () => ui.requests.filter((r) => r.url === "/call" && r.name !== "run_matrix").map((r) => r.name);
  const home = c.actions.find((a) => a.id === "home");
  const locked = [home, ...["Reload app", "Install from file…", "Stop emulator"].map((label) => c.actions.find((a) => a.id.endsWith(":" + label)))];
  assert.ok(locked.every(Boolean));
  const done = runJson(ui, THREE_STEPS);
  await settle(ui);
  assert.equal(c.testing, true);
  for (const a of locked) {
    assert.equal(a.button.disabled, true, a.id);
    assert.equal(a.why, "A test is running on this device", a.id);
  }
  // Clicks, the shortcut and a dropped APK still get through to the handlers: each refuses.
  await home.button.onclick();
  ui.onShortcut(press("1"));
  ui.onShortcut(press("R", { shiftKey: true }));
  await c.reload();
  await c.stop();
  await c.el.ondrop({ preventDefault() {}, dataTransfer: { files: [{ name: "Demo.apk" }] } });
  await settle(ui);
  assert.deepEqual(deviceCalls(), []);
  assert.equal(ui.fetches.filter((f) => f.url === "/upload").length, 0);
  assert.notEqual($("promptDialog").open, true);
  assert.equal(cardNote(c), "A test is running on this device.");
  assert.equal(c.el[".card-note"].className, "card-note show err");
  assert.equal($("srStatus").textContent, "A test is running on Google Pixel 9.");
  finish();
  await done;
  await settle(ui);
  assert.equal(c.testing, false);
  for (const a of locked) assert.deepEqual([a.button.disabled, a.why], [false, undefined], a.id);
  await home.button.onclick();
  await c.reload();
  await settle(ui);
  assert.deepEqual(deviceCalls(), ["press_key", "reload_app"]);
});

test("Review 3 (C21): Edit test on an older run puts that run's scenario back, with logs off and nothing saved", async () => {
  const ui = await studio(0, (req) => (req.name === "run_matrix"
    ? Response.json({ ok: true, results: req.arguments.targets.map((target) => ({ target, ok: true, completed: req.arguments.steps.length, duration_ms: 5 })) })
    : Response.json({})), {}, twoDevices(), { stored: {}, patch: true });
  const $ = ui.document.getElementById;
  await settle(ui);
  const inputs = () => $("matrixTargets").querySelectorAll("input");
  const picked = () => inputs().map((i) => [i.value, i.checked]);
  const runs = () => ui.requests.filter((r) => r.name === "run_matrix").map((r) => r.arguments);
  // Run A: three JSON steps on pixel-1 only.
  $("matrixBtn").onclick();
  $("matrixAdvanced").onclick();
  const iphone = inputs().find((i) => i.value === "iphone-1");
  iphone.checked = false;
  iphone.onchange();
  $("matrixSteps").value = JSON.stringify(THREE_STEPS);
  await $("matrixForm").onsubmit(submit);
  // Edit test on the run the form came from leaves the form as it is.
  $("editTest").onclick();
  assert.deepEqual(JSON.parse($("matrixSteps").value), THREE_STEPS);
  // Run B: one step on both devices, with logs.
  for (const i of inputs()) {
    i.checked = true;
    i.onchange();
  }
  $("matrixSteps").value = JSON.stringify(THREE_STEPS.slice(0, 1));
  $("matrixEvidence").value = "failure";
  $("matrixLogs").checked = true;
  await $("matrixForm").onsubmit(submit);
  assert.deepEqual(runs().map((a) => [a.targets, a.steps.length]), [[["pixel-1"], 3], [["pixel-1", "iphone-1"], 1]]);
  await ui.tick(400);
  const saved = [ui.prefsPatches.length, ui.prefsWrites.length];
  // Open A from Runs, then Edit test: A's steps and devices are back, and log consent is asked again.
  $("matrixRuns").children[1].onclick();
  assert.match($("matrixSummary").textContent, /^1 of 1 device passed/);
  $("editTest").onclick();
  assert.deepEqual(JSON.parse($("matrixSteps").value), THREE_STEPS);
  assert.deepEqual(picked(), [["pixel-1", true], ["iphone-1", false]]);
  assert.equal($("matrixLogs").checked, false);
  await ui.tick(400);
  assert.deepEqual([ui.prefsPatches.length, ui.prefsWrites.length], saved);
  await $("matrixForm").onsubmit(submit);
  assert.deepEqual([runs()[2].targets, runs()[2].steps], [["pixel-1"], THREE_STEPS]);
});

test("Review 3 (C22): Local build with no build is refused for Copy and Run; Installed app launches only", async () => {
  const ui = await studio(0, () => Response.json({ ok: true, results: [] }), {}, oneAndroid());
  const $ = ui.document.getElementById;
  $("matrixBtn").onclick();
  $("matrixAndroidBuild").onclick();
  $("matrixAndroidPath").value = "  ";
  $("matrixAndroidId").value = "org.demo";
  let focused = null;
  $("matrixAndroidPath").focus = () => { focused = "matrixAndroidPath"; };
  await $("copyScenario").onclick();
  assert.equal($("matrixStatus").textContent, "Enter the APK file or choose Installed app.");
  assert.equal(focused, "matrixAndroidPath");
  assert.equal(ui.clipboard.text, undefined);
  await $("matrixForm").onsubmit(submit);
  assert.equal($("matrixStatus").textContent, "Enter the APK file or choose Installed app.");
  assert.equal(ui.requests.length, 0);
  $("matrixAndroidInstalled").onclick();
  await $("copyScenario").onclick();
  assert.deepEqual(JSON.parse(ui.clipboard.text)[0].arguments.steps.map((s) => s.name), ["wait_ready", "launch"]);
  await $("matrixForm").onsubmit(submit);
  assert.equal(ui.requests.filter((r) => r.name === "run_matrix").length, 1);
  // The same for an iPhone.
  const ios = await studio(0, () => Response.json({ ok: true, results: [] }), {}, [twoDevices()[1]]);
  const $i = ios.document.getElementById;
  $i("matrixBtn").onclick();
  $i("matrixIosBuild").onclick();
  $i("matrixIosId").value = "org.demo.ios";
  await $i("matrixForm").onsubmit(submit);
  assert.equal($i("matrixStatus").textContent, "Enter the build or choose Installed app.");
  assert.equal(ios.requests.length, 0);
});

test("Review 3 (C23): a pasted build's engine is remembered with its path, so a new page still refuses another engine", async () => {
  const p = { stored: {}, patch: true };
  const build = { engine: "isim", id: "org.test.demo", path: "C:\\QA λ\\Sample.app" };
  let ui = await studio(0, () => Response.json({}), {}, [{ target: "iphone-1", engine: "isim", profile: "iphone15" }], p);
  let $ = ui.document.getElementById;
  await settle(ui);
  $("matrixBtn").onclick();
  $("matrixIosPath").value = JSON.stringify(build);
  $("matrixIosPath").oninput();
  await $("copyScenario").onclick();
  await ui.tick(400);
  assert.deepEqual(ui.prefsPatches.map((x) => x.body), [{ test: { iosPath: build.path, iosId: build.id, iosEngine: "isim" } }]);
  // A new page with only an x86Sim phone: the remembered build still says isim.
  ui = await studio(0, () => Response.json({}), {}, [twoDevices()[1]], { stored: p.stored, patch: true });
  $ = ui.document.getElementById;
  await settle(ui);
  $("matrixBtn").onclick();
  assert.equal($("matrixIosPath").value, build.path);
  assert.equal($("matrixIosPath").dataset.buildEngine, "isim");
  await $("matrixForm").onsubmit(submit);
  assert.match($("matrixStatus").textContent, /^This build targets isim\. Deselect x86Sim/);
  assert.equal(ui.requests.length, 0);
  // An engine without its path, or one Studio doesn't know, is dropped.
  for (const test of [{ iosEngine: "isim" }, { iosPath: "a.app", iosEngine: "xcode" }]) {
    const other = await studio(0, () => Response.json({}), {}, [], { stored: { test }, patch: true });
    await settle(other);
    assert.equal(other.prefs.data.test?.iosEngine, undefined, JSON.stringify(test));
  }
});

test("Review 3 (C24): Reload app keeps a build and package only once they reloaded", async () => {
  let fail = true;
  const ui = await studio(0, (req) => (req.name === "reload_app" && fail
    ? new Response("org.demo is not installed", { status: 500 }) : Response.json({})), {}, oneAndroid(), { stored: {}, patch: true });
  const $ = ui.document.getElementById;
  await settle(ui);
  const c = ui.cards.get("pixel-1");
  const reloads = () => ui.requests.filter((r) => r.name === "reload_app").length;
  const build = "C:\\builds\\app-debug.apk";
  action(c, "Reload app").onclick();
  $("promptInput").value = build;
  $("promptInput2").value = "org.demo";
  await $("promptForm").onsubmit(submit);
  await settle(ui);
  assert.equal(reloads(), 1);
  assert.equal(cardNote(c), "org.demo is not installed");
  await ui.tick(400);
  assert.equal(ui.prefsPatches.length, 0);
  assert.equal(ui.prefs.data.lastApp, undefined);
  // The next reload asks again, prefilled, instead of repeating the pair that failed.
  ui.onShortcut(press("1"));
  ui.onShortcut(press("R", { shiftKey: true }));
  await ui.tick();
  assert.equal($("promptDialog").open, true);
  assert.deepEqual([$("promptInput").value, $("promptInput2").value], [build, "org.demo"]);
  assert.equal(reloads(), 1);
  // It reloads: the pair is kept and saved, and Shift R uses it.
  fail = false;
  await $("promptForm").onsubmit(submit);
  await ui.tick(400);
  assert.deepEqual(ui.prefsPatches.map((x) => x.body), [{ lastApp: { "avd:Pixel_9": { path: build, id: "org.demo" } } }]);
  ui.onShortcut(press("R", { shiftKey: true }));
  await settle(ui);
  assert.equal(reloads(), 3);
  // A saved pair that stops reloading is asked for again; nothing new is saved.
  fail = true;
  ui.onShortcut(press("R", { shiftKey: true }));
  await settle(ui);
  assert.equal(reloads(), 4);
  $("promptDialog").close();
  ui.onShortcut(press("R", { shiftKey: true }));
  await ui.tick();
  assert.equal($("promptDialog").open, true);
  assert.equal(reloads(), 4);
  await ui.tick(400);
  assert.equal(ui.prefsPatches.length, 1);
});

test("Review 3 (C25): iPhone VMs are keyed by their full path; an old folder-name entry fits one VM and only prefills Reload", async () => {
  const vm = (target, profile) => ({ target, engine: "vphone", profile });
  const stored = () => ({ names: { "vphone:iPhone-17": "Old name" }, lastApp: { "vphone:iPhone-17": { path: "C:\\b\\App.ipa", id: "org.demo" } } });
  // Two VMs with one folder name in different places: two keys, and the old name fits neither.
  let ui = await studio(0, () => Response.json({}), {}, [vm("vm-1", "C:\\vms\\iPhone-17"), vm("vm-2", "D:\\other\\iPhone-17\\")], { stored: stored(), patch: true });
  await settle(ui);
  assert.deepEqual([...ui.cards.values()].map((c) => c.nameKey), ["vphone:C:\\vms\\iPhone-17", "vphone:D:\\other\\iPhone-17"]);
  assert.deepEqual([...ui.cards.values()].map((c) => c.el[".card-name"].textContent), ["iPhone-17", "iPhone-17"]);
  // One such VM: the old name still shows, and a rename moves it to the full-path key.
  ui = await studio(0, () => Response.json({}), {}, [vm("vm-1", "C:\\vms\\iPhone-17")], { stored: stored(), patch: true });
  const $ = ui.document.getElementById;
  await settle(ui);
  const c = ui.cards.get("vm-1");
  assert.equal(c.el[".card-name"].textContent, "Old name");
  ui.setDisplayName(c.nameKey, "New name", c.defaultName());
  await ui.tick(400);
  assert.deepEqual(ui.prefsPatches.at(-1).body, { names: { "vphone:iPhone-17": null, "vphone:C:\\vms\\iPhone-17": "New name" } });
  // Its old Reload app entry only fills in the question: nothing reloads until it is confirmed.
  action(c, "Reload app").onclick();
  await ui.tick();
  assert.equal($("promptDialog").open, true);
  assert.deepEqual([$("promptInput").value, $("promptInput2").value], ["C:\\b\\App.ipa", "org.demo"]);
  assert.equal(ui.requests.filter((r) => r.name === "reload_app").length, 0);
});

test("Review 3 (C28): clipping never splits a character, and a runner field of 192 characters plus … is kept as sent", async () => {
  const ui = await studio(0, () => Response.json({}), {}, oneAndroid());
  const lone = /[\uD800-\uDBFF](?![\uDC00-\uDFFF])|(?<![\uD800-\uDBFF])[\uDC00-\uDFFF]/;
  const emoji = "😀".repeat(101);
  assert.deepEqual([ui.hudElement({ role: "Text", label: emoji }).label, ui.hudElement({ role: "Text", label: emoji }).clipped], [emoji, false]);
  const fromRunner = "😀".repeat(192) + "…";
  assert.deepEqual([ui.hudElement({ label: fromRunner }).label, ui.hudElement({ label: fromRunner }).clipped], [fromRunner, false]);
  const long = ui.hudElement({ role: "Text", label: "a" + "😀".repeat(300) });
  assert.equal(long.clipped, true);
  assert.equal(Array.from(long.label).length, 193);
  assert.ok(long.label.endsWith("…") && !lone.test(long.label));
  for (const max of [1, 2, 59, 60, 160, 200]) {
    const out = ui.clipText("a" + "😀".repeat(300), max);
    assert.equal(Array.from(out).length, max);
    assert.ok(!lone.test(out), String(max));
  }
  assert.equal(ui.cleanProgress({ total: 1, step: 1, label: "😀".repeat(300) }).label, "😀".repeat(160));
  // The inspector's label goes into the step as it is.
  ui.addInspectStep("pixel-1", "tap", emoji);
  assert.equal(ui.document.getElementById("matrixTap").value, emoji);
});

test("Review 3 (C29): a label from the inspector is matched exactly, spaces and line breaks included; typed text is trimmed", async () => {
  const ui = await studio(0, () => Response.json({}), {}, oneAndroid());
  const $ = ui.document.getElementById;
  ui.addInspectStep("pixel-1", "tap", " Pay ");
  ui.addInspectStep("pixel-1", "expect", "Total\n12 €");
  assert.equal($("matrixTap").value, " Pay ");
  // A single-line field cannot show the line break; the step keeps it.
  assert.equal($("matrixExpected").value, "Total12 €");
  $("matrixAndroidId").value = "org.demo";
  $("matrixBefore").value = "  Count 0 ";
  await $("copyScenario").onclick();
  const labels = () => JSON.parse(ui.clipboard.text)[0].arguments.steps
    .filter((s) => s.arguments.label !== undefined).map((s) => [s.name, s.arguments.label]);
  assert.deepEqual(labels(), [["wait_for", "Count 0"], ["tap_element", " Pay "], ["wait_for", "Total\n12 €"]]);
  // Once edited by hand, the field is typed text again.
  $("matrixExpected").value = "Total 12 € ";
  await $("copyScenario").onclick();
  assert.deepEqual(labels().at(-1), ["wait_for", "Total 12 €"]);
});

test("Review 3 (C27): inspector steps use only the fields the device's engine can match", async () => {
  const ui = await studio(0, () => Response.json({}));
  const t = (e, engine, kind) => ui.hudText(e, engine, kind);
  assert.equal(t({ value: "Pay" }, "Android"), "Pay");
  assert.equal(t({ value: "Pay" }, "isim", "wait"), "Pay");
  assert.deepEqual([t({ id: "volume", value: "50" }, "x86Sim", "tap"), t({ id: "volume", value: "50" }, "x86Sim", "wait")], ["volume", "volume"]);
  assert.deepEqual([t({ value: "50" }, "x86Sim", "tap"), t({ value: "50" }, "x86Sim", "wait")], ["", ""]);
  assert.deepEqual([t({ label: "Pay", id: "pay" }, "Appium", "tap"), t({ label: "Pay", id: "pay" }, "Appium", "wait")], ["pay", "Pay"]);
  assert.deepEqual([t({ label: "Pay" }, "Appium", "tap"), t({ label: "Pay" }, "Appium", "wait")], ["", "Pay"]);
  assert.equal(t({ id: "pay", value: "Pay" }, "vphone", "tap"), "pay");
  assert.equal(t({ label: "Pay", secure: true }, "Android"), "");
  // On an x86Sim phone: an element with an ID is offered by its ID; one with a value only is not offered.
  const page = { engine: "x86sim", offset: 0, elements: [
    { role: "Slider", id: "volume", value: "50", action: true, bounds: [0, 0, 600, 1200] },
    { role: "StaticText", value: "50", bounds: [600, 0, 600, 1200] },
  ] };
  const x = await studio(0, (req) => (req.name === "snapshot" ? Response.json(page) : thumbnail()), {}, [twoDevices()[1]]);
  const c = x.cards.get("iphone-1");
  c.el[".viewport"].show(true);
  await x.tick(1000);
  c.el.img.onload();
  action(c, "Inspect on screen").onclick();
  await settle(x);
  const hud = c.el[".screen-wrap"].children.find((n) => n.className === "inspect-hud");
  hud.onclick({ clientX: 50, clientY: 100 });
  const menu = c.el.children.find((n) => n.className === "hud-menu");
  const items = () => menu.children.find((n) => n.className === "hud-menu-items").children;
  assert.deepEqual(items().map((b) => b.disabled), [false, false, false, false]);
  await items()[0].onclick();
  assert.equal(x.document.getElementById("matrixTap").value, "volume");
  hud.onclick({ clientX: 250, clientY: 100 });
  assert.equal(menu.open, true);
  assert.deepEqual(items().map((b) => [b.textContent, b.disabled]),
    [["Add as Tap step", true], ["Add as Wait for", true], ["Add as Expect", true], ["Copy label", false]]);
  assert.equal(menu.children.at(-1).textContent, "This element has no label or ID this device can match.");
});

test("Review 3 (C34): a device in use elsewhere has a tile, so the empty stage stays hidden across polls", async () => {
  const ui = await studio(0, () => Response.json({}), {}, [{ target: "pixel-2", engine: "Busy" }]);
  const $ = ui.document.getElementById;
  await settle(ui);
  assert.equal($("pending").children.length, 1);
  assert.equal($("empty").hidden, true);
  for (let i = 0; i < 2; i++) {
    await ui.refresh(false);
    await settle(ui);
    assert.equal($("empty").hidden, true);
  }
});

test("Review 3 (C35, C37): log lines keep trailing spaces and tabs; Refresh stays usable after switching devices mid-read", async () => {
  let release;
  const log = "first\nlast value\t  \n";
  const ui = await studio(0, (req) => req.name !== "device_logs" ? Response.json({})
    : !release ? new Promise((resolve) => { release = () => resolve(Response.json({ engine: "Android", log: "stale line" })); })
      : Response.json({ engine: "Android", log }), {}, [...oneAndroid(), { target: "vm-1", engine: "vphone", profile: "C:/vms/main" }]);
  const $ = ui.document.getElementById;
  assert.equal(ui.tailLines("first\nlast value\t  \r\n\n", 40), "first\nlast value\t  ");
  action(ui.cards.get("pixel-1"), "Device logs").onclick();
  await ui.tick();
  assert.equal($("logsRefresh").disabled, true);
  // C37: an iPhone VM's logs wait for a process name; Refresh is not left disabled by pixel-1's read.
  await action(ui.cards.get("vm-1"), "Device logs").onclick();
  assert.equal($("logsRefresh").disabled, false);
  release();
  await settle(ui);
  assert.equal($("logsRefresh").disabled, false);
  assert.equal($("logsBox").children.length, 0);
  // C35: the lines keep their trailing whitespace, on screen and in Copy.
  await action(ui.cards.get("pixel-1"), "Device logs").onclick();
  await settle(ui);
  assert.deepEqual($("logsBox").children.map(text), ["first", "last value\t  "]);
  await $("logsCopy").onclick();
  assert.equal(ui.clipboard.text, "first\nlast value\t  ");
});

test("Review 3 (C36): a passed device whose log capture failed opens with its screenshot loaded", async () => {
  const report = "C:\\Users\\qa\\AppData\\Local\\mobile-runner\\reports\\run-c36\\report.json";
  const result = { ok: true, report, results: [
    { target: "pixel-1", ok: true, completed: 1, duration_ms: 20, evidence: { screenshot: "target-1.png", log_error: "logcat unavailable" } },
  ] };
  const ui = await studio(0, (req) => (req.name === "run_matrix" ? Response.json(result) : Response.json({})), {}, oneAndroid(), {}, {
    evidence: () => new Response("png", { headers: { "Content-Type": "image/png" } }),
  });
  const $ = ui.document.getElementById;
  await $("smokeTest").onclick();
  await settle(ui);
  const row = runRow($, "pixel-1");
  assert.equal(row.open, true);
  assert.deepEqual(ui.hostRequests.filter(([, url]) => url.startsWith("/evidence/")).map(([, url]) => url), ["/evidence/run-c36/target-1.png"]);
  const img = row.children.find((n) => n.className === "ev").children[0].children[0];
  assert.ok(ui.urls.has(img.src));
});

test("Review 3 (C11): a failed type_text step never shows, copies or exports the typed text, nor a secret", async () => {
  const typed = "hunter2-PW";
  const result = { ok: false, report: "C:/runs/report.json", results: [{
    target: "pixel-1", ok: false, failed_step: 1, tool: "type_text", duration_ms: 40,
    error: "adb: input text '" + typed + "' failed (see http://127.0.0.1:5/#" + TOKEN + ")",
    steps: [{ step: 1, tool: "type_text", ok: false, duration_ms: 40, error: "input text '" + typed + "' failed" }],
  }] };
  const ui = await studio(0, (req) => (req.name === "run_matrix" ? Response.json(result) : Response.json({})), {}, oneAndroid());
  const $ = ui.document.getElementById;
  await runJson(ui, [{ name: "type_text", arguments: { text: typed } }]);
  const row = runRow($, "pixel-1");
  for (const shown of [deepText(row), $("matrixRawResult").textContent])
    assert.ok(!shown.includes(typed) && !shown.includes(TOKEN), shown);
  assert.ok(deepText(row).includes(TYPING_FAILED));
  await findNode(row, (n) => n.title === "Copy error").onclick();
  assert.equal(ui.clipboard.text, TYPING_FAILED);
  await action(ui.cards.get("pixel-1"), "Copy agent prompt").onclick();
  assert.ok(!ui.clipboard.text.includes(typed) && !ui.clipboard.text.includes(TOKEN));
  assert.match(ui.clipboard.text, /\nError: Typing failed\. Details are hidden/);
  // A masked URL keeps the punctuation around it.
  assert.equal(ui.scrubSecrets("failed (see http://localhost:4/#abc123def)."), "failed (see http://localhost:4/#••••••••••••).");
  assert.equal(ui.scrubSecrets("open http://[::1]:9/#k3y, then retry"), "open http://[::1]:9/#••••••••••••, then retry");
});

// C18: a runner whose replies are held until the test releases them.
function heldControl(runner, gate, gating = () => true, expires) {
  const base = runner.control;
  runner.control = (method, body) => {
    const out = base(method, body);
    if (expires) out.held = out.held.map((h) => ({ ...h, expires_ms: expires }));
    return method === "POST" && gating() ? new Promise((resolve) => gate.push([body.target, () => resolve(out)])) : out;
  };
  return runner;
}
const release = (gate, target) => {
  const at = target ? gate.findIndex(([t]) => t === target) : 0;
  gate.splice(at, 1)[0][1]();
};

test("Review 3 (C18): Take over, Hand back and renewals for a device go one at a time, in click order", async () => {
  const gate = [];
  let gating = true;
  // Holds that end in 5 minutes, so using the device renews them.
  const runner = heldControl(agentRunner([feed([], 0, connected)]), gate, () => gating, 20_000 + 5 * 60_000);
  const ui = await studio(0, () => Response.json({}), {}, oneAndroid(), {}, runner);
  await settle(ui);
  const owners = () => posts(ui).map((b) => b.owner);
  // Take over, then Hand back before the runner answered: the second waits for the first.
  const take = ui.setOwner("pixel-1", "human");
  const give = ui.setOwner("pixel-1", "agent");
  await settle(ui);
  assert.deepEqual(owners(), ["human"]);
  release(gate);
  await take;
  await settle(ui);
  assert.deepEqual(owners(), ["human", "agent"]);
  release(gate);
  await give;
  await settle(ui);
  assert.equal(ui.holds.size, 0);
  assert.deepEqual(runner.held, []);
  // A renewal on its way when Hand back is clicked: Hand back goes after it, and wins.
  gating = false;
  await ui.setOwner("pixel-1", "human");
  assert.equal(ui.holds.size, 1);
  gating = true;
  const back = ui.cards.get("pixel-1").actions.find((a) => a.id === "back").button;
  await back.onclick();
  await settle(ui);
  assert.deepEqual(owners().slice(2), ["human", "human"]);
  const handBack = ui.setOwner("pixel-1", "agent");
  await settle(ui);
  assert.equal(owners().length, 4);
  release(gate);
  await settle(ui);
  assert.deepEqual(owners().slice(4), ["agent"]);
  release(gate);
  await handBack;
  await settle(ui);
  assert.equal(ui.holds.size, 0);
  assert.deepEqual(runner.held, []);
  // While a Hand back is on its way, using the device sends no renewal.
  gating = false;
  await ui.setOwner("pixel-1", "human");
  gating = true;
  const again = ui.setOwner("pixel-1", "agent");
  await back.onclick();
  await settle(ui);
  assert.deepEqual(owners().slice(5), ["human", "agent"]);
  release(gate);
  await again;
  await settle(ui);
  assert.equal(gate.length, 0);
  assert.equal(ui.holds.size, 0);
  assert.deepEqual(owners().slice(5), ["human", "agent"]);
});

test("Review 3 (C18): control replies that arrive out of order never undo a newer one; the runner's list is read again", async () => {
  const gate = [];
  const runner = heldControl(agentRunner([feed([], 0, connected)]), gate);
  const ui = await studio(0, () => Response.json({}), {}, twoDevices(), {}, runner);
  await settle(ui);
  const reads = () => ui.feedRequests.filter(([method, url]) => method === "GET" && url === "/control").length;
  const one = ui.setOwner("pixel-1", "human");
  const two = ui.setOwner("iphone-1", "human");
  await settle(ui);
  assert.deepEqual(gate.map(([t]) => t), ["pixel-1", "iphone-1"]);
  const before = reads();
  // The newer reply first (it lists both holds), then the older one (it lists pixel-1 only).
  release(gate, "iphone-1");
  await two;
  release(gate, "pixel-1");
  await one;
  await settle(ui);
  assert.deepEqual([...ui.holds.keys()].sort(), ["iphone-1", "pixel-1"]);
  assert.ok(reads() > before);
});

test("Review 3 (C18): Keep awake changes for a device go one at a time and the last one wins", async () => {
  const gate = [];
  const ui = await studio(0, () => Response.json({}), {}, [{ ...twoDevices()[0], keep_awake: false, sleeping: false, paused: false }], {}, {
    keepAwake(body) {
      const out = { ok: true, target: body.target, on: body.on, keep_awake: body.on ? [body.target] : [] };
      return new Promise((resolve) => gate.push([body.target, () => resolve(out)]));
    },
  });
  await settle(ui);
  const c = ui.cards.get("pixel-1");
  const sent = () => ui.hostRequests.filter(([, url]) => url === "/keep-awake").map(([, , body]) => body.on);
  const on = ui.setKeepAwake("pixel-1", true);
  const off = ui.setKeepAwake("pixel-1", false);
  await settle(ui);
  assert.deepEqual(sent(), [true]);
  release(gate);
  await on;
  await settle(ui);
  assert.deepEqual(sent(), [true, false]);
  assert.equal(c.keepAwake, true);
  release(gate);
  await off;
  await settle(ui);
  assert.equal(c.keepAwake, false);
  assert.equal(ui.keepAwake.targets.size, 0);
});

test("Review 3 (backend review fixes 2, sections 5 and 9): uploads name any target exactly; an attached device's stop says Disconnect device", async () => {
  const ui = await studio(0, () => Response.json({}), {}, [
    { target: "pixel-1", engine: "Android", serial: "emulator-5554", profile: null, detail: pixelDetail, attached: true },
    { target: "Pixel ✓", engine: "Android", serial: "emulator-5556", profile: "Pixel_9", detail: pixelDetail },
  ]);
  const [attached, started] = [ui.cards.get("pixel-1"), ui.cards.get("Pixel ✓")];
  assert.ok(action(attached, "Disconnect device"));
  assert.equal(action(attached, "Stop emulator"), undefined);
  assert.ok(action(started, "Stop emulator"));
  for (const c of [attached, started])
    await c.el.ondrop({ preventDefault() {}, dataTransfer: { files: [{ name: "Demo.apk" }] } });
  const sent = ui.fetches.filter((f) => f.url === "/upload").map((f) => f.headers);
  assert.deepEqual(sent.map((h) => [h["X-Mobile-Target-Uri"], h["X-Mobile-Target"], h["X-Mobile-Ext"], h["X-Mobile-Token"]]),
    [["pixel-1", "pixel-1", "apk", TOKEN], ["Pixel%20%E2%9C%93", undefined, "apk", TOKEN]]);
  assert.equal(cardNote(started), "Demo.apk installed.");
});

test("Review 3 (C19): a /matrix-status that does not answer holds a run back 3 s at most", async () => {
  const ui = await studio(0, (req) => (req.name === "run_matrix"
    ? Response.json({ ok: true, results: [{ target: "pixel-1", ok: true, completed: 1, duration_ms: 5 }] })
    : Response.json({})), {}, oneAndroid(), {}, { matrixStatus: () => new Promise(() => {}) });
  const $ = ui.document.getElementById;
  const done = runJson(ui, [{ name: "wait_ready", arguments: {} }]);
  await settle(ui);
  await ui.tick(2900);
  assert.equal(ui.requests.filter((r) => r.name === "run_matrix").length, 0);
  await ui.tick(100);
  await done;
  assert.equal(ui.requests.filter((r) => r.name === "run_matrix").length, 1);
  assert.match($("matrixSummary").textContent, /^1 of 1 device passed/);
});

// ------------------------------------------------------------ Cross-cutting review fixes: C01, C06, C10 / OWNER-2, C26
// The UI halves of the backend's "Review fixes 2" (BACKEND-API.md, sections 1, 2, 5 and 9).
test("Cross-cutting (C01): JSON steps, typed text and the session token never reach prefs; steps saved before are deleted", async () => {
  const typed = "hunter2-SECRET ✓";
  const studioUrl = "http://127.0.0.1:7777/#" + TOKEN.toUpperCase();
  const old = JSON.stringify([{ name: "type_text", arguments: { text: "old " + typed } }]);
  const p = { stored: { theme: "dark", test: { tap: "Buy", steps: old } }, patch: true };
  const ui = await studio(0, (req) => (req.name === "run_matrix"
    ? Response.json({ ok: true, results: [{ target: "pixel-1", ok: true, completed: req.arguments.steps.length, duration_ms: 5 }] })
    : Response.json({})), {}, oneAndroid(), p);
  const $ = ui.document.getElementById;
  await settle(ui);
  await ui.tick(400);
  // The copy an earlier version saved is deleted at once; the other fields stay.
  assert.deepEqual(ui.prefsPatches.map((x) => x.body), [{ test: { steps: null } }]);
  assert.deepEqual(p.stored, { theme: "dark", test: { tap: "Buy" } });
  assert.equal(ui.prefs.data.test.steps, undefined);
  $("matrixBtn").onclick();
  assert.equal($("matrixTap").value, "Buy");
  assert.ok(!$("matrixSteps").value.includes(typed));
  // Advanced JSON with typed text (copied), then with the Studio URL too (run): never saved.
  $("matrixAdvanced").onclick();
  const steps = [{ name: "type_text", arguments: { text: typed } }];
  $("matrixSteps").value = JSON.stringify(steps);
  await $("copyScenario").onclick();
  await ui.tick(400);
  assert.equal(JSON.parse(ui.clipboard.text)[0].arguments.steps[0].arguments.text, typed);
  steps.push({ name: "wait_for", arguments: { label: studioUrl } });
  $("matrixSteps").value = JSON.stringify(steps);
  await $("matrixForm").onsubmit(submit);
  await settle(ui);
  assert.deepEqual(ui.requests.filter((r) => r.name === "run_matrix").map((r) => r.arguments.steps), [steps]);
  // Guided again, with that JSON still in the hidden editor and evidence off.
  $("editTest").onclick();
  $("matrixGuided").onclick();
  $("matrixAndroidInstalled").onclick();
  $("matrixAndroidId").value = "org.demo";
  $("matrixTap").value = "Pay";
  $("matrixExpected").value = "Total";
  $("matrixEvidence").value = "off";
  $("matrixEvidence").onchange();
  await $("copyScenario").onclick();
  await ui.tick(400);
  assert.deepEqual(p.stored, { theme: "dark", test: { tap: "Pay", androidId: "org.demo", expected: "Total" } });
  // A field that holds the Studio URL is not saved, and the value saved before it is forgotten.
  $("matrixExpected").value = studioUrl;
  await $("matrixForm").onsubmit(submit);
  await settle(ui);
  await ui.tick(400);
  assert.equal(ui.requests.filter((r) => r.name === "run_matrix").length, 2);
  assert.deepEqual(ui.prefsPatches.at(-1).body, { test: { expected: null } });
  assert.deepEqual(p.stored, { theme: "dark", test: { tap: "Pay", androidId: "org.demo" } });
  // A name that holds the token stays on this page; nothing is sent for it.
  const c = ui.cards.get("pixel-1");
  const patches = ui.prefsPatches.length;
  ui.setDisplayName(c.nameKey, "Lab " + TOKEN, c.defaultName());
  await ui.tick(400);
  assert.equal(ui.prefsPatches.length, patches);
  ui.setDisplayName(c.nameKey, "Kasse", c.defaultName());
  await ui.tick(400);
  assert.deepEqual(ui.prefsPatches.at(-1).body, { names: { [c.nameKey]: "Kasse" } });
  for (const { body } of [...ui.prefsPatches.slice(1), ...ui.prefsWrites]) {
    const text = JSON.stringify(body);
    assert.doesNotMatch(text, /steps|hunter2/);
    assert.ok(!text.toLowerCase().includes(TOKEN.toLowerCase()), text);
  }
  assert.equal(ui.prefsWrites.length, 0);
  // A runner without PATCH gets the whole object with PUT, without the steps.
  const put = { stored: { test: { before: "Home", steps: old } } };
  const older = await studio(0, () => Response.json({}), {}, [], put);
  await settle(older);
  await older.tick(400);
  assert.deepEqual(older.prefsPatches.map((x) => x.body), [{ test: { steps: null } }]);
  assert.deepEqual(older.prefsWrites.map((x) => x.body), [{ names: {}, test: { before: "Home" } }]);
});

test("Cross-cutting (C06): the stop label comes from the runner's attached flag, never from an attach the page tried", async () => {
  const sessions = [];
  const ui = await studio(0, (req) => (req.name === "attach_android"
    ? new Response("adb: device 'emulator-5554' not found", { status: 500 }) : Response.json({})), prepared, sessions);
  const $ = ui.document.getElementById;
  $("setupAdb").onclick();
  $("fFields").querySelectorAll("input")[0].value = "emulator-5554";
  await $("addForm").onsubmit(submit);
  await settle(ui);
  assert.deepEqual(ui.requests.filter((r) => r.name === "attach_android").map((r) => r.arguments),
    [{ target: "pixel-1", serial: "emulator-5554" }]);
  // The attach failed; a managed emulator then takes the name. Its stop kills it, and says so.
  sessions.push({ target: "pixel-1", engine: "Android", serial: "emulator-5556", profile: "Pixel_9", detail: pixelDetail });
  await ui.refresh(false);
  const started = ui.cards.get("pixel-1");
  assert.equal(started.stopLabel, "Stop emulator");
  assert.ok(action(started, "Stop emulator"));
  assert.equal(action(started, "Disconnect device"), undefined);
  // Another session (an agent's) attaches that emulator under the same name: the card follows.
  sessions[0] = { ...sessions[0], attached: true };
  await ui.refresh(false);
  const attached = ui.cards.get("pixel-1");
  assert.notEqual(attached, started);
  assert.equal(attached.stopLabel, "Disconnect device");
  assert.ok(action(attached, "Disconnect device"));
  // A new page knows it from the runner alone, and follows it back.
  const fresh = await studio(0, () => Response.json({}), {}, sessions);
  assert.equal(fresh.cards.get("pixel-1").stopLabel, "Disconnect device");
  const { attached: _, ...startedRow } = sessions[0];
  sessions[0] = startedRow;
  await fresh.refresh(false);
  assert.equal(fresh.cards.get("pixel-1").stopLabel, "Stop emulator");
  // A USB phone only ever disconnects; the flag means nothing on other engines.
  const usb = await studio(0, () => Response.json({}), {}, [
    { target: "usb", engine: "Android", serial: "R58M123ABC", profile: null, detail: pixelDetail },
    { target: "iphone-1", engine: "x86Sim", profile: "qa", detail: "iOS · x86Sim · qa", attached: true },
  ]);
  assert.equal(usb.cards.get("usb").stopLabel, "Disconnect device");
  assert.equal(usb.cards.get("iphone-1").stopLabel, "Stop simulator");
});

test("Cross-cutting (C26): an upload names its device exactly; a name with outer spaces never goes in X-Mobile-Target", async () => {
  const names = ["pixel-1", " pixel-1", "pixel-1 ", "a+b%c", "Pixel ✓"];
  const ui = await studio(0, () => Response.json({}), {}, names.map((target, i) =>
    ({ target, engine: "Android", serial: "emulator-" + (5554 + 2 * i), profile: "Pixel_" + i, detail: pixelDetail })));
  for (const target of names)
    await ui.cards.get(target).el.ondrop({ preventDefault() {}, dataTransfer: { files: [{ name: "Demo.apk" }] } });
  const sent = ui.fetches.filter((f) => f.url === "/upload").map((f) => [f.headers["X-Mobile-Target-Uri"], f.headers["X-Mobile-Target"]]);
  assert.deepEqual(sent, [
    ["pixel-1", "pixel-1"],
    ["%20pixel-1", undefined],
    ["pixel-1%20", undefined],
    ["a%2Bb%25c", "a+b%c"],
    ["Pixel%20%E2%9C%93", undefined],
  ]);
  // Each value decodes to exactly its card's name, as the runner decodes it.
  assert.deepEqual(sent.map(([uri]) => decodeURIComponent(uri)), names);
});

test("Cross-cutting (C10, OWNER-2): the page's CSP meta tag is the policy the runner sends as a header", () => {
  // src/studio/http.rs studio_csp sends this content plus "; frame-ancestors 'none'" on every reply.
  const tags = [...html.matchAll(/<meta\s[^>]*http-equiv="Content-Security-Policy"[^>]*>/gi)];
  assert.equal(tags.length, 1);
  // A meta policy covers only what comes after it.
  assert.ok(tags[0].index < html.indexOf("<style") && tags[0].index < html.indexOf("<script>"));
  const policy = /\scontent="([^"]*)"/i.exec(tags[0][0])[1].trim().replace(/;+$/, "").trimEnd();
  assert.match(policy, /^[\x20-\x7e]+$/, "a header value is printable ASCII");
  const directives = new Map(policy.split(";").map((d) => d.trim().split(/\s+/)).map(([name, ...values]) => [name, values]));
  assert.deepEqual(directives.get("default-src"), ["'none'"]);
  assert.deepEqual(directives.get("connect-src"), ["'self'"]);
  assert.deepEqual(directives.get("base-uri"), ["'none'"]);
  assert.deepEqual(directives.get("form-action"), ["'none'"]);
  // frame-ancestors works only as a header, where the runner adds it.
  assert.equal(directives.has("frame-ancestors"), false);
  // Nothing outside Studio itself, and no eval.
  for (const [name, values] of directives)
    for (const value of values) assert.match(value, /^('none'|'self'|'unsafe-inline'|data:|blob:)$/, name + " " + value);
  // Nothing on the page needs a frame, a plugin or another base URL.
  assert.doesNotMatch(html, /<(iframe|frame|object|embed|base)\b/i);
});

test("Cross-cutting (C01 with C31): without the steps, the form still saves only the fields this tab changed and adopts the rest", async () => {
  const p = { stored: { test: { androidId: "org.demo", tap: "Buy" } }, patch: true };
  const ui = await studio(0, () => Response.json({}), {}, oneAndroid(), p);
  const $ = ui.document.getElementById;
  await settle(ui);
  $("matrixBtn").onclick();
  assert.deepEqual([$("matrixAndroidId").value, $("matrixTap").value], ["org.demo", "Buy"]);
  // Another tab saves a new package and tap; this tab changes only Tap, then saves a density.
  p.stored = { test: { androidId: "org.new", tap: "Buy now" } };
  $("matrixTap").value = "Pay";
  ui.runCommand("density-compact");
  await ui.tick(400);
  // The merged reply brings the other tab's package; this tab's Tap stays.
  assert.deepEqual([$("matrixAndroidId").value, $("matrixTap").value], ["org.new", "Pay"]);
  // Copy from Advanced, with typed text in the JSON: only Tap is saved.
  $("matrixAdvanced").onclick();
  $("matrixSteps").value = JSON.stringify([{ name: "type_text", arguments: { text: "hunter2" } }]);
  await $("copyScenario").onclick();
  await ui.tick(400);
  assert.deepEqual(ui.prefsPatches.map((x) => x.body), [{ density: "compact" }, { test: { tap: "Pay" } }]);
  assert.deepEqual(p.stored, { density: "compact", test: { androidId: "org.new", tap: "Pay" } });
});
// ------------------------------------------------------------ Review fixes 4: UI
// The UI findings of the reviewers of the previous fix round (studio-redesign/BUILD-LOG.md, "Review fixes 4").
test("Review fixes 4 (C31): a test field that prefs cannot keep stays in the form, and every Run still uses it", async () => {
  const studioUrl = "http://127.0.0.1:7777/#" + TOKEN.toUpperCase();
  for (const expected of ["E".repeat(305), studioUrl, "   "]) {
    const p = { stored: { test: { expected: "Total" } }, patch: true };
    const ui = await studio(0, (req) => (req.name === "run_matrix"
      ? Response.json({ ok: true, results: [{ target: "pixel-1", ok: true, completed: req.arguments.steps.length, duration_ms: 5 }] })
      : Response.json({})), {}, oneAndroid(), p);
    const $ = ui.document.getElementById;
    const runs = () => ui.requests.filter((r) => r.name === "run_matrix").map((r) => r.arguments.steps);
    await settle(ui);
    $("matrixBtn").onclick();
    assert.equal($("matrixExpected").value, "Total");
    $("matrixAndroidInstalled").onclick();
    $("matrixAndroidId").value = "org.demo";
    $("matrixTap").value = "Pay";
    $("matrixExpected").value = expected;
    await $("matrixForm").onsubmit(submit);
    await settle(ui);
    await ui.tick(400);
    // The merged reply to the save that Run sent leaves the field as typed.
    assert.equal($("matrixExpected").value, expected, "after the Run's save");
    // So does a later merged reply (a density change), with another tab's Expect in the store.
    p.stored = { ...p.stored, test: { ...p.stored.test, expected: "Other tab" } };
    ui.runCommand("density-compact");
    await ui.tick(400);
    assert.equal($("matrixExpected").value, expected, "after a later save");
    $("editTest").onclick();
    await $("matrixForm").onsubmit(submit);
    await settle(ui);
    const [first, second] = runs();
    assert.deepEqual(second, first);
    assert.equal(first.some((s) => s.name === "wait_for" && s.arguments.label === expected), !!expected.trim());
    // The value saved before is forgotten once, and no save holds the token.
    const sent = ui.prefsPatches.filter((x) => x.body.test && typeof x.body.test === "object" && "expected" in x.body.test);
    assert.deepEqual(sent.map((x) => x.body.test.expected), [null]);
    for (const { body } of ui.prefsPatches)
      assert.ok(!JSON.stringify(body).toLowerCase().includes(TOKEN.toLowerCase()), JSON.stringify(body));
  }
});

test("Review fixes 4 (OWNER-1): pasting the full link into an expired tab reloads it; other fragments change nothing", async () => {
  const ui = await studio(0, () => Response.json({}), {}, [], {}, { hash: "" });
  const $ = ui.document.getElementById;
  await settle(ui);
  assert.equal($("expiredDialog").open, true);
  for (const hash of ["#test", "#" + TOKEN.slice(1), "#" + TOKEN + "0", ""]) {
    ui.location.hash = hash;
    ui.fireWindow("hashchange");
  }
  assert.equal(ui.location.reloads, 0);
  // The full link, as pasted from the terminal (any letter case): the new page reads the token.
  ui.location.hash = "#" + TOKEN.toUpperCase();
  ui.fireWindow("hashchange");
  assert.equal(ui.location.reloads, 1);
  assert.equal(ui.fetches.length, 0, "the expired page itself asked nothing");
  // A working page reloads only for another valid token.
  const live = await studio(0, () => Response.json({}), {}, oneAndroid());
  for (const hash of ["#" + TOKEN, "#" + TOKEN.toUpperCase(), "#test"]) {
    live.location.hash = hash;
    live.fireWindow("hashchange");
  }
  assert.equal(live.location.reloads, 0);
  live.location.hash = "#" + "ab".repeat(24);
  live.fireWindow("hashchange");
  assert.equal(live.location.reloads, 1);
  // The sheet names both ways to get a new link.
  assert.match(html, /Run <code>mobile-runner studio<\/code>, or restart the MCP client that runs <code>mobile-runner mcp --studio<\/code>/);
});

test("Review fixes 4 (OWNER-1): after the link expired, Ctrl+K and the palette open nothing over the sheet", async () => {
  const ui = await studio(0, () => Response.json({}), {}, oneAndroid(), {}, { hash: "" });
  const $ = ui.document.getElementById;
  await settle(ui);
  assert.equal($("expiredDialog").open, true);
  for (const extra of [{ ctrlKey: true }, { metaKey: true }]) ui.onShortcut(press("k", extra));
  ui.openPalette("pixel");
  assert.notEqual($("paletteDialog").open, true);
  assert.equal($("expiredDialog").open, true);
  assert.equal(ui.fetches.length, 0);
});

test("Review fixes 4 (C20): the sidebar row's Stop is disabled while a test runs on its device, and says why", async () => {
  let finish;
  const ui = await studio(0, (req) => req.name === "run_matrix"
    ? new Promise((resolve) => { finish = () => resolve(Response.json({ ok: true, results: [{ target: "pixel-1", ok: true, completed: 3, duration_ms: 900 }] })); })
    : Response.json({}), {}, oneAndroid());
  const $ = ui.document.getElementById;
  await settle(ui);
  const rowStop = () => group($, "running").children[0][".row-actions"].children.find((b) => b.title?.startsWith("Stop emulator"));
  assert.deepEqual([rowStop().disabled, rowStop().title], [false, "Stop emulator"]);
  const done = runJson(ui, THREE_STEPS);
  await settle(ui);
  assert.deepEqual([rowStop().disabled, rowStop().title], [true, "Stop emulator · A test is running on this device"]);
  // A click that still reaches the handler sends nothing.
  await rowStop().onclick({ stopPropagation() {} });
  await settle(ui);
  assert.deepEqual(ui.requests.filter((r) => r.name === "stop"), []);
  finish();
  await done;
  await settle(ui);
  assert.deepEqual([rowStop().disabled, rowStop().title], [false, "Stop emulator"]);
});

test("Review fixes 4 (C11): masking Studio links takes one pass over the text, however it is crafted", async () => {
  const ui = await studio(0, () => Response.json({}));
  const dots = "•".repeat(12);
  for (const text of [
    "http://127.0.0.1:1/#abc" + ".".repeat(20_000) + "x",
    "http://127.0.0.1:1/#abc" + ",;:!?".repeat(4_000) + "y)",
    "http://localhost:2/".repeat(1_000) + "x",
    ("HTTP://[::1]:3/" + "a".repeat(20)).repeat(600) + "#k",
  ]) {
    const started = performance.now();
    ui.scrubSecrets(text);
    const took = performance.now() - started;
    assert.ok(took < 100, text.length + " characters took " + took.toFixed(1) + " ms");
  }
  // The results are those of C11.
  for (const [text, shown] of [
    ["http://127.0.0.1:1/#abc...x", "http://127.0.0.1:1/#" + dots],
    ["see http://127.0.0.1:1/#abc... then", "see http://127.0.0.1:1/#" + dots + "... then"],
    ["(http://localhost:4/#abc123def).", "(http://localhost:4/#" + dots + ")."],
    ["open http://[::1]:9/#k3y, then retry", "open http://[::1]:9/#" + dots + ", then retry"],
    ["HTTP://LOCALHOST:7/a b#c", "HTTP://LOCALHOST:7/a b#c"],
    ["http://127.0.0.1:8/x#", "http://127.0.0.1:8/x#"],
    ["http://127.0.0.1:8/x#?!", "http://127.0.0.1:8/x#?!"],
    ["a http://127.0.0.1:1/#x b http://localhost:2/p#y", "a http://127.0.0.1:1/#" + dots + " b http://localhost:2/p#" + dots],
    ["tap #login_button_primary", "tap #login_button_primary"],
    ["key " + TOKEN.toUpperCase(), "key " + dots],
  ]) assert.equal(ui.scrubSecrets(text), shown, text);
});

test("Review fixes 4 (C18): a control or Keep awake request that never answers gives up after 15 s, and the next one goes out", { timeout: 20_000 }, async () => {
  const gate = [];
  const runner = heldControl(agentRunner([feed([], 0, connected)]), gate);
  const toggles = [];
  const ui = await studio(0, () => Response.json({}), {}, [{ ...oneAndroid()[0], keep_awake: false, sleeping: false, paused: false }], {}, {
    ...runner,
    keepAwake(body) {
      // The first toggle never answers.
      const out = { ok: true, target: body.target, on: body.on, keep_awake: body.on ? [body.target] : [] };
      return toggles.push(body.on) === 1 ? new Promise(() => {}) : out;
    },
  });
  const $ = ui.document.getElementById;
  await settle(ui);
  const owners = () => posts(ui).map((b) => b.owner);
  const reads = () => ui.feedRequests.filter(([method, url]) => method === "GET" && url === "/control").length;
  // Take over never gets an answer. Hand back waits behind it, for 15 s at most.
  const take = ui.setOwner("pixel-1", "human");
  const give = ui.setOwner("pixel-1", "agent");
  await settle(ui);
  await ui.tick(14_000);
  assert.deepEqual(owners(), ["human"]);
  const before = reads();
  await ui.tick(1_000);
  assert.equal(await take, false);
  await settle(ui);
  assert.deepEqual(owners(), ["human", "agent"]);
  assert.equal($("toast").textContent, "Studio did not answer in time. Try again.");
  gate[1][1]();
  assert.equal(await give, true);
  await settle(ui);
  assert.equal(ui.holds.size, 0);
  // Whether the first request was applied is unknown: the runner's list is read again.
  assert.ok(reads() > before);
  // Keep awake: the same.
  const on = ui.setKeepAwake("pixel-1", true);
  const off = ui.setKeepAwake("pixel-1", false);
  await settle(ui);
  assert.deepEqual(toggles, [true]);
  await ui.tick(15_000);
  assert.equal(await on, false);
  assert.equal(await off, true);
  assert.deepEqual(toggles, [true, false]);
  assert.equal(ui.cards.get("pixel-1").keepAwake, false);
});

test("Review fixes 4 (C11): a run's targets, labels and snapshot keep device output as sent; errors are still masked", async () => {
  const sha = "ab12".repeat(16);
  const target = "lab-" + sha;
  const result = { ok: false, results: [
    { target, ok: true, completed: 1, duration_ms: 5, snapshot: { elements: [{ label: "Build " + sha, id: "hash" }] } },
    { target: "pixel-1", ok: false, failed_step: 1, tool: "tap_element", duration_ms: 9,
      error: "element not found: Build " + sha + " (see http://127.0.0.1:5/#" + TOKEN + ")",
      evidence: { screenshot: "target-2.png", screenshot_error: "capture failed for " + sha } },
  ] };
  const ui = await studio(0, (req) => (req.name === "run_matrix" ? Response.json(result) : Response.json({})), {},
    [...oneAndroid(), { ...oneAndroid()[0], target, serial: "emulator-5556" }]);
  const $ = ui.document.getElementById;
  await runJson(ui, [{ name: "wait_ready", arguments: {} }]);
  await settle(ui);
  const raw = $("matrixRawResult").textContent;
  const shown = JSON.parse(raw);
  // The target still matches its card, and device output is shown as it came.
  assert.equal(shown.results[0].target, target);
  assert.ok(runRow($, target), "the row of the hash-named device");
  assert.equal(shown.results[0].snapshot.elements[0].label, "Build " + sha);
  // Error text is masked as before: 48-hex runs and the Studio link's fragment.
  assert.equal(shown.results[1].error, "element not found: Build " + "•".repeat(12) + " (see http://127.0.0.1:5/#" + "•".repeat(12) + ")");
  assert.equal(shown.results[1].evidence.screenshot_error, "capture failed for " + "•".repeat(12));
  assert.equal(shown.results[1].evidence.screenshot, "target-2.png");
  assert.ok(!raw.toLowerCase().includes(TOKEN.toLowerCase()));
});
// ------------------------------------------------------------ Re-review fixes
// The findings of ChatGPT's re-review of the fixes (studio-redesign/codex-rereview.md, BUILD-LOG.md "Re-review fixes").
test("Re-review (F01, F02): a device that took a name gets a new session number; Run again never sends it the old steps", async () => {
  const STEPS = [{ name: "type_text", arguments: { text: "hunter2-PW" } }];
  // Appium phones have no serial or profile: only the session number tells two apart.
  const sessions = [{ target: "iphone-1", engine: "Appium", detail: "iPhone 15 · iOS 18", session: 3 }];
  const ui = await studio(0, (req) => (req.name === "run_matrix"
    ? Response.json({ ok: true, results: [{ target: "iphone-1", ok: true, completed: 1, duration_ms: 5 }] })
    : Response.json({})), {}, sessions);
  const $ = ui.document.getElementById;
  const runs = () => ui.requests.filter((r) => r.name === "run_matrix").map((r) => plain(r.arguments));
  await settle(ui);
  const before = ui.cards.get("iphone-1");
  assert.equal(before.session, 3);
  await runJson(ui, STEPS);
  // F02: the call names the session the test was set up for, so the runner
  // runs nothing on a device that took the name meanwhile. The run's own
  // scenario (copies, Edit test) has no session numbers.
  assert.deepEqual(runs()[0].sessions, { "iphone-1": 3 });
  assert.equal("request" in runs()[0], false, "no request id without /matrix-status");
  // Another phone is connected as iphone-1: same engine, no serial, no profile.
  sessions[0] = { ...sessions[0], session: 4 };
  await ui.refresh(false);
  assert.notEqual(ui.cards.get("iphone-1"), before, "a new session gets a new card");
  await $("runAgain").onclick();
  await settle(ui);
  assert.equal(runs().length, 1);
  assert.equal($("matrixStatus").textContent, "iphone-1 is now a different device. Select it again to test it.");
  const inputs = $("matrixTargets").querySelectorAll("input");
  assert.deepEqual(inputs.map((i) => [i.value, i.checked]), [["iphone-1", false]]);
  // Choosing it again is a new decision, pinned to the new session.
  inputs[0].checked = true;
  inputs[0].onchange();
  await $("matrixForm").onsubmit(submit);
  assert.deepEqual(runs()[1].sessions, { "iphone-1": 4 });
  // Control: the same session reruns the exact call at once.
  await $("runAgain").onclick();
  assert.equal(runs().length, 3);
  assert.deepEqual(runs()[2], runs()[1]);
});

test("Re-review (F12): another run_matrix on the same device never moves this run's badge or unlocks it; this run's request does", async () => {
  let finish;
  const status = { targets: {}, now_ms: 0 };
  const ui = await studio(0, (req) => req.name !== "run_matrix" ? Response.json({})
    : new Promise((resolve) => { finish = () => resolve(Response.json({ ok: true, results: [{ target: "pixel-1", ok: true, completed: 1, duration_ms: 900 }] })); }),
  {}, oneAndroid(), {}, { matrixStatus: () => status });
  const $ = ui.document.getElementById;
  const c = ui.cards.get("pixel-1");
  const done = runJson(ui, [{ name: "wait_ready", arguments: {} }]);
  await settle(ui);
  const sent = ui.requests.find((r) => r.name === "run_matrix").arguments;
  assert.match(sent.request, /^studio-[a-z0-9]+-\d+$/);
  const now = Date.now();
  status.now_ms = now;
  // An agent's run_matrix (no request id) holds the device first, then fails.
  const agent = (more) => progress({ run_id: 1, request: null, total: 1, step: 1, index: 1, tool: "wait_ready",
    label: "Wait until ready", started_ms: now + 10, step_started_ms: now + 10, completed: [], ...more });
  status.targets = { "pixel-1": agent({}) };
  await ui.tick(1000);
  await settle(ui);
  assert.equal(c.el[".card-result"].textContent, "Testing");
  status.targets = { "pixel-1": agent({ state: "failed", phase: "done", finished_ms: now + 50,
    completed: [{ step: 1, index: 1, ok: false, duration_ms: 40 }] }) };
  await ui.tick(1000);
  await settle(ui);
  assert.equal(c.testing, true, "the agent's final state does not unlock the device");
  assert.equal(c.el[".card-result"].textContent, "Testing");
  assert.match(runRow($, "pixel-1").children[1].textContent, /^Running · /);
  // Another Studio tab's run has its own id: not ours either.
  status.targets = { "pixel-1": agent({ run_id: 2, request: "studio-other-1" }) };
  await ui.tick(1000);
  await settle(ui);
  assert.equal(c.el[".card-result"].textContent, "Testing");
  // Our run holds the device: its progress names our request.
  status.targets = { "pixel-1": progress({ run_id: 3, request: sent.request, total: 1, step: 1, index: 1, tool: "wait_ready",
    label: "Wait until ready", started_ms: now + 60, step_started_ms: now + 60, completed: [] }) };
  await ui.tick(1000);
  await settle(ui);
  assert.equal(c.el[".card-result"].textContent, "Testing · 1 of 1");
  assert.match(runRow($, "pixel-1").children[1].textContent, /^Step 1 of 1 · /);
  finish();
  await done;
  await settle(ui);
  assert.equal(c.el[".card-result"].textContent, "Passed");
  assert.equal(c.testing, false);
});

test("Re-review (F03): a Studio link pasted as a device name, even cut to the name's length, is neither shown nor saved", async () => {
  const p = { stored: { names: {} }, patch: true };
  const ui = await studio(0, () => Response.json({}), {}, oneAndroid(), p);
  const $ = ui.document.getElementById;
  await settle(ui);
  const c = ui.cards.get("pixel-1");
  const url = "http://127.0.0.1:41234/#" + TOKEN;
  const cut = Array.from(url).slice(0, 60).join("");
  for (const value of [url, cut, cut.toUpperCase(), "Pixel " + TOKEN.slice(7, 23)]) {
    assert.equal(ui.setDisplayName(c.nameKey, value, "Google Pixel 9"), "Google Pixel 9", value);
    assert.equal($("toast").textContent, "A device name can't contain the Studio link.");
  }
  // 15 characters of it are ordinary text.
  assert.equal(ui.setDisplayName(c.nameKey, "Pixel " + TOKEN.slice(7, 22), "Google Pixel 9"), "Pixel " + TOKEN.slice(7, 22));
  ui.setDisplayName(c.nameKey, "Caisse", "Google Pixel 9");
  await ui.tick(400);
  const sent = JSON.stringify(ui.prefsPatches.map((x) => x.body)).toLowerCase();
  for (let i = 0; i + 16 <= TOKEN.length; i++) assert.ok(!sent.includes(TOKEN.slice(i, i + 16).toLowerCase()));
  assert.deepEqual(plain(p.stored.names), { [c.nameKey]: "Caisse" });
});

test("Re-review (F14): clearing this tab's last test field deletes only that field; another tab's fields stay", async () => {
  const p = { stored: { test: { tap: "Pay" } }, patch: true };
  const ui = await studio(0, () => Response.json({}), {}, oneAndroid(), p);
  const $ = ui.document.getElementById;
  await settle(ui);
  $("matrixBtn").onclick();
  assert.equal($("matrixTap").value, "Pay");
  // Another tab saves a package; this tab clears Tap and copies a JSON scenario.
  p.stored = { test: { tap: "Pay", androidId: "org.other" } };
  $("matrixTap").value = "";
  $("matrixAdvanced").onclick();
  $("matrixSteps").value = JSON.stringify([{ name: "wait_ready", arguments: {} }]);
  await $("copyScenario").onclick();
  await ui.tick(400);
  assert.deepEqual(ui.prefsPatches.map((x) => plain(x.body)), [{ test: { tap: null } }]);
  assert.deepEqual(plain(p.stored), { test: { androidId: "org.other" } });
});

test("Re-review (F05, F22): quoted labels mask the session token and never split a character", async () => {
  const ui = await studio(0, () => Response.json({}), {}, oneAndroid());
  const $ = ui.document.getElementById;
  await settle(ui);
  ui.addInspectStep("pixel-1", "tap", "Open http://127.0.0.1:5/#" + TOKEN);
  const status = $("matrixStatus").textContent;
  assert.ok(!status.toLowerCase().includes(TOKEN.slice(0, 16).toLowerCase()), status);
  assert.match(status, /^Added “Open http:\/\/127\.0\.0\.1:5\/#•+/);
  // 58 characters, an emoji, then more: the cut keeps the emoji whole.
  ui.addInspectStep("pixel-1", "tap", "a".repeat(58) + "😀" + "bcd");
  const text = $("matrixStatus").textContent;
  assert.ok(text.startsWith("Added “" + "a".repeat(58) + "😀…”"), text);
  assert.ok(!/[\ud800-\udbff](?![\udc00-\udfff])|(?<![\ud800-\udbff])[\udc00-\udfff]/.test(text));
  // The step itself keeps the exact label (C29).
  assert.equal($("matrixTap").value, "a".repeat(58) + "😀" + "bcd");
});

test("Re-review (F15): a launch after a failed reload never saves the failed build; only a launch after an install does", async () => {
  const ui = await studio(0, (req) => (req.name === "reload_app"
    ? new Response("C:\\builds\\typo.apk not found", { status: 500 }) : Response.json({})), {}, oneAndroid(), { stored: {}, patch: true });
  const $ = ui.document.getElementById;
  await settle(ui);
  const c = ui.cards.get("pixel-1");
  const reloads = () => ui.requests.filter((r) => r.name === "reload_app").length;
  action(c, "Reload app").onclick();
  $("promptInput").value = "C:\\builds\\typo.apk";
  $("promptInput2").value = "org.demo";
  await $("promptForm").onsubmit(submit);
  await settle(ui);
  assert.equal(reloads(), 1);
  // Another app, already installed, is launched: it is not that build's app.
  action(c, "Launch app").onclick();
  $("promptInput").value = "org.good";
  await $("promptForm").onsubmit(submit);
  await settle(ui);
  assert.equal(ui.requests.filter((r) => r.name === "launch").length, 1);
  await ui.tick(400);
  assert.equal(ui.prefsPatches.length, 0);
  // The next reload still asks, prefilled with the build that failed.
  ui.onShortcut(press("1"));
  ui.onShortcut(press("R", { shiftKey: true }));
  await ui.tick();
  assert.equal($("promptDialog").open, true);
  assert.equal($("promptInput").value, "C:\\builds\\typo.apk");
  assert.equal(reloads(), 1);
  $("promptDialog").close();
  // Control: an install followed by a launch pairs that build with the app.
  action(c, "Install from path…").onclick();
  $("promptInput").value = "C:\\builds\\good.apk";
  await $("promptForm").onsubmit(submit);
  await settle(ui);
  action(c, "Launch app").onclick();
  $("promptInput").value = "org.good";
  await $("promptForm").onsubmit(submit);
  await ui.tick(400);
  assert.deepEqual(ui.prefsPatches.map((x) => plain(x.body)),
    [{ lastApp: { "avd:Pixel_9": { path: "C:\\builds\\good.apk", id: "org.good" } } }]);
});

test("Re-review (F18): waking a sleeping device after Keep awake never holds the next Keep awake change back", async () => {
  // resume_device never answers.
  const ui = await studio(0, (req) => (req.name === "resume_device" ? new Promise(() => {}) : Response.json({})), {},
    [{ ...twoDevices()[0], keep_awake: false, sleeping: true, paused: true }], {}, {
      keepAwake: (body) => ({ ok: true, target: body.target, on: body.on, keep_awake: body.on ? [body.target] : [] }),
    });
  await settle(ui);
  const sent = () => ui.hostRequests.filter(([, url]) => url === "/keep-awake").map(([, , body]) => body.on);
  ui.setKeepAwake("pixel-1", true);
  await settle(ui);
  assert.equal(ui.requests.filter((r) => r.name === "resume_device").length, 1, "Keep awake wakes the sleeping device");
  ui.setKeepAwake("pixel-1", false);
  await settle(ui);
  assert.deepEqual(sent(), [true, false]);
  assert.equal(ui.cards.get("pixel-1").keepAwake, false);
});

test("Re-review (F20): Edit test restores a run again after the Test panel was closed and opened", async () => {
  const ui = await studio(0, (req) => (req.name === "run_matrix"
    ? Response.json({ ok: true, results: [{ target: "pixel-1", ok: true, completed: 3, duration_ms: 5 }] })
    : Response.json({})), {}, oneAndroid(), { stored: {}, patch: true });
  const $ = ui.document.getElementById;
  await settle(ui);
  await runJson(ui, THREE_STEPS);
  $("matrixBtn").onclick();
  assert.equal($("matrixDialog").open, false);
  // Opening the panel again resets the form to Guided.
  $("matrixBtn").onclick();
  assert.equal($("matrixJson").hidden, true);
  $("matrixRuns").children[0].onclick();
  $("editTest").onclick();
  assert.equal($("matrixJson").hidden, false);
  assert.deepEqual(JSON.parse($("matrixSteps").value), THREE_STEPS);
});

// ---- per-device performance (POST /profile)
const perfReply = (body, more = {}) => ({
  target: body.target, session: 7, state: "ready", sampled_at_ms: 1000, cpu_pct: 153.4, memory_mib: 1536,
  memory_kind: "pss", gpu_helper_mib: 412, gpu_shared_by: 2, processes: 3, ...more,
});
// The Performance panel closes the way a browser closes it: close, then onclose.
function closePerf(ui) {
  const d = ui.document.getElementById("perfDialog");
  d.close();
  d.onclose();
}

test("Performance polls POST /profile every 2 s while open, one request at a time, and shows CPU, memory, the GPU helper and history", async () => {
  let at = 0, hold = null;
  const ui = await studio(0, () => Response.json({}), {}, oneAndroid(), {}, {
    profile: (body) => {
      at += 2000;
      const reply = perfReply(body, { sampled_at_ms: at, cpu_pct: at === 2000 ? 153.4 : 42 });
      return hold ? hold.then(() => reply) : reply;
    },
  });
  const $ = ui.document.getElementById;
  action(ui.cards.get("pixel-1"), "Performance").onclick();
  await settle(ui);
  assert.equal($("perfDialog").open, true);
  assert.equal($("perfTarget").textContent, "pixel-1");
  assert.equal(ui.profileRequests.length, 1);
  const [first] = ui.profileRequests;
  assert.deepEqual(plain(first.body), { target: "pixel-1" });
  assert.equal(first.method, "POST");
  assert.equal(first.headers["X-Mobile-Token"], TOKEN);
  // Nothing goes to the device itself.
  assert.equal(ui.requests.length, 0);
  assert.equal($("perfNotice").hidden, true);
  assert.equal($("perfMetrics").hidden, false);
  assert.equal($("perfCpuValue").textContent, "153%");
  assert.equal($("perfCpuSub").textContent, "100% is one core · about 1.5 cores");
  assert.equal($("perfMemValue").textContent, "1.50 GiB");
  assert.equal($("perfMemSub").textContent, "Host memory · PSS");
  assert.equal($("perfGpu").hidden, false);
  assert.equal($("perfGpuValue").textContent, "412 MiB");
  assert.equal($("perfGpuSub").textContent, "Host memory · shared by 2 devices");
  assert.equal($("perfProcesses").hidden, false);
  assert.equal($("perfProcesses").textContent, "3 host processes");
  assert.match($("perfStatus").textContent, /^Sampled at .+/);
  // One sample draws no line yet.
  assert.equal($("perfCpuSpark").innerHTML, "");
  assert.equal($("perfCpuRange").textContent, "");
  await ui.tick(2000);
  await settle(ui);
  assert.equal(ui.profileRequests.length, 2);
  assert.equal(ui.profileRequests[1].now - first.now, 2000);
  assert.equal($("perfCpuValue").textContent, "42%");
  assert.equal($("perfCpuSub").textContent, "100% is one core");
  assert.match($("perfCpuSpark").innerHTML, /^<path class="perf-line" d="M[\d.]+ [\d.]+L[\d.]+ [\d.]+"\/>$/);
  assert.equal($("perfCpuRange").textContent, "Peak 153% · low 42%");
  assert.equal($("perfWindow").textContent, " · Last 2 s");
  assert.match($("perfCpuSpark").innerHTML, /M0\.0+ .+L120\.0+ /);
  // A slow reply: no other request goes out until it answers.
  let release;
  hold = new Promise((resolve) => { release = resolve; });
  await ui.tick(2000);
  await settle(ui);
  assert.equal(ui.profileRequests.length, 3);
  await ui.tick(10000);
  await settle(ui);
  assert.equal(ui.profileRequests.length, 3);
  hold = null;
  release();
  await settle(ui);
  assert.equal(ui.profileRequests.length, 3);
  await ui.tick(2000);
  await settle(ui);
  assert.equal(ui.profileRequests.length, 4);
  // The history keeps the last 90 samples only.
  for (let i = 0; i < 100; i++) await ui.tick(2000);
  await settle(ui);
  assert.equal(ui.perf.history.length, 90);
  // A hidden page reads nothing; showing it again reads at once.
  ui.document.hidden = true;
  ui.fire("visibilitychange");
  let count = ui.profileRequests.length;
  await ui.tick(10000);
  await settle(ui);
  assert.equal(ui.profileRequests.length, count);
  ui.document.hidden = false;
  ui.fire("visibilitychange");
  await settle(ui);
  assert.equal(ui.profileRequests.length, count + 1);
  // Closing stops the reads and drops the history.
  closePerf(ui);
  assert.equal(ui.perf.history.length, 0);
  assert.equal(ui.perf.target, null);
  count = ui.profileRequests.length;
  await ui.tick(10000);
  await settle(ui);
  assert.equal(ui.profileRequests.length, count);
});

test("Performance shows pending, busy, unavailable and failed reads as they are, and never invents a value", async () => {
  let next = (body) => perfReply(body);
  const ui = await studio(0, () => Response.json({}), {}, oneAndroid(), {}, { profile: (body) => next(body) });
  const $ = ui.document.getElementById;
  // The first CPU reading needs two samples: Measuring, with what is known already.
  next = (body) => perfReply(body, { state: "pending", sampled_at_ms: 500, cpu_pct: null, memory_mib: 300,
    memory_kind: "working_set", gpu_helper_mib: null, gpu_shared_by: null, processes: null });
  ui.openPerf("pixel-1");
  await settle(ui);
  assert.equal($("perfCpuValue").textContent, "Measuring…");
  assert.equal($("perfMemValue").textContent, "300 MiB");
  assert.equal($("perfMemSub").textContent, "Host memory · Working set");
  assert.equal($("perfGpu").hidden, true);
  assert.equal($("perfProcesses").hidden, true);
  assert.equal(ui.perf.history.length, 0);
  next = (body) => perfReply(body, { sampled_at_ms: 2000, gpu_helper_mib: 64, gpu_shared_by: 1, processes: 1 });
  await ui.tick(2000);
  await settle(ui);
  assert.equal($("perfGpuSub").textContent, "Host memory · this device only");
  assert.equal($("perfProcesses").textContent, "1 host process");
  // The same sample again adds nothing to the history.
  await ui.tick(2000);
  await settle(ui);
  assert.equal(ui.perf.history.length, 1);
  // Busy: the last reading stays, marked as old.
  next = (body) => perfReply(body, { state: "busy", sampled_at_ms: null, cpu_pct: null, memory_mib: null });
  await ui.tick(2000);
  await settle(ui);
  assert.equal($("perfCpuValue").textContent, "153%");
  assert.match($("perfStatus").textContent, /^Runner busy · showing the reading from /);
  // A failed read says why and keeps polling.
  next = () => new Response("Profiler crashed", { status: 500 });
  await ui.tick(2000);
  await settle(ui);
  assert.equal($("perfNotice").hidden, false);
  assert.equal($("perfNotice").textContent, "Profiler crashed");
  assert.equal($("perfNotice").className, "perf-notice err");
  assert.equal($("perfCpuValue").textContent, "153%");
  // A reply about another device is not shown.
  next = (body) => perfReply({ target: "someone-else" });
  await ui.tick(2000);
  await settle(ui);
  assert.equal($("perfNotice").textContent, "The runner sent performance data Studio can't read.");
  // Unavailable: no tiles, one sentence.
  next = (body) => perfReply(body, { state: "unavailable", sampled_at_ms: null, cpu_pct: null, memory_mib: null,
    memory_kind: null, gpu_helper_mib: null, gpu_shared_by: null, processes: null });
  await ui.tick(2000);
  await settle(ui);
  assert.equal($("perfMetrics").hidden, true);
  assert.equal($("perfNotice").textContent, "This device doesn't report its resource use.");
  assert.equal(ui.profileRequests.length, 7);
  // Wrong types, negative numbers and unknown words are dropped, not guessed.
  const r = ui.perfReading({ target: "Équipe 東京", session: -1, state: "melting", sampled_at_ms: 1.5, cpu_pct: "50",
    memory_mib: -1, memory_kind: "vram", gpu_helper_mib: Infinity, gpu_shared_by: 2.5, processes: "3" });
  assert.deepEqual(plain(r), { target: "Équipe 東京", session: null, state: "unavailable", at: null, cpu: null, mem: null,
    kind: null, gpu: null, sharedBy: null, processes: null });
  assert.equal(ui.perfReading({ cpu_pct: 1 }), null);
  assert.equal(ui.perfReading([]), null);
});

test("Performance belongs to one device and session: switching drops the other's reply, 404 and a stopped device end the reads", async () => {
  let hold = null, session = 1, at = 0;
  const sessions = twoDevices();
  const ui = await studio(0, () => Response.json({}), {}, sessions, {}, {
    profile: (body) => {
      if (body.target === "gone-1") return new Response("Not found", { status: 404 });
      at += 2000;
      const reply = perfReply(body, { session, sampled_at_ms: at, cpu_pct: body.target === "pixel-1" ? 11 : 77 });
      return hold ? hold.then(() => reply) : reply;
    },
  });
  const $ = ui.document.getElementById;
  ui.openPerf("pixel-1");
  await settle(ui);
  await ui.tick(2000);
  await settle(ui);
  assert.equal(ui.perf.history.length, 2);
  // pixel-1's next read is slow; the user moves to iphone-1 meanwhile.
  let release;
  hold = new Promise((resolve) => { release = resolve; });
  await ui.tick(2000);
  await settle(ui);
  const count = ui.profileRequests.length;
  hold = null;
  ui.openPerf("iphone-1");
  await settle(ui);
  assert.equal(ui.perf.target, "iphone-1");
  assert.equal(ui.perf.history.length, 0);
  assert.equal($("perfTarget").textContent, "iphone-1");
  assert.equal($("perfNotice").textContent, "Measuring…");
  // Never two requests at once: iphone-1 is asked after pixel-1 answered.
  assert.equal(ui.profileRequests.length, count);
  release();
  await settle(ui);
  assert.equal(ui.profileRequests.length, count + 1);
  assert.equal(ui.profileRequests.at(-1).body.target, "iphone-1");
  assert.deepEqual(plain(ui.perf.history.map((p) => p.cpu)), [77]);
  assert.equal($("perfCpuValue").textContent, "77%");
  // The same name with a new session starts a new history.
  await ui.tick(2000);
  await settle(ui);
  assert.equal(ui.perf.history.length, 2);
  session = 2;
  await ui.tick(2000);
  await settle(ui);
  assert.equal(ui.perf.history.length, 1);
  assert.equal(ui.perf.session, 2);
  // The device stops: no more requests, and the panel says so.
  sessions.splice(1, 1);
  await ui.refresh(false);
  const before = ui.profileRequests.length;
  await ui.tick(10000);
  await settle(ui);
  assert.equal(ui.profileRequests.length, before);
  assert.equal($("perfNotice").textContent, "This device is no longer running.");
  // 404 (no such target, or an older runner): one request, then nothing.
  sessions.push({ target: "gone-1", engine: "Android", profile: "Old" });
  await ui.refresh(false);
  ui.openPerf("gone-1");
  await settle(ui);
  await ui.tick(10000);
  await settle(ui);
  assert.equal(ui.profileRequests.filter((r) => r.body.target === "gone-1").length, 1);
  assert.equal($("perfNotice").textContent, "This runner can't measure this device.");
  assert.equal($("perfMetrics").hidden, true);
});

test("Performance follows a restarted session even if the previous sample ends in a 404", async () => {
  const sessions = oneAndroid();
  sessions[0].session = 1;
  let release;
  const ui = await studio(0, () => Response.json({}), {}, sessions, {}, {
    profile: (body) => sessions[0].session === 1
      ? new Promise((resolve) => { release = () => resolve(new Response("", { status: 404 })); })
      : perfReply(body, { session: 2, cpu_pct: 43 }),
  });
  ui.openPerf("pixel-1");
  await settle(ui);
  sessions[0].session = 2;
  await ui.refresh(false);
  release();
  await settle(ui);
  assert.equal(ui.perf.session, 2);
  assert.equal(ui.perf.history.length, 1);
  assert.equal(ui.document.getElementById("perfCpuValue").textContent, "43%");
});

test("Performance is in each device's menu and palette, allowed during a test, and P opens it for the selected device", async () => {
  const ui = await studio(0, () => Response.json({}), {}, twoDevices(), {}, { profile: (body) => perfReply(body) });
  const $ = ui.document.getElementById;
  assert.ok(action(ui.cards.get("pixel-1"), "Performance"));
  assert.ok(action(ui.cards.get("iphone-1"), "Performance"));
  ui.onShortcut(press("2"));
  const sections = ui.paletteSections("cpu");
  assert.equal(sections[0].key, "device:iphone-1");
  assert.equal(sections[0].items[0].label, "Performance");
  assert.deepEqual([...sections[0].items[0].keys], ["P"]);
  ui.cards.get("iphone-1").testing = true;
  assert.equal(ui.paletteSections("performance")[0].items[0].why, "");
  ui.cards.get("iphone-1").testing = false;
  const e = press("p");
  ui.onShortcut(e);
  await settle(ui);
  assert.equal(e.prevented, true);
  assert.equal($("perfDialog").open, true);
  assert.equal(ui.perf.target, "iphone-1");
  assert.equal(ui.profileRequests.length, 1);
  // P again on the same device closes the panel.
  const title = $("perfTitle");
  title.closest = (selector) => selector === "#inspector" || selector === "#perfDialog" ? $("perfDialog") : null;
  ui.onShortcut(press("p", { target: title }));
  assert.equal($("perfDialog").open, false);
});
