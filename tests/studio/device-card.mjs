import assert from "node:assert/strict";
import test from "node:test";
import { action, cardNote, oneAndroid, studio, submit, thumbnail } from "./harness.mjs";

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
