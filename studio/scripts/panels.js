
// ------------------------------------------------------------ inspector panels
// Inspector panels dock on the right, one at a time. The test DOM only has showModal.
const PANELS = [
  "setupDialog", "vphoneDialog", "inspectBuildDialog", "mcpDialog", "matrixDialog",
  "logsDialog", "perfDialog", "x86Dialog", "androidDialog",
];
const PANEL_TITLES = {
  setupDialog: "setupTitle", vphoneDialog: "vphoneTitle", inspectBuildDialog: "inspectTitle", mcpDialog: "mcpTitle",
  matrixDialog: "testTab", logsDialog: "logsTitle", perfDialog: "perfTitle",
  x86Dialog: "x86Title", androidDialog: "androidTitle",
};
let panelReturn = null;
function openPanel(id, opener) {
  for (const other of PANELS) {
    if (other === id || !$(other).open) continue;
    $(other).dataset.swap = "1";
    $(other).close();
  }
  $("inspector").hidden = false;
  syncModality();
  const d = $(id);
  if (!d.open) d.show ? d.show() : d.showModal();
  if (opener) panelReturn = opener;
  $(PANEL_TITLES[id]).focus();
}
function syncInspector() {
  $("inspector").hidden = !PANELS.some((id) => $(id).open);
  syncModality();
}
function panelClosed(id) {
  if (id === "x86Dialog") closeX86Panel();
  if (id === "androidDialog") closeAndroidPanel();
  // SEC-05: a revealed token never outlives the agent panel.
  if (id === "mcpDialog") hideMcpSecret();
  // Performance reads stop with the panel, and its history goes with them.
  if (id === "perfDialog") stopPerf();
  const swapped = $(id).dataset.swap;
  delete $(id).dataset.swap;
  syncInspector();
  if (!swapped && $("inspector").hidden && panelReturn?.isConnected) panelReturn.focus();
}
for (const id of PANELS) $(id).onclose = () => panelClosed(id);
// Escape closes the open panel when focus is in it (or nowhere in particular).
function closePanelOnEscape(event) {
  const open = PANELS.find((id) => $(id).open);
  if (!open) return false;
  const t = event.target;
  // A phone sheet covers the page, so Escape closes it wherever focus is.
  if (t && t !== document.body && !t.closest?.("#inspector") && !phone.matches) return false;
  $(open).close();
  return true;
}

// ------------------------------------------------------------ device logs
// The latest lines from one device (device_logs), filtered here. Studio
// never stores them. iPhone VM logs come from one app process, sampled
// for 2 seconds. Log text is untrusted and only ever set as text.
const logs = { target: null, text: "", at: null, seq: 0 };
function openLogs(target) {
  const c = cards.get(target);
  if (!c) return;
  if (logs.target !== target) {
    logs.target = target;
    logs.text = "";
    logs.at = null;
    logs.seq++;
    // C37: the other device's read is dropped, so its finally won't do this.
    $("logsRefresh").disabled = false;
    $("logsFilter").value = "";
    renderLogs();
  }
  $("logsDevice").textContent = displayName(c);
  $("logsDevice").title = displayName(c);
  $("logsTarget").textContent = target;
  const vphone = c.engine === "vphone";
  $("logsProcessField").hidden = !vphone;
  openPanel("logsDialog", c.el.querySelector(".more"));
  if (vphone && !$("logsProcess").value.trim()) {
    setLogsStatus("Enter the app's process name, then press Enter.");
    $("logsProcess").focus();
    return;
  }
  return readLogs();
}
function setLogsStatus(text, isErr) {
  $("logsStatus").textContent = text;
  $("logsStatus").className = "logs-status" + (isErr ? " err" : "");
}
// C35: only the final line breaks go; trailing spaces and tabs are device output.
function logLines() {
  const body = logs.text.replace(/(?:\r?\n)+$/, "");
  const all = body ? body.split(/\r?\n/) : [];
  const query = fold($("logsFilter").value.trim());
  return { all, query, lines: query ? all.filter((line) => fold(line).includes(query)) : all };
}
function renderLogs() {
  const { all, query, lines } = logLines();
  const box = $("logsBox");
  // One block per line, so a wrapped line hangs under its start.
  box.replaceChildren(...lines.map((line) => {
    const row = document.createElement("div");
    row.textContent = line;
    return row;
  }));
  box.hidden = !lines.length;
  box.dataset.lines = String(lines.length);
  $("logsEmpty").hidden = !!lines.length || !logs.at;
  $("logsEmpty").textContent = query && all.length ? "No line contains “" + $("logsFilter").value.trim() + "”." : "The device returned no log lines.";
  $("logsCopy").disabled = !lines.length;
  $("logsCopy").querySelector("span").textContent = query ? "Copy matching lines" : "Copy lines";
  if (!logs.at) return;
  let time = "";
  try {
    time = logs.at.toLocaleTimeString([], { hour: "2-digit", minute: "2-digit", second: "2-digit" });
  } catch {}
  setLogsStatus(query
    ? lines.length + " of " + all.length + " lines match"
    : (all.length === 1 ? "1 line" : all.length + " lines") + (time ? " · read at " + time : ""));
}
async function readLogs() {
  const c = cards.get(logs.target);
  if (!c) return setLogsStatus("This device is no longer running.", true);
  const args = { target: logs.target, lines: Number($("logsLines").value) || 80 };
  if (c.engine === "vphone") {
    const process = $("logsProcess").value.trim();
    if (!process) {
      setLogsStatus("Enter the app's process name first.", true);
      $("logsProcess").focus();
      return;
    }
    args.process = process;
  }
  const seq = ++logs.seq;
  $("logsRefresh").disabled = true;
  setLogsStatus(args.process ? "Sampling " + args.process + " for 2 seconds…" : "Reading logs…");
  try {
    const reply = JSON.parse(await call("device_logs", args));
    if (seq !== logs.seq) return;
    logs.text = typeof reply?.log === "string" ? reply.log : "";
    logs.at = new Date();
    renderLogs();
    // Newest lines are at the bottom.
    $("logsBox").scrollTop = $("logsBox").scrollHeight || 0;
  } catch (err) {
    if (seq === logs.seq) setLogsStatus(err.message, true);
  } finally {
    if (seq === logs.seq) $("logsRefresh").disabled = false;
  }
}
$("closeLogs").onclick = () => $("logsDialog").close();
$("logsRefresh").onclick = () => readLogs();
$("logsLines").onchange = () => readLogs();
$("logsFilter").oninput = () => renderLogs();
// Escape clears the filter first, then closes the panel.
$("logsFilter").onkeydown = (e) => {
  if (e.key !== "Escape" || !$("logsFilter").value) return;
  e.preventDefault();
  e.stopPropagation();
  $("logsFilter").value = "";
  renderLogs();
};
$("logsProcess").onkeydown = (e) => {
  if (e.key !== "Enter") return;
  e.preventDefault();
  readLogs();
};
$("logsCopy").onclick = () => copyText(logLines().lines.join("\n"), $("logsCopy"));

// ------------------------------------------------------------ confirm sheet
// Explains an action Studio cannot undo before it runs. Cancel has focus.
let confirmRun = null;
let confirmReturn = null;
function confirmSheet({ title, context, lines, action, run }) {
  $("confirmTitle").textContent = title;
  $("confirmContext").hidden = !context;
  $("confirmContext").textContent = context || "";
  const text = $("confirmText");
  text.replaceChildren();
  for (const line of lines) {
    const p = document.createElement("p");
    p.textContent = line;
    text.append(p);
  }
  $("confirmSubmit").textContent = action;
  confirmRun = run;
  const from = document.activeElement;
  confirmReturn = from?.closest?.(".card")?.querySelector(".more") || from || null;
  $("confirmDialog").showModal();
  $("cancelConfirm").focus();
}
$("cancelConfirm").onclick = $("closeConfirm").onclick = () => $("confirmDialog").close();
$("confirmDialog").onclose = () => {
  confirmRun = null;
  const active = document.activeElement;
  if ((!active || active === document.body) && confirmReturn?.isConnected) confirmReturn.focus();
  confirmReturn = null;
};
$("confirmForm").onsubmit = async (e) => {
  e.preventDefault();
  const run = confirmRun;
  $("confirmDialog").close();
  if (run) await run();
};
