
// ------------------------------------------------------------ agent (MCP)
// GET /mcp-config only when the panel opens. The config (with the session
// token) lives in memory while the page is open and is never stored.
const AGENT_CLIENTS = {
  claude: "Save it as .mcp.json in your project folder, or merge it into the one you have.",
  codex: "Add it to ~/.codex/config.toml.",
  cursor: "Save it as .cursor/mcp.json in your project, or ~/.cursor/mcp.json for every project.",
  other: "Most MCP clients accept this JSON in their MCP server settings.",
};
let mcpConfig = null;
let mcpRaw = "";
let mcpRevealed = false;
function agentClient() {
  return AGENT_CLIENTS[prefs.data.agentClient] ? prefs.data.agentClient : "claude";
}
const tomlKey = (key) => (/^[A-Za-z0-9_-]+$/.test(key) ? key : JSON.stringify(key));
function formatMcp(config, client) {
  if (client !== "codex") return JSON.stringify(config, null, 2);
  const lines = [];
  for (const [name, server] of Object.entries(config.mcpServers || {})) {
    lines.push("[mcp_servers." + tomlKey(name) + "]");
    if (server.command !== undefined) lines.push("command = " + JSON.stringify(String(server.command)));
    if (Array.isArray(server.args)) lines.push("args = [" + server.args.map((a) => JSON.stringify(String(a))).join(", ") + "]");
    const env = Object.entries(server.env || {});
    if (env.length)
      lines.push("env = { " + env.map(([k, v]) => tomlKey(k) + " = " + JSON.stringify(String(v))).join(", ") + " }");
    lines.push("");
  }
  return lines.join("\n").trim();
}
// The session token follows "#" in MOBILE_STUDIO_URL.
function maskSecret(text) {
  const dots = "•".repeat(12);
  const out = token ? text.split("#" + token).join("#" + dots) : text;
  return out.replace(/#[A-Za-z0-9_.~%-]{12,}/g, "#" + dots);
}
function mcpText() {
  return mcpConfig ? formatMcp(mcpConfig, agentClient()) : mcpRaw;
}
function agentPrompt() {
  const first = [...cards.values()][0];
  return first
    ? "Use mobile-runner to take a screenshot of " + first.target + " and tell me what is on the screen."
    : "Use mobile-runner to list the available devices, start an Android emulator and take a screenshot.";
}
function renderMcpDevices() {
  const list = $("mcpDevices");
  list.replaceChildren();
  for (const c of cards.values()) {
    const row = document.createElement("div");
    row.className = "agent-device";
    const name = document.createElement("span");
    name.className = "agent-device-name";
    name.textContent = displayName(c);
    name.setAttribute("dir", "auto");
    const id = document.createElement("code");
    id.textContent = c.target;
    id.title = "Agent ID";
    row.append(name, id);
    list.append(row);
  }
  if (!cards.size) {
    const p = document.createElement("p");
    p.className = "agent-empty";
    p.textContent = "No device is running. Agents can start one too.";
    list.append(p);
  }
  $("mcpPrompt").textContent = agentPrompt();
}
function renderMcp() {
  const client = agentClient();
  for (const b of document.querySelectorAll("[data-client]"))
    b.setAttribute("aria-pressed", String(b.dataset.client === client));
  $("mcpWhere").textContent = AGENT_CLIENTS[client];
  const text = mcpText();
  $("mcpCode").textContent = text ? (mcpRevealed ? text : maskSecret(text)) : "Loading…";
  $("mcpReveal").setAttribute("aria-pressed", String(mcpRevealed));
  $("mcpReveal").querySelector("span").textContent = mcpRevealed ? "Hide token" : "Reveal token";
  renderMcpDevices();
}
function mcpStatus(text, isErr) {
  $("mcpStatus").className = isErr ? "step-note err" : "step-note ok";
  $("mcpStatus").textContent = text;
}
// The agent panel: Activity (when the runner has /activity) and Connect.
// tab: "activity", "connect", or nothing for Activity once an agent is
// connected and Connect before that.
let mcpLoaded = false;
async function showMcpModal(tab) {
  const opening = !$("mcpDialog").open;
  if (opening) mcpLoaded = false;
  const wanted = tab === "activity" || tab === "connect"
    ? tab
    : activity.supported === true && activity.agents.length ? "activity" : "connect";
  openPanel("mcpDialog", $("copyMcp"));
  syncAgentPanel();
  await showAgentTab(wanted, opening && activity.supported === true);
}
async function loadMcpConfig() {
  if (mcpLoaded) return renderMcp();
  mcpLoaded = true;
  mcpRevealed = false;
  mcpStatus("");
  renderMcp();
  try {
    const res = await authFetch("/mcp-config");
    if (!res.ok) throw new Error(await res.text());
    mcpRaw = await res.text();
    try {
      mcpConfig = JSON.parse(mcpRaw);
    } catch {
      mcpConfig = null;
    }
    renderMcp();
  } catch (err) {
    mcpLoaded = false;
    $("mcpCode").textContent = "";
    mcpStatus("Couldn't load the configuration. " + String(err.message || err), true);
  }
}
$("copyMcp").onclick = () => showMcpModal();
$("closeMcp").onclick = () => $("mcpDialog").close();
for (const b of document.querySelectorAll("[data-client]"))
  b.onclick = () => {
    setPref("agentClient", b.dataset.client);
    mcpStatus("");
    renderMcp();
  };
$("mcpReveal").onclick = () => {
  mcpRevealed = !mcpRevealed;
  renderMcp();
};
// SEC-05: masks the token again and drops the revealed text from the page.
function hideMcpSecret() {
  mcpRevealed = false;
  mcpLoaded = false;
  $("mcpCode").textContent = "";
  $("mcpReveal").setAttribute("aria-pressed", "false");
  $("mcpReveal").querySelector("span").textContent = "Reveal token";
}
$("copyMcpBtn").onclick = async () => {
  const text = mcpText();
  if (!text) return;
  try {
    await navigator.clipboard.writeText(text);
    flashLabel($("copyMcpBtn"), "Copied");
    mcpStatus("Agent config copied. Paste it, then restart the agent.");
  } catch {
    mcpStatus("Copy failed. Reveal the token and copy the box by hand.", true);
  }
};
$("copyPrompt").onclick = () => copyText($("mcpPrompt").textContent, $("copyPrompt"));
