const CARD_INSTALL_LABELS = {
  Android: "Local APK path",
  vphone: "Local IPA path",
  x86Sim: "Local .app, .xcarchive, .ipa, .zip, .tar, .tar.gz or .tgz path",
  isim: "Local .app directory built with isim",
  Appium: "Path on Appium server",
};

function uploadExtension(engine) {
  if (engine === "Android") return "apk";
  return ["vphone", "x86Sim"].includes(engine) ? "ipa" : "";
}

function attachCardUpload(c, { testBlocked, setNote, redraw, lockDuringTest, addAction }, onUpload) {
  const { el, engine, target } = c;
  const isAndroid = engine === "Android";
  // A file drag over the page lights up compatible devices.
  const accepts = uploadExtension(engine);
  if (accepts) el.classList.add("accepts-" + accepts);
  el.querySelector(".drop-veil").textContent = accepts ? "Drop an ." + accepts + " to install" : "";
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
      const other = ext === "apk" ? "An .apk installs on Android only. " : ext === "ipa" ? "Use an .ipa on x86Sim or an iPhone VM. " : "";
      const device = isAndroid ? "Android device" : engine === "vphone" ? "iPhone VM" : "x86Sim device";
      setNote(other + verb + " an ." + accepts + " file to install it on this " + device + ".", true);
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
          ...(Number.isSafeInteger(c.session) && c.session > 0 ? { "X-Mobile-Session": String(c.session) } : {}),
          ...(/^[\x21-\x7e](?:[\x20-\x7e]*[\x21-\x7e])?$/.test(target) ? { "X-Mobile-Target": target } : {}),
          "X-Mobile-Ext": ext,
        },
        body: file,
      });
      if (!res.ok) throw new Error(await res.text());
      onUpload();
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
      setNote("Drop a file on an Android, x86Sim or iPhone VM screen to install it.", true);
      return;
    }
    const file = e.dataTransfer?.files?.[0];
    if (!file) return;
    await uploadFile(file, "Drop");
  };
  if (accepts) {
    const picker = document.createElement("input");
    picker.type = "file";
    picker.accept = "." + accepts;
    picker.hidden = true;
    picker.onchange = () => {
      const file = picker.files?.[0];
      picker.value = "";
      if (file) uploadFile(file, "Choose");
    };
    el.append(picker);
    lockDuringTest(addAction("upload", "Install from file…", () => testBlocked() || picker.click()));
    lockDuringTest(addAction("upload", "Install on selected devices…", () => {
      if (!testBlocked()) openGroupInstaller(c);
    }));
  }
  return accepts;
}

function attachCardApps(c, controls) {
  const { engine, target, profile } = c;
  const { cmd, testBlocked, setNote, redraw, lockDuringTest, addAction } = controls;
  // Only a path install immediately followed by a launch identifies the
  // build and app. A file upload intervening breaks that association.
  let app = null;
  c.onFileInstalled = () => {
    if (app?.status === "installed") app.status = "suggested";
  };
  const accepts = attachCardUpload(c, controls, c.onFileInstalled);
  if (!Object.hasOwn(CARD_INSTALL_LABELS, engine)) return null;
  const isIsim = engine === "isim";
  const pathLabel = CARD_INSTALL_LABELS[engine];
  const idLabel = engine === "Android" ? "Android package" : isIsim ? "isim app bundle ID" : "iOS bundle ID";
  const context = () => displayName(c) + " · " + target;
  function lastApp() {
    if (app) return app;
    const apps = isRecord(prefs.data.lastApp) ? prefs.data.lastApp : {};
    const saved = apps[c.nameKey];
    if (saved) return { path: saved.path, id: saved.id, status: "verified" };
    // A folder name alone may refer to a different VM. Use it only to
    // prefill the question, never to launch an app automatically.
    const legacy = engine === "vphone" && profile && !c.disposable ? apps["vphone:" + baseName(profile)] : null;
    return { path: legacy?.path || "", id: legacy?.id || "", status: "suggested" };
  }
  function remember(path, id) {
    app = { path, id, status: "verified" };
    storeLastApp(c.nameKey, app);
  }
  async function installPath(path) {
    if (isIsim && !buildFormats.isim[0].test(path)) {
      setNote("Choose a local .app directory built with isim.", true);
      return;
    }
    setNote("Installing…");
    if (!(await cmd("install", { path }))) return;
    if (isIsim) c.setScreenReady(false);
    else app = { path, id: lastApp().id, status: "installed" };
    setNote(isIsim ? "Installed. Launch by bundle ID." : "App installed.");
  }
  async function launchId(id) {
    if (!(await cmd("launch", { id }))) return;
    if (isIsim) {
      setNote("");
      c.setScreenReady(true);
    } else if (app?.status === "installed") {
      remember(app.path, id);
    }
    redraw();
  }
  const install = lockDuringTest(addAction("install", accepts ? "Install from path…" : "Install app",
    () => ask("Install app", pathLabel, installPath, context())));
  const launch = lockDuringTest(addAction("launch", "Launch app",
    () => ask("Launch app", idLabel, launchId, context())));
  if (isIsim) return { install, launch };

  async function reloadWith({ path, id, status }) {
    setNote("Reloading " + baseName(path) + " · " + id + "…");
    if (!(await cmd("reload_app", { path, id }))) {
      // Retain a failed pair only as a suggestion for the next prompt.
      app = { path, id, status: "suggested" };
      return;
    }
    if (status !== "verified") remember(path, id);
    setNote("Reloaded " + id + ".");
    redraw();
  }
  c.reload = async (edit) => {
    if (testBlocked()) return;
    const last = lastApp();
    if (!edit && last.status === "verified" && last.path && last.id) return reloadWith(last);
    ask("Reload app", pathLabel, (path, id) => reloadWith({ path, id }), context(), {
      value: last.path, second: { label: idLabel, value: last.id }, submit: "Reload",
    });
  };
  lockDuringTest(addAction("refresh", "Reload app", () => c.reload()));
  return { install, launch };
}
