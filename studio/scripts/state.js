// The session token follows "#" in the Studio URL and lives in memory
// only: never in storage, prefs or the page. A missing or invalid
// fragment, or a runner that refuses the token (a new Studio process),
// ends the page in the "link expired" state (expireLink).
const token = /^[0-9a-f]{48}$/i.test(location.hash.slice(1)) ? location.hash.slice(1) : "";
let linkExpired = !token;
const $ = (id) => document.getElementById(id);
const SELECTED_FIRST_REFRESH = -2;
const cards = new Map();
// Modifier shown in shortcut hints: ⌘ on Apple platforms, Ctrl elsewhere.
const IS_MAC = /Mac|iPhone|iPad/.test(navigator.userAgentData?.platform || navigator.platform || "");
const MOD = IS_MAC ? "⌘" : "Ctrl";
let discovered = {
  avds: [],
  adb: [],
  disposableVphone: false,
  linux: false,
  vphone: false,
  vphonePath: null,
  vms: [],
  x86sim: false,
  x86simPhone: "",
  isim: false,
  simulators: [],
  appium: false,
};
let layout = "grid";
let heroTarget = null;
let syncing = false;
let toastTimer = null;
// The device the user last clicked or focused. F2 renames it.
let selectedTarget = null;
// What the sidebar showed last, reused by the empty state.
let lastCatalog = { running: [], adb: [], saved: [] };
let scanned = false;
let scanFailed = false;
// R2-13: true when the runner answered the scan with an error (it is running).
let scanRunner = false;
let scanError = "";
let sessionsLoaded = false;
// The last result of each check run by hand from Setup or a guide, by
// engine ("vphone", "x86sim"): true passed, false found a problem.
const checkResults = new Map();
// I2-2, agent activity and manual control (see "agent activity" below).
// holds: targets the person took over, from the runner (GET|POST /control
// and sessions[].held_by_human), never from local guesses.
const holds = new Map();
const activity = {
  supported: null, // null: not asked yet; false: the runner has no /activity (404)
  control: null, // false once POST or GET /control answered 404
  since: 0, // the `next` cursor of the last reply
  events: [], // oldest first, at most ACTIVITY_MAX, in memory only
  gaps: new Set(), // ids of events with earlier activity missing below them
  agents: [],
  running: [],
  nowMs: 0, // the runner's clock (now_ms) at nowAt (performance.now)
  nowAt: 0,
  shownAt: -Infinity, // when the page last showed the feed, and its running calls
  shownRunning: "",
  loaded: false,
  timer: null,
  inflight: false,
  failures: 0,
  tab: "connect",
  filter: "",
  hover: false,
  focus: false,
  unseen: 0,
};
// Bumped by Take over and Hand back, so an older read never undoes them.
let controlSeq = 0;
// I2-3: live test progress, host headroom and keep awake, all from the
// runner (BACKEND-API.md "live matrix progress, host headroom, keep awake").
// supported: null until the runner answered, false after a 404 (an older
// runner or the mock): the feature then hides and nothing is guessed.
const matrixWatch = { supported: null, inflight: false, nowMs: 0, nowAt: 0, clock: false };
const hostInfo = { supported: null, data: null, timer: null, inflight: false, queueKey: "", idleShown: null };
// keep_awake from sessions rows; seq stops an older read from undoing a toggle.
const keepAwake = { supported: null, seq: 0, targets: new Set(), shown: false, missing: false };
