
// ------------------------------------------------------------ setup
const SETUP_STATES = {
  ready: ["Ready", "badge ok"],
  attention: ["Needs attention", "badge warn"],
  unchecked: ["Not checked", "badge neutral"],
  unavailable: ["Unavailable", "badge off"],
};
const x86simGuideText = "Run mobile-runner setup x86sim in a terminal, or set MOBILE_X86SIM_BIN to your executable in Linux or WSL 2. Restart Studio. Open Apple simulators to install a runtime and create a device.";
function setEngine(name, state, sub, cmd) {
  const [label, cls] = SETUP_STATES[state];
  $("row" + name).dataset.state = state;
  $("st" + name).className = cls;
  $("st" + name).textContent = label;
  $("sub" + name).textContent = sub;
  if (cmd !== undefined) $("cmd" + name).hidden = !cmd;
}
// Fills the checklist from the last scan. It never runs a check itself.
function renderSetup() {
  const d = discovered;
  const mac = d.os === "macos" || d.localIos === "simulator";
  const winOrLinux = d.os === "windows" || d.os === "linux";
  const count = (n, one, many) => n + " " + (n === 1 ? one : many);
  $("setupIphoneTitle").textContent = mac ? "iPhone Simulator" : "iPhone VM";
  $("techIphone").textContent = mac ? "Xcode" : "vphone";
  $("setupIphone").textContent = mac ? "How to set up" : "Open guide";
  $("techX86sim").textContent = d.os === "windows" ? "x86Sim · WSL 2" : "x86Sim";
  $("isimGuideHint").textContent = isimHint;
  if (!scanned || scanFailed) {
    const sub = scanFailed ? "Couldn't check this computer. Try Rescan." : "Checking this computer…";
    for (const n of ["Android", "Adb", "Iphone", "X86sim", "Isim", "Appium"]) setEngine(n, "unchecked", sub);
    return;
  }
  $("rowX86sim").hidden = $("rowIsim").hidden = !winOrLinux;
  if (d.avdError) setEngine("Android", "attention", "Android SDK not found. Install it with one command, then rescan.", true);
  else if (d.avds.length) setEngine("Android", "ready", count(d.avds.length, "emulator", "emulators") + " on this computer", false);
  else setEngine("Android", "attention", "No emulators yet. Create one in two steps.", false);
  $("setupCreateAndroid").hidden = !!d.avdError;
  if (d.adbError) setEngine("Adb", "attention", "ADB not found. It is part of the Android SDK.", true);
  else setEngine("Adb", "ready", d.adb.length
    ? count(d.adb.length, "device", "devices") + " connected"
    : "No phone connected. Enable USB debugging and authorize this computer.", false);
  if (mac) {
    if (d.simulators.length) setEngine("Iphone", "ready", count(d.simulators.length, "simulator", "simulators") + " in Xcode", false);
    else setEngine("Iphone", "attention", "No iOS simulator found. Install a runtime in Xcode, then rescan.", true);
  } else if (d.vphone && d.vms.length) setEngine("Iphone", "ready", count(d.vms.length, "VM", "VMs") + " found", false);
  else if (d.vphone) setEngine("Iphone", "attention", "Launcher installed. No VM found yet.", false);
  else if (winOrLinux) setEngine("Iphone", "attention", "The vphone launcher is not installed.", true);
  else setEngine("Iphone", "unavailable", "Not available on this computer.", false);
  if (d.x86sim) setEngine("X86sim", "ready", d.x86simPhone ? "Saved device: " + d.x86simPhone : "Configured. Choose a model or start a saved device.");
  else setEngine("X86sim", "unavailable", "Not set up. Optional, for iOS Simulator builds.");
  $("setupX86sim").textContent = d.x86sim ? "Start" : "How to set up";
  $("x86simCheck").hidden = !d.x86sim;
  $("x86simMore").hidden = !d.x86sim;
  if (d.isim) setEngine("Isim", "ready", "Configured. Tests source compatibility only.");
  else setEngine("Isim", "unavailable", "Not set up. Optional.");
  $("setupIsim").textContent = d.isim ? "Start" : "How to set up";
  if (d.appium) setEngine("Appium", "ready", "Configured");
  else setEngine("Appium", "unchecked", "Optional. Connect to a local or remote Appium server.");
  // A check run by hand that found a problem outranks the scan.
  if (checkResults.get("vphone") === false && !mac && $("rowIphone").dataset.state === "ready")
    setEngine("Iphone", "attention", "The last file check found a problem. Open the guide to fix it.", false);
  if (checkResults.get("x86sim") === false && d.x86sim)
    setEngine("X86sim", "attention", "The last requirements check found a problem. Check again after fixing it.");
}
function noteCheck(engine, passed) {
  checkResults.set(engine, passed);
  renderSetupBadge();
  if ($("setupDialog").open) renderSetup();
}
function openSetup(rowId) {
  if ($("newDialog").open) closeNewDevice();
  openPanel("setupDialog", $("setupBtn"));
  renderSetup();
  scanDevices();
  if (rowId) {
    const row = $(rowId);
    row.scrollIntoView({ block: "nearest" });
    row.classList.add("flash");
    setTimeout(() => row.classList.remove("flash"), 1600);
  }
}
// Unconfigured engines: inside Setup the inline guide opens; elsewhere a message explains.
function toggleGuide(id, button, message) {
  if (!$("setupDialog").open) return notify(message);
  $(id).hidden = !$(id).hidden;
  button.setAttribute("aria-expanded", String(!$(id).hidden));
}
$("setupBtn").onclick = () => openSetup();
$("closeSetup").onclick = () => $("setupDialog").close();
$("setupRescan").onclick = async () => {
  $("setupRescan").disabled = true;
  try {
    await scanDevices();
  } finally {
    $("setupRescan").disabled = false;
  }
};
$("setupCreateAndroid").onclick = () => openCreateDialog("android");
$("setupAgent").onclick = () => showMcpModal();
$("setupIphone").onclick = () => {
  if (discovered.localIos === "simulator") {
    notify("Install an iOS runtime in Xcode and Appium, run mobile-runner setup ios, then start a simulator from the sidebar.");
    return;
  }
  showVphoneAssistant();
};
$("setupRemote").onclick = () => openAddModal("connect_ios");
$("setupX86sim").onclick = () => {
  if (discovered.x86sim) return openAddModal("start_ios");
  toggleGuide("x86simGuide", $("setupX86sim"), x86simGuideText);
};
$("setupIsim").onclick = () => {
  if (discovered.isim) return openAddModal("isim");
  toggleGuide("isimGuide", $("setupIsim"), "Set MOBILE_ISIM_BIN to the isim executable in Linux or WSL 2 and restart Studio. " + isimHint);
};
$("setupAdb").onclick = () => openAddModal("attach_android");
$("x86simCheck").replaceChildren(...hostCheck("x86sim"));
// Command blocks: copy buttons carry their text in data-copy.
document.addEventListener("click", (e) => {
  const b = e.target.closest?.("[data-copy]");
  if (b) copyText(b.dataset.copy, b);
});
for (const b of document.querySelectorAll("[data-copy]")) b.innerHTML = ICONS.copy;
for (const el of document.querySelectorAll("[data-icon]")) el.innerHTML = ICONS[el.dataset.icon] || "";

$("openAdd").onclick = () => openNewDevice("connect");
$("newInst").onclick = $("sideNew").onclick = $("emptyNew").onclick = () => openNewDevice();
$("emptyAdd").onclick = () => openCreateDialog();
// R2-13: after a runner error the Android row in Setup is the place to look.
$("emptySetup").onclick = () => openSetup(scanFailed && scanRunner ? "rowAndroid" : undefined);
$("emptyRetry").onclick = () => scanDevices();
$("keysBtn").onclick = () => openKeys();
$("closeKeys").onclick = () => $("keysDialog").close();
$("paletteBtn").onclick = () => openPalette();
// Show the Mac modifier where it applies. Ctrl N is never advertised.
if (IS_MAC) {
  for (const k of document.querySelectorAll(".kbd-mod")) k.textContent = k.textContent.replace("Ctrl", "⌘");
  $("paletteBtn").title = "Search devices and actions (⌘ K)";
}
$("cancelAdd").onclick = closeNewDevice;
$("addForm").onsubmit = async (e) => {
  e.preventDefault();
  const backend = $("fBackend").value;
  const args = { target: $("fTarget").value.trim() };
  for (const i of $("fFields").querySelectorAll("input")) {
    if (i.type === "checkbox") {
      if (i.checked) args[i.name] = true;
    } else if (i.value.trim()) {
      args[i.name] =
        i.type === "number" ? Number(i.value) : i.value.trim();
    }
  }
  // Validation keeps the sheet open and explains in its status strip.
  if (backend === "start_ios" && !args.x86sim) {
    notify("Enter a saved x86Sim device name.", true);
    return;
  }
  if (backend === "connect_ios" && (args.platform_version || args.preinstalled_wda_bundle_id)
      && !(args.udid && args.platform_version && args.preinstalled_wda_bundle_id)) {
    notify("Preinstalled WDA requires the iPhone UDID, iOS version and WDA base bundle ID.", true);
    return;
  }
  if (backend === "boot_vphone" && discovered.disposableVphone && $("fDisposable").checked) {
    if (!args.path) {
      notify("Enter the source VM folder.", true);
      return;
    }
    args.disposable = true;
  }
  if (cards.has(args.target) || pendingTargets.has(args.target)) {
    notify(args.target + " is already in use. Choose another agent ID.", true);
    return;
  }
  if (backend === "isim") args.isim = $("fIsim").value;
  closeNewDevice();
  // Every start shows a tile on the stage; errors stay there until dismissed.
  await startDevice(backend === "isim" ? "start_ios" : backend, args,
    args.avd || args.serial || args.x86sim || args.target, args.target);
};
let promptCb = null;
let promptReturn = null;
// Last values per question, in memory only. (Reload app keeps its build
// per device in prefs; see storeLastApp.)
const promptMemory = new Map();
let promptSecond = false;
// opts: value (prefill), second { label, value } for a second required
// field (its value is the callback's second argument), submit (button text).
function ask(title, label, cb, context, opts = {}) {
  const key = title + "\u0000" + label;
  $("promptTitle").textContent = title;
  $("promptLabel").textContent = label;
  $("promptContext").hidden = !context;
  $("promptContext").textContent = context || "";
  $("promptSubmit").textContent = opts.submit ||
    (title.startsWith("Install") ? "Install" : title.startsWith("Launch") ? "Launch" : "Run");
  $("promptInput").value = opts.value || promptMemory.get(key) || "";
  $("promptInput").dataset.key = key;
  promptSecond = !!opts.second;
  $("promptField2").hidden = !promptSecond;
  $("promptInput2").required = promptSecond;
  $("promptLabel2").textContent = opts.second?.label || "";
  $("promptInput2").value = opts.second?.value || "";
  promptCb = cb;
  const from = document.activeElement;
  promptReturn = from?.closest?.(".card")?.querySelector(".more") || from || null;
  $("promptDialog").showModal();
  $("promptInput").focus();
  $("promptInput").select();
}
$("cancelPrompt").onclick = $("closePrompt").onclick = () => $("promptDialog").close();
$("promptDialog").onclose = () => {
  const active = document.activeElement;
  if ((!active || active === document.body) && promptReturn?.isConnected) promptReturn.focus();
  promptReturn = null;
};
$("promptForm").onsubmit = async (e) => {
  e.preventDefault();
  const val = $("promptInput").value.trim();
  const second = promptSecond ? $("promptInput2").value.trim() : undefined;
  if (val) promptMemory.set($("promptInput").dataset.key, val);
  $("promptDialog").close();
  if (val && promptCb && second !== "") await promptCb(val, second);
};
