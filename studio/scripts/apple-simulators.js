// Apple simulators. Discovery and every native operation are deliberate.
// Keep native replies, control links and typed arguments out of preferences.
const x86 = { view: "Devices", epoch: 0, selection: "", inventory: null, tools: [], timer: null, picker: null, downloading: "" };
const x86Views = ["Devices", "Versions", "Controls", "Tools"];
function xNode(tag, text, cls) {
  const node = document.createElement(tag);
  if (text !== undefined) node.textContent = text;
  if (cls) node.className = cls;
  return node;
}
function xBox(cls, ...children) {
  const box = xNode("div", undefined, cls);
  box.append(...children);
  return box;
}
function xButton(label, fn, primary = false) {
  const b = xNode("button", label, "btn sm" + (primary ? " primary" : ""));
  b.type = "button";
  b.onclick = fn;
  return b;
}
function xOptions(select, options, value) {
  select.replaceChildren();
  for (const [id, label] of options) {
    const option = xNode("option", label);
    option.value = id;
    select.append(option);
  }
  if (options.some(([id]) => id === value)) select.value = value;
}
function xField(label, input, help) {
  const el = xNode("label", label, "field");
  el.append(input);
  if (help) el.append(xNode("span", help, "field-hint"));
  return el;
}
function xMessage(message = "", error = false) {
  $("x86Status").textContent = message;
  $("x86Status").className = "x86-copy" + (error ? " x86-error" : "");
}
async function xRequest(op, parameters = {}) {
  const res = await authFetch("/x86sim", {
    method: "POST", headers: { "Content-Type": "application/json" },
    body: JSON.stringify({ op, ...parameters }),
  });
  if (!res.ok) throw new Error(await res.text());
  return res.json();
}
async function xHubDevicePage({ id, name }) {
  // Older hubs resolve a folder or a display name in list order.
  const { phones } = JSON.parse(await call("list_x86sim", { live: true }));
  const matches = phones.filter((p) => p.id === id || p.name === id);
  if (!id || matches.length !== 1 || matches[0].id !== id || matches[0].name !== name)
    throw new Error("The device changed or its folder matches another name. Refresh Devices and check the profile names.");
  return "phone/" + encodeURIComponent(id);
}
async function xHub({ page = "", device } = {}) {
  // Reserve the window during the click, before a cold WSL start.
  const tab = window.open("about:blank", "_blank");
  if (!tab) return xMessage("Allow pop-ups for Studio to open the local x86Sim hub.", true);
  tab.opener = null;
  tab.document.title = "Connecting to x86Sim…";
  tab.document.body.textContent = "Connecting to the local x86Sim hub…";
  try {
    if (device) page = await xHubDevicePage(device);
    if (tab.closed) return;
    const { url } = await xRequest("hub");
    if (!/^http:\/\/127\.0\.0\.1:7380\/\?t=[a-f0-9]{16,128}$/i.test(url))
      throw new Error("Invalid local hub address.");
    if (!tab.closed) tab.location.replace(url + "#/" + page);
  } catch (e) {
    tab.close();
    xMessage(e.message, true);
  }
}
function xFamily(model = "") {
  return ["iPhone", "iPad", "Apple Watch", "Apple TV", "Apple Vision Pro"].find((f) => model?.startsWith(f)) || "Other";
}
function xPlatform(model) {
  return x86.inventory?.specs?.[model]?.platform ||
    ({ "Apple Watch": "watchOS", "Apple TV": "tvOS", "Apple Vision Pro": "visionOS" })[xFamily(model)] || "iOS";
}
function xCard(name) {
  return [...cards.values()].find((c) => c.engine === "x86Sim" && c.profile === name);
}
function xDevice() {
  return x86.inventory?.phones?.find((d) => d.name === x86.selection);
}
function xUsable(d) { return d.name && d.installed && !d.unavailable; }
// Remember only the device name. A new Studio tab can offer Start without waking WSL.
function xDefaultName() {
  return discovered.x86simPhone || prefs.data.lastX86Sim || "";
}
function xInventory(data) {
  x86.inventory = data;
  x86.stale = false;
  if (prefs.data.lastX86Sim && !data.phones.some((d) => d.name === prefs.data.lastX86Sim && xUsable(d)))
    deletePref("lastX86Sim");
  $("x86Version").textContent = ["x86Sim", data.version].filter(Boolean).join(" ");
  renderCatalog();
}
function xUse(name) {
  const { input, view } = x86.picker;
  x86.picker = null;
  $("x86Dialog").close();
  openNewSheet(view);
  input.value = name;
  input.oninput?.();
  input.focus();
}
function closeX86Panel() {
  clearTimeout(x86.timer);
  x86.epoch++;
  x86.picker = null;
  $("x86View").replaceChildren();
  xMessage();
}
function openX86(view = "Devices", name = "", picker = null, opener = $("x86Library")) {
  closeDrawer();
  x86.picker = picker;
  if (name) x86.selection = name;
  openPanel("x86Dialog", opener);
  return xShow(view, true);
}
$("closeX86").onclick = () => $("x86Dialog").close();
$("manageX86").onclick = $("x86Library").onclick = () => openX86();
$("x86Hub").onclick = () => xHub();
$("x86Reload").onclick = () => xShow(x86.view, true);
for (const view of x86Views) $("x86" + view).onclick = () => xShow(view);

async function xShow(view, reload = false) {
  const epoch = ++x86.epoch;
  clearTimeout(x86.timer);
  x86.view = view;
  for (const item of x86Views) $("x86" + item).setAttribute("aria-pressed", String(item === view));
  const container = $("x86View");
  container.replaceChildren();
  $("x86Body").scrollTop = 0;
  xMessage("Reading x86Sim…");
  try {
    if (reload || x86.stale || !x86.inventory) {
      const data = JSON.parse(await call("list_x86sim"));
      if (epoch !== x86.epoch) return;
      xInventory(data);
    }
    if (view === "Versions") {
      const { runtimes } = await xRequest("runtimes");
      if (epoch !== x86.epoch) return;
      xMessage();
      return xVersions(container, runtimes);
    }
    if (view === "Devices") {
      xMessage();
      return xDevices(container);
    }
    const data = await xRequest("tools");
    if (epoch !== x86.epoch) return;
    x86.tools = data.tools;
    xMessage();
    if (view === "Tools") return xAllTools(container);
    xControls(container, epoch);
  } catch (e) {
    if (epoch !== x86.epoch) return;
    xMessage(e.message, true);
    container.append(xButton("Try again", () => xShow(view, true)));
  }
}

async function xCreateDevice(args, create, hint) {
  const epoch = x86.epoch;
  create.disabled = true;
  hint.textContent = "Creating " + args.name + "…";
  try {
    const device = JSON.parse(await call("create_x86sim", args));
    if (xUsable(device)) setPref("lastX86Sim", device.name);
    x86.stale = true;
    if (epoch !== x86.epoch) return;
    x86.selection = device.name;
    if (x86.picker) {
      xInventory({ ...x86.inventory, phones: [...x86.inventory.phones, device] });
      return xUse(device.name);
    }
    await xShow("Devices", true);
    if (xDevice()) xMessage(device.name + " is ready to start.");
  } catch (e) {
    hint.textContent = e.message;
    create.disabled = false;
  }
}

function xDevices(box) {
  const { phones, models = [], runtimes = [], specs = {} } = x86.inventory;
  const family = xNode("select"), model = xNode("select"), os = xNode("select");
  const info = xNode("div", "", "x86-copy x86-spec"), hint = xNode("span", "", "x86-copy");
  const name = xNode("input");
  name.placeholder = "Device name";
  name.autocomplete = "off";
  const create = xButton("Create device", async () => {
    const args = { model: model.value, name: name.value.trim() || model.value };
    if (os.value) args.runtime = os.value;
    await xCreateDevice(args, create, hint);
  }, true);
  const versions = xButton("Get runtimes", () => xShow("Versions"));
  const families = [...new Set(models.map(xFamily))];
  xOptions(family, families.map((f) => [f, f + " · " + models.filter((m) => xFamily(m) === f).length]), x86.family);
  function updateModel() {
    const m = model.value, spec = specs[m], platform = xPlatform(m);
    x86.model = m;
    name.placeholder = m;
    info.textContent = [platform, spec && (spec.width + " × " + spec.height + " " + spec.scale), spec?.identifier].filter(Boolean).join(" · ");
    const compatible = runtimes.filter((v) => v.startsWith(platform + " ") || (platform === "visionOS" && v.startsWith("xrOS ")));
    xOptions(os, [["", "Automatic · compatible build"], ...compatible.map((r) => {
      const build = r.match(/\b\d{2}[A-Z]\d+[a-zA-Z]?\b/)?.[0];
      return [build || r.split(" ")[1] || r, r];
    })]);
    create.disabled = os.disabled = !compatible.length;
    versions.classList.toggle("primary", !compatible.length);
    create.classList.toggle("primary", !!compatible.length);
    hint.textContent = compatible.length ? "" : "Install a compatible " + platform + " runtime to create this simulator.";
  }
  family.onchange = () => {
    x86.family = family.value;
    xOptions(model, models.filter((m) => xFamily(m) === family.value).map((m) => [m,m]), x86.model);
    updateModel();
  };
  model.onchange = updateModel;
  if (models.length) {
    family.onchange();
    box.append(xNode("h3", "New simulator · " + models.length + " models", "x86-label"),
      xField("Device family", family), xField("Model", model), info, xField("Runtime", os),
      xField("Name", name, "Leave blank to use the model name."), hint, xBox("x86-row", create, versions),
      ...hostCheck("x86sim"));
  } else {
    box.append(xNode("p", "This engine did not provide a model catalog.", "x86-copy"));
  }
  xFirmwareSection(box, specs);
  box.append(xNode("h3", "Saved devices · " + phones.length, "x86-label"));
  if (!phones.length) box.append(xNode("p", "Create a simulator above to add it here.", "x86-copy"));
  for (const d of phones) {
    const card = xCard(d.name);
    const controls = xButton("Controls", () => { x86.selection = d.name; return xShow("Controls"); });
    const start = xButton(x86.picker ? "Use device" : card ? "Show screen" : "Start in Studio", async () => {
      if (x86.picker) return xUse(d.name);
      if (phone.matches) $("x86Dialog").close();
      if (card) return selectDevice(card.target, true);
      start.disabled = true;
      x86.selection = d.name;
      await startDevice("start_ios", { target: nextName("start_ios"), x86sim: d.name }, d.name);
      if (box.contains?.(start)) await xShow("Devices", true);
    }, true);
    start.disabled = !xUsable(d) || starting.has(d.name) || (!!card && !!x86.picker);
    box.append(xBox("x86-stack", xNode("strong", d.name, "x86-label"),
      xNode("span", [d.model, d.os, d.unavailable || (!d.installed && "Missing runtime")].filter(Boolean).join(" · "), "x86-copy"),
      xBox("x86-row", start, controls, xButton("Open in hub ↗", () => xHub({ device: d })))));
  }
  box.append(xNode("h3", "Local hub", "x86-label"),
    xBox("x86-row", ...[["Setup","setup"],["Settings","settings"],["Pre-translate","aot"],["Develop","develop"]]
      .map(([label, page]) => xButton(label + " ↗", () => xHub({ page })))));
}

function xConfirmDownload({title, context, key, button, lines, request, refresh}) {
  const epoch = x86.epoch;
  confirmSheet({ title, context, action: "Download", lines, run: async () => {
    if (x86.downloading || epoch !== x86.epoch) return;
    x86.downloading = key;
    button.disabled = true;
    $("x86Download").textContent = "Downloading " + context + "…";
    try {
      await request();
      $("x86Download").textContent = context + " installed.";
      x86.stale = true;
    } catch (e) {
      $("x86Download").textContent = e.message;
    } finally {
      x86.downloading = "";
      if (!$("x86Dialog").open) return;
      if (epoch === x86.epoch) await refresh();
      else if (x86.view === "Versions" || x86.view === "Devices") await xShow(x86.view, true);
    }
  }});
}

function xVersions(box, runtimes) {
  const platforms = { ios:"iOS & iPadOS", watchos:"watchOS", tvos:"tvOS", xros:"visionOS" };
  const select = xNode("select"), build = xNode("select"), meta = xNode("div", "", "x86-spec x86-copy");
  const download = xButton("Download", () => {
    const row = runtimes.find((r) => r.build === build.value);
    if (!row || row.downloaded || x86.downloading) return;
    xConfirmDownload({
      title: "Download this runtime?", context: row.name, key: row.build, button: download,
      lines: ["x86Sim will download build " + row.build + " from Apple" + (row.gb ? " (" + row.gb + " GB)" : "") + ". Allow additional space for extraction."],
      request: () => xRequest("fetch", { build: row.build }),
      refresh: () => xShow("Versions", true),
    });
  }, true);
  const platform = xPlatform(x86.model).toLowerCase();
  const keys = [...new Set(runtimes.map((r) => r.platform))];
  xOptions(select, keys.map((k) => [k, platforms[k] || k]), platform === "visionos" ? "xros" : platform);
  build.onchange = () => {
    const row = runtimes.find((r) => r.build === build.value);
    meta.textContent = row ? [row.name, row.gb && (row.gb + " GB"), row.downloaded ? "Installed" : "Available"].filter(Boolean).join(" · ") : "No available runtime.";
    download.disabled = !row || row.downloaded || !!x86.downloading;
  };
  select.onchange = () => {
    const matches = runtimes.filter((r) => r.platform === select.value).reverse();
    xOptions(build, matches.map((r) => [r.build, [r.version, r.beta && "beta", r.build, r.downloaded && "Installed"].filter(Boolean).join(" · ")]));
    build.onchange();
  };
  select.onchange();
  box.append(xNode("h3", "Simulator runtimes", "x86-label"), xField("Platform", select), xField("Version and build", build), meta,
    xBox("x86-row", download, xButton("Manage versions ↗", () => xHub({ page: "versions" }))),
    xNode("p", "Use the hub to follow downloads, remove versions and manage translation caches.", "x86-copy"),
    xNode("h3", "Installed", "x86-label"), xNode("div", (x86.inventory.runtimes || []).join(" · ") || "No installed runtimes.", "x86-copy"),
    xButton("Back to devices", () => xShow("Devices", true)));
}
