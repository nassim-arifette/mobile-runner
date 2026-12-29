
// ---------------------------------------------------------------- prefs
// GET /prefs, then PATCH /prefs with only the keys this tab changed, so
// several Studio tabs never undo each other's changes (BACKEND-API.md).
// A runner without PATCH (405) or the mock (404) gets PUT with the whole
// object instead. The in-memory copy is the source of truth; when the
// endpoint is missing everything stays in memory. Never store the
// session token, the MCP URL or evidence paths here.
const PREFS_MAX_BYTES = 65536;
const NAME_KEY = /^(avd|vphone|x86sim|adb|appium|isim|session):[^\u0000-\u001f]{1,400}$/u;
const THEMES = ["system", "light", "dark"];
// Test form fields remembered across launches (prefs key "test"). Evidence,
// log consent, the vphone process name and report paths are never stored.
// C01: neither are the Advanced JSON steps. They can hold text typed into
// a device (type_text) and a pasted Studio URL, so they stay in this tab's
// memory, and a copy saved by an earlier version is deleted (dropOldSteps).
const TEST_PREF_FIELDS = {
  androidPath: "matrixAndroidPath", androidId: "matrixAndroidId", iosPath: "matrixIosPath", iosId: "matrixIosId",
  before: "matrixBefore", tap: "matrixTap", expected: "matrixExpected",
};
const TEST_PREF_LIMITS = {
  androidPath: 1024, androidId: 256, iosPath: 1024, iosId: 256, before: 300, tap: 300, expected: 300,
  iosEngine: 16,
};
// C01: the session token never goes to prefs, in any letter case (the
// runner refuses such a document with a 400, BACKEND-API.md "Review
// fixes 2", section 2). This covers a pasted Studio URL.
// Re-review F03: any 16 characters of it count too (TOKEN_PIECE in the
// runner): a Studio URL cut to a 60-character name keeps 36 of them.
const TOKEN_PIECES = token
  ? Array.from({ length: token.length - 15 }, (_, i) => token.toLowerCase().slice(i, i + 16))
  : [];
const holdsToken = (text) => {
  if (!token) return false;
  const lower = String(text).toLowerCase();
  return TOKEN_PIECES.some((piece) => lower.includes(piece));
};
// A copy of a prefs document without the keys and entries that hold the
// token. They stay in this tab's memory and are never sent. (No
// prototype, so an entry named "__proto__" is copied like any other.)
function tokenFree(doc) {
  const out = Object.create(null);
  for (const [key, value] of Object.entries(doc)) {
    if (holdsToken(key)) continue;
    if (!isRecord(value)) {
      if (!holdsToken(JSON.stringify(value) ?? "")) out[key] = value;
      continue;
    }
    const entries = Object.create(null);
    let dropped = false;
    for (const [sub, v] of Object.entries(value))
      if (holdsToken(sub) || holdsToken(JSON.stringify(v) ?? "")) dropped = true;
      else entries[sub] = v;
    // A key whose every entry held the token is left out as a whole.
    if (!dropped || Object.keys(entries).length) out[key] = entries;
  }
  return out;
}
// C23: "iosEngine" in the test key: the engine of a pasted build-ios build,
// stored only together with its iosPath.
const TEST_ENGINES = ["isim", "Appium", "x86Sim"];
const LAYOUTS = ["grid", "dense", "spotlight"];
const DENSITIES = ["comfortable", "compact"];
// Reload app remembers one build per device; the oldest entries go first.
const LAST_APP_MAX = 24;
const prefs = {
  data: { names: Object.create(null) },
  remote: false,
  ready: false,
  // Changed in this tab: a key ("theme") or one entry of an object-valued
  // key ("names\u0000avd:Pixel"). touched lasts for the page and lets
  // these changes win over the first read; dirty lasts until saved.
  touched: new Set(),
  dirty: new Set(),
  method: "PATCH",
  saving: false,
  again: false,
  timer: null,
};
const isRecord = (v) => !!v && typeof v === "object" && !Array.isArray(v);
const prefPath = (key, sub) => (sub === undefined ? key : key + "\u0000" + sub);
function markPref(key, sub) {
  const path = prefPath(key, sub);
  prefs.touched.add(path);
  prefs.dirty.add(path);
}
function cleanPrefs(raw) {
  const out = { names: Object.create(null) };
  if (!raw || typeof raw !== "object" || Array.isArray(raw)) return out;
  // Keep keys written by other Studio versions so a save does not drop them.
  for (const key of Object.keys(raw))
    if (key !== "names" && /^[A-Za-z][\w.-]{0,40}$/.test(key)) out[key] = raw[key];
  const names = raw.names;
  if (names && typeof names === "object" && !Array.isArray(names))
    for (const key of Object.keys(names)) {
      const name = typeof names[key] === "string" ? sanitizeName(names[key]) : "";
      if (name && NAME_KEY.test(key)) out.names[key] = name;
    }
  if (!THEMES.includes(out.theme)) delete out.theme;
  if (!LAYOUTS.includes(out.layout)) delete out.layout;
  if (![SELECTED_FIRST_REFRESH, -1, 0, 1000, 500, 250].includes(out.fps)) delete out.fps;
  if (!["android", "iphone", "pair", "connect"].includes(out.newKind)) delete out.newKind;
  if (!["claude", "codex", "cursor", "other"].includes(out.agentClient)) delete out.agentClient;
  if (!DENSITIES.includes(out.density)) delete out.density;
  if (typeof out.lowRam !== "boolean") delete out.lowRam;
  if (!Number.isInteger(out.groupIdle) || out.groupIdle < 0 || out.groupIdle > 86400) delete out.groupIdle;
  if (typeof out.lastX86Sim !== "string" || !out.lastX86Sim || out.lastX86Sim !== out.lastX86Sim.trim() ||
      out.lastX86Sim.length > 256 || /[\\/\u0000-\u001f\u007f]/.test(out.lastX86Sim)) delete out.lastX86Sim;
  if (out.lastApp !== undefined) {
    const apps = {};
    if (isRecord(out.lastApp))
      for (const key of Object.keys(out.lastApp).slice(-LAST_APP_MAX)) {
        const app = out.lastApp[key];
        if (NAME_KEY.test(key) && isRecord(app) && typeof app.path === "string" && typeof app.id === "string" &&
            app.path.trim() && app.id.trim() && app.path.length <= 1024 && app.id.length <= 256)
          apps[key] = { path: app.path, id: app.id };
      }
    if (Object.keys(apps).length) out.lastApp = apps;
    else delete out.lastApp;
  }
  if (out.test !== undefined) {
    const raw = out.test;
    const test = {};
    if (raw && typeof raw === "object" && !Array.isArray(raw))
      for (const key of Object.keys(TEST_PREF_FIELDS)) {
        const value = raw[key];
        if (typeof value === "string" && value.trim() && value.length <= TEST_PREF_LIMITS[key] &&
            !/[\u0000-\u0008\u000b\u000c\u000e-\u001f]/.test(value))
          test[key] = value;
      }
    if (test.iosPath && TEST_ENGINES.includes(raw?.iosEngine)) test.iosEngine = raw.iosEngine;
    if (Object.keys(test).length) out.test = test;
    else delete out.test;
  }
  return out;
}
// C01: JSON test steps saved by an earlier Studio version (test.steps) are
// deleted from the store: PATCH {"test":{"steps":null}}, or the whole
// object without them when the runner has no PATCH.
function dropOldSteps(stored) {
  if (!isRecord(stored) || !isRecord(stored.test) || stored.test.steps === undefined) return;
  markPref("test", "steps");
  savePrefsSoon();
}
async function loadPrefs() {
  try {
    const res = await authFetch("/prefs", { method: "GET" });
    if (!res.ok) throw new Error("Preferences unavailable: " + res.status);
    const stored = await res.json();
    dropOldSteps(stored);
    // Changes made before the reply arrived win over stored values.
    prefs.data = keepLocal(cleanPrefs(stored), prefs.touched);
    prefs.remote = true;
    if (prefs.dirty.size) savePrefsSoon();
  } catch {
    prefs.remote = false;
  }
  prefs.ready = true;
  applyPrefs();
}
function savePrefsSoon() {
  if (!prefs.remote || linkExpired) return;
  clearTimeout(prefs.timer);
  prefs.timer = setTimeout(savePrefs, 400);
}
// Copies this tab's values for the given paths over a stored object.
function keepLocal(stored, paths) {
  const local = prefs.data;
  for (const path of paths) {
    const [key, sub] = path.split("\u0000");
    if (sub === undefined) {
      if (key in local) stored[key] = local[key];
      else delete stored[key];
      continue;
    }
    const mine = isRecord(local[key]) ? local[key][sub] : undefined;
    if (mine !== undefined) {
      if (!isRecord(stored[key])) stored[key] = key === "names" ? Object.create(null) : {};
      stored[key][sub] = mine;
    } else if (isRecord(stored[key])) delete stored[key][sub];
  }
  return stored;
}
// The PATCH body for some changed paths: whole keys, or single entries of
// names and lastApp. null deletes (merge rules in BACKEND-API.md).
function patchBody(paths) {
  const body = {};
  for (const path of paths) {
    const [key, sub] = path.split("\u0000");
    const value = prefs.data[key];
    if (sub === undefined) body[key] = value === undefined ? null : isRecord(value) ? { ...value } : value;
    else {
      if (!isRecord(body[key])) body[key] = {};
      body[key][sub] = isRecord(value) && value[sub] !== undefined ? value[sub] : null;
    }
  }
  return body;
}
const byteLength = (text) =>
  typeof TextEncoder === "function" ? new TextEncoder().encode(text).length : text.length * 3;
const prefsInit = (method, body) => ({
  method,
  headers: { "Content-Type": "application/json" },
  body,
});
// Each returns true when the change is done with: saved, or refused for
// good (too large, invalid). false keeps it for the next save.
async function putPrefs() {
  const body = JSON.stringify(tokenFree(prefs.data));
  if (byteLength(body) > PREFS_MAX_BYTES) return true;
  const res = await authFetch("/prefs", prefsInit("PUT", body));
  // An older runner without the endpoint: stop trying, stay in memory.
  if (res.status === 404 || res.status === 405) {
    prefs.remote = false;
    return true;
  }
  return res.ok || res.status === 400;
}
async function patchPrefs(paths) {
  const update = tokenFree(patchBody(paths));
  // Nothing left to send: every change held the token.
  if (!Object.keys(update).length) return true;
  const body = JSON.stringify(update);
  if (byteLength(body) > PREFS_MAX_BYTES) return true;
  const res = await authFetch("/prefs", prefsInit("PATCH", body));
  // No PATCH here (an older runner answers 405, the mock 404): send the
  // whole object with PUT from now on.
  if (res.status === 404 || res.status === 405) {
    prefs.method = "PUT";
    return putPrefs();
  }
  // The same keys would be refused again, as a PUT too.
  if (res.status === 400) return true;
  if (!res.ok) return false;
  let reply = null;
  try {
    reply = await res.json();
  } catch {}
  // The reply is the whole merged store, other tabs' changes included.
  if (isRecord(reply?.prefs)) adoptPrefs(reply.prefs);
  return true;
}
function adoptPrefs(stored) {
  // Another Studio process of an earlier version may have saved steps.
  dropOldSteps(stored);
  prefs.data = keepLocal(cleanPrefs(stored), prefs.dirty);
  applyTheme(prefs.data.theme);
  applyDensity();
  $("lowRam").checked = prefs.data.lowRam === true;
  refreshNames();
  adoptTestFields();
}
async function savePrefs() {
  prefs.timer = null;
  if (!prefs.remote || !prefs.dirty.size) return;
  if (prefs.saving) {
    prefs.again = true;
    return;
  }
  prefs.saving = true;
  const sent = [...prefs.dirty];
  prefs.dirty.clear();
  let done = false;
  try {
    done = prefs.method === "PATCH" ? await patchPrefs(sent) : await putPrefs();
  } catch {
    // Offline: keep the in-memory copy and stay silent.
  }
  // A failed save is retried with the next change.
  if (!done && prefs.remote) for (const path of sent) prefs.dirty.add(path);
  prefs.saving = false;
  if (prefs.again) {
    prefs.again = false;
    if (prefs.dirty.size) savePrefsSoon();
  }
}
function setPref(key, value) {
  const before = prefs.data[key];
  if (before === value) return;
  prefs.data[key] = value;
  if (isRecord(before) && isRecord(value)) {
    // Objects send only the entries that changed, so entries written by
    // another tab survive.
    let changed = false;
    for (const sub of new Set([...Object.keys(before), ...Object.keys(value)]))
      if (JSON.stringify(before[sub]) !== JSON.stringify(value[sub])) {
        markPref(key, sub);
        changed = true;
      }
    if (changed) savePrefsSoon();
    return;
  }
  markPref(key);
  savePrefsSoon();
}
function deletePref(key) {
  if (!(key in prefs.data)) return;
  delete prefs.data[key];
  markPref(key);
  savePrefsSoon();
}
// One entry of an object-valued key; null or undefined deletes it.
function setPrefEntry(key, sub, value) {
  if (!isRecord(prefs.data[key])) prefs.data[key] = {};
  const entries = prefs.data[key];
  if (JSON.stringify(entries[sub]) === JSON.stringify(value ?? undefined)) return;
  if (value == null) delete entries[sub];
  else {
    delete entries[sub];
    entries[sub] = value;
  }
  markPref(key, sub);
  savePrefsSoon();
}
// Reload app's build per device (prefs "lastApp"), newest last. Session
// devices keep theirs in memory only.
function storeLastApp(key, app) {
  if (!NAME_KEY.test(key) || key.startsWith("session:")) return;
  if (app.path.length > 1024 || app.id.length > 256) return;
  setPrefEntry("lastApp", key, { path: app.path, id: app.id });
  const keys = Object.keys(prefs.data.lastApp);
  for (const old of keys.slice(0, Math.max(0, keys.length - LAST_APP_MAX))) setPrefEntry("lastApp", old, null);
}
function applyPrefs() {
  applyTheme(prefs.data.theme);
  applyDensity();
  $("lowRam").checked = prefs.data.lowRam === true;
  if (prefs.data.layout && !prefs.touched.has("layout") && prefs.data.layout !== layout) {
    layout = prefs.data.layout;
    applyLayout();
  }
  if (prefs.data.fps !== undefined && !prefs.touched.has("fps")) {
    $("fps").value = String(prefs.data.fps);
    setPolling();
  }
  if (prefs.data.sidebar === false && !narrow.matches) setLibrary(false);
  pruneSessionNames();
  refreshNames();
}
