import assert from "node:assert/strict";
import test from "node:test";
import { studio, submit, deepText, findNode } from "./harness.mjs";

const devices = { host: { os: "windows" }, x86sim_configured: true };
const simulator = { phones: [], models: ["iPhone 14"], runtimes: ["iOS 27.3 (24C64)"] };
const firmware = { model: "iPhone 14", model_id: "iPhone14,7", id: "iPhone14-7_27.3.1_24C101",
  os: "iOS 27.3.1", build: "24C101", disk_gb: 22, download_bytes: 10947959290, installed: false };
const catalog = { ...simulator, version: "0.21.0", supports_firmware: true, specs: { "iPhone 14 (retail)": {platform: "retail"} } };

async function panel(available, bridge) {
  const ui = await studio(0, ({ name, arguments: args }) => {
    if (name === "list_x86sim") {
      return Response.json(args.include_firmware ? { ...available, firmwares: [firmware] } : available);
    }
    assert.equal(name, "create_x86sim");
    return Response.json({name:args.name, id:"new", installed:true});
  }, devices, [], {}, { x86sim: bridge });
  const $ = ui.document.getElementById;
  await $("x86Library").onclick();
  const by = (text) => findNode($("x86View"), (e) => e.textContent === text);
  const field = (text) => by(text).children[0];
  const details = findNode($("x86View"), (e) => e.tag === "details" &&
    e.children[0]?.textContent?.startsWith("Firmware devices"));
  return { $, ui, details, field, by };
}

test("Firmware is opt-in and separate from the ordinary runtime and simulator choices", async () => {
  const legacy = await panel(simulator);
  assert.ok(!legacy.details);
  assert.equal(legacy.ui.requests.length, 1);
  assert.ok(!(await panel({ ...simulator, specs: catalog.specs })).details);
  assert.ok((await panel({ ...catalog, specs: {} })).details);
  const calls = [];
  const { $, ui, details, field, by } = await panel(catalog, (req) => {
    calls.push(req);
    return { id: req.id };
  });
  assert.equal(ui.requests.length, 1);
  assert.equal(field("Device family").children.length, 1);
  assert.equal(field("Model").value, "iPhone 14");
  details.open = true;
  await details.ontoggle();
  assert.deepEqual(ui.requests[1].arguments, { include_firmware: true });
  assert.equal(field("Firmware model").value, firmware.id);
  assert.match(deepText(details), /10\.9 GB download · 22 GB prepared/);
  assert.match(deepText(details), /16–19 GB/);
  assert.ok(!by("Create firmware device"));
  by("Download firmware").onclick();
  assert.match(deepText($("confirmText")), /33 GB/);
  $("cancelConfirm").onclick();
  assert.deepEqual(calls, []);
  by("Download firmware").onclick();
  await $("confirmForm").onsubmit(submit);
  assert.deepEqual(calls, [{op:"fetch_firmware", id:firmware.id}]);
  assert.equal(ui.requests.length, 2);
  assert.equal(field("Firmware device name").disabled, false);
  field("Firmware device name").value = "Retail λ";
  await by("Create firmware device").onclick();
  assert.equal(ui.requests[2].name, "create_x86sim");
  assert.deepEqual(ui.requests[2].arguments, { firmware: firmware.id, model: "iPhone 14", name: "Retail λ" });
  assert.ok(ui.requests.every((r) => r.name !== "start_ios"));
});

test("An interrupted firmware download cannot enable creation", async () => {
  const { $, details, by } = await panel(catalog, () => { throw new Error("Firmware unavailable"); });
  details.open = true;
  await details.ontoggle();
  by("Download firmware").onclick();
  await $("confirmForm").onsubmit(submit);
  assert.match($("x86Download").textContent, /Firmware unavailable/);
  assert.ok(!by("Create firmware device"));
  assert.equal(by("Download firmware").disabled, false);
});
