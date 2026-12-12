// Run with node --test tests/studio.mjs. No browser, device or npm packages required.
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import test from "node:test";
import { setImmediate } from "node:timers/promises";
import vm from "node:vm";

const html = readFileSync(new URL("../studio/index.html", import.meta.url), "utf8");
const source = html.split("<script>")[1].split("</script>")[0];

class Element {
  children = [];
  value = "";
  dataset = {};
  clientWidth = 301;
  classList = { add() {}, toggle() {}, remove() {} };
  style = { setProperty() {} };
  append(...items) { this.children.push(...items); }
  replaceChildren(...items) { this.children = items; }
  querySelector(name) { return this[name] ??= new Element(); }
  querySelectorAll() { return [new Element(), new Element()]; }
  getBoundingClientRect() { return { left: 0, top: 0, width: 300, height: 600 }; }
  setAttribute() {}
  removeAttribute() {}
  setPointerCapture() {}
  focus() {}
  remove() {}
}

// Run the actual inline Studio script with a virtual clock and controllable HTTP replies.
async function studio(rate, reply) {
  let now = 0;
  const timers = new Map(), requests = [], urls = new Set();
  const root = new Element();
  root.querySelector("fBackend").value = "boot_vphone";
  root.querySelector("fps").value = String(rate);
  const document = {
    hidden: false,
    createElement: () => new Element(),
    createTextNode: (text) => text,
    getElementById: (name) => root.querySelector(name),
    querySelector: (name) => name === ".main" ? root : null,
    querySelectorAll: () => [],
    addEventListener() {},
  };
  const ctx = vm.createContext({
    document, location: { hash: "#test" }, devicePixelRatio: 1,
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
        return new Response(data.name === "sessions" ? "[]" : "{}");
      requests.push({ ...data, url, now });
      return reply(data);
    },
  });
  const api = vm.runInContext(source + "\n({cards, createCard, setPolling})", ctx);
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
  return { add, tick, requests, urls, document, ...api };
}

const unchanged = () => new Response(null, { status: 204 });
const thumbnail = () => new Response("png", { headers: {
  "Content-Type": "image/png", "X-Mobile-Frame": "frame",
  "X-Mobile-Width": "1200", "X-Mobile-Height": "2400",
} });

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
