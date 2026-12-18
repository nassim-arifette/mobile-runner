// ---------------------------------------------------------------- session
// Every route but GET / needs the token (BACKEND-API.md). authFetch adds
// it, refuses to send anything once the link has expired, and turns a
// 403 "Session token required" into the expired state: the runner was
// restarted (new token) or the page was opened with a wrong fragment.
const LINK_EXPIRED = "This Studio link has expired. Reopen Studio from the terminal.";
const authAbort = typeof AbortController === "function" ? new AbortController() : null;
function expiredError() {
  const err = new Error(LINK_EXPIRED);
  err.expired = true;
  return err;
}
async function authFetch(url, init = {}) {
  if (linkExpired) throw expiredError();
  // A caller's signal (withDeadline) also follows authAbort.
  const signal = init.signal || authAbort?.signal;
  const res = await fetch(url, {
    ...init,
    headers: { ...init.headers, "X-Mobile-Token": token },
    ...(signal ? { signal } : {}),
  });
  if (res.status === 403) {
    let text = "";
    try {
      text = await res.clone().text();
    } catch {}
    if (/token required/i.test(text)) {
      expireLink();
      throw expiredError();
    }
  }
  return res;
}
// Review fixes 4: runs request(signal), a whole request with its reply,
// and gives up after ms. Past that it rejects with err.timeout and aborts
// the request where the browser can, so a request that never answers
// does not hold the requests queued behind it (C18). The signal also
// follows authAbort, which an expired link aborts.
const REQUEST_TIMEOUT_MS = 15000;
const TIMED_OUT = "Studio did not answer in time. Try again.";
function withDeadline(ms, request) {
  const own = typeof AbortController === "function" ? new AbortController() : null;
  const stop = () => own?.abort();
  authAbort?.signal?.addEventListener?.("abort", stop, { once: true });
  let timer = null;
  const deadline = new Promise((_, reject) => {
    timer = setTimeout(() => {
      const err = new Error(TIMED_OUT);
      err.timeout = true;
      reject(err);
      stop();
    }, ms);
  });
  return Promise.race([request(own?.signal), deadline]).finally(() => {
    clearTimeout(timer);
    authAbort?.signal?.removeEventListener?.("abort", stop);
  });
}
// Terminal: every poll and timer that would reach the runner stops,
// requests in flight are aborted, and one modal sheet says what to do.
// Only a valid link (a new page load) leaves it.
let expiredShown = false;
function expireLink() {
  linkExpired = true;
  if (expiredShown) return;
  expiredShown = true;
  try {
    authAbort?.abort();
  } catch {}
  clearTimeout(activity.timer);
  activity.timer = null;
  clearTimeout(prefs.timer);
  prefs.timer = null;
  clearTimeout(hostInfo.timer);
  hostInfo.timer = null;
  clearTimeout(perf.timer);
  perf.timer = null;
  clearTimeout(runTick);
  runTick = null;
  previews.clear();
  clearTimeout(previewTimer);
  nextPump = Infinity;
  for (const d of document.querySelectorAll("dialog[open]")) if (d.id !== "expiredDialog") d.close();
  const d = $("expiredDialog");
  $("expiredTitle").textContent = "Link expired";
  $("expiredText").textContent = LINK_EXPIRED;
  // Esc does not leave it: there is nothing to go back to.
  d.oncancel = (e) => e?.preventDefault?.();
  d.onclose = () => {
    if (!d.open) d.showModal();
  };
  if (!d.open) d.showModal();
  document.title = "Link expired – Mobile Runner Studio";
  announce(LINK_EXPIRED);
}
async function call(name, args) {
  const res = await authFetch("/call", {
    method: "POST",
    headers: { "Content-Type": "application/json" },
    body: JSON.stringify({ name, arguments: args || {} }),
  });
  if (!res.ok) {
    const text = await res.text();
    // R2-13: the runner answered (so it is running) but the call failed.
    const err = new Error(text);
    err.runner = true;
    throw err;
  }
  return res.headers.get("Content-Type") === "image/png"
    ? await res.blob()
    : await res.text();
}
