// ------------------------------------------------------------ New device sheet
// One modal sheet with four tabs. Its views are sections that keep the
// old dialog IDs (#newPane list, #pairDialog, #addDialog, #createDialog);
// `.open` on a view mirrors "visible inside the open sheet".
const NEW_KINDS = ["android", "iphone", "pair", "connect"];
const NEW_VIEWS = ["newPane", "pairDialog", "addDialog", "createDialog"];
const KIND_TABS = { android: "kindAndroid", iphone: "kindIphone", pair: "pairBtn", connect: "kindConnect" };
const BACKEND_ICON = {
  start_android: "android", attach_android: "usb", boot_vphone: "apple", start_ios: "apple",
  isim: "apple", attach_vphone: "plug", connect_ios: "server",
};
const KIND_NAMES = { android: "Android", iphone: "iPhone", pair: "Android + iPhone", connect: "Connect" };
let newKind = "android";
let newView = "newPane";
function kindOfBackend(backend) {
  if (backend === "start_android") return "android";
  if (backend === "boot_vphone" || backend === "start_ios" || backend === "isim") return "iphone";
  return "connect";
}
function submitLabel(backend) {
  return /^(attach_|connect_)/.test(backend) ? "Connect" : "Start";
}
function markKind(kind) {
  for (const [k, id] of Object.entries(KIND_TABS)) {
    $(id).setAttribute("aria-selected", String(k === kind));
    $(id).setAttribute("aria-controls", k === "pair" ? "pairDialog" : "newPane");
    $(id).tabIndex = k === kind ? 0 : -1;
  }
  // The list is named by the tab that shows it.
  if (KIND_TABS[kind] && kind !== "pair") $("newPane").setAttribute("aria-labelledby", KIND_TABS[kind]);
}
// The open attribute lets styles and tools see which view is showing.
function setViewOpen(id, on) {
  $(id).open = on;
  if (on) $(id).setAttribute("open", "");
  else $(id).removeAttribute("open");
}
function showNewView(view, kind) {
  newView = view;
  if (kind) newKind = kind;
  const open = $("newDialog").open;
  for (const id of NEW_VIEWS) {
    $(id).hidden = id !== view;
    setViewOpen(id, !!open && id === view);
  }
  // R2-08: the memory and queue bar is for local boots; CSS hides it on
  // Connect (USB, Appium and attach start nothing on this computer).
  $("newDialog").dataset.kind = newKind;
  // Sub-views (a start method or a create form) trade the tabs for Back.
  const sub = view === "addDialog" || view === "createDialog";
  $("kindTabs").hidden = sub;
  $("newBack").hidden = !sub;
  $("newBack").setAttribute("aria-label", "Back to " + KIND_NAMES[newKind]);
  $("newBack").title = "Back to " + KIND_NAMES[newKind];
  markKind(newKind);
  // A message from the previous view must not linger.
  const status = $("newDialog").querySelector(".dialog-status");
  if (status) status.textContent = "";
}
function openNewSheet(view) {
  const d = $("newDialog");
  const opening = !d.open;
  if (opening) d.showModal();
  for (const id of NEW_VIEWS) setViewOpen(id, id === view);
  // I2-3: memory headroom and the boot queue, read as the sheet opens.
  if (opening) readHost();
}
function closeNewDevice() {
  $("newDialog").close();
  for (const id of NEW_VIEWS) setViewOpen(id, false);
  scheduleHost();
}
$("newDialog").onclose = () => {
  for (const id of NEW_VIEWS) setViewOpen(id, false);
  // Polling stops with the sheet unless a device is still starting.
  scheduleHost();
};
$("closeNew").onclick = closeNewDevice;
$("newBack").onclick = () => openNewDevice(newKind);
function openNewDevice(kind) {
  if (!NEW_KINDS.includes(kind)) kind = NEW_KINDS.includes(prefs.data.newKind) ? prefs.data.newKind : "android";
  if (kind === "pair" && !$("pairBtn").disabled) return openPair();
  if (kind === "pair") kind = "android";
  setPref("newKind", kind);
  showNewView("newPane", kind);
  openNewSheet("newPane");
  renderNewPane();
  $(KIND_TABS[kind]).focus();
  // The list re-renders when the scan returns (scanDevices calls renderNewPane).
  scanDevices();
}
for (const kind of ["android", "iphone", "connect"]) $(KIND_TABS[kind]).onclick = () => openNewDevice(kind);
// Arrow keys move between the tabs (roving tabindex).
$("kindTabs").onkeydown = (e) => {
  if (e.key !== "ArrowRight" && e.key !== "ArrowLeft") return;
  e.preventDefault();
  const i = NEW_KINDS.indexOf(newKind) + (e.key === "ArrowRight" ? 1 : -1);
  const next = NEW_KINDS[(i + NEW_KINDS.length) % NEW_KINDS.length];
  if (next === "pair" && $("pairBtn").disabled) return;
  $(KIND_TABS[next]).focus();
  $(KIND_TABS[next]).onclick();
};
function openAddModal(presetBackend, presetTarget) {
  if (presetBackend) $("fBackend").value = presetBackend;
  renderBackendFields();
  $("fTarget").value = presetTarget || nextName($("fBackend").value);
  showNewView("addDialog", kindOfBackend($("fBackend").value));
  openNewSheet("addDialog");
  const [first] = $("fFields").querySelectorAll("input");
  (first || $("fTarget")).focus();
}
// A list row: platform or action icon, title, secondary text, trailing action.
function pickRow({ icon, title, sub, action, run, pending, tone, pendingText }) {
  const b = document.createElement("button");
  b.type = "button";
  b.className = "pick-row" + (tone ? " " + tone : "");
  b.innerHTML =
    '<span class="pick-ico"></span><span class="pick-text"><span class="pick-title"></span><span class="pick-sub"></span></span><span class="pick-go"></span>';
  b.querySelector(".pick-ico").innerHTML = ICONS[icon] || "";
  const name = b.querySelector(".pick-title");
  name.textContent = title;
  name.setAttribute("dir", "auto");
  b.querySelector(".pick-sub").textContent = sub || "";
  const go = b.querySelector(".pick-go");
  if (pending) go.textContent = pendingText || "Starting…";
  else if (action) go.textContent = action;
  else go.innerHTML = ICONS.chevron;
  b.disabled = !!pending;
  b.onclick = run;
  b.title = [title, sub].filter(Boolean).join(" · ");
  b.dataset.key = title + "\u0000" + (sub || "");
  return b;
}
function paneLabel(text) {
  const p = document.createElement("p");
  p.className = "pane-label";
  p.textContent = text;
  return p;
}
function pickList(rows) {
  const list = document.createElement("div");
  list.className = "pick-list";
  list.append(...rows);
  return list;
}
function emptyInline(title, text, button, run) {
  const box = document.createElement("div");
  box.className = "empty-inline";
  const t = document.createElement("strong");
  t.textContent = title;
  const p = document.createElement("p");
  p.textContent = text;
  box.append(t, p);
  if (button) {
    const b = document.createElement("button");
    b.type = "button";
    b.className = "btn sm";
    b.textContent = button;
    b.onclick = run;
    box.append(b);
  }
  return box;
}
// The list re-renders when a scan returns; the disclosure keeps its state.
let moreWaysOpen = false;
function moreWays(rows) {
  const more = document.createElement("details");
  more.className = "disclosure more-ways";
  more.open = moreWaysOpen;
  more.ontoggle = () => {
    moreWaysOpen = more.open;
  };
  const summary = document.createElement("summary");
  summary.textContent = "More ways to start";
  summary.dataset.key = "more-ways";
  more.append(summary, pickList(rows));
  return more;
}
// Rows that start a saved device close the sheet and use the catalog item.
function itemSub(item) {
  const dense = item.x86sim && discovered.x86simDensity === true && defaultLowRamForX86Sim();
  // "x86Sim · Apple simulator · x86Sim" reads twice; keep the engine only.
  const version = item.version && !(item.engine || "").toLowerCase().includes(item.version.toLowerCase()) ? item.version : "";
  return [version, item.engine, dense && "Density preset"].filter(Boolean).join(" · ");
}
function itemRow(item) {
  return pickRow({
    icon: item.ios ? "apple" : "android",
    title: item.name,
    sub: itemSub(item),
    action: item.action,
    // R2-01: an agent already starting this device: no second Start.
    pending: starting.has(item.startKey) || !!item.foreign,
    pendingText: item.foreign ? foreignState(item.foreign) + (foreignWho(item.foreign) ? " · " + foreignWho(item.foreign) : "") : "",
    run: () => {
      closeNewDevice();
      return item.run();
    },
  });
}
function methodRow(backend, sub, ready = true, setupRow) {
  return pickRow({
    icon: ready ? BACKEND_ICON[backend] : "wrench",
    title: BACKEND_COPY[backend][0],
    sub,
    action: ready ? "" : "Set up",
    run: () => (ready ? openAddModal(backend) : openSetup(setupRow)),
    tone: ready ? "method" : "method needs-setup",
  });
}
function renderNewPane() {
  const list = $("newList");
  const active = document.activeElement;
  const focusKey = list.contains?.(active) ? active.dataset.key : null;
  const kind = newKind;
  const { saved, adb } = lastCatalog;
  const out = [];
  const winOrLinux = discovered.os === "windows" || discovered.os === "linux";
  if (kind === "android") {
    const ready = [...saved.filter((i) => !i.ios), ...adb];
    if (ready.length) out.push(paneLabel("Ready to start"), pickList(ready.map(itemRow)));
    else if (scanned)
      out.push(emptyInline("No Android emulators yet", discovered.androidReady
        ? "Create one in two steps: pick a phone model and an Android version."
        : "The Android SDK was not found on this computer. Setup shows the one command to install it."));
    else out.push(paneLabel("Checking this computer…"));
    const sdk = !scanned || discovered.androidReady;
    out.push(pickList([pickRow({
      icon: sdk ? "plus" : "wrench",
      title: "Create a virtual device",
      sub: sdk ? "Android emulator · pick a phone model and Android version" : "Needs the Android SDK first",
      action: sdk ? "" : "Set up",
      tone: ready.length ? "create" : "create emphasis",
      run: () => (sdk ? openCreateDialog("android") : openSetup("rowAndroid")),
    })]));
    out.push(moreWays([
      methodRow("start_android", "Type an AVD name · open a temporary copy"),
      methodRow("attach_android", "A phone or emulator already listed by adb devices"),
    ]));
  } else if (kind === "iphone") {
    const ready = saved.filter((i) => i.ios);
    if (ready.length) out.push(paneLabel("Ready to start"), pickList(ready.map(itemRow)));
    else if (scanned)
      out.push(emptyInline("No iPhone is ready on this computer",
        "Set up an iPhone VM, a simulator or Appium. Setup checks only when you ask.", "Open Setup", () => openSetup("rowIphone")));
    else out.push(paneLabel("Checking this computer…"));
    const canCopy = discovered.vphone && discovered.vms.length > 0;
    if (canCopy || !scanned)
      out.push(pickList([pickRow({
        icon: "plus",
        title: "Create a virtual device",
        sub: "Copy an iPhone VM with its own screen size · vphone",
        tone: "create",
        run: () => openCreateDialog("iphone"),
      })]));
    else if (discovered.localIos !== "simulator")
      out.push(pickList([pickRow({
        icon: "wrench",
        title: "Create a virtual device",
        sub: "Needs a prepared iPhone VM first · vphone",
        action: "Set up",
        tone: "create",
        run: () => openSetup("rowIphone"),
      })]));
    const rows = [
      methodRow("boot_vphone", "vphone" + (discovered.disposableVphone ? " · can start a temporary copy" : ""), discovered.vphone || !scanned, "rowIphone"),
      methodRow("attach_vphone", "A VM you started yourself · QMP endpoint"),
    ];
    if (winOrLinux) {
      rows.push(methodRow("start_ios", $("x86simBackend").textContent, discovered.x86sim, "rowX86sim"));
      rows.push(methodRow("isim", "Not real iOS · isim" + (discovered.os === "windows" ? " (WSL 2)" : ""), discovered.isim, "rowIsim"));
    }
    rows.push(methodRow("connect_ios", "Local or remote server · Appium XCUITest"));
    out.push(moreWays(rows));
  } else {
    if (adb.length) out.push(paneLabel("Detected over ADB"), pickList(adb.map(itemRow)));
    out.push(paneLabel("Connect to a running device"), pickList([
      methodRow("attach_android", "USB debugging on, this computer authorized · ADB"),
      methodRow("connect_ios", "Local or remote server · Appium XCUITest"),
      methodRow("attach_vphone", "A VM you started yourself · vphone QMP"),
    ]));
    if (scanned && !adb.length)
      out.push(emptyInline("No phone detected over USB", "Enable USB debugging on the phone, connect it, and authorize this computer. Then it appears here."));
  }
  list.replaceChildren(...out);
  if (focusKey)
    for (const el of list.querySelectorAll("[data-key]"))
      if (el.dataset.key === focusKey) {
        el.focus();
        break;
      }
}
