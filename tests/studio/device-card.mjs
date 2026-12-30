import assert from "node:assert/strict";
import test from "node:test";
import { action, cardNote, oneAndroid, plain, studio, submit, thumbnail, unchanged } from "./harness.mjs";

test("Selected first gives the selected card full detail and caps the other previews", async () => {
  const ui = await studio(-1, thumbnail);
  assert.equal(ui.commands.get("rate-selected-first").label, "Screen refresh: Selected first");
  ui.runCommand("rate-selected-first");
  assert.equal(ui.document.getElementById("fps").value, "-2");
  const primary = ui.add("first");
  const peer = ui.add("second");
  primary.el[".viewport"].show(true);
  peer.el[".viewport"].show(true);
  await ui.tick(1950);
  const requests = (id) => ui.requests.filter((r) => r.target === id);
  assert.equal(requests("second").length, 1);
  assert.equal(requests("second")[0].max_width, 192);
  assert.equal(requests("second")[0].thumbnail, true);
  assert.ok(requests("first").every((r) => !r.thumbnail));
  assert.ok(requests("first").length > 4);
  assert.ok(requests("first").every((r) => r.max_width === 320));
  assert.ok(ui.requests.every((r) => !r.live));

  peer.el.onfocus();
  await ui.tick(400);
  assert.equal(requests("second").at(-1).max_width, 320);
  assert.ok(!requests("second").at(-1).thumbnail);
  assert.equal(requests("first").at(-1).max_width, 192);
  const started = requests("first").length;
  await ui.tick(1200);
  assert.equal(requests("first").length, started);
  primary.setPaused(true);
  primary.el.onfocus();
  await ui.tick(2500);
  assert.equal(requests("first").length, started);
  assert.equal(primary.paused, true);
});

test("Selected first keeps one standalone device sharp and survives a reload", async () => {
  const ui = await studio(-1, thumbnail, {}, [], { stored: { fps: -2 } });
  assert.equal(ui.document.getElementById("fps").value, "-2");
  const card = ui.add("only");
  card.el[".viewport"].show(true);
  await ui.tick(1000);
  assert.ok(ui.requests.length > 3);
  assert.ok(ui.requests.every((r) => r.max_width === 320 && !r.live));
});

test("Scrolling through a group of devices releases old automatic frames and refetches only on return", async () => {
  const ui = await studio(-1, (req) => req.previous ? unchanged() : thumbnail());
  const group = Array.from({ length: 16 }, (_, i) => ui.add(i));
  for (const card of group) card.el[".viewport"].show(true);
  await ui.tick(2500);
  assert.equal(ui.urls.size, 16);
  for (const card of group.slice(1)) card.el[".viewport"].show(false);
  await ui.tick(4900);
  assert.equal(ui.urls.size, 16);
  group[1].el[".viewport"].show(true);
  group[2].setPaused(true);
  const count = ui.requests.filter((r) => r.target === 3).length;
  await ui.tick(2000);
  assert.equal(ui.urls.size, 3);
  assert.equal(ui.requests.filter((r) => r.target === 3).length, count);
  assert.equal(group[3].el.img.hidden, true);
  group[3].el[".viewport"].show(true);
  // Allow one adaptive slot, before the next 220 ms Android refresh.
  await ui.tick(200);
  const again = ui.requests.filter((r) => r.target === 3);
  assert.equal(again.length, count + 1);
  assert.equal(again.at(-1).previous, null);
  assert.equal(group[3].el.img.hidden, false);
  assert.equal(ui.urls.size, 4);
  group.forEach((card) => card.dispose());
  assert.equal(ui.urls.size, 0);
});

test("Manual refresh, explicit camera shots and quick scrolling preserve the last frame", async () => {
  const ui = await studio(250, (req) => req.previous ? unchanged() : thumbnail());
  const [camera, quick, manual] = ["camera", "quick", "manual"].map(ui.add);
  for (const c of ui.cards.values()) c.el[".viewport"].show(true);
  await ui.tick(500);
  for (const c of ui.cards.values()) c.el[".viewport"].show(false);
  await ui.tick(2000);
  quick.el[".viewport"].show(true);
  camera.shot();
  await ui.tick();
  const shot = camera.url;
  const kept = quick.url;
  manual.dispose();
  await ui.tick(8000);
  assert.ok(shot && kept);
  assert.equal(quick.url, kept);
  assert.equal(camera.url, shot);
  assert.equal(ui.urls.size, 2);
  camera.dispose();
  quick.dispose();
  const still = await studio(0, thumbnail);
  const frozen = still.add("manual");
  still.add("other");
  frozen.el[".viewport"].show(true);
  await still.tick();
  frozen.el[".viewport"].show(false);
  await still.tick(10000);
  assert.equal(still.urls.size, 1);
  frozen.el[".viewport"].show(true);
  await still.tick();
  assert.equal(still.requests.length, 1);
});

test("The press that gives a card the focus is read where the screen was, not where the hint moves it", async () => {
  const ui = await studio(0, (req) => req.name ? new Response("ok") : thumbnail());
  const card = ui.add("grid");
  card.el[".viewport"].show(true);
  await ui.tick();
  const { img } = card.el;
  img.onload();
  // The typing hint takes a line under the card once it has the focus.
  let top = 40;
  img.getBoundingClientRect = () => ({ left: 10, top, width: 300, height: 600 });
  const focused = [];
  card.el.focus = (options) => { focused.push(options); top = 14; };
  const at = (clientX, clientY) => ({ pointerId: 1, clientX, clientY });
  const input = () => plain(ui.requests.filter((r) => r.name).at(-1));

  img.onpointerdown(at(160, 340));
  await img.onpointerup(at(160, 340));
  assert.deepEqual(input(), { name: "tap", arguments: { target: "grid", x: 600, y: 1200 }, url: "/call", now: 0 });
  assert.deepEqual(plain(focused), [{ preventScroll: true }]);

  // The next press on the same card finds the screen where it now is.
  img.onpointerdown(at(160, 314));
  await img.onpointerup(at(160, 314));
  assert.deepEqual(input().arguments, { target: "grid", x: 600, y: 1200 });

  // A swipe keeps the distance the finger covered.
  top = 40;
  img.onpointerdown(at(160, 540));
  await img.onpointerup(at(160, 240));
  const { duration_ms, ...swipe } = input().arguments;
  assert.deepEqual(swipe, { target: "grid", x: 600, y: 2000, to_x: 600, to_y: 800 });
  assert.ok(duration_ms >= 50);
  card.dispose();
});

// A runner whose agent works on some devices: `add` records the end of one of its calls.
function workingAgent(seen = 0) {
  const events = [];
  return {
    add(target, more = {}) {
      events.push({ id: events.length + 1, ts_ms: 90_000, actor: "mcp:Agent λ", target, tool: "tap",
        summary: "Tap", ok: true, duration_ms: 40, ...more });
    },
    activity(url) {
      const since = Number(/since=(\d+)/.exec(url)[1]);
      return { events: events.filter((e) => e.id > since), next: events.length, truncated: false, running: [],
        agents: [{ actor: "mcp:Agent λ", last_seen_ms: 90_000 - seen, calls: 1 }], now_ms: 90_000 };
    },
  };
}
const previewsOf = (ui, target, from = 0) =>
  ui.requests.filter((r) => r.url === "/preview" && r.target === target && r.now >= from).map((r) => r.now - from);

// Moves to the moment right after a card was read, when its next turn is
// furthest away. Without automatic reads this only lets the time pass.
async function justRead(ui, target) {
  await ui.tick(20_000);
  const before = previewsOf(ui, target).length;
  let time = 0;
  while (previewsOf(ui, target).length === before && time < 8000) {
    await ui.tick(20);
    time += 20;
  }
}

test("A card shows what an agent's call did right after it, ahead of the cards that wait their turn", async () => {
  for (const rate of [-1, -2]) {
    const agent = workingAgent();
    const ui = await studio(rate, (req) => req.previous ? unchanged() : thumbnail(), {}, [], {}, { activity: agent.activity });
    const [used, ...others] = ["used", ...Array.from({ length: 30 }, (_, i) => "other-" + i)].map(ui.add);
    for (const card of [used, ...others]) card.el[".viewport"].show(true);
    // Thirty still cards keep the eight background reads a second busy.
    await justRead(ui, "used");
    const waits = previewsOf(ui, "used").slice(-2);
    assert.ok(waits[1] - waits[0] >= 3000, "a still card is read every few seconds");
    const from = ui.requests.at(-1).now + 1;
    agent.add("used");
    await ui.tick(1500);
    const [first, second] = previewsOf(ui, "used", from);
    assert.ok(first <= 300 + 125 + 1, `rate ${rate}: read ${first} ms after the call`);
    // The app can draw after the call: it is read again soon.
    assert.ok(second - first <= 320 + 125 + 1, `rate ${rate}: read again ${second - first} ms later`);
    // The limit for all cards together stays.
    assert.ok(ui.requests.filter((r) => r.now >= from && r.now < from + 1000).length <= 9);
    await ui.tick(10_000);
    const late = previewsOf(ui, "used").slice(-2);
    assert.ok(late[1] - late[0] >= 3000, "the card slows down again");
  }
});

test("Agents at work on many devices leave half of the reads to the other cards", async () => {
  const agent = workingAgent();
  const ui = await studio(-1, (req) => req.previous ? unchanged() : thumbnail(), {}, [], {}, { activity: agent.activity });
  const targets = Array.from({ length: 24 }, (_, i) => "phone-" + i);
  for (const target of targets) ui.add(target).el[".viewport"].show(true);
  await ui.tick(20_000);
  const from = ui.requests.at(-1).now + 1;
  // A call ends on eight of the devices every second.
  for (let second = 0; second < 10; second++) {
    for (const target of targets.slice(0, 8)) agent.add(target);
    await ui.tick(1000);
  }
  const reads = targets.map((target) => previewsOf(ui, target, from).length);
  const total = (list) => list.reduce((sum, n) => sum + n, 0);
  assert.ok(total(reads) <= 81, `${total(reads)} reads`);
  assert.ok(reads.slice(0, 8).every((n) => n >= 4), `used: ${reads.slice(0, 8)}`);
  assert.ok(reads.slice(8).every((n) => n >= 2), `others: ${reads.slice(8)}`);
});

test("Only a call that can show something new hurries a card, and only in the adaptive modes", async () => {
  const quick = async (rate, more, seen) => {
    const agent = workingAgent(seen);
    const ui = await studio(rate, (req) => req.previous ? unchanged() : thumbnail(), {}, [], {}, { activity: agent.activity });
    ui.add("phone").el[".viewport"].show(true);
    await justRead(ui, "phone");
    const reads = ui.requests.length;
    const polls = ui.feedRequests.length;
    agent.add("phone", more);
    await ui.tick(1000);
    return { reads: ui.requests.length - reads, polls: ui.feedRequests.length - polls };
  };
  assert.ok((await quick(-1, { tool: "tap" })).reads >= 2);
  assert.ok((await quick(-1, { tool: "wait_for", read_only: true })).reads >= 2, "what a wait looked for is on the screen");
  assert.equal((await quick(-1, { tool: "snapshot", read_only: true })).reads, 0);
  assert.equal((await quick(-1, { tool: "tap", blocked: true, ok: false })).reads, 0);
  assert.equal((await quick(3000, { tool: "tap" })).reads, 0, "a rate the person chose stays");
  assert.equal((await quick(0, { tool: "tap" })).reads, 0, "Manual stays manual");
  // The feed is read more often only while the agent works.
  assert.ok((await quick(-1, {})).polls >= 3);
  assert.ok((await quick(-1, {}, 61_000)).polls <= 1);
});

test("A device that an agent wakes, pauses or stops shows it without waiting for the next session read", async () => {
  const agent = workingAgent();
  const sessions = [{ target: "phone λ", session: 7, engine: "x86Sim", profile: "phone λ", screen_ready: true,
    paused: true, sleeping: true, idle_pause_secs: 20 }];
  let frame = 0;
  const ui = await studio(-1, () => new Response("png", { headers: { "X-Mobile-Frame": "f" + ++frame } }),
    {}, sessions, {}, { activity: agent.activity });
  const card = ui.cards.get("phone λ");
  card.el[".viewport"].show(true);
  await ui.tick(5000);
  assert.equal(card.paused, true);
  const kept = ui.requests.length;
  const reads = () => ui.fetches.filter((f) => f.name === "sessions").length;
  const before = reads();
  sessions[0] = { ...sessions[0], paused: false, sleeping: false };
  // A read wakes it as well.
  agent.add("phone λ", { tool: "snapshot", read_only: true });
  await ui.tick(500);
  assert.equal(reads(), before + 1);
  assert.equal(card.paused, false);
  assert.ok(ui.requests.length > kept, "the awake screen is read at once");
  assert.equal(ui.requests.at(-1).url, "/preview");
  // The agent pauses it, then stops it.
  sessions[0] = { ...sessions[0], paused: true };
  agent.add("phone λ", { tool: "pause_device" });
  await ui.tick(500);
  assert.equal(card.paused, true);
  sessions.length = 0;
  agent.add("phone λ", { tool: "stop" });
  await ui.tick(500);
  assert.equal(ui.cards.size, 0);
});

test("A sleeping device that an agent uses without a gap between its calls shows as awake", async () => {
  const agent = workingAgent();
  const sessions = [{ target: "phone λ", session: 7, engine: "x86Sim", profile: "phone λ", screen_ready: true,
    paused: true, sleeping: true, idle_pause_secs: 20 }];
  const ui = await studio(-1, () => new Response(null, { status: 204 }), {}, sessions, {}, { activity: agent.activity });
  const card = ui.cards.get("phone λ");
  card.el[".viewport"].show(true);
  await ui.tick(3000);
  // A call that leaves it asleep, such as reading its status, holds it.
  sessions[0] = { target: "phone λ", session: 7, engine: "Busy", paused: false, sleeping: true };
  await ui.refresh(false);
  assert.deepEqual([card.paused, card.sleeping, card.runnerBusy], [true, true, true]);
  // One that wakes it holds it at every read of the sessions.
  sessions[0] = { ...sessions[0], sleeping: false };
  const before = ui.requests.length;
  agent.add("phone λ", { tool: "tap" });
  await ui.tick(500);
  assert.deepEqual([card.paused, card.sleeping, card.runnerBusy], [false, false, true]);
  assert.ok(ui.requests.length > before, "its screen is read again");
  // A device paused by hand is not asleep. Only its own row says it runs.
  card.setPaused(true);
  await ui.refresh(false);
  assert.equal(card.paused, true);
});

test("A late preview from a scrolled card is also released after capture", async () => {
  let release;
  const ui = await studio(250, () => new Promise((resolve) => { release = resolve; }));
  const c = ui.add("late");
  ui.add("peer");
  c.el[".viewport"].show(true);
  await ui.tick();
  c.el[".viewport"].show(false);
  await ui.tick(7000);
  release(thumbnail());
  await ui.tick(6000);
  assert.equal(ui.urls.size, 0);
  assert.equal(ui.requests.length, 1);
});

test("Replacing an isim app drops its old frame and ignores late previews", async () => {
  const pending = [];
  const ui = await studio(250, () => new Promise((resolve) => pending.push(resolve)));
  const card = ui.createCard({ target: "demo", engine: "isim", screen_ready: true });
  card.el[".viewport"].show(true);
  await ui.tick();
  pending.shift()(thumbnail());
  await ui.tick(250);
  assert.equal(ui.urls.size, 1);
  assert.equal(ui.requests[1].previous, "frame");

  card.setScreenReady(false);
  assert.equal(ui.urls.size, 0);
  card.setScreenReady(true);
  pending.shift()(thumbnail());
  await ui.tick();
  assert.equal(ui.requests[2].previous, null);
  assert.equal(ui.urls.size, 0);
  assert.equal(card.el.img.hidden, true);
  pending.shift()(thumbnail());
  await ui.tick();
  assert.equal(ui.urls.size, 1);
  assert.equal(card.el.img.hidden, false);
  card.dispose();
});

test("Pausing drops a queued camera request, a fresh shot wakes the card", async () => {
  let release;
  const ui = await studio(0, (req) => req.name === "snapshot"
    ? new Promise((resolve) => { release = resolve; }) : thumbnail());
  const card = ui.add("paused");
  card.el[".card-drawer"].hidden = true;
  const reading = action(card, "Show element list").onclick();
  card.shot();
  await ui.tick();
  assert.deepEqual(ui.requests.map((req) => req.name), ["snapshot"]);
  card.setPaused(true);
  release(Response.json([]));
  await reading;
  await ui.tick();
  assert.equal(ui.requests.length, 1);
  assert.equal(card.paused, true);
  card.shot();
  await ui.tick();
  assert.equal(ui.requests[1].name, "screenshot");
  assert.equal(card.paused, false);
  card.dispose();
});

test("Device drawers format JSON, preserve XML and close without a second command", async () => {
  const value = { label: "Café 🌍" };
  const xml = '<node text="Café 🌍" />';
  const ui = await studio(0, (req) => req.name === "source"
    ? new Response(xml) : Response.json(value));
  for (const [engine, label, name] of [
    ["Android", "UI tree", "source"],
    ["x86Sim", "Show element list", "snapshot"],
    ["vphone", "Installed apps", "vphone_apps"],
  ]) {
    const card = ui.createCard({ target: engine, engine });
    const drawer = card.el[".card-drawer"];
    drawer.hidden = true;
    const button = action(card, label);
    await button.onclick();
    assert.equal(ui.requests.at(-1).name, name);
    assert.equal(drawer.hidden, false);
    assert.equal(drawer.textContent, name === "source" ? xml : JSON.stringify(value, null, 2));
    await button.onclick();
    assert.equal(drawer.hidden, true);
    assert.equal(drawer.textContent, "");
  }
  assert.equal(ui.requests.length, 3);
});

test("A malformed element list leaves the drawer closed and allows retry", async () => {
  let valid = false;
  const ui = await studio(0, () => valid ? Response.json([]) : new Response("partial JSON"));
  const card = ui.add("retry");
  const drawer = card.el[".card-drawer"];
  drawer.hidden = true;
  const show = action(card, "Show element list");
  await show.onclick();
  assert.equal(drawer.hidden, true);
  assert.match(cardNote(card), /invalid JSON/);
  valid = true;
  await show.onclick();
  assert.equal(drawer.hidden, false);
  assert.equal(drawer.textContent, "[]");
  assert.equal(cardNote(card), "");
});

test("A file upload cancels the pending association between an install path and the next launch", async () => {
  const ui = await studio(0, () => Response.json({}), {}, oneAndroid(), { stored: {}, patch: true });
  const $ = ui.document.getElementById;
  const card = ui.cards.get("pixel-1");
  const enter = async (label, value) => {
    action(card, label).onclick();
    $("promptInput").value = value;
    await $("promptForm").onsubmit(submit);
  };
  await enter("Install from path…", "C:/builds/first.apk");
  await card.el.ondrop({ preventDefault() {}, dataTransfer: { files: [{ name: "second.apk" }] } });
  assert.equal(cardNote(card), "second.apk installed.");
  await enter("Launch app", "org.second");
  await ui.tick(400);
  assert.equal(ui.prefs.data.lastApp, undefined);
  await card.reload();
  assert.equal($("promptDialog").open, true);
  assert.equal($("promptInput").value, "C:/builds/first.apk");
  assert.equal($("promptInput2").value, "");
});

test("An x86Sim IPA drop pins its live session and the group picker starts on that card only", async () => {
  const ui = await studio(0, () => Response.json({}), {}, [
    { target: "Phone λ", session: 21, engine: "x86Sim", profile: "Phone λ" },
    { target: "Phone B", session: 22, engine: "x86Sim", profile: "Phone B" },
    { target: "Android", session: 23, engine: "Android", profile: "AVD" },
  ]);
  const $ = ui.document.getElementById;
  const card = ui.cards.get("Phone λ");
  assert.ok(action(card, "Install from file…"));
  await card.el.ondrop({ preventDefault() {}, dataTransfer: { files: [{ name: "Counter.IPA" }] } });
  const uploads = ui.fetches.filter((f) => f.url === "/upload");
  assert.equal(uploads.length, 1);
  assert.equal(uploads[0].headers["X-Mobile-Session"], "21");
  assert.equal(uploads[0].headers["X-Mobile-Ext"], "ipa");
  assert.equal(uploads[0].headers["X-Mobile-Target-Uri"], encodeURIComponent("Phone λ"));
  action(card, "Install on selected devices…").onclick();
  assert.equal($("groupInstall").open, true);
  assert.equal($("groupBuild").accept, ".ipa");
  const checked = [...$("matrixTargets").querySelectorAll("input")].filter((i) => i.checked);
  assert.deepEqual(checked.map((i) => i.value), ["Phone λ"]);
  assert.equal(ui.fetches.filter((f) => f.url === "/upload-group").length, 0);
});
