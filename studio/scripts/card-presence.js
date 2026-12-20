function attachCardPresence(c, { view, takeAction, backAction }) {
  const { el, target } = c;
  const { screenWrap } = view;
  // I2-2: agent presence and manual control, both from the runner. The
  // banner names the agent and its call (with Take over); the strip says
  // the person holds the device (with Hand back). They take the ID
  // line's place, and a violet ring marks the screen an agent is using.
  const banner = el.querySelector(".agent-banner"),
    strip = el.querySelector(".held-strip"),
    takeBtn = banner.querySelector(".take-over"),
    backBtn = strip.querySelector(".hand-back");
  banner.hidden = strip.hidden = true;
  banner.querySelector(".presence-id").textContent = target;
  banner.id = "presence" + ++cardSeq;
  strip.id = "presence" + ++cardSeq;
  // SEC-A11Y-01: while a request runs the buttons say aria-disabled and
  // ignore clicks, so the focused one keeps focus (disabled would drop it).
  c.controlBusy = false;
  takeBtn.onclick = (e) => {
    e?.stopPropagation();
    if (c.controlBusy) return;
    return setOwner(target, "human");
  };
  backBtn.onclick = (e) => {
    e?.stopPropagation();
    if (c.controlBusy) return;
    return setOwner(target, "agent");
  };
  c.agent = null;
  c.held = null;
  c.setControlBusy = (busy) => {
    c.controlBusy = busy;
    takeBtn.setAttribute("aria-disabled", String(busy));
    backBtn.setAttribute("aria-disabled", String(busy));
    takeAction.disabled = backAction.disabled = busy;
  };
  // R2-10: what the strip says about a refused call: whose, and what kind.
  const BLOCKED_NOUNS = {
    tap: "tap", tap_element: "tap", tap_and_observe: "tap", swipe: "swipe", scroll_until: "scroll", type_text: "typing",
    press_key: "key press", wait_for: "wait", install: "install", reload_app: "reload", launch: "launch",
    run_matrix: "test", screenshot: "screenshot", snapshot: "screen read", source: "screen read",
  };
  // agent: agentOn(target); hold: the runner's hold or null; blocked: a
  // refused agent call of the last few seconds.
  c.setPresence = (agent, hold, blocked) => {
    if (view.disposed) return;
    // SEC-A11Y-01: focus on Take over or Hand back follows the control
    // that replaces it, instead of falling to the page.
    const active = document.activeElement;
    const had = !!active && (!!banner.contains?.(active) || !!strip.contains?.(active));
    c.agent = hold ? null : agent;
    c.held = hold;
    const control = canControl();
    el.classList.toggle("agent-on", !!c.agent);
    el.classList.toggle("agent-live", !!c.agent?.running);
    el.classList.toggle("held", !!hold);
    if (hold) el.dataset.held = "true";
    else delete el.dataset.held;
    banner.hidden = !c.agent;
    strip.hidden = !hold;
    if (c.agent) {
      const who = actorName(c.agent.actor);
      const what = displayQuotes(c.agent.summary || c.agent.tool);
      banner.querySelector(".presence-who").textContent = who;
      // Read aloud between the two; the eye gets a dot instead.
      banner.querySelector(".presence-verb").textContent = c.agent.running ? " is using this device: " : " just used this device: ";
      banner.querySelector(".presence-what").textContent = what;
      banner.title = target + " · " + who + (c.agent.running ? " is using this device: " : " just used this device: ") + what;
      takeBtn.hidden = !control;
      takeBtn.title = "Pause agents on this device and use it yourself";
    }
    strip.classList.toggle("blocked", !!(hold && blocked));
    if (hold) {
      const waiting = agent?.running ? agent : null;
      const noun = blocked ? (Object.hasOwn(BLOCKED_NOUNS, blocked.tool) ? BLOCKED_NOUNS[blocked.tool] : "call") : "";
      strip.querySelector(".presence-who").textContent = "You have control";
      strip.querySelector(".presence-what").textContent = blocked
        ? actorName(blocked.actor) + "’s " + noun + " was blocked"
        : waiting ? "Waiting for " + actorName(waiting.actor) + " to finish" : "agents paused here";
      strip.title = (blocked
        ? "Blocked " + actorName(blocked.actor) + ": " + displayQuotes(blocked.summary || blocked.tool) + ". "
        : waiting
          ? actorName(waiting.actor) + " is finishing: " + displayQuotes(waiting.summary || waiting.tool) + ". Your taps wait until it ends. "
          : "") + holdLeft(hold);
      backBtn.hidden = !control;
    }
    takeAction.hidden = !control || !!hold;
    backAction.hidden = !control || !hold;
    // SEC-A11Y-03: the card's description is the visible presence line.
    el.setAttribute("aria-describedby", [!banner.hidden ? banner.id : "", !strip.hidden ? strip.id : "",
      el.querySelector(".type-hint").id || ""].filter(Boolean).join(" "));
    if (had) {
      const to = !strip.hidden && !backBtn.hidden ? backBtn
        : !banner.hidden && !takeBtn.hidden ? takeBtn
          : el.querySelector(".id-chip");
      if (!to.contains?.(document.activeElement)) to.focus({ preventScroll: true });
    }
  };
  // The ghost cursor: where an agent's tap or swipe landed, for about a
  // second (a still marker with reduced motion). Same native pixels as
  // Studio's own taps, so it lands where the agent aimed.
  c.ghost = (e) => {
    if (view.disposed || !view.width || !view.height) return;
    const w = Math.round(view.width),
      h = Math.round(view.height);
    const nodes = [];
    const mark = (x, y, end) => {
      const [left, top] = ghostPoint(x, y, w, h);
      const ghost = document.createElement("span");
      ghost.className = "agent-ghost" + (end ? " end" : "") + (left > 62 ? " flip" : "");
      ghost.dataset.ghost = e.tool;
      ghost.setAttribute("aria-hidden", "true");
      ghost.style.setProperty("--x", left + "%");
      ghost.style.setProperty("--y", top + "%");
      const ring = document.createElement("span");
      ring.className = "ghost-ring";
      ghost.append(ring);
      if (!end) {
        const tag = document.createElement("span");
        tag.className = "ghost-tag";
        tag.textContent = actorName(e.actor);
        ghost.append(tag);
      }
      nodes.push(ghost);
    };
    if (e.x2 !== null && e.y2 !== null) {
      // Every value is a checked integer: the trail is drawn in native pixels.
      const trail = document.createElement("span");
      trail.className = "agent-ghost ghost-trail";
      trail.dataset.ghost = e.tool;
      trail.setAttribute("aria-hidden", "true");
      const line = 'x1="' + e.x + '" y1="' + e.y + '" x2="' + e.x2 + '" y2="' + e.y2 + '"';
      trail.innerHTML = '<svg viewBox="0 0 ' + w + " " + h + '" preserveAspectRatio="none"><line class="halo" ' + line +
        "/><line " + line + "/></svg>";
      nodes.push(trail);
      mark(e.x2, e.y2, true);
    }
    mark(e.x, e.y, false);
    for (const node of nodes) screenWrap.append(node);
    setTimeout(() => {
      for (const node of nodes) node.remove();
    }, reducedMotion.matches ? 1400 : 1050);
  };
  c.setPresence(
    agentFeatures() ? agentOn(target) : null,
    activity.supported === false ? null : holds.get(target) || null,
    null,
  );
}
