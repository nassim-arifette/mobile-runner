let cardSeq = 0;
function createCard({ target, engine, detail, serial, profile, paused, screen_ready, disposable, attached, session }) {
  const el = document.createElement("article");
  el.className = "card";
  el.tabIndex = 0;
  const isAndroid = engine === "Android";
  const isIsim = engine === "isim";
  const isX86sim = engine === "x86Sim";
  const isModernIos = engine === "vphone" || engine === "Appium" || isX86sim;
  el.innerHTML = `
    <div class="drop-veil">Drop an .apk or .ipa to install</div>
    <div class="card-head">
      <div class="card-meta">
        <div class="card-titlebar"><h3 class="card-title"><span class="dot"></span><span class="card-name" title="Double-click to rename"></span></h3><span class="awake-mark" title="Kept awake · Studio won't pause it when idle" hidden>${ICONS.awake}<span class="sr-only">Kept awake</span></span><button type="button" class="card-result" hidden></button></div>
        <div class="card-sub">
          <button type="button" class="id-chip" title="Copy agent ID"><span class="id-text"></span>${ICONS.copy}</button>
          <span class="model"></span><span class="spec-tag"></span>
        </div>
        <div class="presence agent-banner" data-agent-banner hidden><span class="presence-dot" aria-hidden="true"></span><code class="presence-id"></code><span class="presence-text"><span class="presence-who"></span><span class="presence-verb sr-only"></span><span class="presence-what"></span></span><button type="button" class="presence-btn take-over" data-action="take-over">Take over</button></div>
        <div class="presence held-strip" hidden>${ICONS.hand}<span class="presence-text"><span class="presence-who">You are in control</span><span class="presence-what"></span></span><button type="button" class="presence-btn hand-back" data-action="hand-back">Hand back</button></div>
      </div>
    </div>
    <div class="viewport">
      <div class="bezel">
        <div class="screen-wrap">
          <img alt="Device screen" draggable="false" decoding="async" hidden/>
          <span class="screen-state" hidden>${ICONS.moon}<span class="screen-state-text">Paused</span><span class="screen-state-note" hidden>Wakes on your next action</span></span>
        </div>
      </div>
    </div>
    <div class="card-tools"><div class="action-list" hidden></div></div>
    <div class="type-hint">${ICONS.keyboard}<span></span></div>
    <div class="test-wait" aria-hidden="true"><span>Waiting for test…</span></div>
    <div class="card-note" role="status"></div>
    <pre class="card-drawer" hidden></pre>`;
  const img = el.querySelector("img"),
    viewport = el.querySelector(".viewport"),
    bezel = el.querySelector(".bezel"),
    screenWrap = el.querySelector(".screen-wrap");
  bezel.classList.add("framed");
  bezel.classList.toggle("android", isAndroid);
  img.alt = target + " screen";
  // Files this device installs when dropped: an .apk on Android, an .ipa
  // on an iPhone VM. A file drag over the page lights these cards up.
  const accepts = isAndroid ? "apk" : engine === "vphone" ? "ipa" : "";
  if (accepts) el.classList.add("accepts-" + accepts);
  el.querySelector(".drop-veil").textContent = accepts ? "Drop an ." + accepts + " to install" : "";
  let screenWidth = 0;
  let screenHeight = 0;
  const menu = el.querySelector(".action-list");
  // Menu groups are separated by a rule on their first item (.sep);
  // the list itself only ever contains buttons.
  // Review 2 (R2-05): a group may be named; its first item shows the name
  // as a small label (CSS from data-group). Palette-only actions (paletteOnly)
  // are listed by the command palette but never appended to the menu.
  let newGroup = false;
  let groupName = "";
  function menuGroup(name) {
    newGroup = true;
    groupName = name || "";
  }
  function addAction(icon, label, handler, extraClass, paletteOnly) {
    const sep = !paletteOnly && newGroup && menu.children.length ? "sep" : "";
    const named = !paletteOnly && newGroup && groupName ? "grp" : "";
    if (!paletteOnly) newGroup = false;
    const button = iconBtn(icon, label, handler, [extraClass, sep, named].filter(Boolean).join(" "));
    if (named) button.dataset.group = groupName;
    button.append(document.createTextNode(label));
    button.setAttribute("role", "menuitem");
    button.tabIndex = -1;
    if (!paletteOnly) menu.append(button);
    const danger = extraClass === "danger";
    c.actions.push({
      id: icon + ":" + label, icon, button, danger, keys: ACTION_KEYS[label] || [],
      rank: danger ? 99 : ACTION_RANK[label] ?? 30 + c.actions.length,
    });
    return button;
  }
  const tools = el.querySelector(".card-tools"),
    note = el.querySelector(".card-note"),
    drawer = el.querySelector(".card-drawer");
  // I2-3: the More menu's "Inspect on screen" (absent on engines without snapshots).
  let hudAction = null;
  const c = {
    target,
    engine,
    detail: detail || "",
    profile,
    disposable: engine === "vphone" && disposable === true,
    screenReady: !isIsim || !!screen_ready,
    paused: !!paused,
    serial: serial || null,
    // C06: the runner says the session attached this Android device.
    attached: isAndroid && attached === true,
    // Re-review F01: the runner's session number. A new device under
    // this name (even one with no serial or profile) has a new one.
    session: sessionOf({ session }),
    el,
    url: null,
    drag: null,
    busy: false,
    framed: true,
    // Toolbar and menu buttons, also listed by the command palette.
    actions: [],
  };
  // A toolbar button; the palette lists it after the menu actions.
  const tool = (icon, title, handler, rank) => {
    const button = iconBtn(icon, title, handler);
    c.actions.push({ id: icon, icon, button, rank: rank ?? ACTION_RANK[title] ?? 70 });
    return button;
  };
  // C20: buttons that change the device are disabled while a test runs
  // (setResult), and the palette says why; cmd() refuses them as well.
  const testLocked = [];
  const lockDuringTest = (button) => {
    const a = c.actions.find((x) => x.button === button);
    if (a) testLocked.push(a);
    return button;
  };
  const specs = c.detail.split(" · ");
  const resolutionSpec = specs.find((s) => /^\d+×\d+$/.test(s));
  if (resolutionSpec) {
    const [w, h] = resolutionSpec.split("×").map(Number);
    if (w && h) {
      // Lets the grid size tiles before the first frame arrives.
      c.ratioHint = w / h;
      viewport.style.setProperty("--ratio", w / h);
    }
  }
  const iphone = /^iphone-\d+$/.test(target) ? "iPhone" : target;
  const model = isAndroid ? specs[0] || "" : "";
  const os = (
    specs.find((s) => /^(Android|iOS|tvOS|visionOS|watchOS|iPadOS)/.test(s)) ||
    (isAndroid ? "Android" : "iOS")
  ).split(" (")[0];
  const androidFamily = isAndroid && discovered.avdDetails?.[profile]?.family;
  const androidTv = androidFamily === "TV";
  const wear = androidFamily === "Wear OS";
  const television = isX86sim && os.startsWith("tvOS");
  const watch = isX86sim && os.startsWith("watchOS");
  const vision = isX86sim && os.startsWith("visionOS");
  if (television || vision || androidTv || androidFamily === "Desktop")
    bezel.style.setProperty("--r-screen", "4px");
  if (watch || wear) bezel.style.setProperty("--r-screen", "20%");
  c.version =
    isAndroid || engine === "vphone" || /\d/.test(os)
      ? os
      : isX86sim ? "Simulator" : isIsim ? "Compatibility" : engine === "Appium" ? "Appium" : os;
  c.platform = isIsim
    ? "isim · source compatibility"
    : isX86sim ? os + " · x86Sim" : engine === "Appium" ? os + " · Appium" : os;
  if (c.disposable) c.platform += " · Temporary";
  c.label = c.platform;
  c.defaultName = () =>
    isAndroid
      ? model || target
      : engine === "vphone"
        ? profile
          ? discovered.vms.find((vm) => vm.path === profile)?.name || baseName(profile)
          : iphone
        : isX86sim
          ? profile || iphone
          : isIsim ? ISIM_PRESETS[profile] || profile || target : iphone;
  // Two live sessions of one identity (for example read-only copies of
  // an AVD) must not share a name, so the later one is session-scoped.
  c.nameKey = nameKeyFor({ target, engine, profile, serial, disposable });
  for (const other of cards.values())
    if (other.target !== target && other.nameKey === c.nameKey)
      c.nameKey = "session:" + target + "@" + engine;
  const usbSerial = !!serial && !/^emulator-\d+$/.test(serial);
  // C06: sessions "attached": true (BACKEND-API.md, review fixes 2, section 9)
  // says this session attached the device (USB, or an emulator started
  // elsewhere), so stop only disconnects it. The runner is the only source:
  // the page is served by the binary that answers sessions, and a guess
  // kept by the page (a name it once tried to attach) could label a
  // started emulator "Disconnect device" while stop kills it.
  c.stopLabel = c.disposable
    ? "Stop and discard copy"
    : isAndroid
      ? usbSerial || c.attached ? "Disconnect device" : "Stop emulator"
      : engine === "vphone" || engine === "Appium"
        ? "Disconnect device"
        : isX86sim ? "Stop simulator" : isIsim ? "Stop session" : "Stop";
  el.classList.toggle("typing", isAndroid || isX86sim);
  el.setAttribute("aria-roledescription", "device");
  if (isAndroid || isX86sim) {
    const typeHint = el.querySelector(".type-hint");
    typeHint.id = "typeHint" + ++cardSeq;
    el.setAttribute("aria-describedby", typeHint.id);
  }
  function updateHeading() {
    el.classList.toggle("paused", c.paused);
    el.querySelector(".model").textContent = c.platform;
    el.querySelector(".model").title = c.platform;
    const resolution = screenWidth
      ? screenWidth + "×" + screenHeight
      : resolutionSpec;
    el.querySelector(".spec-tag").textContent = resolution || "";
    el.querySelector(".card-head").title = [target, c.detail, serial, c.disposable ? "Temporary copy" : ""]
      .filter(Boolean)
      .join(" · ");
  }
  c.updateName = () => {
    const name = displayName(c);
    if (perf.target === target) {
      $("perfDevice").textContent = name;
      $("perfDevice").title = name;
    }
    const title = el.querySelector(".card-name");
    title.textContent = name;
    title.setAttribute("dir", "auto");
    title.title = name + " · double-click to rename";
    el.setAttribute("aria-label", name + " · agent ID " + target + (c.disposable ? " · temporary copy" : ""));
    el.querySelector(".type-hint span").textContent =
      "Typing into " + name + " · Esc to stop";
  };
  el.querySelector(".card-name").ondblclick = () => startRename(target, "card");
  // Test badge: Testing, Passed or Failed · step N. It opens the run's result.
  const result = el.querySelector(".card-result");
  c.testing = false;
  const testWait = el.querySelector(".test-wait").querySelector("span");
  c.setResult = (state, text, detail) => {
    result.hidden = !state;
    result.className = "card-result" + (state ? " " + state : "");
    result.textContent = state ? text : "";
    result.title = state === "running" ? (detail ? detail + ". " : "") + "A test is running on this device." : state ? "Show the test result" : "";
    const was = c.testing;
    c.testing = state === "running";
    el.classList.toggle("testing", c.testing);
    for (const a of testLocked) {
      a.button.disabled = c.testing;
      a.why = c.testing ? "A test is running on this device" : undefined;
    }
    testWait.textContent = c.testing && detail ? detail : "Waiting for test…";
    if (c.testing && !was) c.stopInspect?.();
    // The sidebar row's Stop follows (catalogRow).
    if (c.testing !== was && cards.get(target) === c) renderCatalog();
  };
  result.onclick = (e) => {
    e?.stopPropagation();
    openRunFor(target);
  };
  const chip = el.querySelector(".id-chip");
  el.querySelector(".id-text").textContent = target;
  chip.setAttribute("aria-label", "Copy agent ID " + target);
  chip.title = "Copy agent ID " + target;
  c.copyId = () => chip.onclick();
  chip.onclick = async (e) => {
    e?.stopPropagation();
    try {
      await navigator.clipboard.writeText(target);
      chip.classList.add("copied");
      clearTimeout(chip.copiedTimer);
      chip.copiedTimer = setTimeout(() => chip.classList.remove("copied"), 1500);
      announce("Agent ID " + target + " copied.");
    } catch {
      setNote("Couldn't copy. The agent ID is " + target + ".", true);
    }
  };
  el.onfocus = () => {
    if (selectedTarget !== target) markSelected(target);
    if (isAndroid || isX86sim)
      announce("Keys now go to " + displayName(c) + ". Press Escape to stop.");
  };
  // F2: on a device that types every key, a click outside its screen (the
  // header, the frame's margin) selects it without typing into it: focus
  // goes to the agent ID chip, as with 1-9, so Shift+R and I stay
  // shortcuts. A click on the screen, or Tab onto the card, still types.
  el.onmousedown = (e) => {
    if (!(isAndroid || isX86sim) || e.button !== 0) return;
    if (e.target?.closest?.(".viewport, button, input, textarea, select, a, [contenteditable], .action-list")) return;
    e.preventDefault();
    if (selectedTarget !== target) markSelected(target);
    const chip = el.querySelector(".id-chip");
    chip?.focus({ preventScroll: true });
    // The agent banner hides the chip: then nothing in a card keeps focus
    // (keys must not go on typing into another device).
    if (document.activeElement && document.activeElement !== chip) document.activeElement.blur?.();
  };
  updateHeading();
  c.updateName();
  let disposed = false;
  // quiet (R2-12): a muted note that stays until the next frame; detail is
  // the runner's raw message, kept in the tooltip.
  const setNote = (msg, isErr, quiet, detail) => {
    if (disposed) return;
    clearTimeout(c.noteTimer);
    delete note.dataset.failedShot;
    if (msg && !quiet && (!isErr || c.url))
      c.noteTimer = setTimeout(() => setNote(""), 6000);
    note.textContent = msg || "";
    note.title = (quiet && detail) || "";
    note.className =
      "card-note" + (msg ? " show" : "") + (isErr ? " err" : "") + (quiet ? " quiet" : "");
  };
  // R2-12: consecutive failed captures; the first few timeouts read calm.
  let shotFails = 0;
  let commands = 0;
  let commandTail = Promise.resolve();
  // C20: a running test owns the device. Commands that change it (keys,
  // taps, installs, reload, pause, stop, uploads) are refused here, for
  // every button, menu item, shortcut and the sidebar alike; reading the
  // screen or the element tree is fine.
  const testBlocked = () => {
    if (!c.testing) return false;
    setNote("A test is running on this device.", true);
    announce("A test is running on " + displayName(c) + ".");
    return true;
  };
  const cmd = (name, args) => {
    if (!READ_ONLY_COMMANDS.has(name) && testBlocked()) return Promise.resolve(null);
    // Keep input ordered per target. Collapse redraws while typing or
    // waiting for an earlier command without blocking any other card.
    commands++;
    previews.delete(capture);
    const result = commandTail.then(async () => {
      try {
        if (disposed) return null;
        return await call(name, { ...(args || {}), target });
      } catch (err) {
        setNote(err.message, true);
        return null;
      } finally {
        commands--;
        c.schedule();
      }
    });
    // Don't retain the last response, which may be a large UI tree.
    commandTail = result.then(() => {});
    return result;
  };
  let previous = null;
  let feedback = false;
  let visible = false;
  let initial = true;
  let manual = false;
  let delay = 0;
  let lastRequest = 0;
  const observer = new IntersectionObserver((entries) => {
    visible = entries[entries.length - 1].isIntersecting;
    c.schedule();
  });
  observer.observe(viewport);
  c.schedule = () => {
    previews.delete(capture);
    if (disposed || c.busy || commands || !c.screenReady || linkExpired) return;
    const ms = Number($("fps").value);
    if (
      !manual &&
      (!visible || document.hidden || c.paused || (!ms && !initial))
    )
      return;
    const priority = manual || feedback;
    const adaptive = !priority && ms < 0;
    let interval = adaptive ? delay : ms;
    if (adaptive && layout === "spotlight" && heroTarget !== target)
      interval = Math.max(1000, interval);
    if (note.dataset.failedShot) interval = Math.max(interval, 3000);
    const due = manual || initial ? 0 : lastRequest + interval;
    previews.set(capture, { due, adaptive, priority });
    wakePreviews(due);
  };
  c.requestPreview = () => {
    initial = true;
    c.schedule();
  };
  // Commands already wake the guest. Keep the low-cost preview path
  // and its frame tag, reserving native screenshots for camera buttons.
  function redraw() {
    if (disposed) return;
    if (c.paused && c.setPaused) {
      c.setPaused(false);
      renderCatalog();
    }
    feedback = true;
    delay = 0;
    c.requestPreview();
  }
  async function interact(name, args) {
    // A held device stays held while the person keeps using it.
    if (holds.has(target)) noteHumanInput(target);
    if (await cmd(name, args)) {
      redraw();
      // The inspector's snapshot no longer matches the screen.
      c.onInteract?.();
    }
  }
  c.shot = () => {
    if (!c.screenReady) return refresh(false);
    manual = true;
    c.schedule();
  };
  c.dispose = () => {
    disposed = true;
    previews.delete(capture);
    observer.disconnect();
    clearTimeout(c.noteTimer);
    img.onload = img.onerror = null;
    img.removeAttribute("src");
    if (c.url) URL.revokeObjectURL(c.url);
    c.el.remove();
  };
  async function capture() {
    const passive = !manual;
    manual = feedback = initial = false;
    c.busy = true;
    lastRequest = performance.now();
    try {
      let blob, width, height;
      if (passive) {
        const pixels =
          (img.clientWidth || viewport.clientWidth) * Math.min(devicePixelRatio, 2);
        const max_width = Math.min(
          8192,
          Math.max(64, Math.ceil(pixels / 64) * 64),
        );
        const res = await authFetch("/preview", {
          method: "POST",
          headers: { "Content-Type": "application/json" },
          body: JSON.stringify({
            target,
            previous,
            // In a grid, live previews only keep the focused device awake.
            live: Number($("fps").value) > 0 &&
              (cards.size <= 1 || el === document.activeElement || !!el.contains?.(document.activeElement)),
            max_width,
          }),
        });
        if (!res.ok) throw new Error(await res.text());
        if (res.status === 204) {
          delay = Math.min(3200, Math.max(320, delay * 2));
          shotFails = 0;
          if (note.dataset.failedShot) setNote("");
          return;
        }
        blob = await res.blob();
        previous = res.headers.get("X-Mobile-Frame");
        width = Number(res.headers.get("X-Mobile-Width"));
        height = Number(res.headers.get("X-Mobile-Height"));
      } else {
        blob = await call("screenshot", { target });
        previous = null;
        if (!disposed && c.paused && c.setPaused) {
          c.setPaused(false);
          renderCatalog();
        }
      }
      if (disposed || !c.screenReady) return;
      delay = Math.max(
        isAndroid ? 220 : 160,
        performance.now() - lastRequest + 60,
      );
      // The thumbnail can be smaller than the guest screen. Touches
      // and the resolution label always use the guest's pixel grid.
      img.onload = () => {
        const w = width || img.naturalWidth;
        const h = height || img.naturalHeight;
        if (w === screenWidth && h === screenHeight) return;
        screenWidth = w;
        screenHeight = h;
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
      shotFails = 0;
      if (note.dataset.failedShot) setNote("");
    } catch (err) {
      delay = 3200;
      const shown = captureNote(err.message, ++shotFails);
      setNote(shown.text, !shown.quiet, shown.quiet, err.message);
      note.dataset.failedShot = "true";
    } finally {
      c.busy = false;
      c.schedule();
    }
  }
  // Controllers read the latest captured dimensions, even after a resize.
  const view = {
    img,
    screenWrap,
    get width() { return screenWidth; },
    get height() { return screenHeight; },
    get disposed() { return disposed; },
  };
  const point = attachCardInput(c, {
    view, cmd, interact, isAndroid, isX86sim, androidTv, television, wear, watch, vision,
  });
  el.ondragover = (e) => {
    const kind = dragKind(e.dataTransfer);
    // A file this device can't install is left to the page, which refuses it.
    if (!accepts || !kind || (kind !== "any" && kind !== accepts)) return;
    e.preventDefault();
    el.classList.add("drop-hover");
  };
  el.ondragleave = () => el.classList.remove("drop-hover");
  // verb: "Drop" or "Choose", for the message about a wrong file.
  async function uploadFile(file, verb) {
    if (testBlocked()) return;
    const ext = (file.name.split(".").pop() || "").toLowerCase();
    if (ext !== accepts) {
      const other = ext === "apk" ? "An .apk installs on Android only. " : ext === "ipa" ? "An .ipa installs on an iPhone VM only. " : "";
      setNote(other + verb + " an ." + accepts + " file to install it on this " + (isAndroid ? "Android device." : "iPhone VM."), true);
      return;
    }
    setNote("Installing " + file.name + "…");
    try {
      const res = await authFetch("/upload", {
        method: "POST",
        // C26: X-Mobile-Target-Uri (BACKEND-API.md, review fixes 2, section 5)
        // carries any target name exactly. X-Mobile-Target is for older
        // runners: a header value holds printable ASCII only, and clients
        // trim its ends, so a name like " pixel-1" never goes there (it
        // could reach "pixel-1").
        headers: {
          "X-Mobile-Target-Uri": encodeURIComponent(target),
          ...(/^[\x21-\x7e](?:[\x20-\x7e]*[\x21-\x7e])?$/.test(target) ? { "X-Mobile-Target": target } : {}),
          "X-Mobile-Ext": ext,
        },
        body: file,
      });
      if (!res.ok) throw new Error(await res.text());
      setNote(file.name + " installed.");
      redraw();
    } catch (err) {
      setNote(err.message, true);
    }
  }
  el.ondrop = async (e) => {
    e.preventDefault();
    el.classList.remove("drop-hover");
    setDragKind("");
    if (!accepts) {
      setNote("Dropping a file installs it on Android and iPhone VM screens only.", true);
      return;
    }
    const file =
      e.dataTransfer && e.dataTransfer.files && e.dataTransfer.files[0];
    if (!file) return;
    await uploadFile(file, "Drop");
  };
  // Reload app installs and launches this device's last build again. The
  // pair comes from an Install from path followed by Launch app, or from
  // the Reload question; saved devices keep it in prefs ("lastApp").
  // sure: false when a new build was installed but not launched yet.
  c.app = null;
  const lastApp = () => {
    if (c.app) return c.app;
    const apps = isRecord(prefs.data.lastApp) ? prefs.data.lastApp : {};
    const saved = apps[c.nameKey];
    if (saved) return { path: saved.path, id: saved.id, sure: true };
    // C25: an entry saved under the VM's folder name alone may be another
    // VM's: it only prefills the Reload question.
    const legacy = engine === "vphone" && profile && !c.disposable ? apps["vphone:" + baseName(profile)] : null;
    return legacy ? { path: legacy.path, id: legacy.id, sure: false } : { path: "", id: "", sure: false };
  };
  const rememberApp = (app) => {
    c.app = app;
    if (app.sure && app.path && app.id) storeLastApp(c.nameKey, app);
  };
  // Toolbar: device navigation, then pause and refresh, then More.
  if (isAndroid) {
    tools.append(
      lockDuringTest(tool("back", "Back", () => interact("press_key", { key: "back" }), 80)),
      lockDuringTest(tool("home", "Home", () => interact("press_key", { key: "home" }), 81)),
      lockDuringTest(tool("recents", "Recents", () => interact("press_key", { key: "recents" }), 82)),
      tool("wrench", "Android controls", () => openAndroidPanel("Controls", c.target), 83),
    );
  } else if (isModernIos) {
    tools.append(
      lockDuringTest(tool("home", isX86sim ? "Home" : "iPhone Home", () => interact("press_key", { key: "home" }), 81)),
    );
    if (isX86sim) tools.append(tool("wrench", "x86Sim controls", () => openX86("Controls", c.profile), 82));
  }
  if (isAndroid || isModernIos) {
    const sep = document.createElement("span");
    sep.className = "tool-sep";
    tools.append(sep);
  }
  if (engine === "vphone" || isAndroid || isX86sim) {
    const pauseBtn = tool("pause", "Pause", async () => {
      const pause = !c.paused;
      if (await cmd(pause ? "pause_device" : "resume_device")) {
        // A pause by hand is a pause, not sleep (BACKEND-API.md).
        c.sleeping = false;
        c.setPaused(pause);
        renderCatalog();
        if (!pause) redraw();
      }
    });
    // I2-3: Sleeping (paused by the runner's idle monitor; it wakes on the
    // next action) and Paused (paused on purpose) look and read differently.
    c.sleeping = false;
    // "Paused" or "Sleeping" over the screen, as text (screen readers and the tooltip agree).
    const screenState = screenWrap.querySelector(".screen-state");
    const paintPause = () => {
      const sleeping = c.paused && c.sleeping;
      screenState.hidden = !c.paused;
      screenState.classList.toggle("sleeping", sleeping);
      screenState.querySelector(".screen-state-text").textContent = sleeping ? "Sleeping" : "Paused";
      // R2-11: a sleeper with no frame yet says how it wakes, as real text under the pill.
      screenState.querySelector(".screen-state-note").hidden = !sleeping;
      el.classList.toggle("sleeping", sleeping);
      if (sleeping) el.dataset.sleeping = "true";
      else delete el.dataset.sleeping;
      pauseBtn.title = !c.paused ? "Pause" : sleeping ? "Wake" : "Resume";
      pauseBtn.setAttribute("aria-label", pauseBtn.title);
      pauseBtn.innerHTML = c.paused ? ICONS.play : ICONS.pause;
      pauseBtn.classList.toggle("on", c.paused);
      screenWrap.title = sleeping ? sleepTip() : "";
    };
    c.setPaused = (value) => {
      c.paused = value;
      if (!value) c.sleeping = false;
      if (value) manual = feedback = false;
      c.schedule();
      paintPause();
      updateHeading();
    };
    c.setSleep = (value) => {
      c.sleeping = !!value && c.paused;
      paintPause();
    };
    // F6: paintHost repaints the tooltip once GET /host gives the idle time.
    c.paintPause = paintPause;
    c.wake = () => (c.paused ? pauseBtn.onclick() : null);
    // For "Pause other devices": true once the runner paused it.
    c.pauseNow = async () => {
      if (c.paused || disposed) return false;
      if (!(await cmd("pause_device"))) return false;
      c.sleeping = false;
      c.setPaused(true);
      return true;
    };
    c.setPaused(c.paused);
    tools.append(lockDuringTest(pauseBtn));
  }
  // More menu, group 1: apps.
  menuGroup("App");
  if (isAndroid || isModernIos || isIsim) {
    if (isAndroid || engine === "vphone") {
      const picker = document.createElement("input");
      picker.type = "file";
      picker.accept = isAndroid ? ".apk" : ".ipa";
      picker.hidden = true;
      picker.onchange = () => {
        const file = picker.files && picker.files[0];
        picker.value = "";
        if (file) uploadFile(file, "Choose");
      };
      el.append(picker);
      lockDuringTest(addAction("upload", "Install from file…", () => testBlocked() || picker.click()));
    }
    const installLabel = {
      Android: "Local APK path",
      vphone: "Local IPA path",
      x86Sim: "Local .app, .xcarchive, .ipa, .zip, .tar, .tar.gz or .tgz path",
      isim: "Local .app directory built with isim",
      Appium: "Path on Appium server",
    };
    const install = addAction(
      "install",
      isAndroid || engine === "vphone" ? "Install from path…" : "Install app",
      () =>
        ask(
          "Install app",
          installLabel[engine],
          async (path) => {
            if (isIsim && !/\.app[\\/]*$/i.test(path)) {
              setNote("Choose a local .app directory built with isim.", true);
              return;
            }
            setNote("Installing…");
            if (await cmd("install", { path })) {
              if (isIsim) c.setScreenReady(false);
              // A new build: the next Launch app says which app it is.
              // Re-review F15: only this state (installed, not yet
              // launched) pairs with a launch; a failed reload or an
              // old folder-name entry (C25) never does.
              else rememberApp({ path, id: lastApp().id, sure: false, installed: true });
              setNote(isIsim ? "Installed. Launch by bundle ID." : "App installed.");
            }
          },
          displayName(c) + " · " + target,
        ),
    );
    const launch = addAction("launch", "Launch app", () =>
      ask(
        "Launch app",
        isAndroid ? "Android package" : isIsim ? "isim app bundle ID" : "iOS bundle ID",
        async (id) => {
          if (!isIsim) {
            if (await cmd("launch", { id })) {
              const app = lastApp();
              // Only a launch right after an install pairs with that build.
              if (app.path && !app.sure && app.installed) rememberApp({ path: app.path, id, sure: true });
              redraw();
            }
            return;
          }
          if (await cmd("launch", { id })) {
            setNote("");
            c.setScreenReady(true);
            redraw();
          }
        },
        displayName(c) + " · " + target,
      ),
    );
    lockDuringTest(install);
    lockDuringTest(launch);
    if (!isIsim) {
      const idLabel = isAndroid ? "Android package" : "iOS bundle ID";
      // True once reload_app succeeded.
      const reloadWith = async (app) => {
        setNote("Reloading " + baseName(app.path) + " · " + app.id + "…");
        if (await cmd("reload_app", { path: app.path, id: app.id })) {
          setNote("Reloaded " + app.id + ".");
          redraw();
          return true;
        }
        return false;
      };
      // edit: ask even when the build is known.
      // C24: a pair is kept (and saved in prefs) only once it reloaded;
      // one that failed is asked for again, prefilled, on the next reload.
      c.reload = async (edit) => {
        if (testBlocked()) return;
        const app = lastApp();
        if (!edit && app.sure && app.path && app.id) {
          if (!(await reloadWith(app))) c.app = { ...app, sure: false };
          return;
        }
        ask(
          "Reload app",
          installLabel[engine],
          async (path, id) => {
            if (await reloadWith({ path, id })) rememberApp({ path, id, sure: true });
            else c.app = { path, id, sure: false };
          },
          displayName(c) + " · " + target,
          { value: app.path, second: { label: idLabel, value: app.id }, submit: "Reload" },
        );
      };
      lockDuringTest(addAction("refresh", "Reload app", () => c.reload()));
    }
    if (engine === "vphone") {
      addAction("apps", "Installed apps", async () => {
        if (!drawer.hidden) {
          drawer.hidden = true;
          drawer.textContent = "";
          return;
        }
        const response = await cmd("vphone_apps");
        if (response) {
          drawer.textContent = JSON.stringify(
            JSON.parse(response),
            null,
            2,
          );
          drawer.hidden = false;
        }
      });
    }
    // Group 2: inspect. I2-3: the on-screen inspector first (I), then the
    // element list as JSON.
    menuGroup("Inspect");
    hudAction = addAction("inspect", "Inspect on screen", () => c.toggleInspect());
    hudAction.dataset.action = "inspect";
    hudAction.setAttribute("role", "menuitemcheckbox");
    hudAction.setAttribute("aria-checked", "false");
    c.actions.at(-1).current = () => c.inspecting;
    // Review 2 (R2-05): named apart from "Inspect on screen"; it shows the
    // snapshot as text in the card's drawer.
    const inspect = addAction("tree", "Show element list", async () => {
      if (!drawer.hidden) {
        drawer.hidden = true;
        drawer.textContent = "";
        return;
      }
      const page = await cmd("snapshot");
      if (page) {
        drawer.textContent = JSON.stringify(JSON.parse(page), null, 2);
        drawer.hidden = false;
      }
    });
    if (isIsim) {
      const guide = document.createElement("div");
      guide.className = "isim-start";
      const help = document.createElement("p");
      help.textContent = "Install a local .app built with isim, then launch it by bundle ID to see the screen.";
      guide.append(help);
      for (const action of [install, launch]) {
        const button = document.createElement("button");
        button.type = "button";
        button.className = "btn";
        button.textContent = action.title;
        button.onclick = action.onclick;
        guide.append(button);
      }
      viewport.append(guide);
      c.setScreenReady = (ready) => {
        guide.hidden = c.screenReady = ready;
        inspect.disabled = hudAction.disabled = !ready;
        if (!ready) c.stopInspect?.();
        if (!ready) {
          img.hidden = true;
          previous = null;
        }
        c.requestPreview();
      };
      c.setScreenReady(c.screenReady);
      c.actions.find((a) => a.button === inspect).why = "Install and launch an app first";
      c.actions.find((a) => a.button === hudAction).why = "Install and launch an app first";
    }
    if (isAndroid || engine === "Appium") {
      addAction("tree", "UI tree", async () => {
        if (!drawer.hidden) {
          drawer.hidden = true;
          drawer.textContent = "";
          return;
        }
        const xml = await cmd("source");
        if (xml) {
          drawer.textContent = xml;
          drawer.hidden = false;
        }
      });
    }
    addAction("logs", "Device logs", () => openLogs(target));
    // Read-only: host-side CPU and memory, never a call to the device.
    addAction("gauge", "Performance", () => openPerf(target));
  }
  // Review 2 (R2-05): the old catch-all group is split into Agent, Power and
  // Device. Each group starts with an item that is never hidden, so its
  // label stays visible.
  menuGroup("Agent");
  addAction("agent", "Copy agent prompt", async () => {
    // C03: a run on an earlier device with this name is not this device's.
    const run = runs.find((r) => r.names.has(target) && sameDevice(r, target));
    if (await copyText(agentBrief(target, failureFor(target, run))))
      setNote("Agent prompt copied. Paste it into your AI agent.");
  });
  // I2-2: manual control. Shown once the runner has /control.
  const takeAction = addAction("hand", "Take over", () => setOwner(target, "human"));
  const backAction = addAction("hand", "Hand back", () => setOwner(target, "agent"));
  takeAction.hidden = backAction.hidden = true;
  menuGroup("Power");
  // Frees memory and CPU for this one: pauses every other running device
  // that is not testing, not used by an agent and not kept awake.
  const othersAction = addAction("pauseall", "Pause other devices", () => pauseOthers(target));
  c.syncOthers = () => {
    othersAction.disabled = !othersToPause(target).length;
  };
  c.actions.at(-1).why = "No other running device to pause";
  // I2-3: Keep awake (the runner's idle monitor leaves it running), shown
  // once the runner reports keep_awake; its state comes from sessions.
  c.keepAwake = false;
  const awakeMark = el.querySelector(".awake-mark");
  if (c.setPaused) {
    const awakeAction = addAction("awake", "Keep awake", () => setKeepAwake(target, !c.keepAwake));
    awakeAction.dataset.action = "keep-awake";
    awakeAction.setAttribute("role", "menuitemcheckbox");
    c.actions.at(-1).current = () => c.keepAwake;
    c.setAwake = (on) => {
      c.keepAwake = !!on;
      awakeAction.hidden = !keepAwake.shown;
      awakeAction.classList.toggle("on", c.keepAwake);
      awakeAction.setAttribute("aria-checked", String(c.keepAwake));
      awakeMark.hidden = !c.keepAwake || awakeAction.hidden;
    };
    c.setAwake(keepAwake.targets.has(target));
  }
  menuGroup("Device");
  addAction("rename", "Rename", () => startRename(target, "card"));
  if (engine === "vphone") {
    lockDuringTest(addAction("unlock", "Unlock screen", () => interact("vphone_unlock")));
    // A temporary copy loses its changes when it stops, so trimming it is pointless.
    if (!c.disposable)
      lockDuringTest(addAction("trim", "Trim background services…", () =>
        confirmSheet({
          title: "Trim background services?",
          context: displayName(c) + " · " + target,
          lines: [
            "Turns off about 137 iOS background services this VM does not need, such as Siri, Find My, telemetry and ads. The VM then uses less memory and CPU.",
            "The change takes effect the next time this VM starts. Studio cannot turn the services back on.",
          ],
          action: "Trim services",
          run: async () => {
            setNote("Trimming background services…");
            const reply = await cmd("vphone_trim_services");
            if (!reply) return;
            let data = null;
            try {
              data = JSON.parse(reply);
            } catch {}
            const n = Number(data?.disabled);
            setNote((Number.isInteger(n) && n >= 0 ? (n === 1 ? "1 service" : n + " services") + " turned off." : "Services trimmed.") +
              " Restart the VM to apply.");
          },
        }),
      ));
    if (c.disposable && profile) {
      c.copyButton = addAction("plus", "New copy from original", () => {
        if (!discovered.disposableVphone) return;
        const next = nextName("vphone");
        return startDevice("boot_vphone", { path: profile, target: next, disposable: true }, next);
      });
      c.copyButton.hidden = !discovered.disposableVphone;
    }
  }
  if (isAndroid && profile) {
    addAction("plus", "Open another copy", () =>
      startDevice(
        "start_android",
        { avd: profile, read_only: true, target: nextName("android") },
        profile,
      ),
    );
  }
  // Review 2 (R2-05): view toggles live in the command palette (and the F
  // key), not in the device menu.
  addAction("expand", "Focus this device", () => {
    if (layout === "spotlight" && heroTarget === target) {
      layout = "grid";
      applyLayout();
    } else setSpotlight(target);
  }, "", true);
  const bezelBtn = addAction(
    "bezel",
    "Device frame",
    () => {
      c.framed = !c.framed;
      bezel.classList.toggle("framed", c.framed);
      bezelBtn.classList.toggle("on", c.framed);
      bezelBtn.setAttribute("aria-pressed", c.framed);
    },
    c.framed ? "on" : "",
    true,
  );
  bezelBtn.setAttribute("aria-pressed", c.framed);
  c.actions.at(-1).current = () => c.framed;
  // Group 4: stop. The label says exactly what happens to the device.
  menuGroup();
  c.stop = async () => {
    if (testBlocked()) return;
    if (c.disposable && !confirm("Stop " + target + " and discard its changes? The original VM will stay unchanged.")) return;
    await cmd("stop");
    await refresh(false);
    await scanDevices();
  };
  lockDuringTest(addAction("stop", c.stopLabel, () => c.stop(), "danger"));
  const more = iconBtn(
    "more",
    "More actions",
    () => {
      const open = menu.hidden;
      // Escape returns here: the card's More button or the sidebar row's.
      if (open) menu.returnTo = document.activeElement;
      closeActions();
      menu.hidden = !open;
      more.setAttribute("aria-expanded", String(open));
      if (open) {
        // Open downward when the stage has no room above the toolbar.
        const stage = $("stage").getBoundingClientRect();
        const box = tools.getBoundingClientRect();
        const above = box.top - stage.top - 12;
        const below = stage.bottom - box.bottom - 12;
        // Touch rows are 44 px, so the menu may grow to 600 px before it scrolls.
        if (Number.isFinite(above) && Number.isFinite(below)) {
          const down = above < Math.min(menu.scrollHeight, 600) && below > above;
          menu.classList.toggle("down", down);
          menu.style.setProperty(
            "max-height",
            Math.max(160, Math.min(600, down ? below : above)) + "px",
          );
        }
        (menuItems()[0] || menu.querySelector("button")).focus({ preventScroll: true });
      }
    },
    "more",
  );
  more.setAttribute("aria-expanded", "false");
  more.setAttribute("aria-haspopup", "menu");
  menu.setAttribute("role", "menu");
  menu.setAttribute("aria-label", "More actions");
  // Keyboard: arrows, Home and End move, Escape goes back to the button
  // that opened the menu, Tab moves on and closes it. User events only.
  const menuItems = () => [...menu.querySelectorAll("button")].filter((b) => !b.hidden && !b.disabled);
  menu.onkeydown = (e) => {
    const items = menuItems();
    const i = items.indexOf(document.activeElement);
    let next = null;
    if (e.key === "ArrowDown") next = items[(i + 1) % items.length];
    else if (e.key === "ArrowUp") next = items[(i - 1 + items.length) % items.length];
    else if (e.key === "Home") next = items[0];
    else if (e.key === "End") next = items.at(-1);
    else if (e.key === "Escape") {
      e.preventDefault();
      e.stopPropagation();
      const back = menu.returnTo;
      closeActions();
      const visible = back?.isConnected && (back.checkVisibility ? back.checkVisibility({ visibilityProperty: true }) : !!back.offsetParent);
      (visible ? back : more).focus();
      return;
    }
    if (next) {
      e.preventDefault();
      next.focus();
    }
  };
  // There is no onfocusout handler property; listen for the event.
  menu.addEventListener?.("focusout", (e) => {
    const to = e.relatedTarget;
    if (to && to !== more && !menu.contains(to)) closeActions();
  });
  c.openMenu = () => {
    // On phones this also brings the device on screen and closes the drawer.
    markSelected(target);
    closeDrawer();
    el.scrollIntoView({ block: "nearest" });
    if (menu.hidden) more.onclick();
  };
  tools.append(
    tool("camera", "Refresh screen", () => c.shot(), 15),
    more,
  );
  // The note sits on the screen, as wide as the screen at most (CSS).
  viewport.append(note);
  attachCardInspector(c, { view, hudAction, point, cmd, setNote });
  const badge = testBadges.get(target);
  if (badge) c.setResult(...badge);
  attachCardPresence(c, { view, takeAction, backAction });
  return c;
}
