import assert from "node:assert/strict";
import { setImmediate } from "node:timers/promises";
import vm from "node:vm";
import { html } from "./page.mjs";

// OWNER-1 / C09: Studio takes only a 48-hex fragment as its session token (in memory).
// The harness used "#test" before; the X-Mobile-Token assertions now expect TOKEN.
const TOKEN = "5f0c".repeat(12);
const source = html.split("<script>")[1].split("</script>")[0];
// Compile once, then run in a fresh document and VM context for each test.
const script = new vm.Script(source + `\n({
  cards, createCard, setPolling, refresh, nameKeyFor, sanitizeName, setDisplayName,
  startRename, prefs, commands, runCommand, paletteSections, openPalette, onShortcut, dragKind,
  setDragKind, activity, holds, pollActivity, mergeActivity, applyHeld, applySessionHolds,
  setOwner, agentOn, ghostPoint, actorName, showMcpModal, renderActivity, cleanProgress,
  progressNewer, progressText, liveElapsed, evidencePath, evidenceRunDir, evidenceFileOk,
  tailLines, hostHeadroom, hostInfo, applyKeepAwake, keepAwake, hudHit, hudElement,
  captureNote, deviceStep, failedAtText, foreignStarts, nextName, targetsInUse, scrubSecrets,
  displayQuotes, addInspectStep, scopeWord, bootQueue, hudText, setKeepAwake, clipText, perf,
  perfReading, openPerf, setFarmMode,
})`, { filename: "studio.js" });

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
    window: {open: extra.open},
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
      if (url === "/upload-group" && extra.install) return extra.install(init);
      const data = JSON.parse(init.body);
      if (data.name === "sessions" && data.arguments?.measure) return reply(data);
      if (data.name === "sessions" || data.name === "devices")
        return Response.json(data.name === "sessions" ? sessions : devices);
      requests.push({ ...data, url, now });
      return reply(data);
    },
  });
  const api = script.runInContext(ctx);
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

const submit = { preventDefault() {} };
const pixelDetail = "Google Pixel 9 · Android 15 (API 35) · 1080×2424";
const twoDevices = () => [
  { target: "pixel-1", engine: "Android", profile: "Pixel_9", serial: "emulator-5554", detail: pixelDetail },
  { target: "iphone-1", engine: "x86Sim", profile: "qa", detail: "iOS · x86Sim · qa" },
];
// A card's More menu item (or toolbar button) by its label.
const action = (c, label) => c.actions.find((a) => a.id.endsWith(":" + label))?.button;
const oneAndroid = () => twoDevices().slice(0, 1);
const cardNote = (c) => c.el[".card-note"].textContent;
// Objects made inside the Studio context, as plain objects of this one.
const plain = (value) => JSON.parse(JSON.stringify(value));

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
// Lets fetch replies and their JSON bodies settle between timers.
async function settle(ui) {
  for (let i = 0; i < 6; i++) await ui.tick();
}

export {
  studio, TOKEN, submit, settle, plain, deepText, findNode,
  unchanged, thumbnail, pixelDetail, twoDevices, oneAndroid, action, cardNote,
};
