
// ------------------------------------------------------------ command palette
// Commands come from the registry above and, per device, from the
// buttons of its toolbar and More menu, so both run the same handler.
const SECTIONS = ["Suggested", "Devices", "New device", "Test", "View", "Setup and agent", "Help"];
// Device actions by menu label: order in the palette and the shortcut
// shown for the selected device.
const ACTION_RANK = {
  "Focus this device": 2, Rename: 3, "Reload app": 6, "Refresh screen": 15, Pause: 20,
  "Inspect on screen": 21, "Device logs": 22, Performance: 22, "Keep awake": 23, "Copy agent prompt": 24, "Take over": 25,
  "Hand back": 25, "Pause other devices": 26, "Device frame": 60,
};
const ACTION_KEYS = {
  "Focus this device": ["F"], Rename: ["F2"], "Reload app": ["Shift", "R"], "Inspect on screen": ["I"], Performance: ["P"],
};
// Allowed while a test owns the device: nothing here touches it.
// Take over and Hand back only change who may drive the device next;
// Keep awake and Pause other devices leave this device as it is;
// Performance (gauge) reads host processes only.
const TEST_SAFE = new Set(["copy-id", "rename", "expand", "bezel", "agent", "hand", "awake", "pauseall", "gauge"]);
// C20: card commands that only read the device, allowed while a test runs.
const READ_ONLY_COMMANDS = new Set(["snapshot", "source", "app_status", "vphone_apps", "screenshot", "device_logs"]);
// Other words people search for, by action icon.
const ACTION_WORDS = {
  camera: "screenshot capture take picture", pause: "resume suspend freeze", expand: "spotlight large zoom",
  rename: "name label", upload: "install apk ipa file", install: "apk ipa app", launch: "open start app",
  apps: "packages bundles list", tree: "inspect elements accessibility hierarchy", bezel: "frame bezel",
  stop: "quit shut down close end kill", back: "android key", home: "key", recents: "overview apps",
  "copy-id": "target serial clipboard", test: "matrix scenario check",
  refresh: "reload reinstall relaunch rebuild app", logs: "logcat syslog console output debug",
  agent: "ai mcp claude codex cursor prompt brief debug", trim: "services daemons memory ram cpu slim",
  hand: "control manual human pause block stop agent ai claude release resume let",
  inspect: "elements bounds overlay hud outline accessibility label tap step",
  awake: "sleep sleeping idle caffeine auto pause wake",
  pauseall: "others free memory ram cpu suspend",
  gauge: "performance profile profiling profiler cpu ram memory gpu helper resources usage load stats monitor",
};
const fold = (text) => String(text ?? "").normalize("NFKD").replace(/\p{M}/gu, "").toLowerCase();
const palette = { rows: [], active: -1 };
// The device the palette's device section is about: the selected one, or the only one.
function paletteDevice() {
  if (selectedTarget && cards.has(selectedTarget)) return selectedTarget;
  return cards.size === 1 ? [...cards.keys()][0] : null;
}
function staticItems() {
  const items = [];
  for (const c of commands.values()) {
    if (c.when && !c.when()) continue;
    items.push({
      key: c.id, label: c.label, sub: c.sub, section: c.section, icon: c.icon, keys: c.keys, run: c.run,
      why: c.why ? c.why() : "", current: c.current ? c.current() : false, words: c.keywords,
    });
  }
  return items;
}
function deviceListItems() {
  const items = [];
  let n = 0;
  for (const c of cards.values()) {
    const target = c.target;
    items.push({
      key: "go:" + target, label: "Go to " + displayName(c), sub: target, mono: true, section: "Devices",
      icon: c.engine === "Android" ? "android" : "apple", keys: n < 9 ? [String(n + 1)] : [],
      run: () => goToDevice(target), words: [c.platform, c.engine, c.detail].join(" "),
    });
    n++;
  }
  for (const item of [...lastCatalog.saved, ...lastCatalog.adb]) {
    if (!item.run) continue;
    items.push({
      key: "start:" + item.kind + ":" + item.startKey, label: item.action + " " + item.name,
      sub: item.engine || item.sub, section: "Devices", icon: item.ios ? "apple" : "android",
      run: () => item.run(),
      why: item.foreign ? (foreignWho(item.foreign) || "Something") + " is starting this device"
        : starting.has(item.startKey) ? "Already starting" : "",
      words: [item.sub, item.hint, item.tag].join(" "),
    });
    // Saved and connected devices keep a name before they start. Listed
    // only for a query, so the empty palette stays short.
    if (item.nameKey && !starting.has(item.startKey))
      items.push({
        key: "rename:" + item.nameKey, label: "Rename " + item.name, sub: item.engine || item.sub,
        section: "Devices", icon: "rename", queryOnly: true, run: () => renameSaved(item.nameKey),
        words: ["name label", item.sub, item.tag].join(" "),
      });
  }
  return items;
}
// Palette "Rename <device>" for a device that is not running: the
// sidebar row's inline editor, with the filter cleared so the row shows.
function renameSaved(key) {
  if (renaming) renaming.finish(true);
  if (!libraryOpen) setLibrary(true);
  $("search").value = "";
  renderCatalog();
  const item = [...lastCatalog.saved, ...lastCatalog.adb].find((i) => i.nameKey === key);
  if (!item || !savedRows.has(key)) return;
  savedRows.get(key).scrollIntoView({ block: "nearest" });
  startSavedRename(item);
}
function deviceActionItems(c, selected) {
  const section = "device:" + c.target;
  const words = [displayName(c), c.target, c.platform, c.engine, c.detail].join(" ");
  const items = [
    { id: "copy-id", label: "Copy agent ID", sub: c.target, mono: true, icon: "copy", rank: 4, run: () => c.copyId() },
    {
      id: "test", label: "Run a test on this device", icon: "play", rank: 5, run: () => testDevice(c.target),
      why: matrixBusy ? "A test is already running" : "",
    },
  ];
  for (const a of c.actions) {
    if (a.button.hidden) continue;
    items.push({
      id: a.id, label: a.button.title, icon: a.icon, rank: a.rank, danger: a.danger, keys: a.keys,
      run: () => a.button.onclick(), why: a.button.disabled ? a.why || "Not available right now" : "",
      current: a.current ? a.current() : false,
    });
  }
  for (const item of items) {
    if (!item.why && c.testing && !TEST_SAFE.has(item.id.split(":")[0])) item.why = "A test is running on this device";
    if (!selected) item.keys = [];
    item.key = section + ":" + item.id;
    item.section = section;
    item.words = words + " " + (ACTION_WORDS[item.id.split(":")[0]] || "");
  }
  return items.sort((a, b) => a.rank - b.rank);
}
// Context for an empty query: what most people do next.
function suggestedKeys() {
  if (!cards.size) {
    const first = [...lastCatalog.saved, ...lastCatalog.adb].find((item) => item.run);
    return ["new-device", first ? "start:" + first.kind + ":" + first.startKey : "", scanFailed ? "rescan" : "setup", "agent"];
  }
  const run = lastRun();
  return [run && !run.res.ok && !matrixBusy ? "test-last" : "", "run-test", "refresh-all", "new-device"];
}
// A token matches the label (best), any other text of the command, or
// the label's letters in order from the start of a word ("rnm" finds
// Rename). Returns -1 when a token does not match.
const wordStart = (text, i) => i === 0 || /[\s\-_·.(/:]/.test(text[i - 1]);
function subsequence(text, token) {
  for (let start = text.indexOf(token[0]); start >= 0; start = text.indexOf(token[0], start + 1)) {
    if (!wordStart(text, start)) continue;
    let i = 1;
    for (let k = start + 1; k < text.length && i < token.length; k++) if (text[k] === token[i]) i++;
    if (i === token.length) return true;
  }
  return false;
}
function matchScore(item, tokens) {
  const label = fold(item.label);
  const hay = fold([item.label, item.sub, item.why, item.words, item.sectionTitle].join(" "));
  // First letters of the label's words: "gl" finds Grid layout.
  const initials = label.split(/[\s\-_·.(/:]+/).map((word) => word[0] || "").join("");
  let score = 0;
  for (const token of tokens) {
    const i = label.indexOf(token);
    const j = hay.indexOf(token);
    if (i === 0) score += 100;
    else if (token.length > 1 && initials.startsWith(token)) score += 90;
    else if (i > 0) score += wordStart(label, i) ? 80 : 60;
    else if (j >= 0) score += wordStart(hay, j) ? 45 : 35;
    else if (token.length > 1 && subsequence(label, token)) score += 15;
    else return -1;
  }
  if (label.startsWith(tokens.join(" "))) score += 40;
  return item.why ? score - 30 : score;
}
function sectionInfo(key) {
  if (!key.startsWith("device:")) return { title: key };
  const c = cards.get(key.slice(7));
  return { title: c ? displayName(c) : key.slice(7), sub: key.slice(7), icon: c?.engine === "Android" ? "android" : "apple" };
}
// Sections of the palette for a query: [{ key, title, sub, icon, items }].
function paletteSections(query) {
  const tokens = fold(query).split(/\s+/).filter(Boolean);
  const chosen = paletteDevice();
  let items = [...deviceListItems(), ...staticItems()];
  const deviceOrder = new Map();
  for (const c of cards.values()) {
    deviceOrder.set("device:" + c.target, deviceOrder.size);
    if (tokens.length || c.target === chosen) items.push(...deviceActionItems(c, c.target === chosen));
  }
  const order = (key) => key === "device:" + chosen ? 0.5
    : deviceOrder.has(key) ? 1.5 + deviceOrder.get(key) / 100 : SECTIONS.indexOf(key);
  if (tokens.length) {
    items = items.filter((item, index) => {
      item.sectionTitle = sectionInfo(item.section).title;
      item.score = matchScore(item, tokens);
      // Rename for a saved device follows its Start row for a plain name.
      if (item.queryOnly && item.score > 0) item.score = Math.max(0, item.score - 10);
      item.index = index;
      return item.score >= 0;
    });
  } else {
    items = items.filter((item) => !item.queryOnly);
    const suggested = suggestedKeys().filter(Boolean);
    const picked = suggested.map((key) => items.find((item) => item.key === key)).filter(Boolean);
    items = [...picked.map((item) => ({ ...item, section: "Suggested" })), ...items.filter((item) => !picked.includes(item))];
  }
  const groups = new Map();
  for (const item of items) {
    if (!groups.has(item.section)) groups.set(item.section, []);
    groups.get(item.section).push(item);
  }
  const sections = [...groups].map(([key, list]) => ({
    key, ...sectionInfo(key), items: list, order: order(key),
    best: tokens.length ? Math.max(...list.map((item) => item.score)) : 0,
  }));
  if (tokens.length) {
    for (const s of sections) s.items.sort((a, b) => b.score - a.score || a.index - b.index);
    sections.sort((a, b) => b.best - a.best || a.order - b.order);
  } else sections.sort((a, b) => a.order - b.order);
  return sections;
}
// Highlights the query in a label. Text is only ever set with textContent.
function markMatches(el, text, tokens) {
  const lower = fold(text);
  const ranges = [];
  if (lower.length === text.length)
    for (const token of tokens) {
      const i = lower.indexOf(token);
      if (i >= 0) ranges.push([i, i + token.length]);
    }
  ranges.sort((a, b) => a[0] - b[0]);
  let at = 0;
  for (const [from, to] of ranges) {
    if (from < at) continue;
    if (from > at) el.append(document.createTextNode(text.slice(at, from)));
    const mark = document.createElement("mark");
    mark.textContent = text.slice(from, to);
    el.append(mark);
    at = to;
  }
  if (at < text.length) el.append(document.createTextNode(text.slice(at)));
}
function paletteRow(item, index, tokens) {
  const row = document.createElement("div");
  row.className = "pal-row" + (item.danger ? " danger" : "");
  row.id = "pal-" + index;
  row.setAttribute("role", "option");
  row.setAttribute("aria-selected", "false");
  if (item.why) row.setAttribute("aria-disabled", "true");
  const icon = document.createElement("span");
  icon.className = "pal-ico";
  icon.innerHTML = ICONS[item.icon] || ICONS.chevron;
  const label = document.createElement("span");
  label.className = "pal-label";
  label.setAttribute("dir", "auto");
  markMatches(label, item.label, tokens);
  row.title = item.label;
  row.append(icon, label);
  const note = item.why || item.sub;
  if (note) {
    const sub = document.createElement(item.mono && !item.why ? "code" : "span");
    sub.className = "pal-sub" + (item.why ? " why" : "");
    sub.textContent = note;
    sub.setAttribute("dir", "auto");
    row.append(sub);
  }
  const end = document.createElement("span");
  end.className = "pal-end";
  if (item.current) {
    const mark = document.createElement("span");
    mark.className = "pal-current";
    mark.innerHTML = ICONS.check;
    const text = document.createElement("span");
    text.className = "sr-only";
    text.textContent = "Current";
    mark.append(text);
    end.append(mark);
  }
  for (const key of item.keys || []) {
    const kbd = document.createElement("kbd");
    kbd.textContent = key;
    end.append(kbd);
  }
  row.append(end);
  row.onpointermove = () => {
    if (palette.active !== index) setPaletteActive(index, false);
  };
  row.onclick = () => runPaletteItem(index);
  return row;
}
function renderPalette() {
  const list = $("paletteList");
  const query = $("paletteInput").value;
  const tokens = fold(query).split(/\s+/).filter(Boolean);
  list.replaceChildren();
  palette.rows = [];
  palette.active = -1;
  let n = 0;
  for (const section of paletteSections(query)) {
    if (n >= 120) break;
    const group = document.createElement("div");
    group.className = "pal-group";
    group.setAttribute("role", "group");
    const head = document.createElement("div");
    head.className = "pal-section";
    head.id = "pal-head-" + n;
    group.setAttribute("aria-labelledby", head.id);
    if (section.icon) {
      const icon = document.createElement("span");
      icon.className = "pal-section-ico";
      icon.innerHTML = ICONS[section.icon];
      head.append(icon);
    }
    const title = document.createElement("span");
    title.className = "pal-section-title";
    title.textContent = section.title;
    title.title = [section.title, section.sub].filter(Boolean).join(" · ");
    title.setAttribute("dir", "auto");
    head.append(title);
    if (section.sub) {
      const id = document.createElement("code");
      id.textContent = section.sub;
      head.append(id);
    }
    group.append(head);
    for (const item of section.items) {
      const row = paletteRow(item, n, tokens);
      group.append(row);
      palette.rows.push({ item, row });
      n++;
    }
    list.append(group);
  }
  if (!n) {
    const empty = document.createElement("p");
    empty.className = "pal-empty";
    empty.textContent = "No devices or actions match “" + query.trim() + "”";
    list.append(empty);
  }
  const first = palette.rows.findIndex((entry) => !entry.item.why);
  setPaletteActive(first >= 0 ? first : 0);
  list.scrollTop = 0;
}
function setPaletteActive(index, scroll = true) {
  const before = palette.rows[palette.active];
  if (before) before.row.setAttribute("aria-selected", "false");
  palette.active = index;
  const entry = palette.rows[index];
  const input = $("paletteInput");
  $("paletteStatus").textContent = "";
  if (!entry) return input.removeAttribute("aria-activedescendant");
  entry.row.setAttribute("aria-selected", "true");
  input.setAttribute("aria-activedescendant", entry.row.id);
  if (scroll) entry.row.scrollIntoView({ block: "nearest" });
}
function runPaletteItem(index) {
  const entry = palette.rows[index];
  if (!entry) return;
  const { item } = entry;
  if (item.why) {
    $("paletteStatus").textContent = item.why + ".";
    return;
  }
  $("paletteDialog").close();
  try {
    const result = item.run();
    if (result && typeof result.catch === "function") result.catch((err) => notify(err, true));
  } catch (err) {
    notify(err, true);
  }
}
function openPalette(query = "") {
  if (linkExpired) return;
  const d = $("paletteDialog");
  closeActions();
  if (!d.open) {
    const modal = document.querySelector("dialog:modal");
    if (modal) modal.close();
    closeDrawer();
    d.showModal();
  }
  const input = $("paletteInput");
  input.value = query;
  renderPalette();
  input.focus();
  input.setSelectionRange?.(query.length, query.length);
}
$("paletteInput").oninput = () => renderPalette();
$("paletteInput").onkeydown = (e) => {
  const count = palette.rows.length;
  if (e.isComposing) return;
  if (e.key === "ArrowDown" || e.key === "ArrowUp") {
    if (count) setPaletteActive((palette.active + (e.key === "ArrowDown" ? 1 : -1) + count) % count);
  } else if (e.key === "PageDown" || e.key === "PageUp") {
    if (count) setPaletteActive(Math.min(count - 1, Math.max(0, palette.active + (e.key === "PageDown" ? 8 : -8))));
  } else if (e.key === "Enter") {
    runPaletteItem(palette.active);
  } else return;
  e.preventDefault();
};
$("closePalette").onclick = () => $("paletteDialog").close();
// A click on the backdrop lands on the dialog itself.
$("paletteDialog").onclick = (e) => {
  if (e.target === $("paletteDialog")) $("paletteDialog").close();
};
// ---- actions the palette and the shortcuts share with the buttons
function goToDevice(target) {
  const c = cards.get(target);
  if (!c) return;
  selectDevice(target, true);
  // Android and x86Sim cards type every key they get, so focus their agent
  // ID chip instead: shortcuts keep working until the screen is clicked.
  const typing = c.engine === "Android" || c.engine === "x86Sim";
  (typing ? c.el.querySelector(".id-chip") : c.el).focus({ preventScroll: true });
}
