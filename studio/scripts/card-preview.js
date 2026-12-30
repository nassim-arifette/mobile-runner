// The tab scheduler in previews.js budgets concurrent requests. Each card
// owns its frame tag, adaptive delay and at most one displayed object URL.
const FRESH_MS = 1500;
function farmThumbnail(target) {
  return Number($("fps").value) === SELECTED_FIRST_REFRESH && cards.size > 1 && target !== currentTarget();
}

async function fetchCardPreview(c, view, previous) {
  const { el, target } = c;
  const thumbnail = farmThumbnail(target);
  const pixels = (view.img.clientWidth || view.viewport.clientWidth) * Math.min(devicePixelRatio, 2);
  const res = await authFetch("/preview", {
    method: "POST",
    headers: { "Content-Type": "application/json" },
    body: JSON.stringify({
      target,
      previous,
      // In a grid, live previews only keep the focused device awake.
      live: Number($("fps").value) > 0 &&
        (cards.size <= 1 || el === document.activeElement || !!el.contains?.(document.activeElement)),
      thumbnail: thumbnail || undefined,
      max_width: Math.min(thumbnail ? 192 : 8192, Math.max(64, Math.ceil(pixels / 64) * 64)),
    }),
  });
  if (!res.ok) throw new Error(await res.text());
  if (res.status === 204) return null;
  return {
    blob: await res.blob(),
    tag: res.headers.get("X-Mobile-Frame"),
    width: Number(res.headers.get("X-Mobile-Width")),
    height: Number(res.headers.get("X-Mobile-Height")),
  };
}

function attachCardPreview(c, { view, setNote, updateHeading, hasCommands }) {
  const { target } = c;
  const { img, viewport, note } = view;
  let previous = null;
  let generation = 0;
  let capturing = false;
  let visible = false;
  let releaseTimer = null;
  let manualFrame = false;
  let initial = true;
  let manual = false;
  let feedback = false;
  let delay = 0;
  let freshUntil = 0;
  let lastRequest = 0;
  let shotFails = 0;
  const observer = new IntersectionObserver((entries) => {
    visible = entries[entries.length - 1].isIntersecting;
    c.schedule();
  });
  c.schedule = () => {
    scheduleRelease();
    previews.delete(capture);
    if (view.disposed || capturing || hasCommands() || !c.screenReady || linkExpired) return;
    const ms = Number($("fps").value);
    // The runner keeps the last screen of a sleeping device. Ask for it once.
    const kept = c.sleeping && initial && !c.url;
    if (!manual && (!visible || document.hidden || (c.paused && !kept) || (!ms && !initial))) return;
    const priority = manual || feedback;
    const adaptive = !priority && ms < 0;
    const fresh = adaptive && performance.now() < freshUntil;
    let interval = adaptive ? delay : ms;
    if (adaptive && !fresh) {
      if (farmThumbnail(target)) interval = Math.max(2000, interval);
      if (layout === "spotlight" && heroTarget !== target) interval = Math.max(1000, interval);
    }
    if (note.dataset.failedShot) interval = Math.max(interval, 3000);
    const due = manual || initial ? 0 : lastRequest + interval;
    previews.set(capture, { due, adaptive, priority, fresh });
    wakePreviews(due);
  };
  observer.observe(viewport);
  c.requestPreview = () => {
    initial = true;
    c.schedule();
  };
  // An agent's call on this device just ended. In the adaptive modes a card
  // that had slowed down looks at once, then again soon: an app can draw a
  // little after the call.
  c.screenChanged = () => {
    freshUntil = performance.now() + FRESH_MS;
    delay = 0;
    c.schedule();
  };
  c.shot = () => {
    if (!c.screenReady) return refresh(false);
    manual = true;
    c.schedule();
  };
  function resume() {
    if (!c.paused || !c.setPaused) return;
    c.setPaused(false);
    renderCatalog();
  }
  // Input already woke the device. Keep the low-cost preview and frame tag,
  // reserving native screenshots for the explicit camera action.
  function redraw() {
    if (view.disposed) return;
    resume();
    feedback = true;
    delay = 0;
    c.requestPreview();
  }
  function cancelPriority() {
    manual = feedback = false;
  }
  // A long grid can otherwise keep a decoded image and a Blob URL for
  // every card the user has ever scrolled past. Keep brief scrolls cheap.
  function scheduleRelease() {
    if (visible || view.disposed || !c.url || manualFrame || manual || capturing ||
        c.paused || cards.size < 2 || !Number($("fps").value)) {
      cancelRelease();
    } else if (releaseTimer === null) {
      releaseTimer = setTimeout(() => {
        releaseTimer = null;
        if (cards.size < 2) return;
        clearFrame();
        initial = true;
        delay = 0;
      }, 5000);
    }
  }
  function cancelRelease() {
    if (releaseTimer !== null) clearTimeout(releaseTimer);
    releaseTimer = null;
  }
  function clearFrame() {
    cancelRelease();
    manualFrame = false;
    // An isim app can be replaced while its last request is still in flight.
    generation++;
    previous = null;
    cancelPriority();
    img.onload = img.onerror = null;
    img.removeAttribute("src");
    img.hidden = true;
    if (c.url) URL.revokeObjectURL(c.url);
    c.url = null;
  }
  function dispose() {
    previews.delete(capture);
    observer.disconnect();
    clearFrame();
  }
  function display({ blob, tag, width, height }) {
    previous = tag;
    // Thumbnails can be smaller than the guest screen. Touches and the
    // resolution label always use the guest's pixel grid.
    img.onload = () => {
      const w = width || img.naturalWidth;
      const h = height || img.naturalHeight;
      if (w === view.width && h === view.height) return;
      view.width = w;
      view.height = h;
      viewport.style.setProperty("--ratio", w / h);
      updateHeading();
      c.onInteract?.();
    };
    img.onerror = () => {
      previous = null;
      setNote("The last screenshot could not be shown", true);
      note.dataset.failedShot = "true";
      c.schedule();
    };
    if (c.url) URL.revokeObjectURL(c.url);
    c.url = URL.createObjectURL(blob);
    img.src = c.url;
    img.hidden = false;
  }
  async function capture() {
    const current = generation;
    const native = manual;
    cancelPriority();
    initial = false;
    capturing = true;
    lastRequest = performance.now();
    try {
      const frame = native
        ? { blob: await call("screenshot", { target }), tag: null }
        : await fetchCardPreview(c, view, previous);
      if (current !== generation) return;
      if (frame) {
        if (native) resume();
        delay = Math.max(c.engine === "Android" ? 220 : 160, performance.now() - lastRequest + 60);
        manualFrame = native;
        display(frame);
      } else {
        delay = Math.min(3200, Math.max(320, delay * 2));
      }
      shotFails = 0;
      if (note.dataset.failedShot) setNote("");
    } catch (err) {
      if (current !== generation) return;
      delay = 3200;
      const shown = captureNote(err.message, ++shotFails);
      setNote(shown.text, !shown.quiet, shown.quiet, err.message);
      note.dataset.failedShot = "true";
    } finally {
      capturing = false;
      c.schedule();
    }
  }
  return { redraw, cancelPriority, clearFrame, dispose };
}
