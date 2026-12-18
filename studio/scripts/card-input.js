function attachCardInput(c, { view, interact, isAndroid, isX86sim }) {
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
  const point = (e) => {
    const r = img.getBoundingClientRect();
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
    el.focus();
    img.setPointerCapture(e.pointerId);
    c.drag = [...point(e), Date.now()];
    ripple(e);
  };
  img.onpointercancel = () => {
    c.drag = null;
  };
  img.onpointerup = async (e) => {
    if (!c.drag) return;
    const [x, y, t] = c.drag;
    const [to_x, to_y] = point(e);
    c.drag = null;
    if (Math.hypot(x - to_x, y - to_y) < 6) await interact("tap", { x, y });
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
    if (e.key === "Enter") {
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
