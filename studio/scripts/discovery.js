async function scanDevices() {
  try {
    const d = JSON.parse(await call("devices"));
    const avds =
      d.avds && d.avds.ok
        ? d.avds.output
            .split(/\r?\n/)
            .map((s) => s.trim())
            .filter(Boolean)
        : [];
    const adb =
      d.adb && d.adb.ok
        ? d.adb.output
            .split(/\r?\n/)
            .slice(1)
            .map((l) => l.trim())
            .filter(Boolean)
            .map((line) => {
              const parts = line.split(/\s+/);
              const m = parts.find((p) => p.startsWith("model:"));
              return {
                serial: parts[0],
                avd: d.running_avds?.[parts[0]],
                state: parts[1] || "",
                model: m ? m.slice(6) : parts[0],
              };
            })
        : [];
    const avdDetails = Object.create(null);
    if (Array.isArray(d.avd_details)) {
      for (const info of d.avd_details) {
        if (info && info.name) avdDetails[info.name] = info;
      }
    }
    const linuxOrWindows = ["linux", "windows"].includes(d.host?.os);
    discovered = {
      avds,
      avdDetails,
      adb,
      disposableVphone: linuxOrWindows,
      linux: d.host?.os === "linux",
      vphone: !!d.vphone_launcher,
      vphonePath: d.vphone_launcher_path || null,
      vms: Array.isArray(d.vphone_vms) ? d.vphone_vms : [],
      x86sim: linuxOrWindows && !!d.x86sim_configured,
      isim: linuxOrWindows && !!d.isim_configured,
      x86simPhone: d.x86sim_phone?.trim() || "",
      x86simLowRam: d.x86sim_low_ram === true,
      x86simDensity: d.x86sim_density,
      x86simEstimate: d.x86sim_low_ram_estimate_mib,
      x86simAdditional: d.x86sim_low_ram_additional_mib,
      localIos: d.local_ios,
      simulators: Array.isArray(d.ios_simulators) ? d.ios_simulators : [],
      appium: !!d.appium_configured,
      androidReady: !!(d.avds && d.avds.ok),
      os: d.host?.os || "",
      // A failed probe means the tool is missing (shown in Setup), not an empty list.
      avdError: d.avds && d.avds.ok === false ? String(d.avds.error || "Android SDK not found") : null,
      adbError: d.adb && d.adb.ok === false ? String(d.adb.error || "ADB not found") : null,
    };
    scanned = true;
    if (scanFailed) {
      scanFailed = false;
      renderCount();
    }
    $("fDisposableHint").textContent = discovered.linux ? disposableHint + " " + linuxVphoneHint : disposableHint;
    showDisposable("f", $("fBackend").value === "boot_vphone");
    for (const card of cards.values()) {
      if (card.copyButton) card.copyButton.hidden = !discovered.disposableVphone;
    }
    $("setupX86sim").hidden = $("setupIsim").hidden = !linuxOrWindows;
    $("x86Library").hidden = $("manageX86").hidden = $("inspectBuildBtn").hidden = !discovered.x86sim;
    $("isimBackend").hidden = $("isimBackend").disabled = !discovered.isim;
    $("isimBackend").textContent = d.host?.os === "windows"
      ? "iOS compatibility · isim (WSL 2)" : "iOS compatibility · isim";
    $("x86simBackend").hidden = $("x86simBackend").disabled = !discovered.x86sim;
    $("x86simBackend").textContent = d.host?.os === "windows"
      ? "Apple simulator · x86Sim (WSL 2)" : "Apple simulator · x86Sim";
    // VM names can change the default name of running iPhones.
    refreshNames();
  } catch (err) {
    scanFailed = true;
    scanRunner = !!err?.runner;
    scanError = String(err?.message || err || "");
    renderCatalog();
    // R2-13: with nothing running, the top bar stops claiming "None running".
    renderCount();
    // The empty state says it already; a toast only helps when devices are on screen.
    if (cards.size) notify(err, true);
  }
  renderSetup();
  if ($("newDialog").open && newView === "newPane") renderNewPane();
}
const narrow = matchMedia("(max-width: 970px)");
// Phones show one device at a time, chosen with the device tabs.
const phone = matchMedia("(max-width: 620px)");
phone.addEventListener("change", () => {
  fitGrid();
  syncModality();
});
// Whether the sidebar is shown (kept here so it needs no classList.contains).
let libraryOpen = true;
function setLibrary(open) {
  libraryOpen = open;
  $("app").classList.toggle("collapsed", !open);
  $("toggleSidebar").setAttribute("aria-expanded", String(open));
  $("toggleSidebar").setAttribute("aria-label", open ? "Hide sidebar" : "Show sidebar");
  $("toggleSidebar").title = open ? "Hide sidebar" : "Show sidebar";
  syncModality();
}
// What is under the drawer or a phone sheet takes no focus or input.
function syncModality() {
  const sheet = !!phone.matches && !$("inspector").hidden;
  const drawer = !!narrow.matches && libraryOpen;
  document.querySelector(".main").inert = sheet || drawer;
  $("library").inert = sheet;
  // The skip link's target is behind them.
  $("skipLink").hidden = sheet || drawer;
}
// Desktop only: remember whether the sidebar is hidden.
function toggleLibrary(open) {
  // A choice made by hand wins over the test panel's temporary collapse.
  sidebarAuto = false;
  setLibrary(open);
  if (!narrow.matches) setPref("sidebar", open);
  (open ? $("search") : $("toggleSidebar")).focus();
}
function closeDrawer() {
  if (narrow.matches) setLibrary(false);
}
narrow.addEventListener("change", () => setLibrary(!narrow.matches));
setLibrary(!narrow.matches);
// Closing the drawer by hand gives focus back to the button that opens it.
function dismissDrawer() {
  const inLibrary = !!document.activeElement?.closest?.("#library");
  closeDrawer();
  if (inLibrary && narrow.matches) $("toggleSidebar").focus();
}
$("scrim").onclick = dismissDrawer;
$("closeLibrary").onclick = () => toggleLibrary(false);
document.addEventListener("keydown", (event) => {
  if (event.key === "Escape" && !document.querySelector("dialog:modal") && !closePanelOnEscape(event))
    dismissDrawer();
});
