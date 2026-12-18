
// ---- manual control
// The runner's list replaces ours, unless a Take over or Hand back from
// this tab started after the request did (seq).
function applyHeld(list, seq) {
  if (seq !== controlSeq || !Array.isArray(list)) return false;
  const next = new Map();
  for (const h of list)
    if (isRecord(h) && typeof h.target === "string" && h.target)
      next.set(h.target, {
        since: Number.isFinite(h.since_ms) ? h.since_ms : 0,
        expires: Number.isFinite(h.expires_ms) ? h.expires_ms : 0,
      });
  return setHolds(next);
}
// sessions rows say held_by_human on held targets only. The expiry comes
// from /control; a hold seen here first is read there on the next poll.
function applySessionHolds(sessions, seq) {
  if (seq !== controlSeq || activity.supported === false) return false;
  const next = new Map();
  for (const s of sessions)
    if (isRecord(s) && s.held_by_human === true && typeof s.target === "string")
      next.set(s.target, holds.get(s.target) || { since: 0, expires: 0 });
  return setHolds(next);
}
function setHolds(next) {
  let changed = next.size !== holds.size;
  for (const target of next.keys()) if (!holds.has(target)) changed = true;
  holds.clear();
  for (const [target, hold] of next) holds.set(target, hold);
  if (changed) renderCatalog();
  renderPresence();
  return changed;
}
async function readControl() {
  if (activity.control === false) return;
  const seq = controlSeq;
  try {
    const res = await authFetch("/control");
    if (res.status === 404) {
      activity.control = false;
      setHolds(new Map());
      return;
    }
    if (!res.ok) return;
    applyHeld((await res.json()).held, seq);
  } catch {}
}
// owner: "human" (Take over) or "agent" (Hand back). quiet: a renewal.
// C18: requests for one device go one at a time, in click order, so a
// renewal never overtakes a Hand back. A reply is applied only when no
// newer control request started since it was sent; otherwise the
// runner's list is read again once the last request has settled.
const controlQueue = new Map();
// target -> Take over / Hand back requests queued or in flight (not renewals).
const ownerPending = new Map();
let controlInflight = 0;
let controlStale = false;
function setOwner(target, owner, quiet) {
  if (!quiet) {
    ownerPending.set(target, (ownerPending.get(target) || 0) + 1);
    cards.get(target)?.setControlBusy(true);
  }
  const run = (controlQueue.get(target) || Promise.resolve()).then(() => sendOwner(target, owner, quiet));
  const tail = run.then(() => {}, () => {});
  controlQueue.set(target, tail);
  tail.then(() => {
    if (controlQueue.get(target) === tail) controlQueue.delete(target);
  });
  return run;
}
async function sendOwner(target, owner, quiet) {
  // A renewal waits behind a Hand back and is dropped once the hold is gone.
  if (quiet && (ownerPending.get(target) || !holds.has(target))) return false;
  const seq = ++controlSeq;
  controlInflight++;
  try {
    const reply = await withDeadline(REQUEST_TIMEOUT_MS, async (signal) => {
      const res = await authFetch("/control", {
        method: "POST",
        headers: { "Content-Type": "application/json" },
        body: JSON.stringify({ target, owner }),
        ...(signal ? { signal } : {}),
      });
      if (res.status === 404) {
        activity.control = false;
        renderPresence();
        throw new Error("This runner can't pause agents on a device. Update mobile-runner to use Take over.");
      }
      if (!res.ok) throw new Error(await res.text());
      return res.json();
    });
    if (seq === controlSeq) {
      // Reads that started before this reply are older than it.
      controlSeq++;
      applyHeld(reply.held, controlSeq);
    } else controlStale = true;
    if (!quiet) {
      const c = cards.get(target);
      const name = c ? displayName(c) : target;
      announce(owner === "human"
        ? "You are in control of " + name + ". Agents are paused on it."
        : "Handed " + name + " back. Agents can use it again.");
    }
    return true;
  } catch (err) {
    // Whether the runner applied a request that timed out is unknown:
    // its own list is read again once the requests settle.
    if (err?.timeout) controlStale = true;
    if (!quiet) notify(String(err?.message || err), true);
    return false;
  } finally {
    controlInflight--;
    if (!quiet) {
      const left = (ownerPending.get(target) || 1) - 1;
      if (left) ownerPending.set(target, left);
      else {
        ownerPending.delete(target);
        cards.get(target)?.setControlBusy(false);
      }
    }
    // An older reply was skipped: the runner's own list wins.
    if (!controlInflight && controlStale) {
      controlStale = false;
      readControl();
    }
  }
}
function noteHumanInput(target) {
  const hold = holds.get(target);
  if (!hold || !hold.expires || hold.renewing || !canControl() || ownerPending.get(target)) return;
  if (hold.expires - serverNow() > HOLD_RENEW_MS) return;
  hold.renewing = true;
  setOwner(target, "human", true).finally(() => {
    hold.renewing = false;
  });
}
function holdLeft(hold) {
  if (!hold?.expires) return "";
  const min = Math.max(1, Math.round((hold.expires - serverNow()) / 60000));
  return "Agents can use it again in " + (min === 1 ? "1 minute" : min + " minutes") + ", or when you hand it back.";
}
