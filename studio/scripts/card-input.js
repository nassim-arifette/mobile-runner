function attachCardInput(c, {
  view, cmd, interact, isAndroid, isX86sim, androidTv, television, wear, watch, vision,
}) {
  const { el, target } = c;
  const { img, screenWrap } = view;
  const ripple = (e) => {
    const r = screenWrap.getBoundingClientRect();
    const dot = document.createElement("span");
    dot.className = "ripple";
    dot.style.left = e.clientX - r.left + "px";
    dot.style.top = e.clientY - r.top + "px";
    screenWrap.append(dot);
    setTimeout(() => dot.remove(), 440);
  };
  const point = (e, r = img.getBoundingClientRect()) => {
    return [
      Math.min(
        view.width - 1,
        Math.max(
          0,
          Math.floor(((e.clientX - r.left) * view.width) / r.width),
        ),
      ),
      Math.min(
        view.height - 1,
        Math.max(
          0,
          Math.floor(
            ((e.clientY - r.top) * view.height) / r.height,
          ),
        ),
      ),
    ];
  };
  img.onpointerdown = (e) => {
    if (!view.width || !view.height) return;
    // The focus shows the typing hint, which moves this screen up under the
    // pointer. Read the whole gesture where the person saw the screen.
    const frame = img.getBoundingClientRect();
    const start = point(e, frame);
    ripple(e);
    el.focus({ preventScroll: true });
    img.setPointerCapture(e.pointerId);
    c.drag = [...start, Date.now(), frame];
  };
  img.onpointercancel = () => {
    c.drag = null;
  };
  const appleInput = (tool, args) => interact("x86sim_action", { tool, arguments: args });
  const androidInput = (action, value) => interact("android_action", { action, value });
  const direction = (key) => isAndroid
    ? androidInput("key", "DPAD_" + key.toUpperCase())
    : appleInput("key", { key, after: "none" });
  const tvButton = (key) => androidTv
    ? androidInput("key", { Enter: "DPAD_CENTER", Backspace: "BACK", " ": "MEDIA_PLAY_PAUSE" }[key])
    : appleInput("sim_button", { name: { Enter: "select", Backspace: "menu", " ": "playpause" }[key] });
  if (watch || vision || television || wear || androidTv) {
    let wheeling = false;
    img.onwheel = async (e) => {
      if (e.ctrlKey || !e.deltaY || c.testing) return;
      e.preventDefault();
      if (wheeling) return;
      wheeling = true;
      try {
        if (wear) await androidInput("rotary", e.deltaY > 0 ? "-1" : "1");
        else if (television || androidTv) await direction(e.deltaY > 0 ? "down" : "up");
        else await appleInput("sim_crown", { delta: Math.sign(e.deltaY) * 120, steps: 1 });
      } finally {
        wheeling = false;
      }
    };
  }
  img.onpointerup = async (e) => {
    if (!c.drag) return;
    const [x, y, t, frame] = c.drag;
    const [to_x, to_y] = point(e, frame);
    c.drag = null;
    const tap = Math.hypot(x - to_x, y - to_y) < 6;
    if (television || androidTv) {
      if (tap) return tvButton("Enter");
      return direction(Math.abs(to_x - x) > Math.abs(to_y - y)
        ? (to_x > x ? "right" : "left") : (to_y > y ? "down" : "up"));
    }
    if (vision) {
      // Only click after the gaze position has been acknowledged.
      const { width, height } = view;
      const pointer = (args) => cmd("x86sim_action", { tool: "sim_pointer", arguments: args });
      const at = (px, py) => pointer({ action: "at", x: px / width, y: py / height });
      if (!(await at(x, y))) return;
      if (tap) return appleInput("sim_pointer", { action: "click" });
      if (!(await pointer({ action: "down" }))) return;
      try {
        await at(to_x, to_y);
      } finally {
        await appleInput("sim_pointer", { action: "up" });
      }
      return;
    }
    if (tap) await interact("tap", { x, y });
    else
      await interact("swipe", {
        x,
        y,
        to_x,
        to_y,
        duration_ms: Math.min(3000, Math.max(50, Date.now() - t)),
      });
  };
  el.onkeydown = async (e) => {
    if (e.target === el && !e.metaKey && !e.ctrlKey && !e.altKey) {
      // Escape leaves the device; F2 renames it. Neither reaches the device.
      if (e.key === "Escape") {
        el.blur?.();
        return;
      }
      if (e.key === "F2") {
        e.preventDefault();
        startRename(target, "card");
        return;
      }
    }
    if (
      e.target !== el ||
      (!isAndroid && !isX86sim) ||
      e.metaKey ||
      e.ctrlKey ||
      e.altKey ||
      // A running test owns the device until it finishes.
      c.testing
    )
      return;
    if ((isAndroid || television) && ["ArrowUp", "ArrowLeft", "ArrowRight", "ArrowDown"].includes(e.key)) {
      e.preventDefault();
      await direction(e.key.slice(5).toLowerCase());
    } else if ((androidTv || television) && ["Enter", "Backspace", " "].includes(e.key)) {
      e.preventDefault();
      await tvButton(e.key);
    } else if (e.key === "Enter") {
      e.preventDefault();
      await interact("press_key", { key: "enter" });
    } else if (e.key === "Backspace") {
      e.preventDefault();
      await interact("press_key", { key: "backspace" });
    } else if (
      e.key.length === 1 &&
      e.key.charCodeAt(0) >= 32 &&
      (isX86sim || e.key.charCodeAt(0) <= 126)
    ) {
      e.preventDefault();
      await interact("type_text", { text: e.key });
    }
  };
  return point;
}
