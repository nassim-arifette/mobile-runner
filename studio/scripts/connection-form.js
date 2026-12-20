function iconBtn(icon, title, onClick, extraClass) {
  const b = document.createElement("button");
  b.type = "button";
  b.className = ("icon-btn sm " + (extraClass || "")).trim();
  b.title = title;
  b.setAttribute("aria-label", title);
  b.innerHTML = ICONS[icon];
  b.onclick = onClick;
  return b;
}
function hostCheck(engine, args = {}) {
  const vphone = engine === "vphone";
  const check = document.createElement("button");
  check.type = "button";
  check.className = "btn sm check-" + engine;
  check.textContent = vphone ? "Check iPhone VM files" : "Check x86Sim requirements";
  if (vphone) check.title = "Check the vphone VM files and tools";
  const report = document.createElement("div");
  report.hidden = true;
  report.className = "host-report";
  report.setAttribute("aria-live", "polite");
  check.onclick = async () => {
    check.disabled = true;
    report.hidden = false;
    report.textContent = vphone ? "Checking the launcher and VM files…" : "Checking host, graphics and installed runtimes…";
    try {
      const data = JSON.parse(await call("check_" + engine, args));
      const summary = document.createElement("strong");
      summary.textContent = data.ready
        ? (vphone ? "File checks passed. Boot and graphics are untested." : "Host checks passed. No phone was started.")
        : "Some requirements are missing. No phone was started.";
      if (vphone && data.shared_memory_sufficient === false) {
        summary.textContent = (data.ready ? "File checks passed. " : "Some files are missing. ") +
          "The Linux launcher needs more space in /dev/shm before boot.";
      }
      const allPassed = !!data.ready && data.shared_memory_sufficient !== false;
      summary.className = "check-summary " + (allPassed ? "lvl-ok" : "lvl-fail");
      report.replaceChildren(summary);
      noteCheck(engine, allPassed);
      // Problems first. Passed items fold into one disclosure when
      // something needs attention, so report.children[1] stays the first problem.
      const items = [...data.checks, ...data.phones];
      const problems = items.some((c) => c.level !== "ok");
      let passed = null;
      for (const level of ["fail", "warn", "ok"]) {
        for (const item of items.filter((c) => c.level === level)) {
          const line = document.createElement("div");
          line.className = "check-item lvl-" + level;
          const title = document.createElement("strong");
          title.textContent = ({ fail: "Missing", warn: "Check", ok: "OK" })[level] + " · " + item.name;
          line.append(title, document.createElement("br"), document.createTextNode(item.detail));
          if (item.fix) {
            const fix = document.createElement("span");
            fix.className = "fix";
            fix.textContent = item.fix;
            const copy = document.createElement("button");
            copy.type = "button";
            copy.className = "btn sm ghost copy-fix";
            copy.textContent = "Copy";
            copy.title = "Copy this step";
            copy.onclick = () => copyText(item.fix, copy);
            line.append(document.createElement("br"), fix, copy);
          }
          if (level === "ok" && problems) {
            if (!passed) {
              passed = document.createElement("details");
              passed.className = "passed";
              passed.append(document.createElement("summary"));
            }
            passed.append(line);
          } else report.append(line);
        }
      }
      if (passed) {
        passed.children[0].textContent = passed.children.length - 1 === 1 ? "1 check passed" : passed.children.length - 1 + " checks passed";
        report.append(passed);
      }
      if (data.truncated) report.append(document.createTextNode("Some details were omitted."));
    } catch (error) {
      report.textContent = error.message;
      noteCheck(engine, false);
    } finally {
      check.disabled = false;
    }
  };
  return [check, report];
}
// Only a deliberate click may start x86Sim's local MCP process (and WSL).
function phonePicker(input) {
  const picker = document.createElement("div");
  picker.className = "field";
  const find = document.createElement("button");
  find.type = "button";
  find.className = "btn";
  find.textContent = "Find x86Sim devices";
  const list = document.createElement("div");
  list.className = "phone-list";
  list.setAttribute("aria-live", "polite");
  const manage = xButton("Browse models and runtimes", () => {
    const view = input === $("pairPhone") ? "pairDialog" : "addDialog";
    closeNewDevice();
    return openX86("Devices", input.value, { input, view });
  });
  picker.append(find, list, ...hostCheck("x86sim"), manage);
  find.onclick = async () => {
    find.disabled = true;
    list.textContent = "Checking local devices…";
    try {
      const data = JSON.parse(await call("list_x86sim"));
      xInventory(data);
      list.replaceChildren();
      for (const phone of data.phones) {
        if (!xUsable(phone)) continue;
        const choose = document.createElement("button");
        choose.type = "button";
        choose.className = "tools-link";
        choose.textContent = [phone.name, phone.model, phone.state].filter(Boolean).join(" · ");
        choose.onclick = () => {
          input.value = phone.name;
          input.oninput?.();
          list.replaceChildren();
          input.focus();
        };
        list.append(choose);
      }
      if (!list.children.length) list.textContent = "No installed devices. Choose a model to create one.";
    } catch (error) {
      list.textContent = error.message;
    } finally {
      find.disabled = false;
    }
  };
  return picker;
}
const isimHint = "isim tests source compatibility using its own frameworks. It does not run iOS. After starting, install a local .app directory built with isim, then launch it by bundle ID.";
$("fIsimHint").textContent = isimHint;
for (const id of ["fIsim", "pairIsim"]) {
  for (const name of ["iPhone 15", "iPhone SE", "iPhone 13 mini", "iPhone 15 Pro Max", "iPhone 16 Pro"]) {
    const option = document.createElement("option");
    option.textContent = name;
    option.value = name.toLowerCase().replaceAll(" ", "");
    $(id).append(option);
  }
}
const disposableHint = "Use a powered-off VM as the source. Each temporary copy reads the original disk without changing it. Stopping the copy or exiting Mobile Runner discards its changes.";
const linuxVphoneHint = "Temporary copies on Linux need qemu-img and a vphone QEMU build. The runner prefers a private Unix socket (VSOCK=uds). Kernel vsock requires access to /dev/vhost-vsock. Run mobile-runner setup ios to update the managed launcher.";
function showDisposable(prefix, vphone) {
  const field = $(prefix + "Disposable");
  field.disabled = $(prefix + "DisposableField").hidden = !discovered.disposableVphone || !vphone;
  if (field.disabled) field.checked = false;
}
function renderBackendFields() {
  const wrap = $("fFields");
  wrap.replaceChildren();
  const backend = $("fBackend").value;
  // "Create a new one instead" only where a create flow exists.
  $("createPhoneBtn").hidden = backend !== "start_android" && backend !== "boot_vphone";
  const [title, lead] = BACKEND_COPY[backend] || ["Connect a device", ""];
  $("addTitle").textContent = title;
  $("addLead").textContent = lead;
  $("submitAdd").textContent = submitLabel(backend);
  $("fIsimField").hidden = backend !== "isim";
  $("fAdbHint").hidden = backend !== "attach_android";
  $("fDisposable").checked = false;
  showDisposable("f", backend === "boot_vphone");
  let wdaGroup;
  for (const [k, label, def, placeholder] of BACKEND_FIELDS[backend]) {
    const wdaField = k === "platform_version" || k === "preinstalled_wda_bundle_id";
    if (wdaField && !wdaGroup) {
      wdaGroup = document.createElement("details");
      wdaGroup.className = "disclosure";
      const title = document.createElement("summary");
      title.textContent = "Physical iPhone with preinstalled WDA";
      const hint = document.createElement("div");
      hint.className = "hint-box";
      hint.textContent = "Appium on Windows or Linux requires iOS 18+, a prepared RemoteXPC connection and a signed, preinstalled WebDriverAgent (WDA). Enter the phone’s UDID above and fill in both fields below. Leave both blank for a simulator.";
      wdaGroup.append(title, hint);
      wrap.append(wdaGroup);
    }
    if (typeof def === "boolean") {
      const l = document.createElement("label");
      l.className = "check-inline";
      const i = document.createElement("input");
      i.type = "checkbox";
      i.name = k;
      i.checked = def;
      l.append(i, document.createTextNode(label));
      wrap.append(l);
    } else {
      const l = document.createElement("label");
      l.className = "field";
      l.textContent = label;
      const i = document.createElement("input");
      i.name = k;
      i.spellcheck = false;
      i.autocomplete = "off";
      if (placeholder) i.placeholder = placeholder;
      i.value = k === "avd" ? discovered.avds[0] || def : def;
      if (k === "x86sim") {
        i.value = xDefaultName();
        i.placeholder = "qa";
      }
      if (k === "port" || k.endsWith("_port")) {
        i.type = "number";
        i.min = "1";
        i.max = "65535";
      } else {
        i.required = !wdaField && !["bundle_id", "udid", "control"].includes(k);
      }
      l.append(i);
      if (k === "port" && backend === "boot_vphone") {
        const hint = document.createElement("span");
        hint.className = "field-hint";
        hint.textContent = "QMP port · leave blank to pick one automatically";
        l.append(hint);
      }
      (wdaField ? wdaGroup : wrap).append(l);
      if (k === "x86sim") wrap.append(phonePicker(i));
      if (k === "path" && backend === "boot_vphone") {
        const box = document.createElement("div");
        box.className = "check-slot";
        const refresh = () => {
          const path = i.value.trim();
          box.replaceChildren(...hostCheck("vphone", path ? { path } : {}));
        };
        refresh();
        i.oninput = refresh;
        wrap.append(box);
      }
    }
  }
}
$("fBackend").onchange = () => {
  renderBackendFields();
  if (/^(pixel|iphone)-\d+$/.test($("fTarget").value)) {
    $("fTarget").value = nextName($("fBackend").value);
  }
};
function nextName(base) {
  const prefix = base.includes("android")
    ? "pixel"
    : base.includes("vphone") || base.endsWith("_ios") || base === "isim"
      ? "iphone"
      : "device";
  // F1: a name an agent (or another tab) is booting, or that the runner
  // still lists, is taken too: two starts on one target share a slot and
  // the second fails once the first boot ends.
  const used = targetsInUse();
  for (let i = 1; i < 64; i++) {
    const cand = prefix + "-" + i;
    if (!used.has(cand)) return cand;
  }
  return prefix + "-" + (Date.now() % 1000);
}
