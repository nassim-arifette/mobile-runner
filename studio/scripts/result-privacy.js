// SEC-13: agent briefs and Activity copies keep element IDs such as
// "#login_button_primary". Only the session token, 48-hex runs and the
// fragment of a Studio URL are masked (maskSecret's broad "#…" rule is
// for the Connect box only).
// C11: a fragment ends before closing punctuation, so "(see …#token)" keeps its ")".
const SECRET_DOTS = "•".repeat(12);
function scrubSecrets(text) {
  return maskStudioLinks(maskToken(text)).replace(/\b[0-9a-f]{48,}\b/gi, SECRET_DOTS);
}
// The session token, in any letter case (a 48-hex token is safe in a pattern).
function maskToken(text) {
  const out = String(text ?? "");
  return token ? out.replace(new RegExp(token, "gi"), SECRET_DOTS) : out;
}
// The fragment of a loopback "http(s)://host:port/…#fragment" link, without
// the punctuation that ends a sentence. Review fixes 4: one pass over the
// text, so a crafted reply cannot keep the page busy (the earlier lazy
// pattern with a lookahead took quadratic time on long punctuation runs).
const LOOPBACK_URL = /https?:\/\/(?:127\.0\.0\.1|localhost|\[::1\]):\d+\//gi;
const URL_SPACE = /\s/;
const FRAGMENT_END = /[\s)\]}>"'<]/;
function maskStudioLinks(text) {
  let out = "";
  let last = 0;
  LOOPBACK_URL.lastIndex = 0;
  for (let m = LOOPBACK_URL.exec(text); m; m = LOOPBACK_URL.exec(text)) {
    let i = LOOPBACK_URL.lastIndex;
    while (i < text.length && text[i] !== "#" && !URL_SPACE.test(text[i])) i++;
    if (text[i] === "#") {
      const start = ++i;
      while (i < text.length && !FRAGMENT_END.test(text[i])) i++;
      let end = i;
      while (end > start && ".,;:!?".includes(text[end - 1])) end--;
      if (end > start) {
        out += text.slice(last, start) + SECRET_DOTS;
        last = end;
      }
    }
    LOOPBACK_URL.lastIndex = i;
  }
  return out + text.slice(last);
}
// C11: run_matrix's reply as Studio shows and exports it (result rows,
// Copy error, the agent prompt, the raw JSON). Error text (error, message
// and *_error) is masked like any runner message, and a failed type_text
// step's error is replaced, since it can echo the typed text (the
// runner's report does the same). Review fixes 4: everything else is
// device output, such as targets, step labels and snapshot elements, and
// stays as sent but for the session token itself, so a label holding a
// hash is shown and copied as it is and a target still matches its card.
// The report path and the evidence file names are kept: they are fetched
// and checked as-is.
const TYPING_FAILED = "Typing failed. Details are hidden because they can contain the typed text.";
const isErrorKey = (key) => key === "error" || key === "message" || /_error$/.test(key ?? "");
function safeResult(res) {
  const keep = new Set(["report", "screenshot", "log"]);
  const walk = (v, key) => {
    if (typeof v === "string") return keep.has(key) ? v : isErrorKey(key) ? scrubSecrets(v) : maskToken(v);
    if (Array.isArray(v)) return v.map((x) => walk(x, key));
    if (!isRecord(v)) return v;
    // fromEntries defines keys as data, so a "__proto__" key stays a key.
    const out = Object.fromEntries(Object.entries(v).map(([k, x]) => [k, walk(x, k)]));
    if (v.tool === "type_text" && typeof v.error === "string") out.error = TYPING_FAILED;
    return out;
  };
  return walk(res);
}
function resultActions(row, run) {
  const box = document.createElement("div");
  box.className = "result-actions";
  if (cards.has(row.target)) {
    const show = document.createElement("button");
    show.type = "button";
    show.className = "btn sm";
    show.textContent = "Show device";
    show.onclick = () => showDevice(row.target);
    box.append(show);
  }
  if (!row.ok) {
    const brief = document.createElement("button");
    brief.type = "button";
    brief.className = "btn sm ghost";
    brief.textContent = "Copy agent prompt";
    brief.title = "Copy a brief about this failure for your AI agent";
    brief.onclick = () => copyText(agentBrief(row.target, failureFor(row.target, run)), brief);
    box.append(brief);
  }
  return box;
}
