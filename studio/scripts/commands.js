// ------------------------------------------------------------ commands
// One registry for the command palette, the shortcuts and the buttons.
// Every entry calls the same handler as its button. Options:
//   section   palette group            keys   shortcut hint, e.g. ["N"]
//   icon      ICONS name               sub    secondary text (engine names go here)
//   when()    listed only when true    why()  why it cannot run now ("" when it can)
//   current() marks the active choice (theme, layout, screen refresh)
const commands = new Map();
function command(id, label, run, keywords = "", opts = {}) {
  commands.set(id, { id, label, run, keywords, section: "View", icon: "chevron", keys: [], sub: "", ...opts });
}
function runCommand(id) {
  const entry = commands.get(id);
  return entry ? entry.run() : undefined;
}
const NEW = { section: "New device" };
command("new-device", "New device…", () => openNewDevice(), "add start create", { ...NEW, icon: "plus", keys: ["N"] });
command("new-android", "Start an Android emulator…", () => openNewDevice("android"), "avd pixel", { ...NEW, icon: "android" });
command("android-emulators", "Android emulators…", () => openAndroidPanel(), "wear os tv xr google tablet fold automotive sdk images controls", { ...NEW, icon:"android" });
command("new-iphone", "Start an iPhone…", () => openNewDevice("iphone"), "ios vphone simulator", { ...NEW, icon: "apple" });
command("new-pair", "Start Android and iPhone together…", () => openNewDevice("pair"), "pair both", {
  ...NEW, icon: "phone", why: () => ($("pairBtn").disabled ? "Android and iPhone are already starting" : ""),
});
command("create-android", "Create an Android emulator…", () => openCreateDialog("android"), "avd new", { ...NEW, icon: "plus", sub: "AVD" });
command("create-iphone", "Copy an iPhone VM…", () => openCreateDialog("iphone"), "vphone clone", { ...NEW, icon: "copy", sub: "vphone" });
command("connect-usb", "Connect a phone over USB or ADB…", () => openAddModal("attach_android"), "adb serial", { ...NEW, icon: "usb", sub: "ADB" });
command("connect-appium", "Connect an iPhone with Appium…", () => openAddModal("connect_ios"), "xcuitest wda", { ...NEW, icon: "server", sub: "Appium" });
command("attach-vphone", "Attach to a running iPhone VM…", () => openAddModal("attach_vphone"), "qmp", { ...NEW, icon: "plug", sub: "vphone" });
command("boot-vphone", "Start an iPhone VM from a folder…", () => openAddModal("boot_vphone"), "vphone disk", { ...NEW, icon: "apple", sub: "vphone" });
command("apple-simulators", "Apple simulators…", () => openX86(), "x86sim ipad iphone apple tv vision pro watch watchos tvos visionos runtimes tools", {
  ...NEW, icon: "apple", sub: "Devices, versions and controls", when: () => discovered.x86sim,
});
command("start-x86sim", "Start an Apple simulator…", () => $("setupX86sim").onclick(), "wsl x86sim", {
  ...NEW, icon: "apple", sub: "x86Sim", when: () => !$("setupX86sim").hidden,
});
command("start-isim", "Run an iOS compatibility check…", () => $("setupIsim").onclick(), "isim", {
  ...NEW, icon: "apple", sub: "isim", when: () => !$("setupIsim").hidden,
});
const TEST = { section: "Test" };
const lastRun = () => runs[0] || null;
command("run-test", "Run a test…", () => {
  if ($("matrixDialog").open) return showTestTab("test", true);
  if (!$("matrixBtn").disabled || matrixBusy) $("matrixBtn").onclick();
}, "matrix scenario check", {
  ...TEST, icon: "play", keys: ["T"],
  why: () => ($("matrixBtn").disabled && !matrixBusy && !$("matrixDialog").open ? "Start a device first" : ""),
});
command("device-groups", "Device groups…", () => $("emptyFarm").onclick(),
  "start live group android copies x86sim capacity", {
    ...TEST, icon: "grid", when: () => canFarm() && !$("matrixDialog").open,
    why: () => matrixBusy || farmState.launching ? "Wait for the current run" : "",
  });
command("install-group", "Install one app on selected devices…", () => openGroupInstaller(),
  "apk ipa upload groups distribute", {
    ...TEST, icon: "upload", when: () => cards.size > 0,
    why: () => matrixBusy || farmState.launching ? "Wait for the current run" : "",
  });
command("test-runs", "Show test runs", () => {
  if (!$("matrixDialog").open) {
    if (!matrixBusy) prepareTestForm();
    const run = currentRun || runs[0];
    if (run) openRun(run);
    else setTestView("form");
    openTestPanel();
  }
  showTestTab("runs", true);
}, "results history report", { ...TEST, icon: "history" });
command("test-last", "Show the last result", () => {
  if (!$("matrixDialog").open && !matrixBusy) prepareTestForm();
  showTestTab("test");
  openRun(currentRun || lastRun());
  openTestPanel();
}, "report results passed failed", {
  ...TEST, icon: "passed", why: () => (currentRun || lastRun() ? "" : "No test has run yet"),
});
// Reruns the last finished test, on all its devices or the failed ones.
function rerunLast(failedOnly) {
  const run = lastRun();
  if (!run) return;
  const targets = failedOnly ? run.res.results.filter((r) => !r.ok).map((r) => r.target) : run.args.targets;
  if (!$("matrixDialog").open) {
    prepareTestForm();
    showTestTab("test");
    openTestPanel();
  }
  return rerunRun(run, targets);
}
const rerunWhy = (failedOnly) => {
  const run = lastRun();
  if (matrixBusy) return "A test is already running";
  if (!run) return "No test has run yet";
  const targets = failedOnly ? run.res.results.filter((r) => !r.ok).map((r) => r.target) : run.args.targets;
  if (!targets.length) return "Every device passed the last test";
  return run.args.farm || targets.some((t) => cards.has(t)) ? "" : "Its devices are no longer running";
};
command("test-again", "Run the last test again", () => rerunLast(false), "rerun repeat", {
  ...TEST, icon: "refresh", why: () => rerunWhy(false),
});
command("test-failed", "Rerun failed devices", () => rerunLast(true), "rerun retry failures", {
  ...TEST, icon: "refresh", why: () => rerunWhy(true),
});
const VIEW = { section: "View" };
command("layout-grid", "Grid layout", () => setLayout("grid"), "all overview tiles", {
  ...VIEW, icon: "grid", keys: ["G"], current: () => layout === "grid",
});
command("layout-dense", "Compact layout", () => setLayout("dense"), "small tiles", {
  ...VIEW, icon: "compact", current: () => layout === "dense",
});
command("layout-focus", "Focus layout", () => focusLayout(), "spotlight one large device", {
  ...VIEW, icon: "focus", keys: ["F"], current: () => layout === "spotlight",
});
const RATES = [
  ["auto", "-1", "Automatic", "Shares capture time across visible devices"],
  ["selected-first", String(SELECTED_FIRST_REFRESH), "Selected first", "Refresh smaller previews of other devices less often"],
  ["manual", "0", "Manual", "Only when you refresh"],
  ["1", "1000", "Live · 1 fps", ""],
  ["2", "500", "Live · 2 fps", ""],
  ["4", "250", "Live · 4 fps", ""],
];
for (const [id, value, name, sub] of RATES)
  command("rate-" + id, "Screen refresh: " + name, () => {
    $("fps").value = value;
    $("fps").onchange();
  }, "preview rate fps frames live", { ...VIEW, icon: "gauge", sub, current: () => $("fps").value === value });
// R2-09: "Compact" is the layout; the density is called Spacing (Tight).
for (const [choice, name] of [["comfortable", "Comfortable"], ["compact", "Tight"]])
  command("density-" + choice, "Spacing: " + name, () => setDensity(choice), "density padding compact roomy dense", {
    ...VIEW, icon: choice === "compact" ? "compact" : "grid", current: () => density() === choice,
  });
command("refresh-all", "Refresh all screens", () => $("shotAll").onclick(), "screenshot capture", {
  ...VIEW, icon: "refresh", why: () => (cards.size ? "" : "No device is running"),
});
command("find", "Find a device in the sidebar", () => focusSearch(), "search filter", { ...VIEW, icon: "search", keys: ["/"] });
command("sidebar", "Show or hide the sidebar", () => toggleLibrary(!libraryOpen), "library panel", {
  ...VIEW, icon: "sidebar",
});
for (const [choice, name, icon] of [["system", "System", "monitor"], ["light", "Light", "sun"], ["dark", "Dark", "moon"]])
  command("theme-" + choice, "Theme: " + name, () => setTheme(choice), "appearance color mode", {
    ...VIEW, icon, current: () => (THEMES.includes(prefs.data.theme) ? prefs.data.theme : "system") === choice,
  });
const SETUP = { section: "Setup and agent" };
command("setup", "Open Setup", () => openSetup(), "requirements engines install", { ...SETUP, icon: "wrench" });
command("agent", "Connect an AI agent", () => showMcpModal("connect"), "mcp claude codex cursor", { ...SETUP, icon: "agent", sub: "MCP" });
// I2-2: only when the runner records agent activity.
command("activity", "Show agent activity", () => showMcpModal("activity"), "ai mcp claude codex cursor feed log calls history", {
  ...SETUP, icon: "history", when: () => agentFeatures(),
});
command("rescan", "Rescan this computer", () => scanDevices(), "refresh devices discover", { ...SETUP, icon: "refresh" });
command("vphone-guide", "Set up an iPhone VM", () => $("setupIphone").onclick(), "guide ios", { ...SETUP, icon: "apple", sub: "vphone" });
command("inspect-build", "Inspect an iOS build…", () => $("inspectBuildBtn").onclick(), "ipa app", {
  ...SETUP, icon: "tree", sub: "x86Sim", when: () => !$("inspectBuildBtn").hidden,
});
const HELP = { section: "Help" };
command("shortcuts", "Keyboard shortcuts", () => openKeys(), "keys help", { ...HELP, icon: "keyboard", keys: ["?"] });
command("licenses", "About and licenses", () => openKeys(true), "font geist ofl license", { ...HELP, icon: "info" });
function openKeys(licenses) {
  const d = $("keysDialog");
  if (!d.open) d.showModal();
  if (licenses) {
    $("licensesTitle").focus();
    $("licensesTitle").scrollIntoView({ block: "start" });
  }
}
