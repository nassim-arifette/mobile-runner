//! Loopback HTTP transport. Check the Host and token before dispatching any
//! private route. Long-running fleet calls run outside the HTTP worker pool.

use super::{
    host::memory, links, metadata::actor_header, preferences::prefs_response, Boot, Desk, Info,
    Refusal, Ticket, ACTIVITY_MAX, BOOT_QUEUE, LOCAL, PAGE, TEXT,
};
use crate::{actions::Reply, fleet::Fleet, proc::read_limited};
use anyhow::{Context, Result};
use serde::Deserialize;
use serde_json::{json, Value};
use std::{
    io::Read,
    path::{Path, PathBuf},
    sync::{atomic::Ordering, mpsc, Arc, Mutex, OnceLock, PoisonError},
    thread,
};
use tiny_http::{Header, Method, Request, Response, Server, StatusCode};

mod preview;
pub(super) use preview::PreviewPool;

#[cfg(test)]
mod tests;

/// Threads that read HTTP requests. A `/call` or `/upload` runs on its own
/// thread once admitted, so these only ever serve short routes and stay free
/// for `/control`, `/activity` and the status routes.
const HTTP_WORKERS: usize = 4;
/// Admitted long requests running at once, the fleet's
/// session limit. Beyond it Studio answers 503.
const CALLS_MAX: usize = 64;

/// Events in one `GET /activity` reply when `limit` is absent.
const ACTIVITY_PAGE: usize = 100;

type HttpReply = (u16, &'static str, Vec<u8>);

/// What `/call` hands to a boot worker.
struct Booting {
    admitted: Admitted,
    call: Call,
    boot: Boot,
}

/// Boot workers in Studio: Android boots that run at once.
fn boot_workers() -> usize {
    crate::android::boot_parallelism().unwrap_or(1).min(8)
}

#[derive(Deserialize)]
struct Call {
    name: String,
    #[serde(default = "empty")]
    arguments: Value,
}
#[derive(Deserialize)]
struct Preview {
    target: String,
    previous: Option<String>,
    max_width: Option<u32>,
    #[serde(default)]
    live: bool,
}
fn empty() -> Value {
    json!({})
}

pub struct Studio {
    pub url: String,
    server: Server,
    token: String,
    host: String,
    prefs: PathBuf,
    reports: PathBuf,
}
impl Studio {
    pub fn new() -> Result<Self> {
        let server = Server::http(("127.0.0.1", 0)).map_err(|e| anyhow::anyhow!("{e}"))?;
        let host = server
            .server_addr()
            .to_ip()
            .context("missing loopback address")?
            .to_string();
        let mut bytes = [0u8; 24];
        getrandom::getrandom(&mut bytes).map_err(|e| anyhow::anyhow!("{e}"))?;
        let token = bytes.iter().map(|b| format!("{b:02x}")).collect::<String>();
        Ok(Self {
            url: format!("http://{host}/#{token}"),
            server,
            token,
            host,
            prefs: crate::proc::home().join("studio-prefs.json"),
            reports: crate::evidence::root()?,
        })
    }
    /// Tells the person on stderr how to open Studio. A terminal shows the
    /// whole link after `label`, as before. Anywhere else (MCP hosts, CI and
    /// pipes, which keep stderr in logs) the session token never reaches
    /// stderr: the link goes to this Studio's own file in the runner home
    /// (`link_name`), readable only by this user, and the line shows the
    /// address and that file. `forget_link` removes the file on exit.
    pub fn announce(&self, label: &str) {
        links::announce(label, &self.host, &self.url);
    }

    pub fn run(self, f: Fleet) {
        let desk = Arc::new(Desk::new(f.clone()).with_secret(&self.token));
        // An MCP server in this process (mcp --studio) reports to this desk.
        let _ = LOCAL.set(desk.clone());
        // A queue of cold boots must not starve taps, session discovery or
        // previews on devices that are already running.
        let (boots, rx) = mpsc::sync_channel::<Booting>(BOOT_QUEUE);
        let pending = Mutex::new(rx);
        thread::scope(|scope| {
            for _ in 0..boot_workers() {
                scope.spawn(|| boot_worker(&pending, &f));
            }
            let router = Router {
                fleet: &f,
                token: &self.token,
                host: &self.host,
                boots: &boots,
                prefs: &self.prefs,
                reports: &self.reports,
                desk: &desk,
            };
            thread::scope(|http| {
                let serve = || router.serve(&self.server);
                for _ in 1..HTTP_WORKERS {
                    http.spawn(serve);
                }
                serve();
            });
            drop(boots);
        });
    }
}

/// The worker pool borrows one immutable routing context. The boot channel
/// closes only after the last HTTP worker has finished.
struct Router<'a> {
    fleet: &'a Fleet,
    token: &'a str,
    host: &'a str,
    boots: &'a mpsc::SyncSender<Booting>,
    prefs: &'a Path,
    reports: &'a Path,
    desk: &'a Arc<Desk>,
}

fn header<'a>(req: &'a Request, name: &'static str) -> Option<&'a str> {
    req.headers()
        .iter()
        .find(|h| h.field.equiv(name))
        .map(|h| h.value.as_str())
}

impl Router<'_> {
    fn serve(&self, server: &Server) {
        for req in server.incoming_requests() {
            self.route(req);
        }
    }

    fn route(&self, mut req: Request) {
        if header(&req, "Host") != Some(self.host) {
            return send(req, 403, "text/plain", b"Invalid host".to_vec());
        }
        if req.method() == &Method::Get && req.url() == "/" {
            return send(req, 200, "text/html; charset=utf-8", PAGE.to_vec());
        }
        if header(&req, "X-Mobile-Token") != Some(self.token) {
            return send(req, 403, "text/plain", b"Session token required".to_vec());
        }

        if let Some(path) = req.url().strip_prefix("/evidence/") {
            // Read-only. Every refusal is the same empty 404.
            let file = (req.method() == &Method::Get)
                .then(|| crate::evidence::serve(self.reports, path))
                .flatten();
            return match file {
                Some((mime, bytes)) => send(req, 200, mime, bytes),
                None => send(req, 404, "text/plain", vec![]),
            };
        }

        let method = req.method().clone();
        let (status, mime, body) = match req.url() {
            "/control" => control_response(&method, req.as_reader(), self.desk),
            url if url.split('?').next() == Some("/activity") => {
                activity_response(&method, url, self.desk)
            }
            "/prefs" => prefs_response(&method, req.as_reader(), self.prefs, self.token),
            "/host" => host_response(&method, self.desk),
            "/profile" => return self.profile(req),
            "/x86sim" => return self.x86sim(req),
            "/matrix-status" => matrix_status(&method, self.fleet),
            "/keep-awake" => keep_awake_response(&method, req.as_reader(), self.fleet),
            "/preview" if method == Method::Post => return self.desk.previews.submit(req, self),
            "/upload" if method == Method::Post => return self.upload(req),
            "/call" if method == Method::Post => return self.call(req),
            "/mcp-config" if method == Method::Get => self.mcp_config(),
            _ => (404, "text/plain", vec![]),
        };
        send(req, status, mime, body);
    }

    fn mcp_config(&self) -> HttpReply {
        let exe = std::env::current_exe().unwrap_or_else(|_| "mobile-runner".into());
        let cfg = json!({
            "mcpServers": {
                "mobile-runner": {
                    "command": exe,
                    "args": ["mcp", "--join"],
                    "env": {"MOBILE_STUDIO_URL": format!("http://{}/#{}", self.host, self.token)}
                }
            }
        });
        (
            200,
            "application/json",
            serde_json::to_vec_pretty(&cfg).unwrap(),
        )
    }

    /// Host metrics do not take control of a phone, keep it awake or add
    /// entries to the agent feed. A slow sampler shares the bounded pool
    /// for long calls, leaving the HTTP workers free for control requests.
    fn profile(&self, mut req: Request) {
        #[derive(Deserialize)]
        #[serde(deny_unknown_fields)]
        struct Query {
            target: String,
        }
        if req.method() != &Method::Post {
            return send(req, 405, TEXT, b"Use POST for /profile".to_vec());
        }
        let query = read_limited(req.as_reader(), 1024)
            .ok()
            .and_then(|bytes| serde_json::from_slice::<Query>(&bytes).ok())
            .filter(|q| crate::fleet::valid_target(&q.target));
        let Some(Query { target }) = query else {
            return send(req, 400, TEXT, b"Provide one valid target".to_vec());
        };
        let Some((session, source)) = self.fleet.profile_source(&target) else {
            return send(req, 404, TEXT, b"No active session".to_vec());
        };
        let fleet = self.fleet.clone();
        let reply = move |reading: crate::profile::Reading| {
            if fleet.session_id(&target) != Some(session) {
                return send(req, 404, TEXT, b"Session ended".to_vec());
            }
            let mut row = serde_json::to_value(reading).unwrap();
            row["target"] = json!(target);
            row["session"] = json!(session);
            send(req, 200, "application/json", row.to_string().into_bytes());
        };
        let Some(slot) = CallSlot::take(self.desk) else {
            return reply(crate::profile::Reading::empty("busy"));
        };
        let _ = thread::Builder::new()
            .name("studio-profile".into())
            .spawn(move || {
                reply(slot.0.profiler.read(&source));
            });
    }

    /// The local panel can access native operations outside the managed MCP
    /// tool set. Keep joined agents on the managed route.
    fn x86sim(&self, mut req: Request) {
        if req.method() != &Method::Post
            || header(&req, "X-Mobile-Actor").is_some()
            || header(&req, "Origin") != Some(format!("http://{}", self.host).as_str())
            || header(&req, "Content-Type") != Some("application/json")
        {
            return send(
                req,
                403,
                TEXT,
                b"Use the local Studio x86Sim panel".to_vec(),
            );
        }
        let Some(slot) = CallSlot::take(self.desk) else {
            return send(req, 503, TEXT, b"Studio is busy, retry later".to_vec());
        };
        let _ = thread::Builder::new()
            .name("studio-x86sim".into())
            .spawn(move || {
                let result = read_limited(req.as_reader(), 128 * 1024)
                    .and_then(|bytes| slot.0.x86sim.request(&bytes))
                    .map(Reply::from);
                respond(req, result);
            });
    }

    /// Both uploads and tool calls honor manual control before entering a queue.
    fn admit(&self, req: Request, info: Info) -> Option<Admitted> {
        // Agents name themselves. Studio's own page never sends this header.
        let actor = header(&req, "X-Mobile-Actor").map(actor_header);
        match self.desk.admit(actor, info) {
            Ok(ticket) => Some(Admitted { req, ticket }),
            Err(refusal) => {
                send(req, 409, TEXT, refusal.into_bytes());
                None
            }
        }
    }

    fn upload(&self, req: Request) {
        let target = match upload_target(
            header(&req, "X-Mobile-Target-Uri"),
            header(&req, "X-Mobile-Target"),
        ) {
            Ok(target) => target,
            Err(message) => return send(req, 400, TEXT, message.as_bytes().to_vec()),
        };
        let ext = header(&req, "X-Mobile-Ext")
            .unwrap_or("apk")
            .to_ascii_lowercase();
        if !matches!(ext.as_str(), "apk" | "ipa") {
            return send(
                req,
                400,
                TEXT,
                b"Only .apk or .ipa files are supported".to_vec(),
            );
        }
        let Some(admitted) = self.admit(req, Info::upload(&target, &ext)) else {
            return;
        };
        let (gate, fleet) = (admitted.ticket.gate(), self.fleet.clone());
        admitted.detach(move |req| {
            const MAX: u64 = 256 * 1024 * 1024;
            let expected = req.body_length().map(|len| len as u64);
            anyhow::ensure!(
                expected.is_none_or(|len| len <= MAX),
                "upload exceeds 256 MiB"
            );
            let mut tmp = tempfile::Builder::new()
                .suffix(&format!(".{ext}"))
                .tempfile()?;
            let bytes = std::io::copy(&mut req.as_reader().take(MAX + 1), tmp.as_file_mut())?;
            anyhow::ensure!(bytes <= MAX, "upload exceeds 256 MiB");
            anyhow::ensure!(expected.is_none_or(|len| len == bytes), "incomplete upload");
            let tmp = tmp.into_temp_path();
            let path = tmp.to_string_lossy().into_owned();
            let install = json!({"target": target, "path": path});
            crate::fleet::gated(gate, || fleet.call("install", install))
        });
    }

    fn call(&self, mut req: Request) {
        let call = read_limited(req.as_reader(), 1024 * 1024)
            .and_then(|bytes| Ok(serde_json::from_slice::<Call>(&bytes)?));
        let call = match call {
            Ok(call) => call,
            Err(error) => return respond(req, Err(error)),
        };
        let Some(admitted) = self.admit(req, Info::new(&call.name, &call.arguments)) else {
            return;
        };
        if matches!(call.name.as_str(), "start_android" | "start_pair") {
            let boot = self.desk.enqueue(admitted.ticket.info.shown.clone());
            // A refused boot drops its `Boot`, which leaves the queue.
            if let Err(
                mpsc::TrySendError::Full(Booting { admitted, .. })
                | mpsc::TrySendError::Disconnected(Booting { admitted, .. }),
            ) = self.boots.try_send(Booting {
                admitted,
                call,
                boot,
            }) {
                admitted.busy("text/plain", "Android boot queue full, retry later");
            }
            return;
        }
        let gate = admitted.ticket.gate();
        if call.name == "sessions" {
            // Polled often, and never waits for a device.
            let result = crate::fleet::gated(gate, || self.fleet.call(&call.name, call.arguments));
            return admitted.finish(result);
        }
        let fleet = self.fleet.clone();
        admitted
            .detach(move |_| crate::fleet::gated(gate, || fleet.call(&call.name, call.arguments)));
    }
}

fn matrix_status(method: &Method, fleet: &Fleet) -> HttpReply {
    if method != &Method::Get {
        return (405, TEXT, b"Use GET for /matrix-status".to_vec());
    }
    (
        200,
        "application/json",
        fleet.matrix_status().to_string().into_bytes(),
    )
}

/// The request and its activity ticket travel together until the HTTP reply.
struct Admitted {
    req: Request,
    ticket: Ticket,
}

impl Admitted {
    fn finish(self, result: Result<Reply>) {
        respond(self.req, self.ticket.finish(result));
    }

    fn busy(self, mime: &str, message: &'static str) {
        let _ = self.ticket.finish(Err(anyhow::anyhow!(message)));
        send(self.req, 503, mime, message.as_bytes().to_vec());
    }

    /// Waiting for a device must never occupy an HTTP worker. Over capacity,
    /// reject the request before reading an upload or executing a tool.
    fn detach(mut self, run: impl FnOnce(&mut Request) -> Result<Reply> + Send + 'static) {
        let Some(slot) = CallSlot::take(&self.ticket.desk) else {
            return self.busy(TEXT, "Studio is busy, retry later");
        };
        let job = move || {
            let _slot = slot;
            let result = run(&mut self.req);
            self.finish(result);
        };
        // If no thread can be started, the job is dropped: tiny_http answers
        // the request with 500, the call leaves `running` and frees its slot.
        let _ = thread::Builder::new().name("studio-call".into()).spawn(job);
    }
}

/// One of the `CALLS_MAX` calls that may run at once. Dropping it frees it.
struct CallSlot(Arc<Desk>);

impl CallSlot {
    fn take(desk: &Arc<Desk>) -> Option<Self> {
        let slot = Self(desk.clone());
        // Over the limit, dropping `slot` gives the count back.
        (desk.calls.fetch_add(1, Ordering::AcqRel) < CALLS_MAX).then_some(slot)
    }
}

impl Drop for CallSlot {
    fn drop(&mut self) {
        self.0.calls.fetch_sub(1, Ordering::AcqRel);
    }
}

/// The `/upload` target. `X-Mobile-Target-Uri` holds it percent-encoded as
/// UTF-8 (`encodeURIComponent`), so it can carry any target name exactly,
/// spaces and non-Latin letters included. It is decoded strictly and never
/// trimmed. Without it, `X-Mobile-Target` as sent, then `main`.
fn upload_target(encoded: Option<&str>, raw: Option<&str>) -> Result<String, &'static str> {
    match encoded {
        Some(encoded) => percent_decode(encoded).ok_or("invalid X-Mobile-Target-Uri"),
        None => Ok(raw.unwrap_or("main").to_owned()),
    }
}

/// Decodes `%XX` escapes. `None` for a `%` without two hex digits, or bytes
/// that are not UTF-8. Other characters stand for themselves.
fn percent_decode(text: &str) -> Option<String> {
    let bytes = text.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' {
            let hex = bytes.get(i + 1..i + 3)?;
            if !hex.iter().all(u8::is_ascii_hexdigit) {
                return None;
            }
            let hex = std::str::from_utf8(hex).ok()?;
            out.push(u8::from_str_radix(hex, 16).ok()?);
            i += 3;
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    String::from_utf8(out).ok()
}

/// Runs the boots that `/call` queues, one at a time, until the queue closes.
/// A boot is `running` from when this worker takes it until its reply is
/// sent.
fn boot_worker(pending: &Mutex<mpsc::Receiver<Booting>>, fleet: &Fleet) {
    loop {
        let next = pending
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .recv();
        let Ok(Booting {
            admitted,
            call,
            boot,
        }) = next
        else {
            break;
        };
        boot.start();
        let gate = admitted.ticket.gate();
        let result = crate::fleet::gated(gate, || fleet.call(&call.name, call.arguments));
        admitted.finish(result);
        drop(boot);
    }
}

fn respond(req: Request, result: Result<Reply>) {
    match result {
        Ok(Reply::Image(png)) => send(req, 200, "image/png", png),
        Ok(Reply::Text(s)) => send(req, 200, "text/plain; charset=utf-8", s.into_bytes()),
        Err(e) if e.is::<Refusal>() => send(req, 409, TEXT, e.to_string().into_bytes()),
        Err(e) => send_with_code(
            req,
            400,
            "text/plain; charset=utf-8",
            format!("{e:#}").into_bytes(),
            crate::tool_error::code(&e),
        ),
    }
}

fn send(req: Request, status: u16, mime: &str, bytes: Vec<u8>) {
    send_with_code(req, status, mime, bytes, None);
}

fn send_with_code(req: Request, status: u16, mime: &str, bytes: Vec<u8>, code: Option<&str>) {
    let mut res = Response::from_data(bytes).with_status_code(StatusCode(status));
    if let Some(code) = code {
        res.add_header(Header::from_bytes("X-Mobile-Error-Code", code).unwrap());
    }
    for (k, v) in [
        ("Content-Type", mime),
        ("Cache-Control", "no-store"),
        ("Referrer-Policy", "no-referrer"),
        ("X-Content-Type-Options", "nosniff"),
        ("X-Frame-Options", "DENY"),
        ("Content-Security-Policy", studio_csp()),
    ] {
        res.add_header(Header::from_bytes(k, v).unwrap());
    }
    let _ = req.respond(res);
}

/// The page's own policy, from its `<meta http-equiv="Content-Security-Policy">`,
/// plus `frame-ancestors 'none'`, which a meta tag cannot carry. `send` adds
/// it to every reply. It is harmless on JSON, text and PNG replies.
fn studio_csp() -> &'static str {
    static CSP: OnceLock<String> = OnceLock::new();
    CSP.get_or_init(|| {
        let page = std::str::from_utf8(PAGE).unwrap_or_default();
        header_policy(meta_csp(page))
    })
}

/// The `Content-Security-Policy` header for a meta policy. Line breaks and
/// tabs, as in a policy wrapped over several lines, become spaces, which
/// CSP reads the same. A header value must be printable ASCII: tiny_http
/// would send a CR or LF as it is, which splits the reply's headers. Without
/// a usable meta policy, the page loads nothing, which a test catches.
fn header_policy(meta: Option<&str>) -> String {
    let policy = meta
        .map(|p| p.split_ascii_whitespace().collect::<Vec<_>>().join(" "))
        .filter(|p| !p.is_empty() && p.bytes().all(|b| (0x20..=0x7e).contains(&b)))
        .unwrap_or_else(|| "default-src 'none'".into());
    format!("{policy}; frame-ancestors 'none'")
}

/// The `content` of the first `<meta>` tag whose `http-equiv` is
/// `Content-Security-Policy`, without a trailing `;`.
fn meta_csp(page: &str) -> Option<&str> {
    // ASCII lowercasing keeps every byte offset.
    let lower = page.to_ascii_lowercase();
    lower.match_indices("<meta").find_map(|(at, _)| {
        let end = at + lower[at..].find('>')?;
        let tag = &lower[at..end];
        if !tag.contains(r#"http-equiv="content-security-policy""#) {
            return None;
        }
        let start = at + tag.find(r#"content=""#)? + r#"content=""#.len();
        let stop = start + page[start..end].find('"')?;
        Some(page[start..stop].trim().trim_end_matches(';').trim_end())
    })
}

/// Reads `since` and `limit` from a `/activity` query string. Other
/// parameters are ignored.
fn page(url: &str) -> Result<(u64, usize), &'static str> {
    let query = url.split_once('?').map_or("", |(_, query)| query);
    let (mut since, mut limit) = (0, ACTIVITY_PAGE);
    for pair in query.split('&').filter(|pair| !pair.is_empty()) {
        let (key, value) = pair.split_once('=').unwrap_or((pair, ""));
        match key {
            "since" => {
                since = value.parse().map_err(|_| "since must be a whole number")?;
            }
            "limit" => {
                limit = value
                    .parse()
                    .ok()
                    .filter(|n| (1..=ACTIVITY_MAX).contains(n))
                    .ok_or("limit must be between 1 and 200")?;
            }
            _ => {}
        }
    }
    Ok((since, limit))
}

/// `GET /activity?since=<id>&limit=<n>`.
fn activity_response(method: &Method, url: &str, desk: &Desk) -> HttpReply {
    if method != &Method::Get {
        return (405, TEXT, b"Use GET for /activity".to_vec());
    }
    match page(url) {
        Ok((since, limit)) => (
            200,
            "application/json",
            serde_json::to_vec(&desk.activity(since, limit)).unwrap(),
        ),
        Err(message) => (400, TEXT, message.as_bytes().to_vec()),
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Control {
    target: String,
    owner: String,
}

/// `GET /control` lists the targets under manual control. `POST /control`
/// takes a target over (`"owner": "human"`) or hands it back (`"agent"`).
fn control_response(method: &Method, body: impl Read, desk: &Desk) -> HttpReply {
    let reply = |value: &Value| (200, "application/json", serde_json::to_vec(value).unwrap());
    let fail = |message: &str| (400, TEXT, message.as_bytes().to_vec());
    match method {
        Method::Get => reply(&desk.held()),
        Method::Post => {
            let Ok(bytes) = read_limited(body, 1024) else {
                return fail("control requests are limited to 1 KiB");
            };
            let Ok(request) = serde_json::from_slice::<Control>(&bytes) else {
                return fail(r#"send {"target":"<target>","owner":"human"} or "owner":"agent""#);
            };
            let target = request.target.as_str();
            if target.is_empty() || target.len() > 80 || target.chars().any(char::is_control) {
                return fail("invalid target name");
            }
            let human = match request.owner.as_str() {
                "human" => true,
                "agent" => false,
                _ => return fail(r#"owner must be "human" or "agent""#),
            };
            match desk.control(target, human) {
                Ok(()) => {
                    let mut value = desk.held();
                    value["ok"] = json!(true);
                    value["target"] = json!(target);
                    value["owner"] = json!(request.owner);
                    reply(&value)
                }
                Err(message) => fail(&message),
            }
        }
        _ => (405, TEXT, b"Use GET or POST for /control".to_vec()),
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct KeepAwake {
    target: String,
    on: bool,
}

/// `POST /keep-awake` stops (`"on": true`) or allows (`false`) the idle
/// monitor pausing one target.
fn keep_awake_response(method: &Method, body: impl Read, fleet: &Fleet) -> HttpReply {
    let fail = |message: &str| (400, TEXT, message.as_bytes().to_vec());
    if method != &Method::Post {
        return (405, TEXT, b"Use POST for /keep-awake".to_vec());
    }
    let Ok(bytes) = read_limited(body, 1024) else {
        return fail("keep-awake requests are limited to 1 KiB");
    };
    let Ok(request) = serde_json::from_slice::<KeepAwake>(&bytes) else {
        return fail(r#"send {"target":"<target>","on":true} or "on":false"#);
    };
    match fleet.keep_awake(&request.target, request.on) {
        Ok(awake) => {
            let reply = json!({"ok": true, "target": request.target, "on": request.on, "keep_awake": awake});
            (200, "application/json", reply.to_string().into_bytes())
        }
        Err(message) => fail(&message),
    }
}

/// `GET /host`: memory headroom, Studio's boot queue and the idle pause.
fn host_response(method: &Method, desk: &Desk) -> HttpReply {
    if method != &Method::Get {
        return (405, TEXT, b"Use GET for /host".to_vec());
    }
    let mut reply = serde_json::to_value(memory()).unwrap();
    reply["os"] = json!(std::env::consts::OS);
    reply["boot"] = desk.boot_status(boot_workers());
    reply["idle_pause_secs"] = json!(crate::fleet::idle_pause_secs());
    (200, "application/json", reply.to_string().into_bytes())
}
