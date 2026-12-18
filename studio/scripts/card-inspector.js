function attachCardInspector(c, { view, hudAction, point, cmd, setNote }) {
  const { el, target, engine } = c;
  const { img, screenWrap } = view;
  // I2-3: the element inspector. One snapshot's element rectangles (bounds,
  // native pixels) drawn over the live screen in an overlay beside the img
  // (never in .viewport). Hover names an element; a click offers it to the
  // Test panel's guided steps. vphone reports no rectangles: the overlay
  // lists the elements instead. Element text is device data: textContent only.
  const ins = { on: false, loading: false, error: "", elements: [], order: [], more: false, stale: false, hot: -1, w: 0, h: 0, seq: 0 };
  let hud = null, hudBar = null, hudMenu = null;
  c.inspecting = false;
  function buildHud() {
    hud = document.createElement("div");
    hud.className = "inspect-hud";
    hud.dataset.hud = "";
    hud.tabIndex = 0;
    hud.setAttribute("role", "group");
    hud.setAttribute("aria-roledescription", "element inspector");
    hud.innerHTML = '<svg class="hud" aria-hidden="true" preserveAspectRatio="none"></svg>' +
      '<div class="hud-pill" aria-hidden="true" hidden><span class="hud-role"></span><span class="hud-name"></span></div>' +
      '<div class="hud-list" hidden><p class="hud-list-head"></p><div class="hud-items"></div></div>';
    screenWrap.append(hud);
    hud.onpointermove = (e) => {
      if (hudMenu?.open) return;
      const i = hudAt(e);
      if (i !== ins.hot) setHot(i);
    };
    hud.onpointerleave = () => {
      if (!hudMenu?.open) setHot(-1);
    };
    hud.onclick = (e) => {
      const i = hudAt(e);
      if (i < 0) return;
      setHot(i);
      openHudMenu(i);
    };
    hud.onkeydown = (e) => {
      const keys = { ArrowDown: 1, ArrowRight: 1, ArrowUp: -1, ArrowLeft: -1 };
      if (e.key === "Escape" || e.key === "i" || e.key === "I") {
        e.preventDefault();
        e.stopPropagation?.();
        c.stopInspect(true);
      } else if (keys[e.key] && ins.order.length) {
        e.preventDefault();
        const at = ins.order.indexOf(ins.hot);
        const next = at < 0 ? (keys[e.key] > 0 ? 0 : ins.order.length - 1) : (at + keys[e.key] + ins.order.length) % ins.order.length;
        setHot(ins.order[next], true);
      } else if ((e.key === "Enter" || e.key === " ") && ins.hot >= 0) {
        e.preventDefault();
        openHudMenu(ins.hot);
      }
    };
    hudBar = document.createElement("div");
    hudBar.className = "inspect-bar";
    hudBar.setAttribute("role", "toolbar");
    hudBar.setAttribute("aria-label", "Inspector");
    hudBar.hidden = true;
    const ico = document.createElement("span");
    ico.className = "ib-ico";
    ico.setAttribute("aria-hidden", "true");
    ico.innerHTML = ICONS.inspect;
    const text = document.createElement("span");
    text.className = "ib-text";
    text.setAttribute("aria-live", "polite");
    const again = iconBtn("refresh", "Read the screen again", () => readElements(), "ib-refresh");
    const done = document.createElement("button");
    done.type = "button";
    done.className = "btn sm ib-done";
    done.textContent = "Done";
    done.title = "Stop inspecting (Esc)";
    done.onclick = () => c.stopInspect(true);
    hudBar.append(ico, text, again, done);
    el.append(hudBar);
  }
  // The element under the pointer, in the snapshot's pixels.
  function hudAt(e) {
    if (!ins.w || !view.width || !view.height) return -1;
    const [x, y] = point(e);
    return hudHit(ins.elements, Math.floor((x * ins.w) / view.width), Math.floor((y * ins.h) / view.height));
  }
  function drawHud() {
    const svg = hud.querySelector("svg");
    const boxes = ins.w && ins.h ? ins.order : [];
    svg.setAttribute("viewBox", "0 0 " + (ins.w || 1) + " " + (ins.h || 1));
    // Every value is a checked integer (hudElement), so the markup is safe.
    svg.innerHTML = boxes.map((i) => {
      const [x, y, w, h] = ins.elements[i].bounds;
      return '<rect class="hud-box' + (ins.elements[i].action ? " act" : "") + '" x="' + x + '" y="' + y + '" width="' + w + '" height="' + h + '"/>';
    }).join("") + '<rect class="hud-hot" x="0" y="0" width="0" height="0"/>';
    // No rectangles (vphone, or no frame yet): a list to choose from.
    const list = hud.querySelector(".hud-list");
    const items = list.querySelector(".hud-items");
    const listed = !boxes.length && !ins.loading && !ins.error;
    list.hidden = !listed;
    items.replaceChildren();
    if (!listed) return;
    list.querySelector(".hud-list-head").textContent = !ins.elements.length
      ? "No elements on this screen."
      : ins.w ? "This device lists its elements without their place on the screen. Choose one to use it in a test."
        : "Choose an element to use it in a test.";
    ins.elements.forEach((e, i) => {
      const b = document.createElement("button");
      b.type = "button";
      b.className = "hud-item";
      const role = document.createElement("span");
      role.className = "hud-role";
      role.textContent = e.role || "Element";
      const name = document.createElement("span");
      name.className = "hud-name";
      name.textContent = hudName(e);
      name.setAttribute("dir", "auto");
      b.append(role, name);
      b.onclick = (ev) => {
        ev?.stopPropagation?.();
        openHudMenu(i, b);
      };
      items.append(b);
    });
  }
  function setHot(i, byKey) {
    ins.hot = i;
    const e = ins.elements[i];
    const hot = hud.querySelector(".hud-hot");
    const pill = hud.querySelector(".hud-pill");
    if (!e?.bounds || !ins.w) {
      hot.setAttribute("width", "0");
      hot.setAttribute("height", "0");
      pill.hidden = true;
      return;
    }
    const [x, y, w, h] = e.bounds;
    hot.setAttribute("x", String(x));
    hot.setAttribute("y", String(y));
    hot.setAttribute("width", String(w));
    hot.setAttribute("height", String(h));
    pill.querySelector(".hud-role").textContent = e.role || "Element";
    pill.querySelector(".hud-name").textContent = hudName(e);
    // Percentages of the screen, so the pill follows the card's size.
    const below = y / ins.h < 0.07;
    pill.classList.toggle("below", below);
    pill.classList.toggle("flip", (x + w / 2) / ins.w > 0.6);
    pill.style.setProperty("--x", ((x / ins.w) * 100).toFixed(2) + "%");
    pill.style.setProperty("--r", (((ins.w - x - w) / ins.w) * 100).toFixed(2) + "%");
    pill.style.setProperty("--y", ((((below ? y + h : y)) / ins.h) * 100).toFixed(2) + "%");
    pill.hidden = false;
    if (byKey) announce((e.role || "Element") + " · " + hudName(e));
  }
  function paintHudBar() {
    const n = ins.elements.length;
    const boxes = ins.order.length;
    hudBar.querySelector(".ib-text").textContent = ins.loading ? "Reading the screen…"
      : ins.error ? ins.error
        : !n ? "No elements"
          : (boxes || n) + ((boxes || n) === 1 ? " element" : " elements") +
            (ins.more ? " (first 500)" : "") + (ins.stale ? " · screen changed" : "");
    hudBar.classList.toggle("stale", ins.stale);
    hudBar.querySelector(".ib-refresh").disabled = ins.loading;
    hud.classList.toggle("loading", ins.loading);
    hud.classList.toggle("stale", ins.stale);
    hud.setAttribute("aria-label", "Elements on " + displayName(c) + ". " +
      (boxes ? "Arrow keys move between them, Enter opens actions, Escape stops." : "Escape stops."));
  }
  async function readElements() {
    const seq = ++ins.seq;
    ins.loading = true;
    ins.error = "";
    hudMenu?.hidePopover?.();
    paintHudBar();
    drawHud();
    const pages = [];
    for (let offset = 0; pages.length < 2; ) {
      const reply = await cmd("snapshot", offset ? { limit: 250, offset } : { limit: 250 });
      if (seq !== ins.seq || !ins.on) return;
      let page = null;
      try {
        page = JSON.parse(reply);
      } catch {}
      if (!isRecord(page)) break;
      pages.push(page);
      if (!Number.isSafeInteger(page.next_offset) || page.next_offset <= offset) break;
      offset = page.next_offset;
    }
    ins.loading = false;
    if (!pages.length) {
      ins.error = "Couldn't read the screen";
      ins.elements = [];
      ins.order = [];
    } else {
      ins.elements = pages.flatMap((p) => (Array.isArray(p.elements) ? p.elements : [])).map(hudElement).filter(Boolean);
      ins.more = pages.length === 2 && Number.isSafeInteger(pages[1].next_offset);
      ins.w = Math.round(view.width);
      ins.h = Math.round(view.height);
      // Reading order, top to bottom then left to right, for the arrow keys.
      ins.order = ins.elements.map((e, i) => i).filter((i) => ins.elements[i].bounds)
        .sort((a, b) => ins.elements[a].bounds[1] - ins.elements[b].bounds[1] || ins.elements[a].bounds[0] - ins.elements[b].bounds[0]);
    }
    ins.stale = false;
    ins.hot = -1;
    drawHud();
    setHot(-1);
    paintHudBar();
  }
  c.onInteract = () => {
    if (!ins.on || ins.loading) return;
    ins.stale = true;
    paintHudBar();
  };
  function openHudMenu(i, anchor) {
    const e = ins.elements[i];
    if (!e) return;
    if (!hudMenu) {
      hudMenu = document.createElement("div");
      hudMenu.className = "hud-menu";
      hudMenu.setAttribute("popover", "");
      hudMenu.onkeydown = (ev) => {
        const items = [...hudMenu.querySelectorAll("button")].filter((b) => !b.disabled);
        const at = items.indexOf(document.activeElement);
        if (ev.key === "ArrowDown" || ev.key === "ArrowUp") {
          ev.preventDefault();
          items[(at + (ev.key === "ArrowDown" ? 1 : -1) + items.length) % items.length]?.focus();
        }
      };
      hudMenu.ontoggle = (ev) => {
        hudMenu.open = ev?.newState === "open";
        // Back to the list row or the overlay that opened it (A11Y-09),
        // unless an action moved on to the Test panel.
        if (!hudMenu.open && ins.on && !hudMenu.away)
          (hudMenu.anchor?.isConnected ? hudMenu.anchor : hud).focus({ preventScroll: true });
        if (!hudMenu.open) hudMenu.away = false;
      };
      el.append(hudMenu);
    }
    // C27: each step uses a field this device's engine can match.
    const tapText = hudText(e, engine, "tap");
    const waitText = hudText(e, engine, "wait");
    const text = tapText || waitText;
    const reason = (t) => e.secure ? "A secure field has no label a step can match."
      : !t ? (hudText(e) ? "This element has no label or ID this device can match."
        : "This element has no text, label or ID a step can match.")
        : e.clipped && t.endsWith("…") ? "This label is clipped, so a step can't match it exactly." : "";
    const tapWhy = reason(tapText), waitWhy = reason(waitText);
    const why = tapWhy && waitWhy ? tapWhy
      : tapWhy ? "A tap on this device needs an element ID. Wait for and Expect can use this element."
        : waitWhy;
    hudMenu.anchor = anchor || null;
    const head = document.createElement("div");
    head.className = "hud-menu-head";
    head.id = "hudHead" + target.replace(/[^A-Za-z0-9_-]/g, "_");
    const role = document.createElement("span");
    role.className = "hud-role";
    role.textContent = e.role || "Element";
    const name = document.createElement("span");
    name.className = "hud-name";
    name.textContent = hudName(e);
    name.setAttribute("dir", "auto");
    head.append(role, name);
    // away: the action takes focus elsewhere (the Test panel's field).
    const item = (label, run, off, away) => {
      const b = document.createElement("button");
      b.type = "button";
      b.setAttribute("role", "menuitem");
      b.textContent = label;
      b.disabled = !!off;
      if (typeof off === "string") b.title = off;
      b.onclick = async () => {
        hudMenu.away = !!away;
        hudMenu.hidePopover?.();
        hudMenu.open = false;
        await run();
      };
      return b;
    };
    const busy = matrixBusy ? "A test is running. Add steps when it finishes." : "";
    const rows = [
      item("Add as Tap step", () => addInspectStep(target, "tap", tapText), tapWhy || busy, true),
      item("Add as Wait for", () => addInspectStep(target, "before", waitText), waitWhy || busy, true),
      item("Add as Expect", () => addInspectStep(target, "expect", waitText), waitWhy || busy, true),
      item("Copy label", () => copyText(text || hudName(e)), e.secure),
    ];
    // A11Y-08: nothing to do with it (a secure field): no menu of disabled
    // items; the reason is said and shown in the bar under the screen.
    if (!rows.some((b) => !b.disabled)) {
      hudMenu.hidePopover?.();
      hudMenu.open = false;
      const named = (e.role ? e.role + " · " : "") + hudName(e);
      hudBar.querySelector(".ib-text").textContent = named + " · " + why;
      announce(named + ". " + why);
      return;
    }
    // Only the items are the menu; its name is the element, the note describes it.
    const group = document.createElement("div");
    group.className = "hud-menu-items";
    group.setAttribute("role", "menu");
    group.setAttribute("aria-labelledby", head.id);
    group.append(...rows);
    const nodes = [head, group];
    if (why) {
      const p = document.createElement("p");
      p.className = "hud-menu-note";
      p.id = head.id + "Note";
      p.textContent = why;
      group.setAttribute("aria-describedby", p.id);
      nodes.push(p);
    }
    hudMenu.replaceChildren(...nodes);
    // Under the element (or the list row), kept inside the window.
    const r = (anchor || img).getBoundingClientRect();
    let left = r.left, top = r.bottom + 6;
    if (!anchor && e.bounds && ins.w) {
      const [x, y, w, h] = e.bounds;
      left = r.left + (x * r.width) / ins.w;
      top = r.top + ((y + h) * r.height) / ins.h + 6;
    }
    const vw = globalThis.innerWidth || 1280, vh = globalThis.innerHeight || 800;
    hudMenu.style.setProperty("--mx", Math.max(8, Math.min(left, vw - 248)) + "px");
    hudMenu.style.setProperty("--my", Math.max(8, Math.min(top, vh - 230)) + "px");
    hudMenu.showPopover?.();
    hudMenu.open = true;
    rows.find((b) => !b.disabled)?.focus();
  }
  c.toggleInspect = () => (ins.on ? c.stopInspect(true) : startInspect());
  function startInspect() {
    if (view.disposed || ins.on) return;
    if (c.testing) return setNote("A test is running on this device.", true);
    if (!c.screenReady) return setNote("Install and launch an app first.", true);
    if (!hud) buildHud();
    ins.on = c.inspecting = true;
    el.classList.add("inspecting");
    hud.hidden = hudBar.hidden = false;
    hudAction?.classList.toggle("on", true);
    hudAction?.setAttribute("aria-checked", "true");
    readElements();
    hud.focus({ preventScroll: true });
    announce("Inspecting " + displayName(c) + ". Point at an element to name it; click it to add it to a test. Escape stops.");
  }
  c.stopInspect = (focusBack) => {
    if (!ins.on) return;
    ins.on = c.inspecting = false;
    ins.seq++;
    ins.loading = false;
    el.classList.remove("inspecting");
    hud.hidden = hudBar.hidden = true;
    hudMenu?.hidePopover?.();
    if (hudMenu) hudMenu.open = false;
    setHot(-1);
    hudAction?.classList.toggle("on", false);
    hudAction?.setAttribute("aria-checked", "false");
    if (focusBack) el.focus();
  };
}
