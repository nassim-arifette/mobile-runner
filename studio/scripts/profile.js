// ---- per-device performance (POST /profile). The panel shows what one
// device costs this computer: CPU (100% is one core), host memory, the
// shared GPU helper's memory (host memory, not video memory) and the
// recent history. It reads only while the panel is open and the page is
// visible, one request at a time, with 2 s between reads. Nothing
// is estimated: a value the runner leaves out is shown as missing.
// History lives in memory only and belongs to one target and session.
const PERF_POLL_MS = 2000;
const PERF_HISTORY = 90; // samples, about 3 minutes at 2 s
const PERF_KINDS = {
  pss: ["PSS", "Proportional set size: shared pages split between the processes using them."],
  rss: ["RSS", "Resident set size: pages in RAM, shared pages counted in full."],
  working_set: ["Working set", "Windows working set: pages in RAM, shared pages counted in full."],
};
const PERF_STATES = new Set(["ready", "pending", "unavailable", "busy"]);
const perf = {
  target: null,
  cardSession: null,
  session: null,
  seq: 0, // bumped on every target change and close: older replies are dropped
  timer: null,
  inflight: false,
  again: false, // a read was asked for while one was in flight
  state: "", // a reply state, or "gone" (404), "error", ""
  error: "",
  sample: null,
  history: [],
};
// One reply in UI terms, or null when it is unusable.
function perfReading(data) {
  if (!isRecord(data) || typeof data.target !== "string") return null;
  const num = (v) => (typeof v === "number" && Number.isFinite(v) && v >= 0 ? v : null);
  const count = (v) => (Number.isSafeInteger(v) && v >= 0 ? v : null);
  const processes = count(data.processes);
  const mergeAny = count(data.ksm_merge_any_processes);
  return {
    target: data.target,
    session: Number.isSafeInteger(data.session) && data.session >= 0 ? data.session : null,
    state: PERF_STATES.has(data.state) ? data.state : "unavailable",
    at: count(data.sampled_at_ms),
    cpu: num(data.cpu_pct),
    mem: num(data.memory_mib),
    kind: Object.hasOwn(PERF_KINDS, data.memory_kind) ? data.memory_kind : null,
    private: num(data.resident?.private_mib),
    shared: num(data.resident?.shared_mib),
    proportional: num(data.resident?.proportional_mib),
    commit: num(data.private_commit_mib),
    overlap: num(data.snapshot_overlap_mib),
    translated: num(data.translated_overlap_mib),
    springboard: num(data.springboard_overlap_mib),
    ksm: num(data.ksm_mapped_mib),
    swap: num(data.swap_pss_mib),
    gpu: num(data.gpu_helper_mib),
    sharedBy: count(data.gpu_shared_by),
    buffers: ["shared", "mixed", "copied"].includes(data.gpu_buffers) ? data.gpu_buffers : null,
    processes,
    mergeAny: processes > 0 && mergeAny !== null && mergeAny <= processes ? mergeAny : null,
  };
}
function perfGpuDetail(s) {
  const users = s.sharedBy > 1 ? "shared by " + s.sharedBy + " devices"
    : s.sharedBy === 1 ? "this device only" : "sharing unknown";
  const mode = s.buffers === "mixed" ? "partly copied" : s.buffers;
  return "Host memory · " + users + (mode ? " · buffers " + mode : "");
}
function perfCpuText(pct) {
  if (pct === null) return "–";
  return (pct < 10 ? pct.toFixed(1) : String(Math.round(pct))) + "%";
}
function perfMibText(mib) {
  if (mib === null) return "–";
  return mib < 1024 ? Math.round(mib) + " MiB" : (mib / 1024).toFixed(mib < 10240 ? 2 : 1) + " GiB";
}
// Linux reports merged mappings in full for every process, even when
// several processes in a single guest use the same physical page.
function perfPageText(s) {
  let text = "";
  if (s.commit !== null) text += " · " + perfMibText(s.commit) + " private commit";
  if (s.ksm !== null) {
    const size = s.ksm > 0 && s.ksm < 1 ? Math.round(s.ksm * 1024) + " KiB" : perfMibText(s.ksm);
    text += " · " + size + " KSM mappings (counted in full)";
  }
  if (s.mergeAny !== null)
    text += " · Process-wide KSM enabled for " + s.mergeAny + " of " + s.processes + " processes";
  if (s.swap !== null) text += " · " + perfMibText(s.swap) + " proportional swap";
  return text;
}
function perfReset(target) {
  perf.seq++;
  perf.target = target;
  perf.cardSession = cards.get(target)?.session ?? null;
  perf.session = null;
  perf.state = "";
  perf.error = "";
  perf.sample = null;
  perf.history = [];
}
// Opens the panel on one device. Another device starts from nothing.
function openPerf(target) {
  const c = cards.get(target);
  if (!c) return;
  const same = perf.target === target && $("perfDialog").open && perf.state !== "gone";
  if (!same) perfReset(target);
  $("perfDevice").textContent = displayName(c);
  $("perfDevice").title = displayName(c);
  $("perfTarget").textContent = target;
  paintPerf();
  openPanel("perfDialog", c.el.querySelector(".more"));
  if (!same) readPerf();
}
// A restarted device can appear before the old measurement returns. Invalidate
// that request immediately, including a late 404, without stealing focus.
function syncPerfCard() {
  if (!perf.target || !$("perfDialog").open) return;
  const card = cards.get(perf.target);
  if (card && (card.session ?? null) === perf.cardSession) return;
  clearTimeout(perf.timer);
  perf.timer = null;
  perfReset(perf.target);
  if (!card) perf.state = "gone";
  paintPerf();
  if (card) readPerf();
}
// P: the selected device, or the only one; again on the same device closes it.
function perfShortcut() {
  const target = paletteDevice();
  if (!target) return notify(cards.size ? "Select a device first." : "Start a device first.");
  if ($("perfDialog").open && perf.target === target) return $("perfDialog").close();
  return openPerf(target);
}
// Called when the panel closes: no timer, no reply and no history survive it.
function stopPerf() {
  clearTimeout(perf.timer);
  perf.timer = null;
  perf.again = false;
  perfReset(null);
}
function perfWanted() {
  return !!perf.target && !!$("perfDialog").open && !document.hidden && !linkExpired && perf.state !== "gone";
}
function schedulePerf(ms = PERF_POLL_MS) {
  clearTimeout(perf.timer);
  perf.timer = null;
  if (!perfWanted()) return;
  perf.timer = setTimeout(() => {
    perf.timer = null;
    readPerf();
  }, ms);
}
async function readPerf() {
  if (!perfWanted()) return;
  // The device stopped: nothing to ask the runner about.
  if (!cards.has(perf.target)) {
    perf.state = "gone";
    paintPerf();
    return;
  }
  // One request at a time: a read asked for meanwhile goes after it.
  if (perf.inflight) {
    perf.again = true;
    return;
  }
  clearTimeout(perf.timer);
  perf.timer = null;
  perf.inflight = true;
  const seq = perf.seq;
  const target = perf.target;
  let reading = null, gone = false, error = "";
  try {
    await withDeadline(REQUEST_TIMEOUT_MS, async (signal) => {
      const res = await authFetch("/profile", {
        method: "POST",
        headers: { "Content-Type": "application/json" },
        body: JSON.stringify({ target }),
        ...(signal ? { signal } : {}),
      });
      if (res.status === 404) gone = true;
      else if (!res.ok) error = clipText((await res.text()).trim(), 200) || "Couldn't read performance data.";
      else {
        reading = perfReading(await res.json());
        if (!reading || reading.target !== target) error = "The runner sent performance data Studio can't read.";
      }
    });
  } catch (err) {
    error = err?.expired ? "" : String(err?.message || err) || "Couldn't read performance data.";
  } finally {
    perf.inflight = false;
  }
  if (seq === perf.seq) {
    if (gone) {
      perf.state = "gone";
      perf.error = "";
      announce("No performance data for " + target + ".");
    } else if (error) {
      perf.state = "error";
      perf.error = error;
    } else if (reading) applyPerf(reading);
    paintPerf();
  }
  // A read for another device (or this one again) was asked for meanwhile.
  if (perf.again) {
    perf.again = false;
    readPerf();
  } else schedulePerf();
}
function applyPerf(r) {
  // The same name, a new session (the device was restarted or replaced).
  if (perf.session !== null && r.session !== null && r.session !== perf.session) {
    perf.history = [];
    perf.sample = null;
  }
  if (r.session !== null) perf.session = r.session;
  const was = perf.state;
  perf.state = r.state;
  perf.error = "";
  // busy: the runner kept no new reading; the last one stays, marked old.
  if (r.state === "busy") return;
  perf.sample = r;
  const last = perf.history.at(-1);
  if (r.state === "ready" && r.at !== null && (!last || r.at > last.at)) {
    perf.history.push({ at: r.at, cpu: r.cpu, mem: r.mem, gpu: r.gpu });
    while (perf.history.length > PERF_HISTORY || r.at - perf.history[0].at > 180000) perf.history.shift();
  }
  if (was !== r.state && r.state === "unavailable") announce("This device doesn't report its resource use.");
}
// A line through the recent values, scaled to max; gaps where a value is missing.
// Built from numbers only, so the markup is safe.
function perfSpark(values, max) {
  const W = 120, H = 32;
  if (values.filter((v) => v !== null).length < 2 || !(max > 0)) return "";
  // The simulator can take several seconds to answer. Use collection
  // timestamps so successive values are spaced by actual elapsed time.
  const times = perf.history.map((p) => p.at);
  const duration = times.at(-1) - times[0];
  let d = "", pen = false;
  values.forEach((v, i) => {
    if (v === null) {
      pen = false;
      return;
    }
    if (i && times[i] - times[i - 1] > 10000) pen = false;
    const x = (W * (times[i] - times[0]) / duration).toFixed(1);
    const y = (H - 1 - (Math.min(v, max) / max) * (H - 2)).toFixed(1);
    d += (pen ? "L" : "M") + x + " " + y;
    pen = true;
  });
  return d ? '<path class="perf-line" d="' + d + '"/>' : "";
}
function perfRange(values, text) {
  const known = values.filter((v) => v !== null);
  if (known.length < 2) return "";
  return "Peak " + text(Math.max(...known)) + " · low " + text(Math.min(...known));
}
function paintPerfTile(id, value, sub, values, max, text) {
  $(id + "Value").textContent = value;
  $(id + "Sub").textContent = sub;
  $(id + "Spark").innerHTML = perfSpark(values, max);
  $(id + "Range").textContent = perfRange(values, text);
}
function paintPerf() {
  const s = perf.sample;
  const st = perf.state;
  const has = !!s && st !== "gone";
  const notice = $("perfNotice");
  const text = st === "gone"
    ? (cards.has(perf.target) ? "This runner can't measure this device." : "This device is no longer running.")
    : st === "unavailable" ? "This device doesn't report its resource use."
      : st === "error" ? perf.error
        : !s ? "Measuring…"
          : "";
  notice.textContent = text;
  notice.hidden = !text;
  notice.className = "perf-notice" + (st === "error" ? " err" : "");
  const shown = has && st !== "unavailable";
  $("perfMetrics").hidden = !shown;
  $("perfMetrics").classList.toggle("stale", st === "busy" || st === "error");
  if (shown) {
    const h = perf.history;
    const cpus = h.map((p) => p.cpu), mems = h.map((p) => p.mem), gpus = h.map((p) => p.gpu);
    // CPU: at least one core of headroom on the scale, in whole cores.
    const cpuMax = Math.max(100, Math.ceil(Math.max(0, ...cpus.filter((v) => v !== null)) / 100) * 100);
    const memMax = Math.max(1, ...mems.filter((v) => v !== null)) * 1.15;
    const gpuMax = Math.max(1, ...gpus.filter((v) => v !== null)) * 1.15;
    const cores = s.cpu !== null && s.cpu >= 150 ? " · about " + (s.cpu / 100).toFixed(1) + " cores" : "";
    paintPerfTile("perfCpu", s.cpu === null && h.length < 2 ? "Measuring…" : perfCpuText(s.cpu),
      "100% is one core" + cores, cpus, cpuMax, perfCpuText);
    const kind = s.kind ? PERF_KINDS[s.kind] : null;
    paintPerfTile("perfMem", perfMibText(s.mem), kind ? "Host memory · " + kind[0] : "Host memory", mems, memMax, perfMibText);
    $("perfMem").title = kind ? kind[1] : "";
    const sharing = $("perfSharing");
    sharing.hidden = s.private === null || s.shared === null || s.proportional === null;
    sharing.textContent = sharing.hidden ? "" :
      perfMibText(s.private) + " private · " + perfMibText(s.shared) + " shared · " +
      perfMibText(s.proportional) + " proportional" + (s.kind === "working_set" ? " (estimate)" : "") + perfPageText(s);
    sharing.title = "Shared pages can include system libraries. The proportional cost divides each page among its users.";
    const gpu = s.gpu !== null;
    $("perfGpu").hidden = !gpu;
    if (gpu)
      paintPerfTile("perfGpu", perfMibText(s.gpu),
        perfGpuDetail(s),
        gpus, gpuMax, perfMibText);
    $("perfProcesses").hidden = s.processes === null;
    $("perfProcesses").textContent = s.processes === 1 ? "1 host process" : s.processes + " host processes";
    $("perfWindow").hidden = h.length < 2;
    if (h.length >= 2) {
      const seconds = Math.round((h.at(-1).at - h[0].at) / 1000);
      $("perfWindow").textContent = (s.processes === null ? "" : " · ") + "Last " + seconds + " s";
    }
  }
  let time = "";
  if (s?.at !== null && s?.at !== undefined) {
    try {
      time = new Date(s.at).toLocaleTimeString([], { hour: "2-digit", minute: "2-digit", second: "2-digit" });
    } catch {}
  }
  $("perfStatus").textContent = !has ? ""
    : st === "busy" ? "Runner busy · showing the reading from " + (time || "earlier")
      : st === "error" ? "Showing the reading from " + (time || "earlier")
        : time ? "Sampled at " + time : "";
}
// SEC-04: a hidden page reads nothing; showing it again reads at once.
document.addEventListener("visibilitychange", () => {
  if (document.hidden) {
    clearTimeout(perf.timer);
    perf.timer = null;
  } else if (perfWanted() && !perf.timer) readPerf();
});
$("closePerf").onclick = () => $("perfDialog").close();
