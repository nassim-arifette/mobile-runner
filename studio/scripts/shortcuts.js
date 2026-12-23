function focusSearch() {
  if (!libraryOpen) setLibrary(true);
  $("search").focus();
  $("search").select();
}
// Single-key shortcuts work outside text fields and outside a focused
// device, where keys are typed into the device instead.
function onShortcut(e) {
  // Link expired: nothing behind the sheet can be used, Ctrl/⌘ K included.
  if (e.defaultPrevented || e.altKey || linkExpired) return;
  const t = e.target;
  const modal = document.querySelector("dialog:modal");
  // Ctrl/⌘ K works everywhere, even while typing into a device.
  if ((e.ctrlKey || e.metaKey) && !e.shiftKey && (e.key === "k" || e.key === "K")) {
    e.preventDefault();
    if (modal?.id === "paletteDialog") modal.close();
    else openPalette(t?.id === "search" ? $("search").value.trim() : "");
    return;
  }
  if (e.ctrlKey || e.metaKey || modal || e.isComposing) return;
  if (t && (t.isContentEditable || /^(INPUT|TEXTAREA|SELECT)$/.test(t.tagName || "")))
    return;
  if (e.key === "F2") {
    if (!selectedTarget) return;
    e.preventDefault();
    const inLibrary = !!t?.closest?.("#library");
    startRename(selectedTarget, inLibrary ? "row" : "card");
    return;
  }
  // Keys typed into a focused device go to the device. Its header and
  // toolbar buttons (the agent ID chip after 1–9, for example) do not type,
  // and iPhone VM and isim screens never type, so shortcuts work there.
  const inCard = t?.closest?.(".card");
  const typesKeys = !!inCard && inCard.classList?.contains("typing") !== false;
  if (typesKeys && !t.closest?.(".card-head, .card-tools")) return;
  const key = e.key.length === 1 ? e.key.toLowerCase() : e.key;
  // Keep help and the Performance toggle available after the panel takes focus.
  if (t?.closest?.("#inspector") && key !== "?") {
    if (key === "p" && t.closest("#perfDialog")) {
      e.preventDefault();
      $("perfDialog").close();
    }
    return;
  }
  if (key === "n") runCommand("new-device");
  else if (key === "/") focusSearch();
  else if (key === "?") runCommand("shortcuts");
  else if (key === "g") setLayout("grid");
  else if (key === "f") focusLayout(true);
  else if (key === "i") inspectShortcut();
  else if (key === "p") perfShortcut();
  else if (key === "t") {
    if ($("matrixBtn").disabled && !matrixBusy) notify("Start a device to run a test.");
    else $("matrixBtn").onclick();
  } else if (key === "r" && e.shiftKey) reloadShortcut();
  else if (/^[1-9]$/.test(key)) {
    const c = [...cards.values()][Number(key) - 1];
    if (!c) return;
    goToDevice(c.target);
  } else return;
  e.preventDefault();
}
document.addEventListener("keydown", onShortcut);
// Shift R: Reload app on the selected device, or the only one.
function reloadShortcut() {
  const target = paletteDevice();
  const c = target && cards.get(target);
  if (!c) return notify(cards.size ? "Select a device first." : "Start a device first.");
  if (!c.reload) return notify(displayName(c) + " can't reload apps. Install and launch from its More menu.");
  if (c.testing) return notify("A test is running on " + displayName(c) + ".");
  return c.reload();
}
// Files dropped outside a compatible device screen would make the
// browser open them in place of Studio. Cards that accept files cancel
// dragover themselves; everything else refuses the drop.
// While files are dragged over the page, devices that can install them
// light up (APK for Android, IPA for x86Sim and iPhone VMs) and the others dim.
// Before the drop browsers tell only the MIME type, so an unknown type
// lights up both. dragover repeats during a drag; a short timer clears
// the state when the drag leaves the window or ends.
function dragKind(dt) {
  if (!dt?.types?.includes?.("Files")) return "";
  const item = Array.from(dt.items || []).find((i) => i.kind === "file");
  const type = String(item?.type || "").toLowerCase();
  if (type === "application/vnd.android.package-archive") return "apk";
  if (/(^|[/.-])ipa$|itunes-ipa/.test(type)) return "ipa";
  return "any";
}
let dragTimer = null;
function setDragKind(kind) {
  const app = $("app");
  clearTimeout(dragTimer);
  if (kind) {
    if (app.dataset.drag !== kind) app.dataset.drag = kind;
    dragTimer = setTimeout(() => setDragKind(""), 400);
    return;
  }
  delete app.dataset.drag;
  for (const c of cards.values()) c.el.classList.remove("drop-hover");
}
document.addEventListener("dragover", (e) => {
  const kind = dragKind(e.dataTransfer);
  if (!kind) return;
  setDragKind(kind);
  if (e.defaultPrevented) return;
  e.preventDefault();
  e.dataTransfer.dropEffect = "none";
});
document.addEventListener("drop", (e) => {
  setDragKind("");
  if (e.defaultPrevented) return;
  e.preventDefault();
  if (e.dataTransfer?.files?.length) notify("Drop the file on an Android, x86Sim or iPhone VM screen to install it.");
});
function closeActions() {
  const menu = document.querySelector(".action-list:not([hidden])");
  if (menu) {
    const more = menu.parentNode.querySelector(".more");
    // SEC-A11Y-02: an item that left focus in the menu (Keep awake, Take
    // over…) hands it back to whatever opened the menu, not to the page.
    if (menu.contains(document.activeElement)) {
      const back = menu.returnTo;
      const visible = back?.isConnected &&
        (back.checkVisibility ? back.checkVisibility({ visibilityProperty: true }) : !!back.offsetParent);
      (visible && !menu.contains(back) ? back : more).focus({ preventScroll: true });
    }
    menu.hidden = true;
    more.setAttribute("aria-expanded", "false");
  }
}
document.addEventListener("click", (e) => {
  if (!e.target.closest(".more")) closeActions();
});
document.addEventListener("keydown", (event) => {
  if (event.key === "Escape") closeActions();
});
