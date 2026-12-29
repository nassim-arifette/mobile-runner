async function refresh(frames) {
  if (syncing || linkExpired) return;
  syncing = true;
  try {
    const seq = controlSeq;
    const awakeSeq = keepAwake.seq;
    const sessions = JSON.parse(await call("sessions"));
    showFarmProgress(sessions);
    const active = new Set(sessions.map((s) => s.target));
    sessionTargets = active;
    let changed = false;
    let stateChanged = false;
    for (const [key, c] of cards) {
      if (!active.has(key)) {
        c.dispose();
        cards.delete(key);
        changed = true;
      }
    }
    for (const s of sessions) {
      let c = cards.get(s.target);
      if (s.engine === "Busy" || s.farm_reserved) {
        if (s.progress) noteProgress(s.target, s.progress);
        // A run_matrix (ours or an agent's) or another long call holds it.
        if (c) c.runnerBusy = true;
        // That call woke it. An agent can call without a gap in between.
        if (c?.sleeping && s.sleeping === false) {
          c.setPaused(false);
          c.requestPreview();
          stateChanged = true;
        }
        continue;
      }
      if (
        c &&
        (c.engine !== s.engine ||
          c.profile !== s.profile ||
          c.disposable !== (s.engine === "vphone" && s.disposable === true) ||
          c.serial !== (s.serial || null) ||
          c.detail !== (s.detail || "") ||
          // C06: another session took the name; its stop does something else.
          c.attached !== (s.engine === "Android" && s.attached === true) ||
          // Re-review F01: another session took the name.
          c.session !== sessionOf(s))
      ) {
        c.dispose();
        cards.delete(s.target);
        c = null;
      }
      if (!c) {
        c = createCard(s);
        cards.set(s.target, c);
        changed = true;
      } else if (c.setPaused && !!s.paused !== c.paused) {
        c.setPaused(!!s.paused);
        stateChanged = true;
        if (!c.paused) c.requestPreview();
      }
      c.runnerBusy = false;
      // I2-3: paused by the idle monitor (sleeping) or on purpose (paused).
      const sleeping = !!s.paused && s.sleeping === true;
      if (c.setSleep && !!c.sleeping !== sleeping) {
        c.setSleep(sleeping);
        stateChanged = true;
      }
      if (c.setScreenReady && c.screenReady !== !!s.screen_ready)
        c.setScreenReady(!!s.screen_ready);
      if (!c.paused && frames) c.shot();
    }
    sessionsLoaded = true;
    busyTargets = new Set(sessions.filter((s) => s.engine === "Busy" && !cards.has(s.target)).map((s) => s.target));
    // Manual control as the runner sees it (held_by_human), every poll.
    applySessionHolds(sessions, seq);
    // Keep awake as the runner sees it (keep_awake), every poll.
    applyKeepAwake(sessions, awakeSeq);
    showIdleRefusal(sessions);
    for (const c of cards.values()) c.syncOthers?.();
    if (renaming?.target && !cards.has(renaming.target)) renaming.finish(false);
    if (selectedTarget && !cards.has(selectedTarget)) selectedTarget = null;
    if (changed) {
      syncPerfCard();
      pruneSessionNames();
      // C25: an old folder-name entry fits only while one known VM has
      // that folder name, so iPhone VM names follow the cards present.
      for (const c of cards.values()) if (c.engine === "vphone") c.updateName();
      applyLayout();
      renderCatalog();
    } else if (stateChanged) renderCatalog();
    // A started device replaces its tile once its card exists.
    for (const t of [...pendingTiles.values()])
      if (t.state === "connected" && (cards.has(t.target) || ++t.waits > 5)) dismissTile(t);
    if (changed && pendingTiles.size) renderPending();
    // C34: an agent's boot or a Busy session has a tile, so no empty state either.
    $("empty").hidden = cards.size > 0 || pendingTiles.size > 0 || foreignTiles.size > 0;
    $("grid").hidden = cards.size === 0;
    if (changed && $("mcpDialog").open) renderMcpDevices();
    if (changed) renderSmoke();
    // Devices that start or stop while the test form is open; choices are kept.
    if (changed && $("matrixDialog").open && !matrixBusy && testView === "form") {
      buildTargetList("live");
      updateMatrixFields();
    }
    $("app").classList.toggle("no-devices", !cards.size);
    syncForeignStarts();
    $("shotAll").disabled = !cards.size;
    refreshFarmEntry();
  } catch (err) {
    notify(err, true);
  } finally {
    syncing = false;
  }
}
function setPolling() {
  for (const c of cards.values()) c.schedule();
}
document.addEventListener("visibilitychange", () => {
  setPolling();
  if (!document.hidden) refresh(false);
});
setInterval(() => {
  if (!document.hidden && !linkExpired) refresh(false);
}, 2000);
$("fps").onchange = () => {
  setPref("fps", Number($("fps").value));
  setPolling();
};
$("shotAll").onclick = () => refresh(true);
renderBackendFields();
// Pasting the full Studio link into this tab only changes the fragment,
// which reloads nothing. A new valid token reloads the page, which then
// reads it into memory as on any load.
globalThis.addEventListener?.("hashchange", () => {
  const next = location.hash.slice(1);
  if (/^[0-9a-f]{48}$/i.test(next) && (linkExpired || next.toLowerCase() !== token.toLowerCase())) location.reload();
});
if (linkExpired) {
  // No valid token in the link: nothing is asked of the runner.
  prefs.ready = true;
  applyPrefs();
  expireLink();
} else {
  loadPrefs();
  scanDevices();
  refresh(false);
  pollActivity();
}
