// ---- inline evidence (I2-3). GET /evidence/<run-dir>/<file> with the token
// header, shown through Blob URLs (an <img> cannot send the header). The
// grammar is the runner's (BACKEND-API.md); a name outside it is never fetched.
// Blob URLs live with the run and are revoked when it leaves the last 10.
const EVIDENCE_DIR = /^run-[A-Za-z0-9_-]{1,64}$/;
const EVIDENCE_FILE = /^[A-Za-z0-9_.-]{1,96}\.(png|log|txt|json)$/;
const EVIDENCE_DEVICE = /^(con|prn|aux|nul|com[0-9]|lpt[0-9])$/i;
const EVIDENCE_LOG_LINES = 40;
// "C:\…\reports\run-a1B2\report.json" -> "run-a1B2"; "" for anything else.
function evidenceRunDir(report) {
  if (typeof report !== "string" || !report) return "";
  const dir = report.split(/[\\/]/).slice(-2, -1)[0] || "";
  return EVIDENCE_DIR.test(dir) ? dir : "";
}
function evidenceFileOk(name) {
  return typeof name === "string" && EVIDENCE_FILE.test(name) && !name.startsWith(".") &&
    !name.includes("..") && !EVIDENCE_DEVICE.test(name.split(".")[0]);
}
// The path to request for one file of a finished run, or "" (no report
// directory, a report_error, or a name outside the grammar).
function evidencePath(res, file) {
  if (!isRecord(res) || res.report_error) return "";
  const dir = evidenceRunDir(res.report);
  return dir && evidenceFileOk(file) ? "/evidence/" + dir + "/" + file : "";
}
// The last lines of a device log, for textContent only.
// C35: only the final line breaks go; spaces and tabs are device output.
function tailLines(text, lines = EVIDENCE_LOG_LINES) {
  return String(text).replace(/(?:\r?\n)+$/, "").split(/\r?\n/).slice(-lines).join("\n");
}
// One file of a run, fetched once. entry.state: loading, ready or missing.
// Views register a paint function; renderResult drops the old ones.
function evidenceEntry(run, file, kind) {
  let entry = run.files.get(file);
  if (entry) return entry;
  entry = { state: "loading", kind, url: "", text: "", views: [] };
  run.files.set(file, entry);
  const path = evidencePath(run.res, file);
  if (!path || run.evicted) {
    entry.state = "missing";
    return entry;
  }
  entry.promise = (async () => {
    try {
      const res = await authFetch(path);
      if (!res.ok) throw new Error("missing");
      if (kind === "image") {
        const blob = await res.blob();
        if (run.evicted) throw new Error("evicted");
        entry.url = URL.createObjectURL(blob);
      } else entry.text = tailLines(await res.text());
      entry.state = "ready";
    } catch {
      entry.state = "missing";
    }
    for (const paint of entry.views) paint(entry);
  })();
  return entry;
}
function dropEvidence(run) {
  run.evicted = true;
  for (const entry of run.files.values()) {
    if (entry.url) URL.revokeObjectURL(entry.url);
    entry.url = "";
    entry.views = [];
  }
  run.files.clear();
  if (lightbox.run === run && $("evidenceDialog").open) $("evidenceDialog").close();
}
// The screenshot and log of one device's result: a thumbnail that opens
// the lightbox, and the log tail, collapsed. load: fetch now (failed rows
// are open), or wait until the row opens (passed rows).
function evidenceBlock(run, row, load) {
  const files = row.evidence || {};
  if (!files.screenshot && !files.log) return null;
  const name = nameOf(run, row.target);
  const box = document.createElement("div");
  box.className = "ev";
  const side = document.createElement("div");
  side.className = "ev-side";
  const loaders = [];
  if (files.screenshot) {
    const thumb = document.createElement("button");
    thumb.type = "button";
    thumb.className = "ev-thumb loading";
    thumb.disabled = true;
    thumb.title = "Enlarge screenshot";
    thumb.setAttribute("aria-label", "Enlarge the screenshot of " + name);
    const img = document.createElement("img");
    img.className = "evidence-shot";
    img.alt = "Screenshot of " + name + (row.ok ? "" : " when the step failed");
    img.hidden = true;
    const note = document.createElement("span");
    note.className = "ev-thumb-note";
    note.textContent = "Loading…";
    thumb.append(img, note);
    box.append(thumb);
    const caption = document.createElement("p");
    caption.className = "evidence";
    caption.textContent = "Screenshot · " + files.screenshot;
    const enlarge = document.createElement("button");
    enlarge.type = "button";
    enlarge.className = "btn sm ghost ev-open";
    enlarge.textContent = "View larger";
    enlarge.disabled = true;
    side.append(caption, enlarge);
    const paint = (entry) => {
      thumb.classList.toggle("loading", entry.state === "loading");
      thumb.classList.toggle("missing", entry.state === "missing");
      thumb.disabled = enlarge.disabled = entry.state !== "ready";
      enlarge.hidden = entry.state === "missing";
      img.hidden = entry.state !== "ready";
      if (entry.state === "ready") img.src = entry.url;
      note.textContent = entry.state === "loading" ? "Loading…" : entry.state === "missing" ? "Unavailable" : "";
      thumb.title = entry.state === "missing" ? "The runner could not send this screenshot" : "Enlarge screenshot";
    };
    thumb.onclick = enlarge.onclick = () => openLightbox(run, row.target);
    loaders.push(() => {
      const entry = evidenceEntry(run, files.screenshot, "image");
      entry.views.push(paint);
      paint(entry);
    });
  }
  if (files.log) {
    const details = document.createElement("details");
    details.className = "ev-log";
    const summary = document.createElement("summary");
    summary.textContent = "Device log · " + files.log;
    const pre = document.createElement("pre");
    pre.className = "ev-log-text";
    pre.textContent = "Loading…";
    details.append(summary, pre);
    side.append(details);
    const paint = (entry) => {
      pre.classList.toggle("muted", entry.state !== "ready");
      pre.textContent = entry.state === "ready" ? entry.text || "The log is empty."
        : entry.state === "loading" ? "Loading…" : "The runner could not send this log.";
      if (entry.state === "ready") summary.title = "The last " + EVIDENCE_LOG_LINES + " lines";
    };
    details.ontoggle = () => {
      if (!details.open) return;
      const entry = evidenceEntry(run, files.log, "text");
      if (!entry.views.includes(paint)) entry.views.push(paint);
      paint(entry);
    };
  }
  // A capture that failed: the runner's message, and no request.
  for (const [key, label] of [["screenshot", "Screenshot"], ["log", "Device log"]]) {
    if (!files[key + "_error"]) continue;
    const p = document.createElement("p");
    p.className = "evidence test-failed";
    p.textContent = label + " unavailable · " + files[key + "_error"];
    side.append(p);
  }
  box.append(side);
  box.load = () => {
    for (const fn of loaders.splice(0)) fn();
  };
  if (load) box.load();
  return box;
}
// The lightbox: a failure screenshot at full size. Left and Right step
// through the run's screenshots; Esc closes (native dialog).
const lightbox = { run: null, list: [], at: 0 };
function lightboxItems(run) {
  const rows = run?.res?.results || [];
  const ordered = [...rows.filter((r) => !r.ok), ...rows.filter((r) => r.ok)];
  return ordered
    .filter((r) => evidenceFileOk(r.evidence?.screenshot))
    .map((r) => ({ row: r, entry: run.files.get(r.evidence.screenshot) }))
    .filter((x) => x.entry?.state === "ready");
}
function openLightbox(run, target) {
  const list = lightboxItems(run);
  const at = list.findIndex((x) => x.row.target === target);
  if (at < 0) return;
  lightbox.run = run;
  lightbox.list = list;
  lightbox.at = at;
  paintLightbox();
  const d = $("evidenceDialog");
  if (!d.open) d.showModal();
  $("closeEvidence").focus();
}
function paintLightbox() {
  const { run, list, at } = lightbox;
  const item = list[at];
  if (!item) return;
  const row = item.row;
  const name = nameOf(run, row.target);
  $("evidenceTitle").textContent = name;
  $("evidenceSub").textContent = [
    row.ok ? "Passed" : row.failed_step ? "Failed at " + failedAtText(run, row.target, row.failed_step) : "Failed",
    row.evidence.screenshot,
    list.length > 1 ? at + 1 + " of " + list.length : "",
  ].filter(Boolean).join(" · ");
  $("evidenceImg").src = item.entry.url;
  $("evidenceImg").alt = "Screenshot of " + name;
  $("evidencePrev").hidden = $("evidenceNext").hidden = list.length < 2;
}
function stepLightbox(by) {
  const n = lightbox.list.length;
  if (n < 2) return;
  lightbox.at = (lightbox.at + by + n) % n;
  paintLightbox();
  // A11Y-14: the new image is said; opening is read by the dialog itself.
  announce($("evidenceTitle").textContent + ". " + $("evidenceSub").textContent);
}
$("evidencePrev").onclick = () => stepLightbox(-1);
$("evidenceNext").onclick = () => stepLightbox(1);
$("closeEvidence").onclick = () => $("evidenceDialog").close();
$("evidenceDialog").onkeydown = (e) => {
  if (e.key === "ArrowLeft" || e.key === "ArrowRight") {
    e.preventDefault();
    stepLightbox(e.key === "ArrowLeft" ? -1 : 1);
  }
};
// A click on the dimmed backdrop (the dialog itself, outside the stage) closes it.
$("evidenceDialog").onclick = (e) => {
  if (e.target === $("evidenceDialog")) $("evidenceDialog").close();
};
$("evidenceDialog").onclose = () => {
  $("evidenceImg").removeAttribute("src");
  lightbox.run = null;
  lightbox.list = [];
};
