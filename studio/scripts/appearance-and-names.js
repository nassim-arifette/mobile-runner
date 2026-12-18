
// ---------------------------------------------------------------- density
// Comfortable (default) or Compact, for every window (prefs "density").
// Stage padding, card chrome and gaps per density; the CSS uses the same.
// Touch screens and phones keep the comfortable sizes.
const DENSITY_FIT = {
  comfortable: { padX: 24, padY: 20, chrome: 112, gap: 24, rowGap: 20, denseGap: 16 },
  compact: { padX: 16, padY: 12, chrome: 100, gap: 14, rowGap: 12, denseGap: 12 },
};
const finePointer = matchMedia("(pointer: fine)");
function density() {
  return DENSITIES.includes(prefs.data.density) ? prefs.data.density : "comfortable";
}
function applyDensity() {
  const value = density();
  $("app").dataset.density = value;
  for (const b of document.querySelectorAll("[data-density-choice]"))
    b.setAttribute("aria-pressed", String(b.dataset.densityChoice === value));
  fitGrid();
}
function setDensity(value) {
  if (!DENSITIES.includes(value)) return;
  setPref("density", value);
  applyDensity();
}
for (const b of document.querySelectorAll("[data-density-choice]"))
  b.onclick = () => setDensity(b.dataset.densityChoice);

// ---------------------------------------------------------------- theme
function applyTheme(choice) {
  if (!THEMES.includes(choice)) choice = "system";
  const root = document.documentElement;
  if (root) {
    if (choice === "system") root.removeAttribute("data-theme");
    else root.setAttribute("data-theme", choice);
  }
  for (const b of document.querySelectorAll("[data-theme-choice]"))
    b.setAttribute("aria-pressed", String(b.dataset.themeChoice === choice));
}
function setTheme(choice) {
  setPref("theme", choice);
  applyTheme(choice);
}
for (const b of document.querySelectorAll("[data-theme-choice]"))
  b.onclick = () => setTheme(b.dataset.themeChoice);

// ---------------------------------------------------------------- names
// A display name is separate from the agent ID (the session target),
// which never changes because agents and scenarios use it. Names are
// keyed by a stable identity so they survive restarts of the device.
const NAME_MAX = 60;
const ISIM_PRESETS = {
  iphone15: "iPhone 15",
  iphonese: "iPhone SE",
  iphone13mini: "iPhone 13 mini",
  iphone15promax: "iPhone 15 Pro Max",
  iphone16pro: "iPhone 16 Pro",
};
function graphemes(text) {
  try {
    return Array.from(
      new Intl.Segmenter(undefined, { granularity: "grapheme" }).segment(text),
      (part) => part.segment,
    );
  } catch {
    return Array.from(text);
  }
}
function sanitizeName(value) {
  const clean = String(value ?? "")
    // Lone surrogates cannot be stored as JSON by the runner.
    .replace(/[\ud800-\udbff](?![\udc00-\udfff])|(?<![\ud800-\udbff])[\udc00-\udfff]/g, "")
    // Bidi overrides and isolates could reorder the surrounding UI.
    .replace(/[\u202a-\u202e\u2066-\u2069]/g, "")
    .replace(/[\u0000-\u001f\u007f-\u009f\u2028\u2029]/g, " ")
    .replace(/\s+/g, " ")
    .trim();
  const parts = graphemes(clean);
  return parts.length > NAME_MAX ? parts.slice(0, NAME_MAX).join("").trim() : clean;
}
function baseName(path) {
  const parts = String(path || "").split(/[\\/]+/).filter(Boolean);
  return parts.length ? parts[parts.length - 1] : String(path || "");
}
function nameKeyFor(s) {
  const { engine, profile, serial, target } = s;
  if (engine === "Android") {
    if (profile) return "avd:" + profile;
    if (serial && !/^emulator-\d+$/.test(serial)) return "adb:" + serial;
  } else if (engine === "vphone") {
    if (profile && s.disposable !== true) return vphoneKey(profile);
  } else if (engine === "x86Sim") {
    if (profile) return "x86sim:" + profile;
  } else if (engine === "isim") {
    return "isim:" + target;
  } else if (engine === "Appium") {
    if (s.url) return "appium:" + s.url;
  }
  return "session:" + target + "@" + (s.started || engine || "session");
}
// C25: an iPhone VM is keyed by its full folder path, since two VMs in
// different folders can share a folder name ("vphone:C:\vms\iPhone-17").
function vphoneKey(path) {
  return "vphone:" + (String(path).replace(/[\\/]+$/, "") || String(path));
}
// Earlier Studio versions keyed a VM by its folder name only
// ("vphone:iPhone-17"). Such a name is used, and replaced on the next
// rename, while exactly one known VM has that folder name.
function legacyVphoneKey(key) {
  if (typeof key !== "string" || !key.startsWith("vphone:")) return "";
  const path = key.slice(7);
  const base = baseName(path);
  if (!base || base === path || !prefs.data.names["vphone:" + base]) return "";
  const known = new Set([path, ...discovered.vms.map((vm) => vm.path).filter(Boolean),
    ...[...cards.values()].filter((c) => c.engine === "vphone" && c.profile && !c.disposable).map((c) => c.profile)]
    .map((p) => vphoneKey(p).slice(7)));
  let same = 0;
  for (const p of known) if (baseName(p) === base) same++;
  return same === 1 ? "vphone:" + base : "";
}
function storedName(key) {
  if (!key) return "";
  const legacy = prefs.data.names[key] ? "" : legacyVphoneKey(key);
  return prefs.data.names[key] || (legacy && prefs.data.names[legacy]) || "";
}
function displayName(c) {
  return storedName(c.nameKey) || c.defaultName();
}
// Empty or default values reset to the default name. Returns the new name.
function setDisplayName(key, value, fallback) {
  const name = sanitizeName(value);
  const names = prefs.data.names;
  const before = names[key] || "";
  // Re-review F03: a pasted Studio link (even cut to the name's length)
  // is never shown as a name or saved; the name stays as it was.
  if (holdsToken(value) || holdsToken(name)) {
    notify("A device name can't contain the Studio link.", true);
    return names[key] || fallback;
  }
  // C25: the VM's old folder-name entry gives way to its full-path key.
  const legacy = legacyVphoneKey(key);
  if (legacy) {
    delete names[legacy];
    markPref("names", legacy);
  }
  if (!name || name === fallback) delete names[key];
  else names[key] = name;
  if ((names[key] || "") !== before || legacy) {
    markPref("names", key);
    savePrefsSoon();
  }
  return names[key] || fallback;
}
// Session-scoped names are meaningless once that session is gone.
function pruneSessionNames() {
  if (!prefs.ready || !sessionsLoaded) return;
  const live = new Set([...cards.values()].map((c) => c.nameKey));
  for (const key of Object.keys(prefs.data.names))
    if (key.startsWith("session:") && !live.has(key)) {
      delete prefs.data.names[key];
      markPref("names", key);
    }
  // No write here: the next user change saves the pruned object.
}
function refreshNames() {
  for (const c of cards.values()) c.updateName();
  renderCatalog();
  refreshTargetNames();
}
let renaming = null;
let catalogDirty = false;
const catalogRows = new Map();
// "Ready to start" and connected rows by stable name key, so a device can
// be renamed before it starts.
const savedRows = new Map();
let renameSeq = 0;
// The inline editor: the name field and the line under it ("Agent ID: pixel-1").
function renameEditor(value, label, code) {
  const input = document.createElement("input");
  input.className = "rename-input";
  input.value = value;
  input.spellcheck = false;
  input.autocomplete = "off";
  input.setAttribute("aria-label", "Device name");
  input.setAttribute("dir", "auto");
  const hint = document.createElement("span");
  hint.className = "rename-hint";
  hint.id = "renameHint" + ++renameSeq;
  hint.append(document.createTextNode(label));
  const id = document.createElement("code");
  id.textContent = code;
  hint.append(id);
  input.setAttribute("aria-describedby", hint.id);
  return { input, hint };
}
// Enter saves and Escape cancels, then focus goes back. Leaving the field
// saves and leaves focus where the user put it.
function wireRename(input, finish) {
  input.onkeydown = (e) => {
    e.stopPropagation();
    if (e.key === "Enter") {
      e.preventDefault();
      finish(true);
    } else if (e.key === "Escape") {
      e.preventDefault();
      finish(false);
    }
  };
  input.oninput = () => {
    const parts = graphemes(input.value);
    if (parts.length > NAME_MAX) input.value = parts.slice(0, NAME_MAX).join("");
  };
  input.onblur = () => finish(true, true);
  input.onclick = input.ondblclick = input.onpointerdown = (e) => e.stopPropagation();
  input.focus();
  input.select();
}
function isShown(node) {
  if (!node?.isConnected || node === document.body) return false;
  return node.checkVisibility ? node.checkVisibility({ visibilityProperty: true }) : !!node.offsetParent;
}
function startRename(target, where = "card") {
  const c = cards.get(target);
  if (!c) return;
  if (renaming) renaming.finish(true);
  const back = document.activeElement;
  const row = where === "row" ? catalogRows.get(target) : null;
  if (!row) where = "card";
  const { input, hint } = renameEditor(displayName(c), "Agent ID: ", target);
  let restore;
  if (row) {
    // In the drawer, the first click of a double-click selects the device
    // and closes the drawer; renaming a row keeps it open.
    if (narrow.matches && !libraryOpen) setLibrary(true);
    row.classList.add("editing");
    row.querySelector(".dev-meta").replaceChildren(input, hint);
    restore = () => {};
  } else {
    const meta = c.el.querySelector(".card-meta");
    const title = c.el.querySelector(".card-title");
    const sub = c.el.querySelector(".card-sub");
    const box = document.createElement("div");
    box.className = "rename";
    box.append(input, hint);
    title.hidden = sub.hidden = true;
    meta.append(box);
    restore = () => {
      box.remove();
      title.hidden = sub.hidden = false;
    };
  }
  let done = false;
  const finish = (save, moving) => {
    if (done) return;
    done = true;
    renaming = null;
    restore();
    if (save) {
      const name = setDisplayName(c.nameKey, input.value, c.defaultName());
      announce("Renamed to " + name + ". Agent ID stays " + target + ".");
    }
    refreshNames();
    if (moving) return;
    // Back to the row, or to what had focus (a menu item is gone by now:
    // then the device's More button).
    if (row) catalogRows.get(target)?.querySelector(".dev-main")?.focus();
    else (isShown(back) ? back : c.el.querySelector(".more"))?.focus();
  };
  renaming = { target, where: row ? "row" : "card", finish };
  wireRename(input, finish);
}
// A saved or connected device keeps its name under its stable key
// (avd:, vphone:, x86sim:, adb:), so the name is there when it starts.
function startSavedRename(item) {
  if (!item.nameKey) return;
  if (renaming) renaming.finish(true);
  const row = savedRows.get(item.nameKey);
  if (!row) return;
  const { input, hint } = renameEditor(item.name, "Saved as ", item.tag || item.startKey);
  row.classList.add("editing");
  row.querySelector(".dev-meta").replaceChildren(input, hint);
  let done = false;
  const finish = (save, moving) => {
    if (done) return;
    done = true;
    renaming = null;
    if (save) {
      const name = setDisplayName(item.nameKey, input.value, item.defaultName);
      announce("Renamed to " + name + ".");
    }
    renderCatalog();
    if (!moving) savedRows.get(item.nameKey)?.querySelector(".dev-main")?.focus();
  };
  renaming = { target: null, key: item.nameKey, where: "row", finish };
  wireRename(input, finish);
}
function announce(text) {
  $("srStatus").textContent = text;
}
