// ---- device tabs (phones): one device on screen at a time
function currentTarget() {
  if (selectedTarget && cards.has(selectedTarget)) return selectedTarget;
  if (layout === "spotlight" && heroTarget && cards.has(heroTarget)) return heroTarget;
  const first = cards.keys().next();
  return first.done ? null : first.value;
}
function markCurrent() {
  const current = currentTarget();
  for (const c of cards.values()) c.el.classList.toggle("current", c.target === current);
  for (const tab of $("deviceTabs").children) {
    if (!tab.dataset?.target) continue;
    const on = tab.dataset.target === current;
    tab.setAttribute("aria-selected", String(on));
    tab.tabIndex = on ? 0 : -1;
    if (on && phone.matches) tab.scrollIntoView?.({ block: "nearest", inline: "nearest" });
  }
  if (phone.matches) {
    tabEdges();
    renderPresenceBar();
  }
}
function renderDeviceTabs() {
  const tabs = $("deviceTabs");
  tabs.replaceChildren();
  tabs.hidden = !cards.size;
  for (const c of cards.values()) {
    const tab = document.createElement("button");
    tab.type = "button";
    // I2-3: a sleeping device (paused by the idle monitor) reads differently
    // from one paused by hand, also in the narrow layout's tab strip.
    const sleeping = c.paused && !!c.sleeping;
    tab.className = "device-tab" + (c.paused ? " paused" : "") + (sleeping ? " sleeping" : "");
    tab.setAttribute("role", "tab");
    tab.dataset.target = c.target;
    if (sleeping) tab.dataset.state = "sleeping";
    tab.title = displayName(c) + " · " + c.target;
    const dot = document.createElement("span");
    dot.className = "tab-dot";
    const name = document.createElement("span");
    name.className = "tab-name";
    name.textContent = displayName(c);
    name.setAttribute("dir", "auto");
    // I2-2: a hand while the person holds the device (markTabPresence).
    const hand = document.createElement("span");
    hand.className = "tab-held";
    hand.setAttribute("aria-hidden", "true");
    hand.innerHTML = ICONS.hand;
    hand.hidden = true;
    // R2-03: an agent on this device, beside the violet dot (markTabPresence).
    const agentMark = document.createElement("span");
    agentMark.className = "tab-agent";
    agentMark.setAttribute("aria-hidden", "true");
    agentMark.innerHTML = ICONS.agent;
    agentMark.hidden = true;
    tab.append(dot, name, agentMark, hand);
    tab.onclick = () => selectDevice(c.target, true);
    tabs.append(tab);
  }
  if (cards.size) tabs.append(iconBtn("plus", "New device", () => openNewDevice(), "tab-add"));
  markCurrent();
  markTabPresence();
  tabEdges();
}
// R2-22: the tab strip fades at an edge that has more tabs past it, and
// the current tab is scrolled into view.
function tabEdges() {
  const tabs = $("deviceTabs");
  const max = (tabs.scrollWidth || 0) - (tabs.clientWidth || 0);
  tabs.classList.toggle("more-left", max > 1 && tabs.scrollLeft > 1);
  tabs.classList.toggle("more-right", max > 1 && tabs.scrollLeft < max - 1);
}
$("deviceTabs").onscroll = () => tabEdges();
$("deviceTabs").onkeydown = (e) => {
  if (!["ArrowLeft", "ArrowRight", "Home", "End"].includes(e.key)) return;
  const tabs = [...$("deviceTabs").querySelectorAll("[role=tab]")];
  const i = tabs.indexOf(document.activeElement);
  if (i < 0) return;
  e.preventDefault();
  const next = e.key === "Home" ? 0 : e.key === "End" ? tabs.length - 1
    : (i + (e.key === "ArrowRight" ? 1 : -1) + tabs.length) % tabs.length;
  tabs[next].focus();
  tabs[next].onclick();
};
function selectDevice(target, reveal) {
  const c = cards.get(target);
  if (!c) return;
  markSelected(target);
  closeDrawer();
  if (layout === "spotlight" && heroTarget !== target) setSpotlight(target);
  else if (reveal) c.el.scrollIntoView({ block: "nearest" });
}
// In Grid, size the tiles so every device fits the stage when the
// screens stay readable (six phones at 1440×900 give a 3×2 overview).
function fitGrid() {
  const grid = $("grid");
  const stage = $("stage");
  const all = [...cards.values()];
  const tight = density() === "compact" && finePointer.matches !== false;
  const d = DENSITY_FIT[tight ? "compact" : "comfortable"];
  const width = stage.clientWidth - 2 * d.padX;
  // Starting tiles sit above the grid and take their share of the height.
  const pendingH = $("pending").hidden ? 0 : ($("pending").offsetHeight || 0) + 16;
  const height = stage.clientHeight - 2 * d.padY - pendingH;
  let best = null;
  // Phones show only the current device, sized by CSS to fill the stage.
  const single = !!phone.matches;
  // Compact fits with smaller minimums (more devices fit before the
  // stage scrolls) and is capped by Grid's size, so it is never larger.
  const dense = layout === "dense";
  if ((layout === "grid" || dense) && all.length > 1 && width > 0 && height > 0 && !single) {
    const ratios = all.map((c) => c.ratioHint || 0.46).sort((a, b) => a - b);
    const ratio = ratios[Math.floor(ratios.length / 2)];
    const fit = (minCol, minScreen, gap, rowGap) => {
      let found = null;
      for (let cols = 1; cols <= all.length; cols++) {
        const colWidth = (width - (cols - 1) * gap) / cols;
        if (colWidth < minCol) break;
        const rows = Math.ceil(all.length / cols);
        const tile = (height - (rows - 1) * rowGap) / rows - d.chrome;
        const screen = Math.min(tile, (colWidth - 14) / ratio);
        if (screen >= minScreen && (!found || screen > found.screen + 1))
          found = { cols, tile, screen };
      }
      return found;
    };
    const gridFit = fit(232, 200, d.gap, d.rowGap);
    best = dense ? fit(180, 150, d.denseGap, d.denseGap) : gridFit;
    if (best && dense) best.tile = Math.min(best.tile, 300, gridFit ? gridFit.tile : Infinity);
  }
  grid.classList.toggle("fitted", !!best);
  if (best) {
    grid.style.setProperty("--cols", String(best.cols));
    grid.style.setProperty("--tile-h", Math.floor(best.tile) + "px");
  } else if (layout === "grid" && all.length > 1 && !single) {
    grid.style.setProperty("--tile-h", "360px");
  } else grid.style.removeProperty?.("--tile-h");
}
if (typeof ResizeObserver === "function")
  new ResizeObserver(() => fitGrid()).observe($("stage"));
function applyLayout() {
  closeActions();
  const grid = $("grid");
  grid.className =
    "grid" +
    (layout === "dense"
      ? " dense"
      : layout === "spotlight"
        ? " spotlight"
        : "");
  for (const b of document.querySelectorAll("[data-layout]")) {
    b.classList.toggle("on", b.dataset.layout === layout);
    b.setAttribute("aria-pressed", String(b.dataset.layout === layout));
  }
  const all = [...cards.values()];
  grid.replaceChildren();
  if (layout === "spotlight" && all.length > 0) {
    if (!heroTarget || !cards.has(heroTarget)) heroTarget = all[0].target;
    const hero = cards.get(heroTarget);
    hero.el.classList.add("hero");
    grid.append(hero.el);
    const rail = document.createElement("div");
    rail.className = "spotlight-rail";
    for (const c of all) {
      if (c.target === heroTarget) continue;
      c.el.classList.remove("hero");
      rail.append(c.el);
    }
    if (rail.children.length) grid.append(rail);
  } else {
    for (const c of all) {
      c.el.classList.remove("hero");
      grid.append(c.el);
    }
  }
  fitGrid();
  markRows();
  markCurrent();
}
function setSpotlight(target) {
  heroTarget = target;
  layout = "spotlight";
  applyLayout();
}
// The layout F returns to when leaving Focus.
let gridLayout = "grid";
function setLayout(value) {
  if (!LAYOUTS.includes(value)) return;
  if (value !== "spotlight") gridLayout = value;
  layout = value;
  setPref("layout", value);
  applyLayout();
}
for (const b of document.querySelectorAll("[data-layout]"))
  b.onclick = () => setLayout(b.dataset.layout);
// The View popover repeats the layout choice only when the top bar has
// no room for it (a narrow window or an open panel). User event only.
$("viewBtn").onclick = () => {
  // Phones show one device at a time, so the layout does not apply there.
  const seg = document.querySelector(".topbar .layout-seg");
  $("viewLayout").hidden = !!phone.matches || (!!seg && getComputedStyle(seg).display !== "none");
};
$("toggleSidebar").onclick = () =>
  toggleLibrary(!libraryOpen);
// Moves focus to the stage without touching location.hash (the token).
$("skipLink").onclick = (e) => {
  e.preventDefault();
  $("stage").focus();
};
$("scanBtn").onclick = () => scanDevices();
$("search").oninput = () => renderCatalog();
// The sidebar field filters devices as you type. Enter (or Ctrl K) takes
// the text to the command palette; ↓ moves to the first device.
$("search").onkeydown = (e) => {
  if (e.key === "Escape" && $("search").value) {
    e.stopPropagation();
    $("search").value = "";
    renderCatalog();
  } else if (e.key === "Enter" && !e.isComposing) {
    e.preventDefault();
    openPalette($("search").value.trim());
  } else if (e.key === "ArrowDown") {
    const row = $("catalog").querySelector(".dev-main");
    if (!row) return;
    e.preventDefault();
    row.focus();
  }
};
$("searchKbd").onclick = (e) => {
  e.preventDefault();
  openPalette($("search").value.trim());
};
