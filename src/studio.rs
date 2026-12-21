use crate::{
    actions::Reply,
    fleet::{Access, Fleet, Gate},
    proc::read_limited,
};
use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};
use std::{
    collections::{BTreeMap, VecDeque},
    io::{ErrorKind, Read, Write},
    path::{Path, PathBuf},
    sync::{
        atomic::{AtomicU8, AtomicUsize, Ordering},
        mpsc, Arc, Mutex, MutexGuard, OnceLock, PoisonError,
    },
    thread,
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};
use tiny_http::{Header, Method, Request, Response, Server, StatusCode};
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
pub struct Client {
    agent: ureq::Agent,
    url: String,
    token: String,
}

fn joined_timeout(name: &str, args: &Value) -> Duration {
    let default = Duration::from_secs(630);
    // Match wait_ready's default and maximum in actions.rs. The transport
    // must allow time to return the device result after the wait expires.
    let wait = |args: &Value| {
        Duration::from_millis(
            args["timeout_ms"]
                .as_u64()
                .unwrap_or(180_000)
                .min(5_400_000),
        )
    };
    match name {
        // A joined client may wait behind the entire Studio boot queue.
        "start_android" | "start_pair" => Duration::from_secs((BOOT_QUEUE as u64 + 1) * 1800 + 60),
        "start_ios" | "create_android_avd" => Duration::from_secs(3600),
        "wait_ready" => default.max(wait(args) + Duration::from_secs(60)),
        "run_matrix" => {
            // Preserve the hour for other actions. The longest target sets
            // the readiness budget because targets run in parallel.
            let mut longest = Duration::ZERO;
            if let (Some(targets), Some(steps)) =
                (args["targets"].as_array(), args["steps"].as_array())
            {
                for target in targets.iter().take(64) {
                    let mut total = Duration::ZERO;
                    for step in steps.iter().take(100) {
                        if step["name"] == "wait_ready"
                            && step["only"]
                                .as_array()
                                .is_none_or(|only| only.contains(target))
                        {
                            total += wait(&step["arguments"]);
                        }
                    }
                    longest = longest.max(total);
                }
            }
            Duration::from_secs(3600) + longest
        }
        _ => default,
    }
}

impl Client {
    pub fn from_env() -> Result<Self> {
        let link = std::env::var("MOBILE_STUDIO_URL")
            .context("use the MCP configuration copied from Studio")?;
        let (base, token) = link
            .strip_prefix("http://")
            .and_then(|s| s.split_once("/#"))
            .context("invalid Studio URL")?;
        let addr: std::net::SocketAddr = base.parse()?;
        anyhow::ensure!(
            addr.ip().is_loopback()
                && token.len() == 48
                && token.bytes().all(|b| b.is_ascii_hexdigit()),
            "invalid local Studio address"
        );
        let agent = ureq::AgentBuilder::new().redirects(0).build();
        Ok(Self {
            agent,
            url: format!("http://{addr}/call"),
            token: token.to_owned(),
        })
    }
    pub fn call(&self, name: &str, args: Value) -> Result<Reply> {
        let request = self
            .agent
            .post(&self.url)
            .timeout(joined_timeout(name, &args))
            .set("X-Mobile-Token", &self.token)
            // Studio shows who made the call and applies manual-control
            // holds to it. Scenarios from `run --join` never initialize MCP.
            .set("X-Mobile-Actor", crate::mcp::actor().unwrap_or("run"));
        let result = request.send_json(json!({"name":name,"arguments":args}));
        let r = match result {
            Ok(r) => r,
            Err(ureq::Error::Status(_, r)) => anyhow::bail!("{}", r.into_string()?),
            Err(e) => return Err(e.into()),
        };
        let image = r.header("Content-Type") == Some("image/png");
        let bytes = read_limited(r.into_reader(), crate::proc::LIMIT)?;
        Ok(if image {
            Reply::Image(bytes)
        } else {
            Reply::Text(String::from_utf8(bytes)?)
        })
    }
}
fn send(req: Request, status: u16, mime: &str, bytes: Vec<u8>) {
    let mut res = Response::from_data(bytes).with_status_code(StatusCode(status));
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

/// Studio's page, served by `GET /`.
const PAGE: &[u8] = include_bytes!("../studio/index.html");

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

const BOOT_QUEUE: usize = 8;
/// Threads that read HTTP requests. A `/call` or `/upload` runs on its own
/// thread once admitted, so these only ever serve short routes and stay free
/// for `/control`, `/activity` and the status routes.
const HTTP_WORKERS: usize = 4;
/// Admitted `/call` and `/upload` requests running at once, the fleet's
/// session limit. Beyond it Studio answers 503.
const CALLS_MAX: usize = 64;
const PREVIEW_WORKERS: usize = 4;
const PREVIEW_QUEUE: usize = 16;
const PREVIEW_CACHE_TTL: Duration = Duration::from_millis(120);

#[derive(Clone)]
struct CachedPreview {
    captured_at: Instant,
    tag: String,
    bytes: Arc<Vec<u8>>,
    native: Option<(u32, u32)>,
}

type PreviewCache = Mutex<BTreeMap<(String, Option<u32>), CachedPreview>>;

fn preview_cache() -> &'static PreviewCache {
    static CACHE: OnceLock<PreviewCache> = OnceLock::new();
    CACHE.get_or_init(|| Mutex::new(BTreeMap::new()))
}

fn respond_preview(req: Request, tag: String, bytes: Vec<u8>, native: Option<(u32, u32)>) {
    let mut res = Response::from_data(bytes)
        .with_header(Header::from_bytes("Content-Type", "image/png").unwrap())
        .with_header(Header::from_bytes("Cache-Control", "no-store").unwrap())
        .with_header(Header::from_bytes("X-Mobile-Frame", tag).unwrap());
    if let Some((w, h)) = native {
        res.add_header(Header::from_bytes("X-Mobile-Width", w.to_string()).unwrap());
        res.add_header(Header::from_bytes("X-Mobile-Height", h.to_string()).unwrap());
    }
    let _ = req.respond(res);
}

struct PreviewJob {
    req: Request,
    fleet: Fleet,
    preview: Preview,
    _slot: CallSlot,
}

fn preview_pool() -> &'static mpsc::SyncSender<PreviewJob> {
    static POOL: OnceLock<mpsc::SyncSender<PreviewJob>> = OnceLock::new();
    POOL.get_or_init(|| {
        let (tx, rx) = mpsc::sync_channel::<PreviewJob>(PREVIEW_QUEUE);
        let rx = Arc::new(Mutex::new(rx));
        for i in 0..PREVIEW_WORKERS {
            let rx = rx.clone();
            let _ = thread::Builder::new()
                .name(format!("studio-preview-{i}"))
                .spawn(move || loop {
                    let job = {
                        let guard = rx.lock().unwrap_or_else(PoisonError::into_inner);
                        guard.recv()
                    };
                    let Ok(PreviewJob {
                        req,
                        fleet,
                        preview,
                        _slot,
                    }) = job
                    else {
                        break;
                    };
                    let key = (preview.target.clone(), preview.max_width);
                    // Short-TTL server-side cache deduplicates multi-tab polls without
                    // touching the device or holding its Runner mutex.
                    let cached = preview_cache()
                        .lock()
                        .unwrap_or_else(PoisonError::into_inner)
                        .get(&key)
                        .filter(|c| c.captured_at.elapsed() < PREVIEW_CACHE_TTL)
                        .cloned();
                    if let Some(c) = cached {
                        if !preview.live {
                            if preview.previous.as_deref() == Some(c.tag.as_str()) {
                                send(req, 204, "text/plain", vec![]);
                            } else {
                                respond_preview(req, c.tag, (*c.bytes).clone(), c.native);
                            }
                            continue;
                        }
                    }
                    let result = (|| -> Result<_> {
                        let Some(frame) = fleet.preview_since(
                            &preview.target,
                            preview.live,
                            preview.max_width,
                            preview.previous.as_deref(),
                        )?
                        else {
                            return Ok(None);
                        };
                        frame.preview(preview.max_width, preview.previous.as_deref())
                    })();
                    match result {
                        Ok(Some((tag, bytes, native))) => {
                            {
                                let mut cache = preview_cache()
                                    .lock()
                                    .unwrap_or_else(PoisonError::into_inner);
                                if cache.len() >= 64 && !cache.contains_key(&key) {
                                    cache.clear();
                                }
                                cache.insert(
                                    key,
                                    CachedPreview {
                                        captured_at: Instant::now(),
                                        tag: tag.clone(),
                                        bytes: Arc::new(bytes.clone()),
                                        native,
                                    },
                                );
                            }
                            respond_preview(req, tag, bytes, native);
                        }
                        Ok(None) => send(req, 204, "text/plain", vec![]),
                        Err(e) => send(req, 400, "text/plain", format!("{e:#}").into_bytes()),
                    }
                });
        }
        tx
    })
}

#[allow(clippy::too_many_arguments)]
fn route(
    mut req: Request,
    f: &Fleet,
    token: &str,
    host: &str,
    boots: &mpsc::SyncSender<Booting>,
    prefs: &Path,
    reports: &Path,
    desk: &Arc<Desk>,
) {
    let get = |k: &'static str| {
        req.headers()
            .iter()
            .find(|h| h.field.equiv(k))
            .map(|h| h.value.as_str())
    };
    if get("Host") != Some(host) {
        return send(req, 403, "text/plain", b"Invalid host".to_vec());
    }
    if req.method() == &Method::Get && req.url() == "/" {
        return send(req, 200, "text/html; charset=utf-8", PAGE.to_vec());
    }
    if get("X-Mobile-Token") != Some(token) {
        return send(req, 403, "text/plain", b"Session token required".to_vec());
    }
    // Agents name themselves. Studio's own page never sends this header.
    let actor = get("X-Mobile-Actor").map(actor_header);
    if req.url() == "/control" {
        let method = req.method().clone();
        let (status, mime, body) = control_response(&method, req.as_reader(), desk);
        return send(req, status, mime, body);
    }
    if req.url().split('?').next() == Some("/activity") {
        let (status, mime, body) = activity_response(req.method(), req.url(), desk);
        return send(req, status, mime, body);
    }
    if req.url() == "/prefs" {
        let method = req.method().clone();
        let (status, mime, body) = prefs_response(&method, req.as_reader(), prefs, token);
        return send(req, status, mime, body);
    }
    if req.url() == "/host" {
        let (status, mime, body) = host_response(req.method(), desk);
        return send(req, status, mime, body);
    }
    if req.url() == "/matrix-status" {
        let (status, mime, body) = if req.method() == &Method::Get {
            (
                200,
                "application/json",
                f.matrix_status().to_string().into_bytes(),
            )
        } else {
            (405, TEXT, b"Use GET for /matrix-status".to_vec())
        };
        return send(req, status, mime, body);
    }
    if req.url() == "/keep-awake" {
        let method = req.method().clone();
        let (status, mime, body) = keep_awake_response(&method, req.as_reader(), f);
        return send(req, status, mime, body);
    }
    if let Some(path) = req.url().strip_prefix("/evidence/") {
        // Read-only. Every refusal is the same empty 404.
        let file = (req.method() == &Method::Get)
            .then(|| crate::evidence::serve(reports, path))
            .flatten();
        return match file {
            Some((mime, bytes)) => send(req, 200, mime, bytes),
            None => send(req, 404, "text/plain", vec![]),
        };
    }
    if req.method() == &Method::Post && req.url() == "/preview" {
        let preview = match read_limited(req.as_reader(), 2048)
            .and_then(|bytes| Ok(serde_json::from_slice::<Preview>(&bytes)?))
            .and_then(|preview| {
                anyhow::ensure!(
                    preview.max_width.is_none_or(|w| (1..=8192).contains(&w)),
                    "max_width must be between 1 and 8192"
                );
                Ok(preview)
            }) {
            Ok(preview) => preview,
            Err(e) => return send(req, 400, "text/plain", format!("{e:#}").into_bytes()),
        };
        let Some(slot) = CallSlot::take(desk) else {
            return send(req, 503, TEXT, b"Studio is busy, retry later".to_vec());
        };
        // Dispatch live preview capture onto a bounded worker pool with a
        // short-TTL frame cache instead of spawning an OS thread per frame.
        if let Err(mpsc::TrySendError::Full(job) | mpsc::TrySendError::Disconnected(job)) =
            preview_pool().try_send(PreviewJob {
                req,
                fleet: f.clone(),
                preview,
                _slot: slot,
            })
        {
            send(job.req, 503, TEXT, b"Preview queue busy, retry later".to_vec());
        }
        return;
    }
    if req.method() != &Method::Post || req.url() != "/call" {
        if req.method() == &Method::Get && req.url() == "/mcp-config" {
            let exe = std::env::current_exe().unwrap_or_else(|_| "mobile-runner".into());
            let cfg = json!({"mcpServers":{"mobile-runner":{"command":exe,"args":["mcp","--join"],"env":{"MOBILE_STUDIO_URL":format!("http://{host}/#{token}")}}}});
            return send(
                req,
                200,
                "application/json",
                serde_json::to_vec_pretty(&cfg).unwrap(),
            );
        }
        if req.method() == &Method::Post && req.url() == "/artifacts" {
            let ext = get("X-Mobile-Ext").unwrap_or("apk").to_ascii_lowercase();
            if !matches!(ext.as_str(), "apk" | "ipa") {
                return send(
                    req,
                    400,
                    "text/plain; charset=utf-8",
                    b"Only .apk or .ipa files are supported".to_vec(),
                );
            }
            let Some(slot) = CallSlot::take(desk) else {
                return send(req, 503, TEXT, b"Studio is busy, retry later".to_vec());
            };
            let _ = thread::Builder::new()
                .name("studio-artifact".into())
                .spawn(move || {
                    let _slot = slot;
                    let mut req = req;
                    let result = (|| -> Result<Value> {
                        const MAX: u64 = 256 * 1024 * 1024;
                        let expected = req.body_length().map(|len| len as u64);
                        anyhow::ensure!(
                            expected.is_none_or(|len| len <= MAX),
                            "upload exceeds 256 MiB"
                        );
                        let dir = crate::proc::home().join("artifacts");
                        std::fs::create_dir_all(&dir)?;
                        let mut tmp = tempfile::Builder::new()
                            .prefix(".artifact-")
                            .suffix(&format!(".{ext}"))
                            .tempfile_in(&dir)?;
                        let (bytes, sha256) =
                            crate::hash::copy_and_hash(req.as_reader(), tmp.as_file_mut(), MAX)?;
                        anyhow::ensure!(
                            expected.is_none_or(|len| len == bytes),
                            "incomplete upload"
                        );
                        let final_path = dir.join(format!("{sha256}.{ext}"));
                        let deduplicated = if final_path.is_file() {
                            drop(tmp);
                            true
                        } else {
                            match tmp.persist_noclobber(&final_path) {
                                Ok(_) => false,
                                Err(e) if final_path.is_file() => {
                                    drop(e);
                                    true
                                }
                                Err(e) => return Err(e.error.into()),
                            }
                        };
                        Ok(json!({
                            "ok": true,
                            "sha256": sha256,
                            "path": final_path.to_string_lossy(),
                            "bytes": bytes,
                            "deduplicated": deduplicated,
                        }))
                    })();
                    match result {
                        Ok(val) => send(req, 200, "application/json", val.to_string().into_bytes()),
                        Err(e) => send(req, 400, TEXT, format!("{e:#}").into_bytes()),
                    }
                });
            return;
        }
        if req.method() == &Method::Post && req.url() == "/upload" {
            let target = match upload_target(get("X-Mobile-Target-Uri"), get("X-Mobile-Target")) {
                Ok(target) => target,
                Err(message) => return send(req, 400, TEXT, message.as_bytes().to_vec()),
            };
            let ext = get("X-Mobile-Ext").unwrap_or("apk").to_ascii_lowercase();
            if !matches!(ext.as_str(), "apk" | "ipa") {
                return send(
                    req,
                    400,
                    "text/plain; charset=utf-8",
                    b"Only .apk or .ipa files are supported".to_vec(),
                );
            }
            let ticket = match desk.admit(actor, Info::upload(&target, &ext)) {
                Ok(ticket) => ticket,
                Err(refusal) => return send(req, 409, TEXT, refusal.into_bytes()),
            };
            let (gate, fleet) = (ticket.gate(), f.clone());
            return detach(desk, req, ticket, move |req| {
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
        return send(req, 404, "text/plain", vec![]);
    }
    let call = read_limited(req.as_reader(), 1024 * 1024)
        .and_then(|bytes| Ok(serde_json::from_slice::<Call>(&bytes)?));
    let call = match call {
        Ok(call) => call,
        Err(error) => return respond(req, Err(error)),
    };
    let ticket = match desk.admit(actor, Info::new(&call.name, &call.arguments)) {
        Ok(ticket) => ticket,
        Err(refusal) => return send(req, 409, TEXT, refusal.into_bytes()),
    };
    if matches!(call.name.as_str(), "start_android" | "start_pair") {
        let boot = desk.enqueue(ticket.info.shown.clone());
        // A refused boot drops its `Boot`, which leaves the queue.
        if let Err(
            mpsc::TrySendError::Full((req, _, ticket, _))
            | mpsc::TrySendError::Disconnected((req, _, ticket, _)),
        ) = boots.try_send((req, call, ticket, boot))
        {
            const FULL: &str = "Android boot queue full, retry later";
            let _ = ticket.finish(Err(anyhow::anyhow!(FULL)));
            send(req, 503, "text/plain", FULL.as_bytes().to_vec());
        }
        return;
    }
    let gate = ticket.gate();
    if call.name == "sessions" {
        // Polled often, and never waits for a device.
        let result = crate::fleet::gated(gate, || f.call(&call.name, call.arguments));
        return respond(req, ticket.finish(result));
    }
    let fleet = f.clone();
    detach(desk, req, ticket, move |_| {
        crate::fleet::gated(gate, || fleet.call(&call.name, call.arguments))
    });
}

/// Runs an admitted `/call` or `/upload` on its own thread and answers when
/// it ends, so a call that waits for a device never holds an HTTP worker.
/// Past `CALLS_MAX` running calls, answers 503 at once and records the call
/// as failed.
fn detach(
    desk: &Arc<Desk>,
    mut req: Request,
    ticket: Ticket,
    run: impl FnOnce(&mut Request) -> Result<Reply> + Send + 'static,
) {
    let Some(slot) = CallSlot::take(desk) else {
        const BUSY: &str = "Studio is busy, retry later";
        let _ = ticket.finish(Err(anyhow::anyhow!(BUSY)));
        return send(req, 503, TEXT, BUSY.as_bytes().to_vec());
    };
    let job = move || {
        let _slot = slot;
        let result = run(&mut req);
        respond(req, ticket.finish(result));
    };
    // If no thread can be started, the job is dropped: tiny_http answers the
    // request with 500, the call leaves `running` and frees its slot.
    let _ = thread::Builder::new().name("studio-call".into()).spawn(job);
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
        let Ok((req, call, ticket, boot)) = next else {
            break;
        };
        boot.start();
        let gate = ticket.gate();
        let result = crate::fleet::gated(gate, || fleet.call(&call.name, call.arguments));
        respond(req, ticket.finish(result));
        drop(boot);
    }
}

/// A call refused because of manual control. `/call` and `/upload` answer
/// it with 409, as a refusal at admission.
#[derive(Debug)]
struct Refusal(String);

impl std::fmt::Display for Refusal {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for Refusal {}

fn respond(req: Request, result: Result<Reply>) {
    match result {
        Ok(Reply::Image(png)) => send(req, 200, "image/png", png),
        Ok(Reply::Text(s)) => send(req, 200, "text/plain; charset=utf-8", s.into_bytes()),
        Err(e) if e.is::<Refusal>() => send(req, 409, TEXT, e.to_string().into_bytes()),
        Err(e) => send(
            req,
            400,
            "text/plain; charset=utf-8",
            format!("{e:#}").into_bytes(),
        ),
    }
}

/// Largest preferences document accepted by `PUT /prefs`.
const PREFS_MAX: usize = 64 * 1024;
/// Serializes access to the preferences file within this process, also where
/// the file system cannot lock files. Writers cannot interleave, and on
/// Windows a reader never holds the file open while it is being replaced.
/// Held only to read, merge and replace, never while a request waits for
/// another process.
static PREFS_LOCK: Mutex<()> = Mutex::new(());
/// How long a `/prefs` request waits for `<store>.lock`, which other Studio
/// processes, and the other requests of this one, hold to read, merge and
/// replace a small file. A longer wait means a stalled process (suspended,
/// or a slow disk), and the request must not hold one of the `HTTP_WORKERS`
/// for it.
const PREFS_WAIT: Duration = Duration::from_secs(2);
/// The `503` reply of a `PUT` or `PATCH` that waited `PREFS_WAIT`.
const PREFS_BUSY: &str = "preferences are busy, retry";
/// Most lock waits that gave up and still hang. Such a wait keeps its
/// thread until the other process releases the lock, so a process that
/// never does could otherwise pile up threads, one per request. Past this,
/// requests are busy at once. Waits of this process's own requests, at most
/// one per HTTP worker, are not counted until they give up.
const PREFS_STALLED_MAX: usize = 8;
/// Lock waits that gave up and still hang, see `lock_within`.
static PREFS_STALLED: AtomicUsize = AtomicUsize::new(0);

const TEXT: &str = "text/plain; charset=utf-8";

/// Handles `/prefs`, where Studio keeps device display names and UI settings.
/// GET returns the stored object, or `{}` when it is missing or unusable.
/// PUT (or POST) replaces it with one JSON object of at most 64 KiB.
/// PATCH merges one JSON object into it, see `merge_prefs`.
///
/// Every size limit applies to the compact serialization that GET returns,
/// so a stored document never reads back larger than 64 KiB. A request body
/// must also be at most 64 KiB as sent.
///
/// An update that holds the session `token` in a key or a string value, so
/// also one that holds the Studio URL, is refused: the store never holds it.
fn prefs_response(
    method: &Method,
    body: impl Read,
    path: &Path,
    token: &str,
) -> (u16, &'static str, Vec<u8>) {
    let checked = |bytes: Result<Vec<u8>>| -> Result<Vec<u8>> {
        let bytes = bytes?;
        let value: Value = serde_json::from_slice(&bytes)?;
        anyhow::ensure!(
            !holds_token(&value, token),
            "preferences must not contain the session token"
        );
        Ok(bytes)
    };
    match method {
        Method::Get => (
            200,
            "application/json",
            serde_json::to_vec(&load_prefs(path)).unwrap(),
        ),
        Method::Put | Method::Post => {
            match checked(read_prefs(body)).and_then(|bytes| compact(&bytes)) {
                Err(e) => (400, TEXT, format!("{e:#}").into_bytes()),
                Ok(bytes) => store_prefs(path, &bytes),
            }
        }
        Method::Patch => match checked(read_prefs(body)) {
            Err(e) => (400, TEXT, format!("{e:#}").into_bytes()),
            Ok(bytes) => patch_prefs(path, &bytes),
        },
        _ => (405, TEXT, b"Use GET, PUT or PATCH for /prefs".to_vec()),
    }
}

/// A run this long of the token is as good as the token: a Studio URL cut to
/// a 60-character device name still holds 36 of its 48 characters.
const TOKEN_PIECE: usize = 16;

/// Whether a key or a string anywhere in `value` contains `token`, or any
/// `TOKEN_PIECE` characters of it, in any letter case.
fn holds_token(value: &Value, token: &str) -> bool {
    let token = token.to_ascii_lowercase();
    let pieces: Vec<&str> = if token.is_ascii() && token.len() > TOKEN_PIECE {
        (0..=token.len() - TOKEN_PIECE)
            .map(|i| &token[i..i + TOKEN_PIECE])
            .collect()
    } else {
        vec![token.as_str()]
    };
    let has = |text: &str| {
        let text = text.to_ascii_lowercase();
        !token.is_empty() && pieces.iter().any(|piece| text.contains(piece))
    };
    let mut pending = vec![value];
    while let Some(value) = pending.pop() {
        match value {
            Value::String(text) if has(text) => return true,
            Value::Array(items) => pending.extend(items),
            Value::Object(fields) => {
                for (key, value) in fields {
                    if has(key) {
                        return true;
                    }
                    pending.push(value);
                }
            }
            _ => {}
        }
    }
    false
}

/// Merges a checked update into the store under one hold of the lock, so
/// concurrent tabs never drop each other's keys. Replies with the merged
/// object, which is at most 64 KiB like any stored document.
fn patch_prefs(path: &Path, update: &[u8]) -> (u16, &'static str, Vec<u8>) {
    let Ok(Value::Object(update)) = serde_json::from_slice(update) else {
        return (400, TEXT, b"preferences must be a JSON object".to_vec());
    };
    let Ok(_lock) = lock_store(path, false) else {
        return (503, TEXT, PREFS_BUSY.as_bytes().to_vec());
    };
    // Only a missing or unusable store reads as `{}`. A store that cannot be
    // read now is kept rather than replaced by the update alone.
    let mut prefs = match read_store(path) {
        Ok(prefs) => prefs,
        Err(e) => {
            let e = e.context("could not read the current preferences");
            let message = format!("could not save Studio preferences: {e:#}");
            return (500, TEXT, message.into_bytes());
        }
    };
    merge_prefs(&mut prefs, update);
    let prefs = Value::Object(prefs);
    let bytes = serde_json::to_vec(&prefs).unwrap();
    if bytes.len() > PREFS_MAX {
        let message = format!("merged preferences exceed {} KiB", PREFS_MAX / 1024);
        return (400, TEXT, message.into_bytes());
    }
    match write_store(path, &bytes) {
        Ok(()) => {
            let reply = json!({"ok": true, "prefs": prefs});
            (200, "application/json", serde_json::to_vec(&reply).unwrap())
        }
        Err(e) => (
            500,
            TEXT,
            format!("could not save Studio preferences: {e:#}").into_bytes(),
        ),
    }
}

/// Merges `update` into `prefs`. A null deletes the key. An object merges
/// into the object stored under its key, or into `{}` when that value is not
/// an object, and a null inside it deletes that nested key. Every other value,
/// and anything nested deeper, replaces the stored value as a whole.
fn merge_prefs(prefs: &mut Map<String, Value>, update: Map<String, Value>) {
    for (key, value) in update {
        match value {
            Value::Null => {
                prefs.remove(&key);
            }
            Value::Object(fields) => {
                let slot = prefs.entry(key).or_insert_with(empty);
                if !slot.is_object() {
                    *slot = empty();
                }
                let nested = slot.as_object_mut().unwrap();
                for (name, value) in fields {
                    if value.is_null() {
                        nested.remove(&name);
                    } else {
                        nested.insert(name, value);
                    }
                }
            }
            value => {
                prefs.insert(key, value);
            }
        }
    }
}

/// Reads an update and checks that it is one JSON object within the limit.
fn read_prefs(body: impl Read) -> Result<Vec<u8>> {
    let bytes = read_limited(body, PREFS_MAX).map_err(|e| {
        if e.is::<std::io::Error>() {
            e.context("could not read preferences")
        } else {
            anyhow::anyhow!("preferences exceed {} KiB", PREFS_MAX / 1024)
        }
    })?;
    let value: Value = serde_json::from_slice(&bytes).context("preferences must be valid JSON")?;
    anyhow::ensure!(value.is_object(), "preferences must be a JSON object");
    Ok(bytes)
}

/// The checked document as GET returns it: compact, keys sorted, numbers as
/// serde_json writes them. `1e15` is written `1000000000000000.0`, so this
/// can be larger than the request.
fn compact(bytes: &[u8]) -> Result<Vec<u8>> {
    let value: Value = serde_json::from_slice(bytes).context("preferences must be valid JSON")?;
    let bytes = serde_json::to_vec(&value)?;
    anyhow::ensure!(
        bytes.len() <= PREFS_MAX,
        "preferences exceed {} KiB",
        PREFS_MAX / 1024
    );
    Ok(bytes)
}

/// `<store>.lock`, next to the store. Never deleted, so every process locks
/// the same file.
fn lock_path(path: &Path) -> PathBuf {
    let mut name = path.file_name().unwrap_or_default().to_owned();
    name.push(".lock");
    path.with_file_name(name)
}

/// The store was locked for longer than `PREFS_WAIT`.
#[derive(Debug)]
struct Busy;

/// The locks of one access to the store, released when it is dropped.
struct StoreLock {
    /// `<store>.lock`, locked. `None` where the file system cannot lock
    /// files: then only `PREFS_LOCK` applies, as before Studio locked it.
    _file: Option<std::fs::File>,
    _process: MutexGuard<'static, ()>,
}

/// Locks the store for every Studio process that shares the home, through
/// `<store>.lock`, then for this process: shared to read, exclusive to read,
/// merge and replace, so concurrent processes never drop each other's keys.
/// Waits at most `PREFS_WAIT` for the file. The file comes first: each
/// request of this process opens it on its own, so the file lock orders
/// them as well, in the order the system grants it, and `PREFS_LOCK` is
/// never held while a stalled process is waited for.
fn lock_store(path: &Path, shared: bool) -> Result<StoreLock, Busy> {
    let file = match open_lock(path) {
        Some(file) => lock_within(Instant::now() + PREFS_WAIT, &PREFS_STALLED, move || {
            let locked = if shared {
                file.lock_shared()
            } else {
                file.lock()
            };
            locked.map(|()| file)
        })?,
        None => None,
    };
    Ok(StoreLock {
        _file: file,
        _process: PREFS_LOCK.lock().unwrap_or_else(PoisonError::into_inner),
    })
}

/// Opens `<store>.lock`, and its directory, creating them. `None` when that
/// fails: the write that follows reports the actual problem.
fn open_lock(path: &Path) -> Option<std::fs::File> {
    std::fs::create_dir_all(path.parent()?).ok()?;
    std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(lock_path(path))
        .ok()
}

/// Runs `lock`, which waits until it holds a file lock, on its own thread,
/// and waits for it until `deadline`. Returns what `lock` returns once it
/// holds the lock, or `Busy` past the deadline: the thread then drops the
/// file, which releases the lock, as soon as it gets it. A failure means
/// that the file system cannot lock files, as with `ENOLCK` on NFS without
/// a lock daemon, or a network or virtual file system that rejects `flock`
/// or `LockFileEx`: `Ok(None)`, and the process lock alone applies, as
/// before Studio locked the file. `stalled` counts the waits that gave up
/// and whose thread still hangs; with `PREFS_STALLED_MAX` of them, the
/// answer is `Busy` at once and no thread is started.
fn lock_within<T: Send + 'static>(
    deadline: Instant,
    stalled: &'static AtomicUsize,
    lock: impl FnOnce() -> std::io::Result<T> + Send + 'static,
) -> Result<Option<T>, Busy> {
    // Whoever comes second, the thread that ends or the request that gives
    // up, sees the other's mark, so a wait is counted exactly while it hangs
    // after its request gave up.
    const WAITING: u8 = 0;
    const GAVE_UP: u8 = 1;
    const ENDED: u8 = 2;
    if stalled.load(Ordering::SeqCst) >= PREFS_STALLED_MAX {
        return Err(Busy);
    }
    let state = Arc::new(AtomicU8::new(WAITING));
    let (sender, locked) = mpsc::channel();
    let spawned = thread::Builder::new().name("prefs-lock".into()).spawn({
        let state = Arc::clone(&state);
        move || {
            // A lock that came too late is released here, with the channel.
            drop(sender.send(lock()));
            if state.swap(ENDED, Ordering::SeqCst) == GAVE_UP {
                stalled.fetch_sub(1, Ordering::SeqCst);
            }
        }
    });
    if spawned.is_err() {
        return Ok(None);
    }
    let wait = deadline.saturating_duration_since(Instant::now());
    match locked.recv_timeout(wait) {
        Ok(Ok(held)) => Ok(Some(held)),
        Ok(Err(_)) => Ok(None),
        Err(_) => {
            stalled.fetch_add(1, Ordering::SeqCst);
            if state.swap(GAVE_UP, Ordering::SeqCst) == ENDED {
                stalled.fetch_sub(1, Ordering::SeqCst);
            }
            Err(Busy)
        }
    }
}

/// Returns the stored object, or `{}` when the file is missing, unreadable,
/// over the limit, not JSON or not an object. Reads under a shared lock, so
/// no other process replaces the store meanwhile. A store locked for longer
/// than `PREFS_WAIT` is read anyway, under this process's lock: it is
/// replaced by a rename, so a read sees the whole old or the whole new
/// document.
fn load_prefs(path: &Path) -> Value {
    let _lock = lock_store(path, true).unwrap_or_else(|Busy| StoreLock {
        _file: None,
        _process: PREFS_LOCK.lock().unwrap_or_else(PoisonError::into_inner),
    });
    Value::Object(read_store(path).unwrap_or_default())
}

/// Reads the store while the caller holds the lock. A missing file, or one
/// that is over the limit as stored or once compacted, not JSON or not an
/// object, reads as `{}`. Any other I/O error is returned.
fn read_store(path: &Path) -> Result<Map<String, Value>> {
    let file = match std::fs::File::open(path) {
        Ok(file) => file,
        Err(e) if e.kind() == ErrorKind::NotFound => return Ok(Map::new()),
        Err(e) => return Err(e.into()),
    };
    let bytes = match read_limited(file, PREFS_MAX) {
        Ok(bytes) => bytes,
        Err(e) if e.is::<std::io::Error>() => return Err(e),
        Err(_) => return Ok(Map::new()),
    };
    match serde_json::from_slice(&bytes) {
        // A store written by an older binary kept the request bytes as sent.
        Ok(Value::Object(prefs))
            if serde_json::to_vec(&prefs).is_ok_and(|bytes| bytes.len() <= PREFS_MAX) =>
        {
            Ok(prefs)
        }
        _ => Ok(Map::new()),
    }
}

/// Replaces the store with `bytes` under the lock, for `PUT`, and replies.
/// See `write_store`.
fn store_prefs(path: &Path, bytes: &[u8]) -> (u16, &'static str, Vec<u8>) {
    let Ok(_lock) = lock_store(path, false) else {
        return (503, TEXT, PREFS_BUSY.as_bytes().to_vec());
    };
    match write_store(path, bytes) {
        Ok(()) => (200, "application/json", br#"{"ok":true}"#.to_vec()),
        Err(e) => (
            500,
            TEXT,
            format!("could not save Studio preferences: {e:#}").into_bytes(),
        ),
    }
}

/// Writes a sibling temporary file and renames it over the store, so a crash
/// or another Studio process sees either the old or the new document. The
/// caller holds the lock (`lock_store`).
fn write_store(path: &Path, bytes: &[u8]) -> Result<()> {
    let dir = path.parent().context("preferences path has no directory")?;
    std::fs::create_dir_all(dir)?;
    let mut tmp = tempfile::Builder::new()
        .prefix(".studio-prefs-")
        .suffix(".tmp")
        .tempfile_in(dir)?;
    tmp.write_all(bytes)?;
    tmp.as_file().sync_all()?;
    // Dropping the error drops the temporary file, which deletes it.
    tmp.persist(path).map_err(|e| e.error)?;
    Ok(())
}

// Activity feed (`GET /activity`) and manual control (`GET|POST /control`).

/// Events kept for `GET /activity`. The oldest is dropped first.
const ACTIVITY_MAX: usize = 200;
/// Events in one `GET /activity` reply when `limit` is absent.
const ACTIVITY_PAGE: usize = 100;
/// `agents` lists the actors seen within this window.
const AGENT_WINDOW: Duration = Duration::from_secs(10 * 60);
/// Actors remembered at once. The least recently seen is forgotten first.
const AGENTS_MAX: usize = 32;
/// Calls listed under `running` at once.
const RUNNING_MAX: usize = 64;
/// Targets under manual control at once, the fleet's session limit.
const HOLDS_MAX: usize = 64;
/// Manual control ends by itself after this long.
const HOLD_TTL: Duration = Duration::from_secs(30 * 60);
const SUMMARY_MAX: usize = 160;
const ERROR_MAX: usize = 200;
/// The actor of calls from Studio's own page, which sends no `X-Mobile-Actor`.
const STUDIO: &str = "studio";
/// Polling and discovery tools. They are never recorded as events, but an
/// agent that calls them still counts as seen.
const QUIET: [&str; 6] = [
    "sessions",
    "devices",
    "device_catalog",
    "list_x86sim",
    "check_x86sim",
    "check_vphone",
];
/// Tools that only read a device and return within seconds. Agents may call
/// them on a target under manual control. Every other tool on a held target
/// is refused. That includes wait_for and wait_ready: they hold the device
/// for up to minutes, which would stall the person's taps and the preview.
const READ_ONLY: [&str; 6] = [
    "screenshot",
    "snapshot",
    "source",
    "logcat",
    "device_logs",
    "vphone_apps",
];
/// Tools that use shared configuration rather than a session target. Manual
/// control never applies to them.
const FLEET_WIDE: [&str; 10] = [
    "sessions",
    "devices",
    "device_catalog",
    "list_x86sim",
    "check_x86sim",
    "check_vphone",
    "inspect_x86sim",
    "create_android_avd",
    "delete_android_avd",
    "clone_vphone",
];
/// Keys that `press_key` accepts. Other values are not shown.
const KEYS: [&str; 9] = [
    "home",
    "back",
    "recents",
    "power",
    "lock",
    "volume_up",
    "volume_down",
    "enter",
    "backspace",
];

/// The running Studio in this process, for an MCP server started with
/// `mcp --studio`. Unset in every other mode.
static LOCAL: OnceLock<Arc<Desk>> = OnceLock::new();

pub(crate) fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| u64::try_from(d.as_millis()).unwrap_or(u64::MAX))
}

/// Reads `X-Mobile-Actor`. Keeps ASCII letters, digits, spaces and `._:-`,
/// redacts that, then keeps at most 48 characters. A value that is empty
/// after that, or that claims to be Studio itself, reads as `agent`.
fn actor_header(raw: &str) -> String {
    let kept: String = raw
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || matches!(c, ' ' | '.' | '_' | ':' | '-'))
        .collect();
    let actor: String = redact(&kept).chars().take(48).collect();
    let actor = actor.trim();
    if actor.is_empty() || actor.eq_ignore_ascii_case(STUDIO) {
        "agent".into()
    } else {
        actor.to_owned()
    }
}

/// Text for the feed, `/matrix-status` and `/host`: a URL keeps its scheme,
/// host and path but loses its user name, password, query and fragment, and
/// every run of 32 or more hex digits, such as the session token, becomes
/// `[redacted]`. Callers apply it before clipping, so a clipped secret never
/// shows a part of itself.
pub(crate) fn redact(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while !rest.is_empty() {
        let word_end = rest.find(char::is_whitespace).unwrap_or(rest.len());
        let (word, tail) = rest.split_at(word_end);
        out.push_str(&redact_hex(&strip_url(word)));
        let space_end = tail
            .find(|c: char| !c.is_whitespace())
            .unwrap_or(tail.len());
        out.push_str(&tail[..space_end]);
        rest = &tail[space_end..];
    }
    out
}

/// Replaces each run of 32 or more ASCII hex digits with `[redacted]`.
fn redact_hex(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut run = 0;
    for (i, c) in text.char_indices() {
        if c.is_ascii_hexdigit() {
            run += 1;
            continue;
        }
        flush_hex(&mut out, &text[i - run..i]);
        run = 0;
        out.push(c);
    }
    flush_hex(&mut out, &text[text.len() - run..]);
    out
}

fn flush_hex(out: &mut String, run: &str) {
    out.push_str(if run.len() >= 32 { "[redacted]" } else { run });
}

/// `text` with every occurrence of `secret` (lowercase ASCII), in any letter
/// case, replaced by `[redacted]`. An empty secret changes nothing.
fn mask_secret(text: &str, secret: &str) -> String {
    if secret.is_empty() {
        return text.to_owned();
    }
    // ASCII lowercasing keeps every byte offset, and `secret` is ASCII, so
    // each match starts and ends on a character boundary of `text`.
    let lower = text.to_ascii_lowercase();
    let mut out = String::with_capacity(text.len());
    let mut last = 0;
    for (at, _) in lower.match_indices(secret) {
        out.push_str(&text[last..at]);
        out.push_str("[redacted]");
        last = at + secret.len();
    }
    out.push_str(&text[last..]);
    out
}

/// One word without the credentials of the URL in it, if any: the user
/// name and password, the query and the fragment are dropped. Quotes and
/// brackets around the URL stay.
fn strip_url(word: &str) -> std::borrow::Cow<'_, str> {
    let Some(at) = word.find("://") else {
        return word.into();
    };
    let tail_len = word.len()
        - word
            .trim_end_matches(['"', '\'', '`', ')', ']', '}', '>', ',', '.', ';'])
            .len();
    let (url, tail) = word.split_at(word.len() - tail_len);
    let at = at.min(url.len());
    let (scheme, rest) = url.split_at(at);
    let rest = rest.get(3..).unwrap_or_default();
    let rest = rest.split(['?', '#']).next().unwrap_or_default();
    let (authority, path) = rest.split_at(rest.find('/').unwrap_or(rest.len()));
    let host = authority.rsplit('@').next().unwrap_or_default();
    format!("{scheme}://{host}{path}{tail}").into()
}

/// The file name to show for a path or URL argument. A URL loses its scheme,
/// host, credentials, query and fragment first. `None` when no name is left.
fn shown_file(path: &str) -> Option<String> {
    let path = match path.find("://") {
        Some(at) => {
            let rest = &path[at + 3..];
            let rest = rest.split(['?', '#']).next().unwrap_or_default();
            rest.find('/').map_or("", |slash| &rest[slash..])
        }
        None => path,
    };
    let name = redact(basename(path));
    (!name.trim().is_empty()).then_some(name)
}

/// Replaces control characters with spaces and keeps at most `max`
/// characters. A shortened text ends with `…`.
fn clip(text: &str, max: usize) -> String {
    let mut chars = text.chars().map(|c| if c.is_control() { ' ' } else { c });
    let mut out: String = chars.by_ref().take(max).collect();
    if chars.next().is_some() {
        out.pop();
        out.push('…');
    }
    out
}

/// The last segment of a path, split on `/` and `\`.
fn basename(path: &str) -> &str {
    let path = path.trim_end_matches(['/', '\\']);
    path.rsplit(['/', '\\']).next().unwrap_or(path)
}

fn is_absolute(path: &str) -> bool {
    match path.as_bytes() {
        [b'/', _, ..] | [b'\\', b'\\', ..] => true,
        [drive, b':', b'/' | b'\\', ..] => drive.is_ascii_alphabetic(),
        _ => false,
    }
}

/// Native screen coordinates of a tap or swipe, when the call has them.
#[derive(Serialize, Clone, Copy, Default)]
struct Coords {
    #[serde(skip_serializing_if = "Option::is_none")]
    x: Option<u16>,
    #[serde(skip_serializing_if = "Option::is_none")]
    y: Option<u16>,
    #[serde(skip_serializing_if = "Option::is_none")]
    x2: Option<u16>,
    #[serde(skip_serializing_if = "Option::is_none")]
    y2: Option<u16>,
}

/// What the feed and the manual-control check need to know about one call.
/// Holds no typed text, and file names rather than paths.
struct Info {
    tool: String,
    /// The targets as the call names them, for the manual-control check.
    targets: Vec<String>,
    /// The targets as the feed, `running` and `/host` show them, see
    /// `shown_target`. `Desk::admit` masks the session token in them.
    shown: Vec<String>,
    summary: String,
    coords: Coords,
    quiet: bool,
    read_only: bool,
    /// Path arguments, which errors show as file names.
    paths: Vec<String>,
    /// The devices an attach call asks for, see `fleet::requested_devices`.
    devices: Vec<String>,
}

impl Info {
    fn new(name: &str, args: &Value) -> Self {
        let tool: String = name
            .chars()
            .filter(|c| c.is_ascii_alphanumeric() || *c == '_')
            .take(40)
            .collect();
        let tool = if tool.is_empty() {
            "unknown".into()
        } else {
            tool
        };
        // The same targets as the MCP scheduler in mcp.rs.
        let targets = match tool.as_str() {
            "start_pair" => crate::fleet::pair_names(args),
            "run_matrix" => args["targets"]
                .as_array()
                .into_iter()
                .flatten()
                .take(8)
                .filter_map(Value::as_str)
                .map(str::to_owned)
                .collect(),
            name if FLEET_WIDE.contains(&name) => vec![],
            _ => vec![args["target"].as_str().unwrap_or("main").to_owned()],
        };
        let paths = ["path", "source", "app", "endpoint"]
            .iter()
            .filter_map(|key| args[*key].as_str())
            .chain(args["ios"]["path"].as_str())
            .filter(|path| !path.is_empty() && path.len() <= 4096)
            .map(str::to_owned)
            .collect();
        let (summary, coords) = describe(&tool, args);
        Self {
            quiet: QUIET.contains(&tool.as_str()),
            read_only: READ_ONLY.contains(&tool.as_str()),
            shown: targets.iter().map(|t| shown_target(t)).collect(),
            targets: targets.iter().map(|t| clip(t, 80)).collect(),
            summary: clip(&redact(&summary), SUMMARY_MAX),
            coords,
            paths,
            devices: crate::fleet::requested_devices(&tool, args),
            tool,
        }
    }

    /// An app file sent to `/upload`, which installs it on `target`.
    fn upload(target: &str, ext: &str) -> Self {
        Self {
            tool: "install".into(),
            shown: vec![shown_target(target)],
            targets: vec![clip(target, 80)],
            summary: format!("Install an uploaded .{ext} file"),
            coords: Coords::default(),
            quiet: false,
            read_only: false,
            paths: vec![],
            devices: vec![],
        }
    }
}

/// A target name as the feed, `running` and `/host` show it. A name the fleet
/// accepts is shown as the call gave it, so the page matches it to its card,
/// and only the session token is masked in it later (`Desk::admit`). Any
/// other name, too long or with control characters, names no session: it is
/// redacted like a summary, then clipped, so a clipped secret never shows a
/// part of itself.
fn shown_target(target: &str) -> String {
    if crate::fleet::valid_target(target) {
        target.to_owned()
    } else {
        clip(&redact(target), 80)
    }
}

fn coord(value: &Value) -> Option<u16> {
    value.as_u64().and_then(|n| u16::try_from(n).ok())
}

fn plural(n: usize, noun: &str) -> String {
    if n == 1 {
        format!("1 {noun}")
    } else {
        format!("{n} {noun}s")
    }
}

/// The label of a `run_matrix` step in live progress, worded as in the
/// activity feed: `Tap "Count 0"`, `Type 7 characters`, never typed text.
pub(crate) fn step_label(tool: &str, args: &Value) -> String {
    clip(&redact(&describe(tool, args).0), SUMMARY_MAX)
}

/// A short, redacted description of a call: never typed text, never a path,
/// never URL credentials or the session token (see `redact`).
fn describe(tool: &str, args: &Value) -> (String, Coords) {
    let text = |key: &str| args[key].as_str().map(|v| clip(&redact(v), 60));
    let quoted = |key: &str| text(key).map(|v| format!("\"{v}\""));
    let file = |key: &str| {
        args[key]
            .as_str()
            .and_then(shown_file)
            .map(|f| clip(&f, 60))
    };
    let point = |x: &str, y: &str| Some((coord(&args[x])?, coord(&args[y])?));
    let mut coords = Coords::default();
    let summary = match tool {
        "tap" => match point("x", "y") {
            Some((x, y)) => {
                (coords.x, coords.y) = (Some(x), Some(y));
                format!("Tap at {x}, {y}")
            }
            None => "Tap".into(),
        },
        "swipe" => match (point("x", "y"), point("to_x", "to_y")) {
            (Some((x, y)), Some((x2, y2))) => {
                coords = Coords {
                    x: Some(x),
                    y: Some(y),
                    x2: Some(x2),
                    y2: Some(y2),
                };
                format!("Swipe from {x}, {y} to {x2}, {y2}")
            }
            _ => "Swipe".into(),
        },
        "tap_element" => quoted("label").map_or("Tap an element".into(), |l| format!("Tap {l}")),
        "tap_and_observe" => match (quoted("label"), point("x", "y")) {
            (Some(label), _) => format!("Tap {label} and watch the screen"),
            (None, Some((x, y))) => {
                (coords.x, coords.y) = (Some(x), Some(y));
                format!("Tap at {x}, {y} and watch the screen")
            }
            _ => "Tap and watch the screen".into(),
        },
        "wait_for" => {
            quoted("label").map_or("Wait for an element".into(), |l| format!("Wait for {l}"))
        }
        "type_text" => match args["text"].as_str().map(|t| t.chars().count()) {
            Some(count) => format!("Type {}", plural(count, "character")),
            None => "Type text".into(),
        },
        "press_key" => match args["key"].as_str().filter(|key| KEYS.contains(key)) {
            Some(key) => format!("Press {}", key.replace('_', " ")),
            None => "Press a key".into(),
        },
        "install" => file("path").map_or("Install an app".into(), |f| format!("Install {f}")),
        "reload_app" => file("path").map_or("Reload an app".into(), |f| format!("Reload {f}")),
        "inspect_x86sim" => {
            file("path").map_or("Inspect an iOS build".into(), |f| format!("Inspect {f}"))
        }
        "launch" => text("id").map_or("Launch an app".into(), |id| format!("Launch {id}")),
        "start_android" => {
            text("avd").map_or("Start Android".into(), |avd| format!("Start Android {avd}"))
        }
        "start_ios" => {
            let which = file("path")
                .or_else(|| text("x86sim"))
                .or_else(|| text("isim"))
                .or_else(|| text("device"));
            which.map_or("Start iOS".into(), |w| format!("Start iOS {w}"))
        }
        "boot_vphone" => {
            file("path").map_or("Boot a vphone".into(), |f| format!("Boot vphone {f}"))
        }
        "attach_android" => {
            text("serial").map_or("Attach Android".into(), |s| format!("Attach {s}"))
        }
        "attach_vphone" => "Attach a running vphone".into(),
        "connect_ios" => text("device").map_or("Connect iOS through Appium".into(), |d| {
            format!("Connect {d} through Appium")
        }),
        "start_pair" => "Start Android and iOS".into(),
        "run_matrix" => {
            let count = |key: &str| args[key].as_array().map_or(0, Vec::len);
            let (steps, devices) = (count("steps"), count("targets"));
            format!(
                "Run {} on {}",
                plural(steps, "step"),
                plural(devices, "device")
            )
        }
        "create_android_avd" => {
            text("name").map_or("Create an AVD".into(), |n| format!("Create AVD {n}"))
        }
        "delete_android_avd" => {
            text("name").map_or("Delete an AVD".into(), |n| format!("Delete AVD {n}"))
        }
        "clone_vphone" => file("name").map_or("Clone a vphone".into(), |n| {
            format!("Clone a vphone as {n}")
        }),
        "screenshot" => "Take a screenshot".into(),
        "snapshot" => "Read the screen".into(),
        "source" => "Read the UI hierarchy".into(),
        "logcat" | "device_logs" => "Read device logs".into(),
        "vphone_logs" => "Read app logs".into(),
        "vphone_top" => "Sample CPU usage".into(),
        "vphone_apps" => "List installed apps".into(),
        "vphone_unlock" => "Unlock the screen".into(),
        "vphone_trim_services" => "Trim background services".into(),
        "wait_ready" => "Wait until ready".into(),
        "pause_device" | "pause_vphone" => "Pause".into(),
        "resume_device" | "resume_vphone" => "Resume".into(),
        "stop" => "Stop the session".into(),
        "sessions" => "List sessions".into(),
        "devices" => "Discover devices".into(),
        "device_catalog" => "Read the device catalog".into(),
        "list_x86sim" => "List x86Sim phones".into(),
        "check_x86sim" | "check_vphone" => "Check the host".into(),
        other => format!("Call {other}"),
    };
    (summary, coords)
}

const TYPING_FAILED: &str =
    "Typing failed. Details are hidden because they can contain the typed text.";
/// Bytes of an error message that the feed formats at most. Appium and
/// vphoned errors can quote tens of MiB of diagnostics.
const ERROR_INPUT_MAX: usize = 4096;

/// A `fmt::Write` that keeps the first `ERROR_INPUT_MAX` bytes, then fails,
/// which stops the `Display` that writes to it.
struct Bounded(String);

impl std::fmt::Write for Bounded {
    fn write_str(&mut self, s: &str) -> std::fmt::Result {
        let room = ERROR_INPUT_MAX - self.0.len();
        if s.len() <= room {
            self.0.push_str(s);
            return Ok(());
        }
        let mut cut = room;
        while !s.is_char_boundary(cut) {
            cut -= 1;
        }
        self.0.push_str(&s[..cut]);
        Err(std::fmt::Error)
    }
}

/// The start of `{error:#}`, at most `ERROR_INPUT_MAX` bytes. Never formats
/// more than that.
fn error_start(error: &anyhow::Error) -> String {
    let mut out = Bounded(String::new());
    let _ = std::fmt::write(&mut out, format_args!("{error:#}"));
    out.0
}

/// An error for the feed. Never typed text, file names instead of paths, no
/// URLs or token-like strings, one line of at most 200 characters.
fn scrub(info: &Info, message: &str) -> String {
    if info.tool == "type_text" {
        return TYPING_FAILED.into();
    }
    let mut message = message.to_owned();
    for path in &info.paths {
        let name = shown_file(path).unwrap_or_else(|| "[url]".into());
        if name != *path {
            message = message.replace(path.as_str(), &name);
        }
    }
    let mut out = String::new();
    for word in message.split_whitespace() {
        // Enough to clip, without formatting the rest.
        if out.chars().count() > ERROR_MAX {
            break;
        }
        if !out.is_empty() {
            out.push(' ');
        }
        out.push_str(&scrub_word(word));
    }
    clip(&out, ERROR_MAX)
}

fn scrub_word(word: &str) -> String {
    let core = word.trim_start_matches(['"', '\'', '`', '(', '[', '{', '<']);
    let lead = &word[..word.len() - core.len()];
    let trimmed = core.trim_end_matches(['"', '\'', '`', ')', ']', '}', '>', ',', '.', ';', ':']);
    let tail = &core[trimmed.len()..];
    let hex = trimmed
        .split(|c: char| !c.is_ascii_hexdigit())
        .any(|run| run.len() >= 32);
    let core = if trimmed.contains("://") {
        "[url]"
    } else if hex {
        "[redacted]"
    } else if is_absolute(trimmed) {
        basename(trimmed)
    } else {
        trimmed
    };
    format!("{lead}{core}{tail}")
}

/// Whether a finished call succeeded, and its error for the feed. A matrix
/// or pair reply with `"ok": false` counts as a failure, without copying the
/// per-device errors.
fn outcome(info: &Info, result: &Result<Reply>) -> (bool, Option<String>) {
    match result {
        // Never formatted: the error can quote the typed text.
        Err(_) if info.tool == "type_text" => (false, Some(TYPING_FAILED.into())),
        Err(e) => (false, Some(scrub(info, &error_start(e)))),
        Ok(Reply::Text(text)) if matches!(info.tool.as_str(), "run_matrix" | "start_pair") => {
            let Ok(reply) = serde_json::from_str::<Value>(text) else {
                return (true, None);
            };
            if reply["ok"] != false {
                return (true, None);
            }
            let rows = reply["results"].as_array().map_or(&[][..], Vec::as_slice);
            let failed = rows.iter().filter(|row| row["ok"] != true).count();
            let what = if info.tool == "run_matrix" {
                "targets failed"
            } else {
                "devices failed to start"
            };
            (false, Some(format!("{failed} of {} {what}", rows.len())))
        }
        Ok(_) => (true, None),
    }
}

fn is_false(value: &bool) -> bool {
    !value
}

/// One target as `target`, several as `targets`, none as neither.
fn split_targets(targets: &[String]) -> (Option<String>, Vec<String>) {
    match targets {
        [one] => (Some(one.clone()), vec![]),
        _ => (None, targets.to_vec()),
    }
}

#[derive(Serialize)]
struct Event {
    id: u64,
    ts_ms: u64,
    actor: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    target: Option<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    targets: Vec<String>,
    tool: String,
    summary: String,
    #[serde(flatten)]
    coords: Coords,
    ok: bool,
    duration_ms: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    error: Option<String>,
    #[serde(skip_serializing_if = "is_false")]
    read_only: bool,
    #[serde(skip_serializing_if = "is_false")]
    blocked: bool,
}

impl Event {
    fn new(actor: &str, info: &Info) -> Self {
        let (target, targets) = split_targets(&info.shown);
        Self {
            id: 0,
            ts_ms: now_ms(),
            actor: actor.to_owned(),
            target,
            targets,
            tool: info.tool.clone(),
            summary: info.summary.clone(),
            coords: info.coords,
            ok: true,
            duration_ms: 0,
            error: None,
            read_only: info.read_only,
            blocked: false,
        }
    }

    /// A change of manual control, made in Studio or by expiry, or a session
    /// that Studio saw end. `target` is shown as it is, see `Board::shown`.
    fn control(target: String, summary: String) -> Self {
        Self {
            id: 0,
            ts_ms: now_ms(),
            actor: STUDIO.into(),
            target: Some(target),
            targets: vec![],
            tool: "control".into(),
            summary: clip(&redact(&summary), SUMMARY_MAX),
            coords: Coords::default(),
            ok: true,
            duration_ms: 0,
            error: None,
            read_only: false,
            blocked: false,
        }
    }
}

/// A call in progress, listed under `running`.
#[derive(Serialize)]
struct Running {
    actor: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    target: Option<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    targets: Vec<String>,
    tool: String,
    summary: String,
    since_ms: u64,
}

struct Seen {
    last: Instant,
    last_ms: u64,
    calls: u64,
    /// Orders actors by their latest request, even within one millisecond.
    order: u64,
}

struct Hold {
    since: Instant,
    since_ms: u64,
    /// The session of the target when it was taken over. The hold ends with
    /// it, also when a new session starts under the same name.
    session: Option<u64>,
}

#[derive(Default)]
struct Board {
    events: VecDeque<Event>,
    /// The id of the newest event. Ids have no gaps.
    last_id: u64,
    agents: BTreeMap<String, Seen>,
    sightings: u64,
    running: BTreeMap<u64, Running>,
    flights: u64,
    holds: BTreeMap<String, Hold>,
    /// The session token, lowercase, masked in the target names that events,
    /// `running` and the boot list show. Empty when unknown, as in tests.
    secret: String,
}

impl Board {
    /// A target name as shown, with the session token masked in any case.
    fn shown(&self, target: &str) -> String {
        mask_secret(target, &self.secret)
    }

    /// Records a `control` event on `target`, a session's name.
    fn push_control(&mut self, target: &str, summary: String) {
        let event = Event::control(self.shown(target), summary);
        self.push(event);
    }

    fn push(&mut self, mut event: Event) {
        self.last_id += 1;
        event.id = self.last_id;
        if self.events.len() == ACTIVITY_MAX {
            self.events.pop_front();
        }
        self.events.push_back(event);
    }

    fn see(&mut self, actor: &str, now: Instant, call: bool) {
        if !self.agents.contains_key(actor) && self.agents.len() >= AGENTS_MAX {
            let oldest = self
                .agents
                .iter()
                .min_by_key(|(_, seen)| seen.order)
                .map(|(name, _)| name.clone());
            if let Some(oldest) = oldest {
                self.agents.remove(&oldest);
            }
        }
        self.sightings += 1;
        let seen = self.agents.entry(actor.to_owned()).or_insert(Seen {
            last: now,
            last_ms: 0,
            calls: 0,
            order: 0,
        });
        seen.last = now;
        seen.last_ms = now_ms();
        seen.calls += u64::from(call);
        seen.order = self.sightings;
    }

    /// Ends holds that are 30 minutes old, or whose session ended: the
    /// target has no session, or a new one. Records each in the feed.
    fn prune_holds(&mut self, now: Instant, fleet: &dyn Sessions) {
        let mut ended = Vec::new();
        self.holds.retain(|target, hold| {
            let expired = now.saturating_duration_since(hold.since) >= HOLD_TTL;
            let keep = !expired && fleet.live(target) && fleet.session_id(target) == hold.session;
            if !keep {
                ended.push((target.clone(), expired));
            }
            keep
        });
        for (target, expired) in ended {
            let summary = if expired {
                format!("Handed {target} back automatically after 30 minutes")
            } else {
                format!("Released {target} because its session ended")
            };
            self.push_control(&target, summary);
        }
    }

    fn held(&self) -> Value {
        let ttl = HOLD_TTL.as_millis() as u64;
        let held: Vec<Value> = self
            .holds
            .iter()
            .map(|(target, hold)| {
                json!({"target": target, "since_ms": hold.since_ms, "expires_ms": hold.since_ms + ttl})
            })
            .collect();
        json!({ "held": held })
    }
}

/// What the desk reads from the fleet. Tests substitute fakes.
trait Sessions: Send + Sync {
    /// Whether `target` has a session as `sessions` lists it, Busy included.
    /// Manual control ends with the session.
    fn live(&self, target: &str) -> bool;
    /// The devices `target` drives, named as by `fleet::requested_devices`.
    /// Manual control covers every target that drives a held device.
    fn devices(&self, target: &str) -> Vec<String>;
    /// The number of the session `target` has now. Manual control ends when
    /// it changes.
    fn session_id(&self, target: &str) -> Option<u64>;
    /// Targets whose session ended since the last read because their device
    /// was gone for good, see `Fleet::take_ended`.
    fn take_ended(&self) -> Vec<String> {
        Vec::new()
    }
}

impl Sessions for Fleet {
    fn live(&self, target: &str) -> bool {
        self.has_session(target)
    }
    fn devices(&self, target: &str) -> Vec<String> {
        Fleet::devices(self, target)
    }
    fn session_id(&self, target: &str) -> Option<u64> {
        Fleet::session_id(self, target)
    }
    fn take_ended(&self) -> Vec<String> {
        Fleet::take_ended(self)
    }
}

/// Sessions from a closure, with no known device.
#[cfg(test)]
struct Live(Box<dyn Fn(&str) -> bool + Send + Sync>);

#[cfg(test)]
impl Sessions for Live {
    fn live(&self, target: &str) -> bool {
        (self.0)(target)
    }
    fn devices(&self, _: &str) -> Vec<String> {
        vec![]
    }
    fn session_id(&self, _: &str) -> Option<u64> {
        None
    }
}

/// The refusal of an agent's call on `target` while `holder`, which is
/// `target` itself or drives the same device, is under manual control.
/// `paused`: the call only reads, but the person paused the device.
fn held_message(target: &str, holder: &str, paused: bool) -> String {
    let state = if paused {
        "paused under manual control in Studio. Retry after the user resumes it or hands it back."
    } else {
        "under manual control in Studio. Retry after the user hands it back."
    };
    if target == holder {
        format!("{target} is {state}")
    } else {
        format!("{target} uses the same device as {holder}, which is {state}")
    }
}

/// Recent /call activity, the targets under manual control and the boot
/// queue. Shared by every Studio route and, with `mcp --studio`, the MCP
/// server in-process.
struct Desk {
    fleet: Box<dyn Sessions>,
    board: Mutex<Board>,
    line: Mutex<BootLine>,
    /// `/call` and `/upload` requests running on their own threads.
    calls: AtomicUsize,
}

/// Android boots that `/call` handed to Studio's boot queue, for `GET /host`.
/// Bounded by the queue: at most `BOOT_QUEUE` waiting plus the requests being
/// handed over, and one running boot per worker.
#[derive(Default)]
struct BootLine {
    next: u64,
    /// Oldest first, with the targets each boot starts.
    queued: VecDeque<(u64, Vec<String>)>,
    running: BTreeMap<u64, Vec<String>>,
}

/// One boot in Studio's queue. A worker calls `start` when it takes it.
/// Dropping it, started or not, removes it from the queue and from `running`.
struct Boot {
    desk: Arc<Desk>,
    id: u64,
}

impl Boot {
    fn start(&self) {
        let mut line = self.desk.line();
        if let Some(at) = line.queued.iter().position(|(id, _)| *id == self.id) {
            let (id, targets) = line.queued.remove(at).unwrap();
            line.running.insert(id, targets);
        }
    }
}

impl Drop for Boot {
    fn drop(&mut self) {
        let mut line = self.desk.line();
        line.queued.retain(|(id, _)| *id != self.id);
        line.running.remove(&self.id);
    }
}

/// What `/call` hands to a boot worker.
type Booting = (Request, Call, Ticket, Boot);

/// Boot workers in Studio: Android boots that run at once.
fn boot_workers() -> usize {
    crate::android::boot_parallelism().unwrap_or(1).min(8)
}

impl Desk {
    fn new(fleet: Fleet) -> Self {
        Self::with_sessions(Box::new(fleet))
    }

    fn with_sessions(fleet: Box<dyn Sessions>) -> Self {
        Self {
            fleet,
            board: Mutex::default(),
            line: Mutex::default(),
            calls: AtomicUsize::new(0),
        }
    }

    /// Masks `token`, the session token, in the target names the desk shows.
    fn with_secret(mut self, token: &str) -> Self {
        let board = self.board.get_mut().unwrap_or_else(PoisonError::into_inner);
        board.secret = token.to_ascii_lowercase();
        self
    }

    #[cfg(test)]
    fn with_live(live: Box<dyn Fn(&str) -> bool + Send + Sync>) -> Self {
        Self::with_sessions(Box::new(Live(live)))
    }

    fn live(&self, target: &str) -> bool {
        self.fleet.live(target)
    }

    /// The target under manual control that a call on `target` would act
    /// on: `target` itself, or a held target that drives a device that
    /// `target` drives or that `wanted`, an attach call, asks for. A vphone
    /// counts as its QMP endpoint and as its guest channel.
    fn holder(&self, board: &Board, target: &str, wanted: &[String]) -> Option<String> {
        if board.holds.contains_key(target) {
            return Some(target.to_owned());
        }
        let mut devices = self.fleet.devices(target);
        devices.extend_from_slice(wanted);
        if devices.is_empty() {
            return None;
        }
        board
            .holds
            .keys()
            .find(|held| self.fleet.devices(held).iter().any(|d| devices.contains(d)))
            .cloned()
    }

    fn board(&self) -> MutexGuard<'_, Board> {
        self.board.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn line(&self) -> MutexGuard<'_, BootLine> {
        self.line.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Records a boot as queued, before it is sent to a worker, so the worker
    /// always finds it.
    fn enqueue(self: &Arc<Self>, targets: Vec<String>) -> Boot {
        let mut line = self.line();
        line.next += 1;
        let id = line.next;
        line.queued.push_back((id, targets));
        Boot {
            desk: self.clone(),
            id,
        }
    }

    /// `boot` in `GET /host`. A pair lists both targets, Android first.
    fn boot_status(&self, limit: usize) -> Value {
        let line = self.line();
        let queued: Vec<&String> = line.queued.iter().flat_map(|(_, t)| t).collect();
        let running: Vec<&String> = line.running.values().flatten().collect();
        json!({
            "limit": limit,
            "queue_max": BOOT_QUEUE,
            "running": line.running.len(),
            "running_targets": running,
            "queued": queued,
        })
    }

    /// Starts recording a call. `actor` is `None` for Studio's own page.
    /// Refuses, and records, an agent's call that would act on a target under
    /// manual control, or on its device under another name. Studio's own
    /// calls and read-only tools pass here. `Ticket::gate` checks again once
    /// the call holds the device.
    fn admit(self: &Arc<Self>, actor: Option<String>, mut info: Info) -> Result<Ticket, String> {
        let now = Instant::now();
        let mut board = self.board();
        info.shown = info.shown.iter().map(|t| board.shown(t)).collect();
        if let Some(actor) = &actor {
            board.see(actor, now, true);
            if !info.read_only && !info.targets.is_empty() && !board.holds.is_empty() {
                board.prune_holds(now, &*self.fleet);
                let held = info.targets.iter().find_map(|target| {
                    let holder = self.holder(&board, target, &info.devices)?;
                    Some(held_message(target, &holder, false))
                });
                if let Some(message) = held {
                    let mut event = Event::new(actor, &info);
                    event.ok = false;
                    event.blocked = true;
                    event.error = Some(clip(&redact(&message), ERROR_MAX));
                    board.push(event);
                    return Err(message);
                }
            }
        }
        let flight = (!info.quiet && board.running.len() < RUNNING_MAX).then(|| {
            board.flights += 1;
            let (target, targets) = split_targets(&info.shown);
            let running = Running {
                actor: actor.as_deref().unwrap_or(STUDIO).to_owned(),
                target,
                targets,
                tool: info.tool.clone(),
                summary: info.summary.clone(),
                since_ms: now_ms(),
            };
            let id = board.flights;
            board.running.insert(id, running);
            id
        });
        drop(board);
        Ok(Ticket {
            desk: self.clone(),
            actor,
            info,
            started: now,
            flight,
        })
    }

    /// Runs once an agent's call holds the runner of `target`, before the
    /// call touches the device. The call may have waited there behind another
    /// call, so the person may have taken the target over since `admit`. A
    /// read-only call on a held target only watches: it may not wake a device
    /// the person paused, and it does not count as activity. `wanted` are
    /// the devices an attach call asks for, as at admission.
    fn recheck(
        &self,
        target: &str,
        read_only: bool,
        paused: bool,
        wanted: &[String],
    ) -> Result<Access> {
        let mut board = self.board();
        if board.holds.is_empty() {
            return Ok(Access::Act);
        }
        board.prune_holds(Instant::now(), &*self.fleet);
        let Some(holder) = self.holder(&board, target, wanted) else {
            return Ok(Access::Act);
        };
        match (read_only, paused) {
            (true, false) => Ok(Access::Watch),
            (true, true) => Err(Refusal(held_message(target, &holder, true)).into()),
            (false, _) => Err(Refusal(held_message(target, &holder, false)).into()),
        }
    }

    /// `owner: "human"` holds a target that has a session, or renews the
    /// hold. `owner: "agent"` releases it. Releasing is idempotent.
    fn control(&self, target: &str, human: bool) -> Result<(), String> {
        let now = Instant::now();
        let mut board = self.board();
        board.prune_holds(now, &*self.fleet);
        if !human {
            if board.holds.remove(target).is_some() {
                board.push_control(target, format!("Handed {target} back"));
            }
            return Ok(());
        }
        if !self.live(target) {
            return Err(format!("{target} has no session"));
        }
        if !board.holds.contains_key(target) && board.holds.len() >= HOLDS_MAX {
            return Err("too many devices are under manual control".into());
        }
        let hold = Hold {
            since: now,
            since_ms: now_ms(),
            session: self.fleet.session_id(target),
        };
        if board.holds.insert(target.to_owned(), hold).is_none() {
            board.push_control(target, format!("Took over {target}"));
        }
        Ok(())
    }

    fn held(&self) -> Value {
        self.held_at(Instant::now())
    }

    fn held_at(&self, now: Instant) -> Value {
        let mut board = self.board();
        board.prune_holds(now, &*self.fleet);
        board.held()
    }

    fn activity(&self, since: u64, limit: usize) -> Value {
        self.activity_at(since, limit, Instant::now())
    }

    /// The newest `limit` events after `since`, oldest first. A `since` past
    /// the newest id (Studio restarted) reads as 0.
    fn activity_at(&self, since: u64, limit: usize, now: Instant) -> Value {
        let mut board = self.board();
        if !board.holds.is_empty() {
            board.prune_holds(now, &*self.fleet);
        }
        let since = if since > board.last_id { 0 } else { since };
        let newer = board.events.iter().filter(|e| e.id > since).count();
        let events: Vec<&Event> = board
            .events
            .iter()
            .skip(board.events.len() - newer.min(limit))
            .collect();
        let truncated = board.last_id - since > events.len() as u64;
        // An actor with a call in progress is connected and counts as seen now.
        let busy = |actor: &str| board.running.values().any(|r| r.actor == actor);
        let mut agents: Vec<((bool, u64), Value)> = board
            .agents
            .iter()
            .filter_map(|(actor, seen)| {
                let busy = busy(actor);
                let recent = now.saturating_duration_since(seen.last) < AGENT_WINDOW;
                let last_seen_ms = if busy { now_ms() } else { seen.last_ms };
                (busy || recent).then(|| {
                    let row =
                        json!({"actor": actor, "last_seen_ms": last_seen_ms, "calls": seen.calls});
                    ((busy, seen.order), row)
                })
            })
            .collect();
        // Most recent first.
        agents.sort_by_key(|(order, _)| std::cmp::Reverse(*order));
        let agents: Vec<Value> = agents.into_iter().map(|(_, row)| row).collect();
        let running: Vec<&Running> = board.running.values().collect();
        json!({
            "events": events,
            "next": board.last_id,
            "truncated": truncated,
            "agents": agents,
            "running": running,
            "now_ms": now_ms(),
        })
    }
}

/// One admitted call. `finish` records its event. Dropping it, finished or
/// not, removes it from `running`.
struct Ticket {
    desk: Arc<Desk>,
    actor: Option<String>,
    info: Info,
    started: Instant,
    flight: Option<u64>,
}

impl Ticket {
    /// The check that the fleet runs once an agent's call holds each target's
    /// runner, see `Desk::recheck`. Studio's own calls have none.
    fn gate(&self) -> Option<Arc<Gate>> {
        self.actor.as_ref()?;
        let (desk, read_only) = (self.desk.clone(), self.info.read_only);
        let wanted = self.info.devices.clone();
        Some(Arc::new(move |target: &str, paused: bool| {
            desk.recheck(target, read_only, paused, &wanted)
        }))
    }

    /// Records the outcome and returns the result. A `sessions` reply gains
    /// `"held_by_human": true` on each target under manual control.
    fn finish(self, result: Result<Reply>) -> Result<Reply> {
        let duration = self.started.elapsed().as_millis();
        // Refused by the gate, after waiting for the device.
        let refusal = match &result {
            Err(e) if e.is::<Refusal>() => Some(clip(&redact(&e.to_string()), ERROR_MAX)),
            _ => None,
        };
        let blocked = refusal.is_some();
        let (ok, error) = match refusal {
            Some(message) => (false, Some(message)),
            None => outcome(&self.info, &result),
        };
        let mut board = self.desk.board();
        if let Some(actor) = &self.actor {
            board.see(actor, Instant::now(), false);
        }
        // Sessions that a call ended because their emulator had exited, such
        // as a start that took its port. Usually this call, or one that ran
        // at the same time.
        for target in self.desk.fleet.take_ended() {
            let summary = format!("Ended {target} because its emulator exited");
            board.push_control(&target, summary);
        }
        if !self.info.quiet {
            let mut event = Event::new(self.actor.as_deref().unwrap_or(STUDIO), &self.info);
            event.ok = ok;
            event.duration_ms = u64::try_from(duration).unwrap_or(u64::MAX);
            event.blocked = blocked;
            event.error = error;
            board.push(event);
        }
        // The call may have ended the session of a held target, such as a
        // `stop` from the page. Its hold ends now, before a new session can
        // start under the same name.
        if !board.holds.is_empty() {
            board.prune_holds(Instant::now(), &*self.desk.fleet);
        }
        let result = match result {
            Ok(Reply::Text(text)) if self.info.tool == "sessions" && !board.holds.is_empty() => {
                Ok(Reply::Text(mark_held(text, &board.holds)))
            }
            other => other,
        };
        drop(board);
        result
    }
}

impl Drop for Ticket {
    fn drop(&mut self) {
        if let Some(id) = self.flight {
            self.desk.board().running.remove(&id);
        }
    }
}

/// Adds `"held_by_human": true` to each `sessions` row whose target is held.
fn mark_held(text: String, holds: &BTreeMap<String, Hold>) -> String {
    let Ok(Value::Array(mut rows)) = serde_json::from_str::<Value>(&text) else {
        return text;
    };
    for row in &mut rows {
        if row["target"]
            .as_str()
            .is_some_and(|t| holds.contains_key(t))
        {
            row["held_by_human"] = Value::Bool(true);
        }
    }
    Value::Array(rows).to_string()
}

/// Runs a call from an MCP server in this process (`mcp --studio`) through
/// the running Studio's feed and manual control, as `/call` does for joined
/// agents. Without a Studio in this process it only calls through.
pub fn observe(
    name: &str,
    args: Value,
    call: impl FnOnce(&str, Value) -> Result<Reply>,
) -> Result<Reply> {
    let Some(desk) = LOCAL.get() else {
        return call(name, args);
    };
    // `mcp::actor` is redacted before it is clipped, like an
    // `X-Mobile-Actor` header: the client's name may hold a secret too.
    let actor = crate::mcp::actor().unwrap_or("mcp").to_owned();
    match desk.admit(Some(actor), Info::new(name, &args)) {
        Ok(ticket) => {
            // `call` runs the fleet on this thread, so the gate reaches it.
            let gate = ticket.gate();
            ticket.finish(crate::fleet::gated(gate, || call(name, args)))
        }
        Err(refusal) => Err(anyhow::anyhow!(refusal)),
    }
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
fn activity_response(method: &Method, url: &str, desk: &Desk) -> (u16, &'static str, Vec<u8>) {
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
fn control_response(method: &Method, body: impl Read, desk: &Desk) -> (u16, &'static str, Vec<u8>) {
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
fn keep_awake_response(
    method: &Method,
    body: impl Read,
    fleet: &Fleet,
) -> (u16, &'static str, Vec<u8>) {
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

// Host memory for `GET /host`.

const MIB: u64 = 1024 * 1024;

/// Memory in MiB. A value the host cannot report is `null`.
#[derive(Serialize, Default, Debug, PartialEq, Clone, Copy)]
pub(crate) struct Memory {
    pub(crate) total_mib: Option<u64>,
    pub(crate) available_mib: Option<u64>,
    /// Windows: the commit limit (RAM plus page files) and what is left of it.
    pub(crate) commit_limit_mib: Option<u64>,
    pub(crate) commit_available_mib: Option<u64>,
}

/// `GET /host`: memory headroom, Studio's boot queue and the idle pause.
fn host_response(method: &Method, desk: &Desk) -> (u16, &'static str, Vec<u8>) {
    if method != &Method::Get {
        return (405, TEXT, b"Use GET for /host".to_vec());
    }
    let mut reply = serde_json::to_value(memory()).unwrap();
    reply["os"] = json!(std::env::consts::OS);
    reply["boot"] = desk.boot_status(boot_workers());
    reply["idle_pause_secs"] = json!(crate::fleet::idle_pause_secs());
    (200, "application/json", reply.to_string().into_bytes())
}

/// Every branch compiles on every host, so each parser is type-checked and
/// tested everywhere.
pub(crate) fn memory() -> Memory {
    if cfg!(windows) {
        windows_memory()
    } else if cfg!(target_os = "linux") {
        read_meminfo(Path::new("/proc/meminfo"))
    } else if cfg!(target_os = "macos") {
        mac_memory()
    } else {
        Memory::default()
    }
}

#[cfg(windows)]
fn windows_memory() -> Memory {
    use windows_sys::Win32::System::{
        ProcessStatus::{K32GetPerformanceInfo, PERFORMANCE_INFORMATION},
        SystemInformation::{GlobalMemoryStatusEx, MEMORYSTATUSEX},
    };
    let mut memory = Memory::default();
    let mut status = MEMORYSTATUSEX {
        dwLength: std::mem::size_of::<MEMORYSTATUSEX>() as u32,
        ..Default::default()
    };
    // SAFETY: `status` is a writable MEMORYSTATUSEX whose dwLength is set.
    if unsafe { GlobalMemoryStatusEx(&mut status) } != 0 {
        memory.total_mib = Some(status.ullTotalPhys / MIB);
        memory.available_mib = Some(status.ullAvailPhys / MIB);
    }
    // System-wide values, unlike the page file fields of MEMORYSTATUSEX,
    // which a job object can lower for this process.
    let mut info = PERFORMANCE_INFORMATION::default();
    let size = std::mem::size_of::<PERFORMANCE_INFORMATION>() as u32;
    // SAFETY: `info` is a writable PERFORMANCE_INFORMATION of `size` bytes.
    if unsafe { K32GetPerformanceInfo(&mut info, size) } != 0 {
        let page = info.PageSize as u64;
        let mib = |pages: usize| (pages as u64).saturating_mul(page) / MIB;
        memory.commit_limit_mib = Some(mib(info.CommitLimit));
        memory.commit_available_mib = Some(mib(info.CommitLimit.saturating_sub(info.CommitTotal)));
    }
    memory
}

#[cfg(not(windows))]
fn windows_memory() -> Memory {
    Memory::default()
}

/// Reads a Linux `/proc/meminfo`. An unreadable file gives nulls.
fn read_meminfo(path: &Path) -> Memory {
    let text = std::fs::File::open(path)
        .ok()
        .and_then(|file| read_limited(file, 64 * 1024).ok());
    text.map_or_else(Memory::default, |bytes| {
        parse_meminfo(&String::from_utf8_lossy(&bytes))
    })
}

/// `MemTotal` and `MemAvailable`, in kB. Kernels before 3.14 lack
/// `MemAvailable`; free memory plus buffers and page cache approximates it.
fn parse_meminfo(text: &str) -> Memory {
    let mut kib = BTreeMap::new();
    for line in text.lines() {
        let Some((key, value)) = line.split_once(':') else {
            continue;
        };
        let mut parts = value.split_whitespace();
        if let (Some(number), Some("kB")) = (parts.next(), parts.next()) {
            if let Ok(number) = number.parse::<u64>() {
                kib.insert(key.trim(), number);
            }
        }
    }
    let get = |key: &str| kib.get(key).copied();
    let available = get("MemAvailable").or_else(|| {
        let cached = get("Buffers")
            .unwrap_or(0)
            .saturating_add(get("Cached").unwrap_or(0));
        Some(get("MemFree")?.saturating_add(cached))
    });
    Memory {
        total_mib: get("MemTotal").map(|kb| kb / 1024),
        available_mib: available.map(|kb| kb / 1024),
        ..Memory::default()
    }
}

/// macOS, best effort: `hw.memsize`, and free, inactive and speculative pages
/// from `vm_stat`. A tool that fails gives nulls.
fn mac_memory() -> Memory {
    let run = |program: &str, args: &[&str]| {
        let mut command = std::process::Command::new(program);
        command.args(args);
        let bytes = crate::proc::output(&mut command, Duration::from_secs(5)).ok()?;
        String::from_utf8(bytes).ok()
    };
    let total =
        run("/usr/sbin/sysctl", &["-n", "hw.memsize"]).and_then(|s| s.trim().parse::<u64>().ok());
    let available = run("/usr/bin/vm_stat", &[]).and_then(|s| parse_vm_stat(&s));
    Memory {
        total_mib: total.map(|bytes| bytes / MIB),
        available_mib: available.map(|bytes| bytes / MIB),
        ..Memory::default()
    }
}

/// Available bytes from `vm_stat`: free, inactive and speculative pages times
/// the page size in its header.
fn parse_vm_stat(text: &str) -> Option<u64> {
    let mut lines = text.lines();
    let header = lines.next()?;
    let page: u64 = header
        .split("page size of ")
        .nth(1)?
        .split_whitespace()
        .next()?
        .parse()
        .ok()?;
    let mut pages = None;
    for line in lines {
        let Some((key, value)) = line.split_once(':') else {
            continue;
        };
        if matches!(
            key.trim(),
            "Pages free" | "Pages inactive" | "Pages speculative"
        ) {
            let count: u64 = value.trim().trim_end_matches('.').parse().ok()?;
            pages = Some(pages.unwrap_or(0u64).saturating_add(count));
        }
    }
    Some(pages?.saturating_mul(page))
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
        use std::io::IsTerminal;
        if std::io::stderr().is_terminal() {
            eprintln!("{label}  {}", self.url);
            return;
        }
        let home = crate::proc::home();
        let home = std::path::absolute(&home).unwrap_or(home);
        let path = home.join(link_name(&self.host));
        // Held while the file is saved and recorded, so that `forget_link`
        // (the Ctrl+C handler) either comes first and stops the save, or
        // finds the file recorded and removes it.
        let mut saved = SAVED_LINK.lock().unwrap_or_else(PoisonError::into_inner);
        prune_links(&home, &path);
        let result = saved.save(&path, &self.url);
        drop(saved);
        match result {
            Some(Ok(())) => eprintln!("{}", link_notice(&self.host, &path)),
            Some(Err(e)) => eprintln!(
                "Mobile Runner Studio is running on {}, but its link could not be saved in {}: {e}",
                self.host,
                path.display()
            ),
            // Studio is closing.
            None => {}
        }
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
            thread::scope(|http| {
                let serve = || {
                    for req in self.server.incoming_requests() {
                        route(
                            req,
                            &f,
                            &self.token,
                            &self.host,
                            &boots,
                            &self.prefs,
                            &self.reports,
                            &desk,
                        );
                    }
                };
                for _ in 1..HTTP_WORKERS {
                    http.spawn(serve);
                }
                serve();
            });
            drop(boots);
        });
    }
}

/// The name of the file in the runner home that holds the link of the Studio
/// at `host` (`127.0.0.1:<port>`) when stderr is not a terminal
/// (`Studio::announce`): `studio-url-<port>.txt`. Each running Studio has its
/// own port, so two Studios on one home never write or remove each other's
/// file.
fn link_name(host: &str) -> String {
    let port = host.rsplit(':').next().unwrap_or_default();
    format!("studio-url-{port}.txt")
}

/// The port in a name that `link_name` made: only as `link_name` writes it
/// (no sign, no leading zero), and never 0.
fn link_port(name: &str) -> Option<u16> {
    let digits = name.strip_prefix("studio-url-")?.strip_suffix(".txt")?;
    let port: u16 = digits.parse().ok()?;
    (port != 0 && port.to_string() == digits).then_some(port)
}

/// Whether `text` is the whole content of a link file that a Studio on
/// `port` saved: its link (`Studio::new`) and a newline.
fn is_link_for(text: &str, port: u16) -> bool {
    text.strip_prefix(&format!("http://127.0.0.1:{port}/#"))
        .and_then(|rest| rest.strip_suffix('\n'))
        .is_some_and(|token| {
            token.len() == 48
                && token
                    .bytes()
                    .all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
        })
}

/// The link file that this process saved, and whether Studio is closing.
struct SavedLink {
    /// The path, the link, and the file, open and locked (`save_link`).
    link: Option<(PathBuf, String, std::fs::File)>,
    closed: bool,
}

impl SavedLink {
    /// Saves `url` in `path` and records it for `forget`. `None` once `forget`
    /// has run: the process is exiting, and nothing would remove the file.
    fn save(&mut self, path: &Path, url: &str) -> Option<std::io::Result<()>> {
        if self.closed {
            return None;
        }
        Some(save_link(path, url).map(|file| {
            self.link = Some((path.to_owned(), url.to_owned(), file));
        }))
    }

    /// Removes the recorded file, and stops any later `save`.
    fn forget(&mut self) {
        self.closed = true;
        if let Some((path, url, _locked)) = self.link.take() {
            remove_link(&path, &url);
            // `_locked` closes here, after the removal.
        }
    }
}

static SAVED_LINK: Mutex<SavedLink> = Mutex::new(SavedLink {
    link: None,
    closed: false,
});

/// The stderr line for a saved link. It shows the address without the token,
/// then the file. The path comes last, so a script can take everything after
/// "saved in ".
fn link_notice(host: &str, path: &Path) -> String {
    format!(
        "Mobile Runner Studio is running on {host}. Open the private link saved in {}",
        path.display()
    )
}

/// Saves `url` in a new file with a random name, then renames it over
/// `path`, and returns the file, open and locked (shared) for as long as
/// Studio runs, which tells `prune_links` that this Studio is alive. Only
/// this user can read it: mode 0600 on Unix, and on Windows an access list of
/// its own, protected from inheritance, that allows only this user
/// (`private_file`), whatever the runner home allows. Both are checked on the
/// new file before the link is written into it (`verify_private`): a folder
/// whose file system does not keep them (FAT, exFAT, some network shares, a
/// macOS folder whose access list passes entries on to new files) gets no
/// link. A symbolic link or a stale file at `path` is replaced, never
/// written through.
fn save_link(path: &Path, url: &str) -> std::io::Result<std::fs::File> {
    let dir = path.parent().unwrap_or(Path::new("."));
    std::fs::create_dir_all(dir)?;
    let mut builder = tempfile::Builder::new();
    builder.prefix(".studio-url-").suffix(".tmp");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        builder.permissions(std::fs::Permissions::from_mode(0o600));
    }
    #[cfg(windows)]
    let mut tmp = builder.make_in(dir, private_file)?;
    #[cfg(not(windows))]
    let mut tmp = builder.tempfile_in(dir)?;
    // Returning drops the temporary file, which deletes it.
    verify_private(tmp.as_file()).map_err(|reason| {
        std::io::Error::other(format!(
            "the file would not be private ({reason}). Run Studio in a terminal, or set \
             MOBILE_RUNNER_HOME to a private folder on a local disk"
        ))
    })?;
    tmp.write_all(format!("{url}\n").as_bytes())?;
    // A file system without locks leaves `prune_links` the port check alone.
    let _ = tmp.as_file().lock_shared();
    tmp.persist(path).map_err(|e| e.error)
}

/// Checks that only this account can open `file`, a new link file: it
/// belongs to this account and has no permission for its group or others,
/// and on macOS it has no access list (one inherited from its folder could
/// allow others despite the mode). A file system that ignores the mode shows
/// another one, so this also refuses it.
#[cfg(unix)]
fn verify_private(file: &std::fs::File) -> Result<(), String> {
    use std::os::unix::fs::MetadataExt;
    let meta = file.metadata().map_err(|e| e.to_string())?;
    // SAFETY: `geteuid` has no preconditions and cannot fail.
    if meta.uid() != unsafe { libc::geteuid() } {
        return Err("it would belong to another account".into());
    }
    if meta.mode() & 0o077 != 0 {
        return Err(format!(
            "its file system gives it mode {:03o}",
            meta.mode() & 0o777
        ));
    }
    #[cfg(target_os = "macos")]
    if has_access_list(file) {
        return Err("it would get an access list from its folder".into());
    }
    Ok(())
}

/// Whether `file` has an extended access list with at least one entry.
#[cfg(target_os = "macos")]
fn has_access_list(file: &std::fs::File) -> bool {
    use std::ffi::{c_int, c_void};
    use std::os::fd::AsRawFd;
    // <sys/acl.h>: `acl_type_t` is an enum, `ACL_TYPE_EXTENDED` 0x100 and
    // `ACL_FIRST_ENTRY` 0; `acl_t` and `acl_entry_t` are pointers.
    const ACL_TYPE_EXTENDED: c_int = 0x100;
    const ACL_FIRST_ENTRY: c_int = 0;
    extern "C" {
        fn acl_get_fd_np(fd: c_int, kind: c_int) -> *mut c_void;
        fn acl_get_entry(acl: *mut c_void, entry_id: c_int, entry: *mut *mut c_void) -> c_int;
        fn acl_free(object: *mut c_void) -> c_int;
    }
    // SAFETY: `file` is open. A null result means no access list (or a file
    // system without them).
    let acl = unsafe { acl_get_fd_np(file.as_raw_fd(), ACL_TYPE_EXTENDED) };
    if acl.is_null() {
        return false;
    }
    let mut entry = std::ptr::null_mut();
    // SAFETY: `acl` is valid until it is freed right after.
    let any = unsafe { acl_get_entry(acl, ACL_FIRST_ENTRY, &mut entry) } == 0;
    // SAFETY: `acl` was allocated by `acl_get_fd_np`.
    unsafe { acl_free(acl) };
    any
}

/// Checks that `file`, a new link file made by `private_file`, has the
/// access list it was given (protected, one entry that allows this user),
/// on a volume that keeps and enforces access lists (`FILE_PERSISTENT_ACLS`).
/// FAT and exFAT keep none, and accept the list at creation without a word.
#[cfg(windows)]
fn verify_private(file: &std::fs::File) -> Result<(), String> {
    use std::os::windows::io::AsRawHandle;
    use windows_sys::Win32::Foundation::LocalFree;
    use windows_sys::Win32::Security::Authorization::{GetSecurityInfo, SE_FILE_OBJECT};
    use windows_sys::Win32::Security::DACL_SECURITY_INFORMATION;
    use windows_sys::Win32::Storage::FileSystem::GetVolumeInformationByHandleW;
    // winnt.h
    const FILE_PERSISTENT_ACLS: u32 = 0x8;
    use std::ptr::null_mut;
    let handle = file.as_raw_handle();
    let mut flags = 0;
    // SAFETY: `handle` is an open file; the buffers that are null have size 0.
    let ok = unsafe {
        GetVolumeInformationByHandleW(
            handle,
            null_mut(),
            0,
            null_mut(),
            null_mut(),
            &mut flags,
            null_mut(),
            0,
        )
    };
    if ok == 0 {
        let e = std::io::Error::last_os_error();
        return Err(format!("its file system could not be checked: {e}"));
    }
    if flags & FILE_PERSISTENT_ACLS == 0 {
        return Err("its file system does not keep access lists".into());
    }
    let mut descriptor = null_mut();
    // SAFETY: `handle` was opened with `GENERIC_READ`, which includes
    // `READ_CONTROL`; on success the system allocates `descriptor`, freed
    // below.
    let status = unsafe {
        GetSecurityInfo(
            handle,
            SE_FILE_OBJECT,
            DACL_SECURITY_INFORMATION,
            null_mut(),
            null_mut(),
            null_mut(),
            null_mut(),
            &mut descriptor,
        )
    };
    if status != 0 {
        let e = std::io::Error::from_raw_os_error(status as i32);
        return Err(format!("its access list could not be read: {e}"));
    }
    let actual = dacl_sddl(descriptor);
    // SAFETY: `descriptor` was allocated by `GetSecurityInfo`.
    unsafe { LocalFree(descriptor) };
    // The list as the system writes it back, for example `SY` for SYSTEM.
    let expected = private_sddl().and_then(|sddl| with_descriptor(&sddl, dacl_sddl)?);
    let (actual, expected) = (
        actual.map_err(|e| e.to_string())?,
        expected.map_err(|e| e.to_string())?,
    );
    let split = |sddl: &str| {
        sddl.strip_prefix("D:")
            .and_then(|rest| rest.split_once('('))
            .map(|(flags, aces)| (flags.contains('P'), aces.to_owned()))
    };
    match (split(&actual), split(&expected)) {
        (Some((true, aces)), Some((_, want))) if aces == want => Ok(()),
        _ => Err(format!("its access list is {actual}, not {expected}")),
    }
}

/// The access list that a link file gets on Windows: protected from
/// inheritance, with one entry that allows the user of this process.
#[cfg(windows)]
fn private_sddl() -> std::io::Result<String> {
    Ok(format!("D:P(A;;FA;;;{})", user_sid()?))
}

/// Calls `f` with the security descriptor that `sddl` describes.
#[cfg(windows)]
fn with_descriptor<T>(
    sddl: &str,
    f: impl FnOnce(windows_sys::Win32::Security::PSECURITY_DESCRIPTOR) -> T,
) -> std::io::Result<T> {
    use windows_sys::Win32::Foundation::LocalFree;
    use windows_sys::Win32::Security::Authorization::{
        ConvertStringSecurityDescriptorToSecurityDescriptorW, SDDL_REVISION_1,
    };
    let sddl: Vec<u16> = sddl.encode_utf16().chain([0]).collect();
    let mut descriptor = std::ptr::null_mut();
    // SAFETY: `sddl` is a NUL-terminated UTF-16 string; on success the system
    // allocates `descriptor`, which is freed below.
    let converted = unsafe {
        ConvertStringSecurityDescriptorToSecurityDescriptorW(
            sddl.as_ptr(),
            SDDL_REVISION_1,
            &mut descriptor,
            std::ptr::null_mut(),
        )
    };
    if converted == 0 {
        return Err(std::io::Error::last_os_error());
    }
    let result = f(descriptor);
    // SAFETY: `descriptor` was allocated by the conversion above.
    unsafe { LocalFree(descriptor) };
    Ok(result)
}

/// The access list of `descriptor`, as SDDL (`D:<flags>(<entry>)...`).
#[cfg(windows)]
fn dacl_sddl(
    descriptor: windows_sys::Win32::Security::PSECURITY_DESCRIPTOR,
) -> std::io::Result<String> {
    use windows_sys::Win32::Foundation::LocalFree;
    use windows_sys::Win32::Security::Authorization::{
        ConvertSecurityDescriptorToStringSecurityDescriptorW, SDDL_REVISION_1,
    };
    use windows_sys::Win32::Security::DACL_SECURITY_INFORMATION;
    let mut text = std::ptr::null_mut();
    // SAFETY: `descriptor` is valid; on success the system allocates `text`,
    // a NUL-terminated UTF-16 string freed below.
    let ok = unsafe {
        ConvertSecurityDescriptorToStringSecurityDescriptorW(
            descriptor,
            SDDL_REVISION_1,
            DACL_SECURITY_INFORMATION,
            &mut text,
            std::ptr::null_mut(),
        )
    };
    if ok == 0 {
        return Err(std::io::Error::last_os_error());
    }
    // SAFETY: `text` is NUL-terminated, and was allocated above.
    let sddl = unsafe {
        let len = (0..).take_while(|&i| *text.add(i) != 0).count();
        let sddl = String::from_utf16_lossy(std::slice::from_raw_parts(text, len));
        LocalFree(text.cast());
        sddl
    };
    Ok(sddl)
}

/// Creates the new file `path` with an access list that allows only the
/// user of this process (`private_sddl`), set when the file is created, so
/// that no other account can open it at any point. A rename on the same
/// volume keeps it.
#[cfg(windows)]
fn private_file(path: &Path) -> std::io::Result<std::fs::File> {
    use std::os::windows::ffi::OsStrExt;
    use std::os::windows::io::FromRawHandle;
    use windows_sys::Win32::Foundation::{GENERIC_READ, GENERIC_WRITE, INVALID_HANDLE_VALUE};
    use windows_sys::Win32::Security::SECURITY_ATTRIBUTES;
    use windows_sys::Win32::Storage::FileSystem::{
        CreateFileW, CREATE_NEW, FILE_ATTRIBUTE_NORMAL, FILE_SHARE_DELETE, FILE_SHARE_READ,
        FILE_SHARE_WRITE,
    };
    let name: Vec<u16> = path.as_os_str().encode_wide().chain([0]).collect();
    let (handle, created) = with_descriptor(&private_sddl()?, |descriptor| {
        let attributes = SECURITY_ATTRIBUTES {
            nLength: std::mem::size_of::<SECURITY_ATTRIBUTES>() as u32,
            lpSecurityDescriptor: descriptor,
            bInheritHandle: 0,
        };
        // SAFETY: `name` is a NUL-terminated UTF-16 path and `attributes`
        // points to a valid security descriptor for the duration of the
        // call. The share modes are those of `std::fs::File`, which
        // `tempfile` needs to rename the open file.
        let handle = unsafe {
            CreateFileW(
                name.as_ptr(),
                GENERIC_READ | GENERIC_WRITE,
                FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
                &attributes,
                CREATE_NEW,
                FILE_ATTRIBUTE_NORMAL,
                std::ptr::null_mut(),
            )
        };
        (handle, std::io::Error::last_os_error())
    })?;
    if handle == INVALID_HANDLE_VALUE {
        return Err(created);
    }
    // SAFETY: `handle` is a valid file handle that nothing else owns.
    Ok(unsafe { std::fs::File::from_raw_handle(handle) })
}

/// The SID of the user of this process, as text (`S-1-5-...`).
#[cfg(windows)]
fn user_sid() -> std::io::Result<String> {
    use windows_sys::Win32::Foundation::{CloseHandle, LocalFree};
    use windows_sys::Win32::Security::Authorization::ConvertSidToStringSidW;
    use windows_sys::Win32::Security::{GetTokenInformation, TokenUser, TOKEN_QUERY, TOKEN_USER};
    use windows_sys::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken};
    let mut token = std::ptr::null_mut();
    // SAFETY: the pseudo handle of this process needs no closing; `token` is
    // closed below.
    if unsafe { OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token) } == 0 {
        return Err(std::io::Error::last_os_error());
    }
    // A `TOKEN_USER` followed by the SID it points to. 256 bytes hold any
    // SID (at most 68 bytes), and `u64`s align it.
    let mut info = [0u64; 32];
    let mut len = 0;
    // SAFETY: `info` is writable for the size given.
    let ok = unsafe {
        GetTokenInformation(
            token,
            TokenUser,
            info.as_mut_ptr().cast(),
            std::mem::size_of_val(&info) as u32,
            &mut len,
        )
    };
    let error = std::io::Error::last_os_error();
    // SAFETY: `token` was opened above.
    unsafe { CloseHandle(token) };
    if ok == 0 {
        return Err(error);
    }
    // SAFETY: the call succeeded, so `info` starts with a `TOKEN_USER` whose
    // SID lies inside `info`.
    let sid = unsafe { (*info.as_ptr().cast::<TOKEN_USER>()).User.Sid };
    let mut text = std::ptr::null_mut();
    // SAFETY: `sid` is valid while `info` lives; on success the system
    // allocates `text`, a NUL-terminated UTF-16 string freed below.
    if unsafe { ConvertSidToStringSidW(sid, &mut text) } == 0 {
        return Err(std::io::Error::last_os_error());
    }
    // SAFETY: `text` is NUL-terminated.
    let sid = unsafe {
        let len = (0..).take_while(|&i| *text.add(i) != 0).count();
        String::from_utf16_lossy(std::slice::from_raw_parts(text, len))
    };
    // SAFETY: `text` was allocated by the conversion above.
    unsafe { LocalFree(text.cast()) };
    Ok(sid)
}

/// Removes the link files of Studios that ended without removing theirs
/// (killed, or crashed). Their tokens open nothing. A file is removed only
/// if all of this holds, and kept otherwise:
/// - it is not `own`, and its name is one that `link_name` makes;
/// - it is a regular file that this account can open to read and write, and
///   on Unix it belongs to this account;
/// - no process holds its lock. Every running Studio keeps its own file
///   locked (`save_link`), also one in another container, or on another
///   computer that shares this folder through a file system that shares
///   locks, where its port may be free;
/// - it holds a Studio link for the port in its name, and nothing else;
/// - its port can be bound here.
///
/// The lock and the port are held while the file is removed, so no new
/// Studio can take that port and save its link there meanwhile.
fn prune_links(dir: &Path, own: &Path) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        let Some(port) = entry.file_name().to_str().and_then(link_port) else {
            continue;
        };
        if path == own {
            continue;
        }
        let Some(_locked) = dead_link(&path, port) else {
            continue;
        };
        if let Ok(_held) = std::net::TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, port)) {
            let _ = std::fs::remove_file(&path);
        }
    }
}

/// The link file at `path`, of a Studio on `port`, open and locked, if
/// `prune_links` may remove it (see there) as far as the file goes.
fn dead_link(path: &Path, port: u16) -> Option<std::fs::File> {
    if !std::fs::symlink_metadata(path).ok()?.is_file() {
        return None;
    }
    let mut options = std::fs::OpenOptions::new();
    // Write access, as a lock over NFS needs it.
    options.read(true).write(true);
    // Something put there in the meantime must not be followed, and a FIFO
    // must not block the open.
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::custom_flags(
        &mut options,
        libc::O_NOFOLLOW | libc::O_NONBLOCK,
    );
    let file = options.open(path).ok()?;
    let meta = file.metadata().ok()?;
    if !meta.is_file() {
        return None;
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        // SAFETY: `geteuid` has no preconditions and cannot fail.
        if meta.uid() != unsafe { libc::geteuid() } {
            return None;
        }
    }
    // Held by a running Studio, or locks fail on this file system.
    file.try_lock().ok()?;
    let mut text = String::new();
    (&file).take(128).read_to_string(&mut text).ok()?;
    is_link_for(&text, port).then_some(file)
}

/// Removes the link file that `Studio::announce` saved, if it still holds
/// this Studio's link, and saves no other. Called on exit: after the MCP
/// server of `mcp --studio` ends, in the Ctrl+C handler, and by `LinkGuard`.
/// A file left by a crash holds a token that opens nothing, and the next
/// Studio on the same home usually removes it (`prune_links`).
pub fn forget_link() {
    SAVED_LINK
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .forget();
}

/// Calls `forget_link` when dropped, also when an error or a panic ends the
/// command that started Studio.
pub struct LinkGuard;

impl Drop for LinkGuard {
    fn drop(&mut self) {
        forget_link();
    }
}

fn remove_link(path: &Path, url: &str) {
    let line = format!("{url}\n");
    // Check the type and size first, so a FIFO is never opened, and read at
    // most one byte more than the link.
    let ours = std::fs::symlink_metadata(path)
        .is_ok_and(|meta| meta.is_file() && meta.len() == line.len() as u64)
        && std::fs::File::open(path)
            .and_then(|file| {
                let mut bytes = Vec::new();
                file.take(line.len() as u64 + 1)
                    .read_to_end(&mut bytes)
                    .map(|_| bytes)
            })
            .is_ok_and(|bytes| bytes == line.as_bytes());
    if ours {
        let _ = std::fs::remove_file(path);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn joined_readiness_allows_response_time_and_caps_large_waits() {
        let timeout = |args| joined_timeout("wait_ready", &args).as_secs();
        assert_eq!(timeout(json!({})), 630);
        assert_eq!(timeout(json!({"timeout_ms": 600_000})), 660);
        assert_eq!(timeout(json!({"timeout_ms": 5_400_000})), 5460);
        assert_eq!(timeout(json!({"timeout_ms": u64::MAX})), 5460);
    }

    #[test]
    fn joined_matrix_adds_serial_waits_on_the_longest_target() {
        let args = json!({"targets": ["android", "ios"], "steps": [
            {"name": "wait_ready", "arguments": {}},
            {"name": "wait_ready", "only": ["ios"], "arguments": {"timeout_ms": 5_400_000}},
            {"name": "wait_ready", "only": ["android"], "arguments": {"timeout_ms": 600_000}},
            {"name": "wait_for", "arguments": {"timeout_ms": 60_000}}
        ]});
        assert_eq!(
            joined_timeout("run_matrix", &args).as_secs(),
            3600 + 180 + 5400
        );
    }

    /// The session token of the Studio that `call_prefs` stands for.
    const PREFS_TOKEN: &str = "0123456789abcdef0123456789abcdef0123456789abcdef";

    fn call_prefs(method: Method, body: &[u8], path: &Path) -> (u16, &'static str, String) {
        let (status, mime, bytes) = prefs_response(&method, body, path, PREFS_TOKEN);
        (status, mime, String::from_utf8(bytes).unwrap())
    }

    fn stored(path: &Path) -> Value {
        let (status, mime, body) = call_prefs(Method::Get, b"", path);
        assert_eq!((status, mime), (200, "application/json"));
        serde_json::from_str(&body).unwrap()
    }

    #[test]
    fn prefs_round_trip_and_replace_the_whole_object() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("new home").join("studio-prefs.json");
        let first = json!({
            "names": {
                "avd:Pixel_8": "Téléphone de test 📱",
                "vphone:VM 1": "<img src=x onerror=alert(1)> & \"co\""
            },
            "theme": "dark",
            "previewRate": 2
        });
        let (status, mime, body) = call_prefs(Method::Put, first.to_string().as_bytes(), &path);
        assert_eq!((status, mime), (200, "application/json"));
        assert_eq!(body, r#"{"ok":true}"#);
        assert_eq!(stored(&path), first);
        // POST is accepted too. An update replaces the object, it never merges.
        let second = json!({"layout": "dense"});
        let (status, _, _) = call_prefs(Method::Post, second.to_string().as_bytes(), &path);
        assert_eq!(status, 200);
        assert_eq!(stored(&path), second);
        assert_eq!(call_prefs(Method::Delete, b"", &path).0, 405);
        assert_eq!(stored(&path), second);
    }

    #[test]
    fn missing_prefs_read_as_an_empty_object() {
        let dir = tempfile::tempdir().unwrap();
        assert_eq!(stored(&dir.path().join("studio-prefs.json")), json!({}));
        assert_eq!(
            stored(&dir.path().join("absent").join("studio-prefs.json")),
            json!({})
        );
        // A store that cannot be created reads as empty and fails to save.
        let blocker = dir.path().join("blocker");
        std::fs::write(&blocker, b"").unwrap();
        let path = blocker.join("studio-prefs.json");
        assert_eq!(stored(&path), json!({}));
        let (status, _, message) = call_prefs(Method::Put, b"{}", &path);
        assert_eq!(status, 500, "{message}");
        assert!(message.starts_with("could not save Studio preferences"));
    }

    #[test]
    fn corrupt_prefs_read_as_an_empty_object() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("studio-prefs.json");
        let oversized = format!(r#"{{"k":"{}"}}"#, "a".repeat(PREFS_MAX));
        let cases: [&[u8]; 11] = [
            b"",
            b"{",
            b"not json",
            b"[1,2]",
            b"\"theme\"",
            b"null",
            b"{} {}",
            b"\xEF\xBB\xBF{}",
            b"{\"k\":\"\xff\"}",
            b"\0\0\0\0",
            oversized.as_bytes(),
        ];
        for bytes in cases {
            std::fs::write(&path, bytes).unwrap();
            let shown = String::from_utf8_lossy(&bytes[..bytes.len().min(16)]);
            assert_eq!(stored(&path), json!({}), "{shown:?}");
        }
        // A directory in place of the file is unusable as well.
        std::fs::remove_file(&path).unwrap();
        std::fs::create_dir(&path).unwrap();
        assert_eq!(stored(&path), json!({}));
    }

    #[test]
    fn prefs_updates_must_be_one_json_object() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("studio-prefs.json");
        let cases: [&[u8]; 10] = [
            b"",
            b"{",
            b"[]",
            b"\"names\"",
            b"null",
            b"42",
            b"true",
            b"{} {}",
            b"\xEF\xBB\xBF{}",
            b"{\"k\":\"\xff\"}",
        ];
        for body in cases {
            let (status, mime, message) = call_prefs(Method::Put, body, &path);
            assert_eq!((status, mime), (400, "text/plain; charset=utf-8"));
            assert!(message.starts_with("preferences must be"), "{message}");
        }
        assert!(
            !path.exists(),
            "a rejected update must not create the store"
        );
        let valid = br#"{"theme":"light"}"#;
        assert_eq!(call_prefs(Method::Put, valid, &path).0, 200);
        assert_eq!(call_prefs(Method::Put, b"[\"x\"]", &path).0, 400);
        assert_eq!(
            std::fs::read(&path).unwrap(),
            valid,
            "a rejected update keeps the store"
        );
    }

    #[test]
    fn prefs_updates_are_limited_to_64_kib() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("studio-prefs.json");
        // `{"k":""}` takes 8 bytes and "é" takes 2, so this is exactly 64 KiB.
        let fits = format!(r#"{{"k":"{}"}}"#, "é".repeat((PREFS_MAX - 8) / 2));
        assert_eq!(fits.len(), PREFS_MAX);
        assert_eq!(call_prefs(Method::Put, fits.as_bytes(), &path).0, 200);
        assert_eq!(stored(&path), serde_json::from_str::<Value>(&fits).unwrap());
        let over = format!(r#"{{"k":"{}"}}"#, "a".repeat(PREFS_MAX - 7));
        assert_eq!(over.len(), PREFS_MAX + 1);
        let (status, _, message) = call_prefs(Method::Put, over.as_bytes(), &path);
        assert_eq!(
            (status, message.as_str()),
            (400, "preferences exceed 64 KiB")
        );
        assert_eq!(std::fs::read(&path).unwrap(), fits.as_bytes());
    }

    #[test]
    fn prefs_replace_atomically_without_leftovers() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("studio-prefs.json");
        std::fs::write(&path, br#"{"theme":"light"}"#).unwrap();
        let next = json!({"theme": "dark"}).to_string();
        assert_eq!(call_prefs(Method::Put, next.as_bytes(), &path).0, 200);
        assert_eq!(std::fs::read_to_string(&path).unwrap(), next);
        // Concurrent writers and readers: each read sees one whole document.
        thread::scope(|s| {
            for writer in 0..8 {
                let path = &path;
                s.spawn(move || {
                    for round in 0..25 {
                        let doc =
                            json!({"writer": writer, "round": round, "pad": "x".repeat(4096)});
                        let (status, _, message) =
                            call_prefs(Method::Put, doc.to_string().as_bytes(), path);
                        assert_eq!(status, 200, "{message}");
                    }
                });
            }
            for _ in 0..4 {
                s.spawn(|| {
                    for _ in 0..100 {
                        let doc = stored(&path);
                        let whole = doc["pad"].as_str().is_some_and(|pad| pad.len() == 4096);
                        assert!(doc == json!({"theme": "dark"}) || whole, "{doc}");
                    }
                });
            }
        });
        let last = stored(&path);
        assert!(last["writer"].is_u64() && last["round"] == 24, "{last}");
        let mut names: Vec<String> = std::fs::read_dir(dir.path())
            .unwrap()
            .map(|entry| entry.unwrap().file_name().into_string().unwrap())
            .collect();
        names.sort();
        assert_eq!(
            names,
            ["studio-prefs.json", "studio-prefs.json.lock"],
            "no temporary file is left behind"
        );
    }

    /// Serves `route` on a detached thread, which cannot hang a test if an
    /// assertion fails. Returns the host and the session token.
    fn serve_routes(prefs: &Path, reports: &Path) -> (String, String) {
        let desk = Arc::new(Desk::with_live(Box::new(|_| false)));
        serve_with(prefs, reports, desk)
    }

    /// `serve_routes` with a given desk. The fleet is empty, so every call
    /// that reaches it fails with "has no session".
    fn serve_with(prefs: &Path, reports: &Path, desk: Arc<Desk>) -> (String, String) {
        serve_fleet(prefs, reports, desk, Fleet::default())
    }

    /// `serve_with` with a given fleet. Nobody reads the boot queue, which
    /// holds one boot.
    fn serve_fleet(
        prefs: &Path,
        reports: &Path,
        desk: Arc<Desk>,
        fleet: Fleet,
    ) -> (String, String) {
        let server = Server::http(("127.0.0.1", 0)).unwrap();
        serve_on(server, prefs, reports, desk, fleet)
    }

    /// `serve_routes` with the transport limits of the patched tiny_http
    /// (third_party/tiny_http/PATCHED.md) set to `timeout` for reads and
    /// writes and to `connections` at once, on one HTTP worker.
    fn serve_limited(dir: &Path, timeout: Duration, connections: usize) -> (String, String) {
        let server = Server::http(("127.0.0.1", 0)).unwrap();
        server.set_timeouts(Some(timeout), Some(timeout));
        server.set_max_connections(connections);
        let desk = Arc::new(Desk::with_live(Box::new(|_| false)));
        let (prefs, reports) = (dir.join("prefs.json"), dir.join("reports"));
        serve_on(server, &prefs, &reports, desk, Fleet::default())
    }

    fn serve_on(
        server: Server,
        prefs: &Path,
        reports: &Path,
        desk: Arc<Desk>,
        fleet: Fleet,
    ) -> (String, String) {
        let host = server.server_addr().to_ip().unwrap().to_string();
        let token = "ab".repeat(24);
        thread::spawn({
            let (host, token) = (host.clone(), token.clone());
            let (prefs, reports) = (prefs.to_owned(), reports.to_owned());
            move || {
                let (boots, _queue) = mpsc::sync_channel(1);
                for req in server.incoming_requests() {
                    route(req, &fleet, &token, &host, &boots, &prefs, &reports, &desk);
                }
            }
        });
        (host, token)
    }

    #[test]
    fn prefs_route_keeps_host_and_token_checks() {
        let dir = tempfile::tempdir().unwrap();
        let prefs = dir.path().join("studio-prefs.json");
        let (host, token) = serve_routes(&prefs, &dir.path().join("reports"));
        let url = format!("http://{host}/prefs");
        let agent = ureq::AgentBuilder::new().redirects(0).build();
        let call = |method: &str, headers: &[(&str, &str)], body: &str| {
            let mut req = agent.request(method, &url);
            for (k, v) in headers {
                req = req.set(k, v);
            }
            let res = match req.send_string(body) {
                Ok(res) | Err(ureq::Error::Status(_, res)) => res,
                Err(e) => panic!("{e}"),
            };
            let status = res.status();
            let mime = res.content_type().to_owned();
            let nosniff = res.header("X-Content-Type-Options") == Some("nosniff");
            let no_store = res.header("Cache-Control") == Some("no-store");
            assert!(nosniff && no_store, "security headers on {method} {status}");
            (status, mime, res.into_string().unwrap())
        };
        let auth = [("X-Mobile-Token", token.as_str())];
        let doc = r#"{"names":{"adb:emulator-5554":"Pixel 🧪"}}"#;
        assert_eq!(call("GET", &[], "").0, 403);
        assert_eq!(call("PUT", &[], doc).0, 403);
        let zeros = "0".repeat(48);
        assert_eq!(
            call("PUT", &[("X-Mobile-Token", zeros.as_str())], doc).0,
            403
        );
        let rebound = [auth[0], ("Host", "attacker.example")];
        assert_eq!(call("PUT", &rebound, doc).0, 403);
        assert!(!prefs.exists(), "refused requests must not write");
        assert_eq!(
            call("GET", &auth, ""),
            (200, "application/json".into(), "{}".into())
        );
        assert_eq!(
            call("PUT", &auth, doc),
            (200, "application/json".into(), r#"{"ok":true}"#.into())
        );
        let (status, mime, body) = call("GET", &auth, "");
        assert_eq!((status, mime.as_str()), (200, "application/json"));
        assert_eq!(
            serde_json::from_str::<Value>(&body).unwrap(),
            serde_json::from_str::<Value>(doc).unwrap()
        );
        assert_eq!(call("POST", &auth, "[]").0, 400);
        assert_eq!(call("PUT", &auth, &"x".repeat(PREFS_MAX + 1)).0, 400);
        assert_eq!(call("DELETE", &auth, "").0, 405);
        // The route checks updates against its own session token.
        let leak = format!(r#"{{"agent":"http://{host}/#{token}"}}"#);
        for method in ["PUT", "PATCH"] {
            let (status, _, message) = call(method, &auth, &leak);
            assert_eq!(
                (status, message.as_str()),
                (400, "preferences must not contain the session token")
            );
        }
        assert_eq!(stored(&prefs), serde_json::from_str::<Value>(doc).unwrap());
        // PATCH has the same checks and merges.
        let update = r#"{"names":{"avd:Pixel_8":"Pixel 8"},"theme":"dark"}"#;
        assert_eq!(call("PATCH", &[], update).0, 403);
        assert_eq!(call("PATCH", &rebound, update).0, 403);
        let (status, mime, body) = call("PATCH", &auth, update);
        assert_eq!((status, mime.as_str()), (200, "application/json"));
        let merged = json!({"names":{"adb:emulator-5554":"Pixel 🧪","avd:Pixel_8":"Pixel 8"},"theme":"dark"});
        assert_eq!(
            serde_json::from_str::<Value>(&body).unwrap(),
            json!({"ok": true, "prefs": merged})
        );
        assert_eq!(stored(&prefs), merged);
        assert_eq!(call("PATCH", &auth, "[]").0, 400);
    }

    /// Sends one raw HTTP/1.0 request, so no client normalizes the path, and
    /// reads until the server ends the connection (`until_closed`: a reset
    /// after the answer counts as the end).
    fn raw(host: &str, request: &str) -> (u16, String, Vec<u8>) {
        let mut stream = std::net::TcpStream::connect(host).unwrap();
        stream
            .set_write_timeout(Some(Duration::from_secs(10)))
            .unwrap();
        stream.write_all(request.as_bytes()).unwrap();
        let (response, _) = until_closed(&mut stream);
        let end = response
            .windows(4)
            .position(|w| w == b"\r\n\r\n")
            .unwrap_or_else(|| panic!("no answer: {}", String::from_utf8_lossy(&response)));
        let head = String::from_utf8(response[..end].to_vec()).unwrap();
        let status = head[9..12].parse().unwrap();
        (status, head, response[end + 4..].to_vec())
    }

    /// Sends a whole request, and more after it, in one piece, then reads
    /// until the server ends the connection, and returns the status lines
    /// it sent. A server that closes with bytes of the request unread may
    /// reset the connection, which can drop its answer, so the list may be
    /// empty.
    fn status_lines(host: &str, request: &str) -> Vec<String> {
        let mut stream = std::net::TcpStream::connect(host).unwrap();
        stream
            .set_write_timeout(Some(Duration::from_secs(10)))
            .unwrap();
        // The server may close before it has read all of it.
        let _ = stream.write_all(request.as_bytes());
        let (response, _) = until_closed(&mut stream);
        String::from_utf8_lossy(&response)
            .lines()
            .filter(|line| line.starts_with("HTTP/"))
            .map(str::to_owned)
            .collect()
    }

    /// tiny_http is patched (third_party/tiny_http/PATCHED.md). Upstream, a
    /// request declaring a huge body that was answered without reading it
    /// made the server allocate the declared length and abort the process,
    /// which would fail this test, and request heads had no size limit.
    #[test]
    fn http_server_bounds_unread_bodies_and_request_heads() {
        let dir = tempfile::tempdir().unwrap();
        let (prefs, reports) = (dir.path().join("prefs.json"), dir.path().join("reports"));
        let (host, token) = serve_routes(&prefs, &reports);
        let auth = format!("Host: {host}\r\nX-Mobile-Token: {token}\r\n");
        // 1 TiB declared and never sent, by a client that hangs up at once.
        let huge = "Content-Length: 1099511627776\r\n";
        let refused = format!("POST /call HTTP/1.1\r\nHost: {host}\r\n{huge}\r\n");
        let mut gone = std::net::TcpStream::connect(&host).unwrap();
        gone.write_all(refused.as_bytes()).unwrap();
        drop(gone);
        // Refused (403) or unrouted (404), it is answered, then the server
        // closes the keep-alive connection instead of waiting for the body.
        assert_eq!(raw(&host, &refused).0, 403);
        let unrouted = format!("POST /nope HTTP/1.1\r\n{auth}{huge}\r\n");
        assert_eq!(raw(&host, &unrouted).0, 404);
        // A small unread body is discarded and the connection goes on.
        let body = "x".repeat(4096);
        let two = format!(
            "POST /nope HTTP/1.1\r\n{auth}Content-Length: 4096\r\n\r\n{body}\
             GET /nope HTTP/1.1\r\n{auth}Connection: close\r\n\r\n"
        );
        let (status, _, rest) = raw(&host, &two);
        assert_eq!(status, 404);
        let next = String::from_utf8(rest).unwrap();
        assert!(next.starts_with("HTTP/1.1 404 "), "{next}");
        // Request heads are bounded: 8 KiB per line, 100 header lines of
        // 64 KiB in all. Each request below ends where the server stops
        // reading, so no unread byte resets the connection before the answer:
        // a line is refused at its 8193rd byte, the header lines once the
        // line that passes a limit has been read.
        const LINE: usize = 8 * 1024;
        const HEADERS: usize = 64 * 1024;
        let long = |start: &str, len: usize| format!("{start}{}", "a".repeat(len - start.len()));
        assert_eq!(raw(&host, &long("GET /", LINE + 1)).0, 414);
        let head = format!("GET /nope HTTP/1.0\r\nHost: {host}\r\n");
        let line = long("X-Big: ", LINE + 1);
        assert_eq!(raw(&host, &format!("{head}{line}")).0, 431);
        let many = "X-N: 1\r\n".repeat(100);
        assert_eq!(raw(&host, &format!("{head}{many}")).0, 431);
        let big = format!("{}\r\n", long("X-Big: ", 8000)).repeat(9);
        assert_eq!(raw(&host, &format!("{head}{big}")).0, 431);
        // At the limits, the request reaches Studio, which wants the token: a
        // request line and a header line of 8 KiB, 100 header lines, and
        // header lines of exactly 64 KiB with their CRLFs.
        let request_line = long("GET /", LINE - " HTTP/1.0".len()) + " HTTP/1.0";
        assert_eq!(request_line.len(), LINE);
        let edge = format!("{request_line}\r\nHost: {host}\r\n\r\n");
        assert_eq!(raw(&host, &edge).0, 403);
        let line = long("X-Big: ", LINE);
        let edge = format!("{head}{line}\r\n{}\r\n", "X-N: 1\r\n".repeat(98));
        assert_eq!(raw(&host, &edge).0, 403);
        let lines = format!("{}\r\n", long("X-Big: ", 8000)).repeat(8);
        let used = head.len() - "GET /nope HTTP/1.0\r\n".len() + lines.len();
        let last = |len: usize| format!("{}\r\n", long("X-Last: ", len));
        let full = format!("{head}{lines}{}", last(HEADERS - used - 2));
        assert_eq!(full.len() - "GET /nope HTTP/1.0\r\n".len(), HEADERS);
        assert_eq!(raw(&host, &format!("{full}\r\n")).0, 403);
        let over = format!("{head}{lines}{}", last(HEADERS - used - 1));
        assert_eq!(raw(&host, &over).0, 431);
        // Request bodies need a Content-Length: a chunked one is refused
        // before it is read, and the connection closes.
        let chunked = format!("POST /call HTTP/1.1\r\n{auth}Transfer-Encoding: chunked\r\n\r\n");
        assert_eq!(raw(&host, &chunked).0, 411);
        // Whole requests over a limit, a chunked body, and a request for
        // HTTP/2, each sent at once with another request after it: the
        // server answers the first (unless it resets the connection, as it
        // may with bytes unread) and never reads the second as a request.
        let next = format!("GET /nope HTTP/1.1\r\n{auth}\r\n");
        let host_line = format!("Host: {host}\r\n");
        for (request, status) in [
            (
                format!("{} HTTP/1.1\r\n{host_line}\r\n", long("GET /", LINE + 100)),
                "414",
            ),
            (
                format!("{head}{line}x\r\n\r\n", line = long("X-Big: ", LINE)),
                "431",
            ),
            (format!("{head}{}\r\n", "X-N: 1\r\n".repeat(101)), "431"),
            (format!("{chunked}5\r\nhello\r\n0\r\n\r\n"), "411"),
            (format!("GET / HTTP/2.0\r\n{host_line}\r\n"), "505"),
            ("PRI * HTTP/2.0\r\n\r\nSM\r\n\r\n".to_owned(), "505"),
        ] {
            let lines = status_lines(&host, &format!("{request}{next}"));
            let first_line = request.lines().next().unwrap_or_default();
            let what = &first_line[..first_line.len().min(40)];
            assert!(lines.len() <= 1, "{what}: {lines:?}");
            if let Some(line) = lines.first() {
                assert!(
                    line.starts_with(&format!("HTTP/1.1 {status} ")),
                    "{what}: {line}"
                );
            }
        }
        // The server still answers.
        let page = format!("GET / HTTP/1.0\r\nHost: {host}\r\n\r\n");
        assert_eq!(raw(&host, &page).0, 200);
    }

    /// tiny_http is patched (third_party/tiny_http/PATCHED.md): a request for
    /// HTTP/2.0 or later gets `505` and its connection closes. Upstream wrote
    /// the `505` through a second writer that waited for the request's own,
    /// so the connection's thread waited for itself forever, and with a
    /// connection limit its slot was never freed. Here the limit is 1.
    #[test]
    fn http_server_refuses_http_2_and_frees_the_connection() {
        let dir = tempfile::tempdir().unwrap();
        let (host, _) = serve_limited(dir.path(), Duration::from_secs(20), 1);
        let page = format!("GET / HTTP/1.0\r\nHost: {host}\r\n\r\n");
        for request in [
            format!("GET / HTTP/2.0\r\nHost: {host}\r\n\r\n"),
            format!("POST /call HTTP/3.0\r\nHost: {host}\r\nContent-Length: 2\r\n\r\n{{}}"),
            // The preface of a client that speaks HTTP/2 without asking.
            "PRI * HTTP/2.0\r\n\r\nSM\r\n\r\n".to_owned(),
        ] {
            let (status, _, body) = raw(&host, &request);
            assert_eq!(status, 505, "{}", request.lines().next().unwrap());
            assert_eq!(
                String::from_utf8(body).unwrap(),
                "This server only supports HTTP versions 1.0 and 1.1"
            );
            // The only connection slot is free again.
            assert_eq!(raw(&host, &page).0, 200);
        }
    }

    /// Reads one response whose body has a `Content-Length` (or none, as a
    /// `100 Continue`), byte by byte, so that the next one stays unread.
    fn answer(stream: &mut std::net::TcpStream) -> (u16, String) {
        let mut head = Vec::new();
        while !head.ends_with(b"\r\n\r\n") {
            let mut byte = [0];
            stream.read_exact(&mut byte).unwrap();
            head.push(byte[0]);
        }
        let head = String::from_utf8(head).unwrap();
        let len = head
            .lines()
            .find_map(|l| l.strip_prefix("Content-Length: "))
            .map_or(0, |len| len.trim().parse().unwrap());
        let mut body = vec![0; len];
        stream.read_exact(&mut body).unwrap();
        (
            head[9..12].parse().unwrap(),
            String::from_utf8(body).unwrap(),
        )
    }

    /// tiny_http is patched (third_party/tiny_http/PATCHED.md): the
    /// connection that carries an unread body discards it, not the HTTP
    /// worker that answered. Requests that declare a body and never send it
    /// hold no worker, with or without the token. A refused upload of
    /// several MiB still gets its answer, and an upload is read whole, with
    /// or without `Expect: 100-continue`.
    #[test]
    fn unread_bodies_hold_no_http_worker_and_uploads_get_their_answer() {
        let dir = tempfile::tempdir().unwrap();
        let fleet = Fleet::default();
        let desk = Arc::new(Desk::new(fleet.clone()));
        let (host, token) = serve_studio(dir.path(), desk, fleet);
        let connect = || {
            let stream = std::net::TcpStream::connect(&host).unwrap();
            let timeout = Some(Duration::from_secs(10));
            stream.set_read_timeout(timeout).unwrap();
            stream.set_write_timeout(timeout).unwrap();
            stream
        };
        let auth = format!("Host: {host}\r\nX-Mobile-Token: {token}\r\n");
        // More stalled requests than HTTP workers, each answered at once.
        let stalled: Vec<_> = (0..=HTTP_WORKERS)
            .flat_map(|_| {
                let refused = format!("POST /call HTTP/1.1\r\nHost: {host}\r\n");
                let unrouted = format!("POST /nope HTTP/1.1\r\n{auth}");
                [(refused, 403), (unrouted, 404)]
            })
            .map(|(head, status)| {
                let mut stream = connect();
                let request = format!("{head}Content-Length: 65536\r\n\r\n");
                stream.write_all(request.as_bytes()).unwrap();
                assert_eq!(answer(&mut stream).0, status, "{head}");
                stream
            })
            .collect();
        let page = format!("GET / HTTP/1.0\r\nHost: {host}\r\n\r\n");
        assert_eq!(raw(&host, &page).0, 200);
        drop(stalled);

        const SIZE: usize = 8 << 20;
        let chunk = vec![b'P'; 64 * 1024];
        let upload = |ext: &str, expect: bool| {
            let mut stream = connect();
            let expect_line = if expect {
                "Expect: 100-continue\r\n"
            } else {
                ""
            };
            let request = format!(
                "POST /upload HTTP/1.1\r\n{auth}X-Mobile-Target: pixel-1\r\n\
                 X-Mobile-Ext: {ext}\r\n{expect_line}Content-Length: {SIZE}\r\n\r\n"
            );
            stream.write_all(request.as_bytes()).unwrap();
            if expect {
                assert_eq!(answer(&mut stream), (100, String::new()));
            }
            for _ in 0..SIZE / chunk.len() {
                stream.write_all(&chunk).unwrap();
            }
            let reply = answer(&mut stream);
            // The connection goes on.
            let next = format!("GET /nope HTTP/1.1\r\n{auth}\r\n");
            stream.write_all(next.as_bytes()).unwrap();
            assert_eq!(answer(&mut stream), (404, String::new()));
            reply
        };
        // Refused before its body is read, it is still answered.
        let refused = (400, "Only .apk or .ipa files are supported".to_owned());
        assert_eq!(upload("zip", false), refused);
        // Read whole, it fails as a two-byte upload does, on the empty fleet.
        let headers = [
            ("X-Mobile-Token", token.as_str()),
            ("X-Mobile-Target", "pixel-1"),
        ];
        let small = http(&host, "POST", "/upload", &headers, "PK");
        assert_eq!(small.0, 400);
        assert_eq!(upload("apk", false), small);
        assert_eq!(upload("apk", true), small);
    }

    /// Reads from `stream` until the server ends the connection, and returns
    /// what it sent and how long that took. A reset counts as the end.
    fn until_closed(stream: &mut std::net::TcpStream) -> (Vec<u8>, Duration) {
        let start = Instant::now();
        stream
            .set_read_timeout(Some(Duration::from_secs(20)))
            .unwrap();
        let mut received = Vec::new();
        let mut buf = [0; 4096];
        loop {
            match stream.read(&mut buf) {
                Ok(0) => break,
                Ok(n) => received.extend_from_slice(&buf[..n]),
                Err(e) if e.kind() == ErrorKind::Interrupted => {}
                Err(e) => {
                    let ended = [ErrorKind::ConnectionReset, ErrorKind::ConnectionAborted];
                    assert!(ended.contains(&e.kind()), "the connection stayed open: {e}");
                    break;
                }
            }
        }
        (received, start.elapsed())
    }

    /// tiny_http is patched (third_party/tiny_http/PATCHED.md): reads and
    /// writes time out, a request head must arrive within the read timeout,
    /// and a connection carries one request at a time. A client that stalls
    /// at any point, or never reads, holds a thread for about one timeout,
    /// and never Studio's only HTTP worker for longer. Here the timeout is
    /// 300 ms; Studio uses tiny_http's 30 s.
    #[test]
    fn http_server_deadlines_bound_idle_stalled_and_unread_connections() {
        let dir = tempfile::tempdir().unwrap();
        let timeout = Duration::from_millis(300);
        let (host, token) = serve_limited(dir.path(), timeout, 100);
        let auth = format!("Host: {host}\r\nX-Mobile-Token: {token}\r\n");
        let connect = || {
            let stream = std::net::TcpStream::connect(&host).unwrap();
            let limit = Some(Duration::from_secs(10));
            stream.set_read_timeout(limit).unwrap();
            stream.set_write_timeout(limit).unwrap();
            stream
        };
        // Progress, not the exact bound: see
        // `http_server_waits_one_read_timeout_for_a_head_or_a_body`.
        let bounded = |took: Duration, what: &str| {
            assert!(took < Duration::from_secs(5), "{what} stayed open {took:?}");
        };
        let page = format!("GET / HTTP/1.0\r\nHost: {host}\r\n\r\n");

        // An idle connection closes without an answer, also after a request
        // on it was answered: no stray 408 that a client could read as the
        // answer to its next request.
        let (sent, took) = until_closed(&mut connect());
        assert!(sent.is_empty(), "{}", String::from_utf8_lossy(&sent));
        bounded(took, "an idle connection");
        let mut kept = connect();
        kept.write_all(format!("GET /nope HTTP/1.1\r\n{auth}\r\n").as_bytes())
            .unwrap();
        assert_eq!(answer(&mut kept).0, 404);
        let (sent, took) = until_closed(&mut kept);
        assert!(sent.is_empty(), "{}", String::from_utf8_lossy(&sent));
        bounded(took, "an idle keep-alive connection");

        // A head that stops coming gets 408.
        let mut partial = connect();
        partial.write_all(b"GET / HTTP/1.1\r\nHost: ").unwrap();
        let (sent, took) = until_closed(&mut partial);
        assert!(
            sent.starts_with(b"HTTP/1.1 408 "),
            "{}",
            String::from_utf8_lossy(&sent)
        );
        bounded(took, "a partial head");

        // A head sent one byte at a time, each well within the read
        // timeout, is cut once it has taken longer than the timeout in all.
        let mut drip = connect();
        drip.write_all(b"GET / HTTP/1.1\r\nX-Slow: ").unwrap();
        let dripping = thread::spawn({
            let mut drip = drip.try_clone().unwrap();
            move || {
                for _ in 0..200 {
                    thread::sleep(Duration::from_millis(50));
                    if drip.write_all(b"a").is_err() {
                        break;
                    }
                }
            }
        });
        let (_, took) = until_closed(&mut drip);
        bounded(took, "a dripping head");
        dripping.join().unwrap();

        // A body that stops coming frees Studio's only HTTP worker, which
        // reads it for an authorized request (/prefs), and the connection
        // closes, as does one whose unread body (403, no token) stops coming.
        let mut stalled = connect();
        let put = format!("PUT /prefs HTTP/1.1\r\n{auth}Content-Length: 4096\r\n\r\n{{");
        stalled.write_all(put.as_bytes()).unwrap();
        let (sent, took) = until_closed(&mut stalled);
        assert!(
            sent.starts_with(b"HTTP/1.1 400 "),
            "{}",
            String::from_utf8_lossy(&sent)
        );
        bounded(took, "a stalled body");
        assert_eq!(raw(&host, &page).0, 200);
        let mut unread = connect();
        let refused =
            format!("POST /call HTTP/1.1\r\nHost: {host}\r\nContent-Length: 65536\r\n\r\n");
        unread.write_all(refused.as_bytes()).unwrap();
        let (sent, took) = until_closed(&mut unread);
        assert!(
            sent.starts_with(b"HTTP/1.1 403 "),
            "{}",
            String::from_utf8_lossy(&sent)
        );
        bounded(took, "a stalled unread body");

        // A client that asks for the page again and again and stops reading
        // holds the worker for one write timeout, then loses its connection:
        // the requests it sent after are not served. It reads one byte, so
        // the worker is writing to it before the probe is sent, and asks for
        // more pages than socket buffers can hold. Linux lets a loopback
        // receive buffer grow to 32 MB (WSL), which holds all 32 pages, so
        // there the client keeps its receive buffer small. Where one page
        // fits in the buffers (Linux), the probe is served between two pages
        // (tiny_http reads the next request on a connection only once the
        // last is answered) and the worker waits for the client only after
        // it, so the client reads nothing until that wait is surely over.
        let mut deaf = connect();
        #[cfg(unix)]
        {
            use std::os::fd::AsRawFd;
            let size: libc::c_int = 64 * 1024;
            // SAFETY: `size` outlives the call and its length is passed.
            let set = unsafe {
                libc::setsockopt(
                    deaf.as_raw_fd(),
                    libc::SOL_SOCKET,
                    libc::SO_RCVBUF,
                    (&size as *const libc::c_int).cast(),
                    std::mem::size_of::<libc::c_int>() as libc::socklen_t,
                )
            };
            assert_eq!(set, 0, "{}", std::io::Error::last_os_error());
        }
        let count = 32;
        let pages = format!("GET / HTTP/1.1\r\nHost: {host}\r\n\r\n").repeat(count);
        deaf.write_all(pages.as_bytes()).unwrap();
        deaf.read_exact(&mut [0]).unwrap();
        let start = Instant::now();
        assert_eq!(raw(&host, &page).0, 200);
        bounded(start.elapsed(), "a client that never reads");
        thread::sleep(4 * timeout);
        let (sent, _) = until_closed(&mut deaf);
        assert!(
            sent.len() < count / 2 * PAGE.len(),
            "{} bytes ({} pages) reached a client that stopped reading",
            sent.len(),
            sent.len() / PAGE.len()
        );

        // The server still answers.
        assert_eq!(raw(&host, &page).0, 200);
    }

    /// tiny_http is patched (third_party/tiny_http/PATCHED.md): a request
    /// head is cut at its deadline, one read timeout after its first byte,
    /// even when a read starts just before it, and a byte that comes after
    /// it does not complete the head. A body read that times out ends the
    /// connection after the answer, without a second wait to discard the
    /// rest. Here the timeout is 1 s.
    #[test]
    fn http_server_waits_one_read_timeout_for_a_head_or_a_body() {
        let dir = tempfile::tempdir().unwrap();
        let timeout = Duration::from_secs(1);
        let (host, token) = serve_limited(dir.path(), timeout, 100);
        let auth = format!("Host: {host}\r\nX-Mobile-Token: {token}\r\n");
        // Sends `parts` at the given times from the start, then waits.
        let send = |parts: Vec<(u64, String)>| {
            let mut stream = std::net::TcpStream::connect(&host).unwrap();
            let mut writer = stream.try_clone().unwrap();
            let start = Instant::now();
            let sending = thread::spawn(move || {
                for (at, part) in parts {
                    thread::sleep(Duration::from_millis(at).saturating_sub(start.elapsed()));
                    if writer.write_all(part.as_bytes()).is_err() {
                        break;
                    }
                }
            });
            let (sent, _) = until_closed(&mut stream);
            let took = start.elapsed();
            sending.join().unwrap();
            (String::from_utf8_lossy(&sent).into_owned(), took)
        };
        let most = Duration::from_millis(1500);

        // A body that stops coming, read by the route (`/prefs`, with the
        // token): `400` after one timeout, and the connection closes. Before,
        // the connection then waited another timeout to discard the rest.
        let put = format!("PUT /prefs HTTP/1.1\r\n{auth}Content-Length: 4096\r\n\r\n{{");
        let (sent, took) = send(vec![(0, put)]);
        assert!(
            sent.starts_with("HTTP/1.1 400 "),
            "{}",
            &sent[..sent.len().min(40)]
        );
        assert!(took < most, "a stalled body was cut after {took:?}");

        // The last line of the head starts at 850 ms and ends at 1450 ms.
        // Upstream's check before each read let that read wait a whole
        // timeout: the head completed and the page was served.
        let (sent, took) = send(vec![
            (0, format!("GET / HTTP/1.0\r\nHost: {host}\r\n")),
            (850, "\r".to_owned()),
            (1450, "\n".to_owned()),
        ]);
        assert!(
            sent.starts_with("HTTP/1.1 408 "),
            "{}",
            &sent[..sent.len().min(40)]
        );
        assert!(took < most, "a late head was cut after {took:?}");
    }

    /// tiny_http is patched (third_party/tiny_http/PATCHED.md): every
    /// connection of a burst gets a thread that reads it. Upstream's task
    /// pool could queue several connections of a burst for one idle thread;
    /// the ones it did not take stayed unread while the others stayed open.
    #[test]
    fn http_server_reads_every_connection_of_a_burst() {
        let dir = tempfile::tempdir().unwrap();
        let (host, token) = serve_limited(dir.path(), Duration::from_secs(20), 100);
        let request =
            format!("GET /nope HTTP/1.1\r\nHost: {host}\r\nX-Mobile-Token: {token}\r\n\r\n");
        // Each burst is larger than the number of threads the earlier ones
        // left idle.
        for size in [16, 40, 90] {
            // Idle connections, each held open by the thread that reads it.
            let mut burst: Vec<_> = (0..size)
                .map(|_| std::net::TcpStream::connect(&host).unwrap())
                .collect();
            for (n, stream) in burst.iter_mut().enumerate().rev() {
                stream
                    .set_read_timeout(Some(Duration::from_secs(5)))
                    .unwrap();
                stream.write_all(request.as_bytes()).unwrap();
                assert_eq!(answer(stream).0, 404, "connection {n} of the burst");
            }
        }
    }

    /// tiny_http is patched (third_party/tiny_http/PATCHED.md): past
    /// `set_max_connections` connections, a new one waits in the listen
    /// backlog until one ends, instead of getting a thread of its own.
    #[test]
    fn http_server_serves_a_bounded_number_of_connections() {
        let dir = tempfile::tempdir().unwrap();
        let (host, token) = serve_limited(dir.path(), Duration::from_secs(20), 2);
        // Two connections that the server serves: each had an answer.
        let request =
            format!("GET /nope HTTP/1.1\r\nHost: {host}\r\nX-Mobile-Token: {token}\r\n\r\n");
        let served = || {
            let mut stream = std::net::TcpStream::connect(&host).unwrap();
            stream
                .set_read_timeout(Some(Duration::from_secs(10)))
                .unwrap();
            stream.write_all(request.as_bytes()).unwrap();
            assert_eq!(answer(&mut stream).0, 404);
            stream
        };
        let first = served();
        let second = served();
        let mut third = std::net::TcpStream::connect(&host).unwrap();
        let page = format!("GET / HTTP/1.0\r\nHost: {host}\r\n\r\n");
        third.write_all(page.as_bytes()).unwrap();
        third
            .set_read_timeout(Some(Duration::from_millis(500)))
            .unwrap();
        let mut byte = [0];
        let waiting = third.read(&mut byte).unwrap_err();
        assert!(
            matches!(waiting.kind(), ErrorKind::WouldBlock | ErrorKind::TimedOut),
            "{waiting}"
        );
        drop(first);
        let (sent, took) = until_closed(&mut third);
        let start = String::from_utf8_lossy(&sent[..sent.len().min(64)]).into_owned();
        assert!(sent.starts_with(b"HTTP/1.0 200 "), "{start}");
        assert!(took < Duration::from_secs(5), "{took:?}");
        drop(second);
    }

    #[test]
    fn evidence_route_serves_only_report_files() {
        let dir = tempfile::tempdir().unwrap();
        let reports = dir.path().join("reports");
        let run = reports.join("run-k3Jx9_a-Z");
        std::fs::create_dir_all(&run).unwrap();
        let png = b"\x89PNG\r\n\x1a\n\0IEND\xaeB\x60\x82".to_vec();
        std::fs::write(run.join("target-1.png"), &png).unwrap();
        std::fs::write(run.join("target-1.log"), "Unicode ✓\n").unwrap();
        std::fs::write(run.join("report.json"), br#"{"schema":1}"#).unwrap();
        std::fs::write(dir.path().join("secret.txt"), "private").unwrap();
        let (host, token) = serve_routes(&dir.path().join("prefs.json"), &reports);
        let get = |method: &str, path: &str, host_header: &str, token: &str| {
            let request = format!(
                "{method} {path} HTTP/1.0\r\nHost: {host_header}\r\nX-Mobile-Token: {token}\r\nConnection: close\r\n\r\n"
            );
            raw(&host, &request)
        };
        let ok = |path: &str| get("GET", path, &host, &token);
        let header = |head: &str, line: &str| head.lines().any(|l| l == line);
        for (file, mime, body) in [
            ("target-1.png", "image/png", png.clone()),
            (
                "target-1.log",
                "text/plain; charset=utf-8",
                "Unicode ✓\n".into(),
            ),
            (
                "report.json",
                "application/json",
                br#"{"schema":1}"#.to_vec(),
            ),
        ] {
            let (status, head, bytes) = ok(&format!("/evidence/run-k3Jx9_a-Z/{file}"));
            assert_eq!((status, bytes), (200, body), "{file}");
            assert!(header(&head, &format!("Content-Type: {mime}")), "{head}");
            assert!(header(&head, "X-Content-Type-Options: nosniff"), "{head}");
            assert!(header(&head, "Cache-Control: no-store"), "{head}");
        }
        // Host and token checks come first, as on every other route.
        let path = "/evidence/run-k3Jx9_a-Z/target-1.png";
        assert_eq!(get("GET", path, &host, "").0, 403);
        assert_eq!(get("GET", path, &host, &"0".repeat(48)).0, 403);
        assert_eq!(get("GET", path, "attacker.example", &token).0, 403);
        assert_eq!(get("GET", path, "localhost", &token).0, 403);
        // Every refusal is the same empty 404.
        for method in ["POST", "PUT", "PATCH", "DELETE"] {
            let (status, _, body) = get(method, path, &host, &token);
            assert_eq!((status, body.len()), (404, 0), "{method}");
        }
        let absolute = format!("http://{host}{path}");
        for path in [
            "/evidence",
            "/evidence/",
            "/evidence/run-k3Jx9_a-Z",
            "/evidence/run-k3Jx9_a-Z/",
            "/evidence/run-k3Jx9_a-Z/missing.png",
            "/evidence/run-k3Jx9_a-Z/../../secret.txt",
            "/evidence/../secret.txt",
            "/evidence/run-k3Jx9_a-Z/..%2F..%2Fsecret.txt",
            "/evidence/%2e%2e/%2e%2e/secret.txt",
            "/evidence/run-k3Jx9_a-Z/..\\..\\secret.txt",
            "/evidence/run-k3Jx9_a-Z/target-1.png/",
            "/evidence/run-k3Jx9_a-Z/target-1.png?download=1",
            "/evidence/run-k3Jx9_a-Z//target-1.png",
            "/evidence//etc/passwd",
            "/evidence/run-k3Jx9_a-Z/C:%5Csecret.txt",
            "/evidence/run-k3Jx9_a-Z/.hidden.json",
            "/evidence/run-k3Jx9_a-Z/target-1.html",
            "/Evidence/run-k3Jx9_a-Z/target-1.png",
            absolute.as_str(),
        ] {
            let (status, _, body) = ok(path);
            assert_eq!((status, body.len()), (404, 0), "{path}");
        }
    }

    fn patch(path: &Path, update: Value) -> Value {
        let body = update.to_string();
        let (status, mime, reply) = call_prefs(Method::Patch, body.as_bytes(), path);
        assert_eq!((status, mime), (200, "application/json"), "{reply}");
        let reply: Value = serde_json::from_str(&reply).unwrap();
        assert_eq!(reply["ok"], true);
        assert_eq!(
            reply["prefs"],
            stored(path),
            "the reply is the stored object"
        );
        reply["prefs"].clone()
    }

    #[test]
    fn prefs_patch_merges_one_level_and_null_deletes() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("new home").join("studio-prefs.json");
        // A missing store reads as {}.
        let first = json!({"theme": "dark", "names": {"avd:Pixel_8": "Pixel ✓"}});
        assert_eq!(patch(&path, first.clone()), first);
        // Top-level keys merge, names merge key by key, and null deletes.
        let merged = patch(
            &path,
            json!({
                "layout": "grid",
                "names": {"vphone:VM 1": "<img src=x> & \"co\"", "avd:Pixel_8": null, "absent": null},
                "theme": null,
                "missing": null
            }),
        );
        let names = json!({"vphone:VM 1": "<img src=x> & \"co\""});
        assert_eq!(merged, json!({"layout": "grid", "names": names}));
        // Any object value merges one level deep. Deeper values, arrays and
        // scalars replace the stored value, and nested nulls are kept there.
        patch(
            &path,
            json!({"lastApp": {"avd:Pixel_8": {"path": "C:/a.apk", "id": "org.a"}}, "pins": ["a", "b"]}),
        );
        let merged = patch(
            &path,
            json!({"lastApp": {"avd:Pixel_8": {"id": "org.b", "path": null}, "adb:x": {"id": "c"}}, "pins": ["c"]}),
        );
        assert_eq!(
            merged["lastApp"],
            json!({"avd:Pixel_8": {"id": "org.b", "path": null}, "adb:x": {"id": "c"}})
        );
        assert_eq!(merged["pins"], json!(["c"]));
        // An object replaces a scalar, and a scalar replaces an object.
        patch(&path, json!({"layout": {"mode": "focus", "gone": null}}));
        let merged = patch(&path, json!({"lastApp": 1, "names": {}}));
        assert_eq!(
            merged,
            json!({"layout": {"mode": "focus"}, "names": names, "lastApp": 1, "pins": ["c"]})
        );
        // An empty update changes nothing, and PUT still replaces everything.
        assert_eq!(patch(&path, json!({})), merged);
        assert_eq!(
            call_prefs(Method::Put, br#"{"theme":"light"}"#, &path).0,
            200
        );
        assert_eq!(
            patch(&path, json!({"names": {"a": "b"}})),
            json!({"theme": "light", "names": {"a": "b"}})
        );
    }

    #[test]
    fn prefs_patch_checks_updates_and_the_merged_size() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("studio-prefs.json");
        let cases: [&[u8]; 8] = [
            b"",
            b"{",
            b"[]",
            b"null",
            b"42",
            b"{} {}",
            b"\xEF\xBB\xBF{}",
            b"{\"k\":\"\xff\"}",
        ];
        for body in cases {
            let (status, mime, message) = call_prefs(Method::Patch, body, &path);
            assert_eq!((status, mime), (400, "text/plain; charset=utf-8"));
            assert!(message.starts_with("preferences must be"), "{message}");
        }
        let over = format!(r#"{{"k":"{}"}}"#, "a".repeat(PREFS_MAX - 7));
        let (status, _, message) = call_prefs(Method::Patch, over.as_bytes(), &path);
        assert_eq!(
            (status, message.as_str()),
            (400, "preferences exceed 64 KiB")
        );
        assert!(
            !path.exists(),
            "a rejected update must not create the store"
        );
        // `{"a":"x","k":""}` takes 16 bytes, so this merge is exactly 64 KiB.
        patch(&path, json!({"a": "x"}));
        let fits = json!({"k": "é".repeat((PREFS_MAX - 16) / 2)});
        patch(&path, fits);
        assert_eq!(std::fs::metadata(&path).unwrap().len(), PREFS_MAX as u64);
        let before = std::fs::read(&path).unwrap();
        let (status, _, message) = call_prefs(Method::Patch, br#"{"b":"y"}"#, &path);
        assert_eq!(
            (status, message.as_str()),
            (400, "merged preferences exceed 64 KiB")
        );
        assert_eq!(std::fs::read(&path).unwrap(), before, "the store is kept");
        // Deleting a key in the same update makes room.
        let merged = patch(&path, json!({"a": null, "b": "y"}));
        assert!(merged.get("a").is_none() && merged["b"] == "y");
    }

    #[test]
    fn prefs_patch_replaces_unusable_stores_but_keeps_unreadable_ones() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("studio-prefs.json");
        let oversized = format!(r#"{{"k":"{}"}}"#, "a".repeat(PREFS_MAX));
        let cases: [&[u8]; 4] = [b"not json", b"[1,2]", b"null", oversized.as_bytes()];
        for corrupt in cases {
            std::fs::write(&path, corrupt).unwrap();
            assert_eq!(
                patch(&path, json!({"theme": "dark"})),
                json!({"theme": "dark"})
            );
        }
        // A store that exists but cannot be read is never replaced.
        std::fs::remove_file(&path).unwrap();
        std::fs::create_dir(&path).unwrap();
        let (status, _, message) = call_prefs(Method::Patch, br#"{"theme":"dark"}"#, &path);
        assert_eq!(status, 500, "{message}");
        assert!(
            message.starts_with(
                "could not save Studio preferences: could not read the current preferences"
            ),
            "{message}"
        );
        assert!(path.is_dir());
    }

    #[test]
    fn prefs_patches_from_concurrent_tabs_all_survive() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("studio-prefs.json");
        let start = json!({"theme": "dark", "names": {"keep": "✓"}}).to_string();
        assert_eq!(call_prefs(Method::Put, start.as_bytes(), &path).0, 200);
        thread::scope(|s| {
            for tab in 0..8 {
                let path = &path;
                s.spawn(move || {
                    for round in 0..25 {
                        let update = json!({
                            "names": {format!("tab{tab}-{round}"): round},
                            format!("tab{tab}"): round
                        });
                        let body = update.to_string();
                        let (status, _, message) = call_prefs(Method::Patch, body.as_bytes(), path);
                        assert_eq!(status, 200, "{message}");
                    }
                });
            }
            for _ in 0..4 {
                s.spawn(|| {
                    for _ in 0..100 {
                        let doc = stored(&path);
                        assert!(doc["names"]["keep"] == "✓", "{doc}");
                    }
                });
            }
        });
        let last = stored(&path);
        assert_eq!(last["names"].as_object().unwrap().len(), 1 + 8 * 25);
        assert_eq!(last["theme"], "dark");
        for tab in 0..8 {
            assert_eq!(last[format!("tab{tab}")], 24);
            assert_eq!(last["names"][format!("tab{tab}-7")], 7);
        }
        let mut names: Vec<String> = std::fs::read_dir(dir.path())
            .unwrap()
            .map(|entry| entry.unwrap().file_name().into_string().unwrap())
            .collect();
        names.sort();
        assert_eq!(
            names,
            ["studio-prefs.json", "studio-prefs.json.lock"],
            "no temporary file is left"
        );
    }

    const REFUSED: &str =
        "pixel-1 is under manual control in Studio. Retry after the user hands it back.";

    /// A desk on which exactly `targets` have sessions.
    fn desk_with(targets: &'static [&'static str]) -> Arc<Desk> {
        Arc::new(Desk::with_live(Box::new(move |t| targets.contains(&t))))
    }

    fn done() -> Result<Reply> {
        Ok(Reply::Text(r#"{"done":true}"#.into()))
    }

    /// Admits and finishes one call, as `/call` does.
    fn record(
        desk: &Arc<Desk>,
        actor: Option<&str>,
        name: &str,
        args: Value,
        result: Result<Reply>,
    ) -> Result<(), String> {
        let ticket = desk.admit(actor.map(str::to_owned), Info::new(name, &args))?;
        let _ = ticket.finish(result);
        Ok(())
    }

    fn events(desk: &Desk) -> Vec<Value> {
        desk.activity(0, ACTIVITY_MAX)["events"]
            .as_array()
            .unwrap()
            .clone()
    }

    fn summaries(desk: &Desk) -> Vec<String> {
        events(desk)
            .iter()
            .map(|e| e["summary"].as_str().unwrap().to_owned())
            .collect()
    }

    #[test]
    fn actor_headers_are_short_ascii_names() {
        for (raw, actor) in [
            ("mcp:Claude Code", "mcp:Claude Code"),
            ("run", "run"),
            ("  mcp:<b>x</b>  ", "mcp:bxb"),
            ("mcp:tok\"en;x=1", "mcp:tokenx1"),
            ("", "agent"),
            ("   ", "agent"),
            ("!!!", "agent"),
            ("studio", "agent"),
            ("Studio", "agent"),
        ] {
            assert_eq!(actor_header(raw), actor, "{raw:?}");
        }
        assert_eq!(actor_header(&"z".repeat(100)), "z".repeat(48));
        // A run of 32 or more hex digits may be the session token.
        assert_eq!(actor_header(&"a".repeat(100)), "[redacted]");
        // Redacted before it is shortened, so no part of a token is left,
        // wherever the 48 characters end.
        let token = "0123456789abcdef".repeat(3);
        for before in [16, 20, 40, 47] {
            let raw = format!("mcp:{}{token}", "q".repeat(before));
            let actor = actor_header(&raw);
            assert_eq!(
                actor,
                clip_to(&format!("mcp:{}[redacted]", "q".repeat(before)), 48)
            );
            assert!(!actor.contains("0123"), "{actor}");
        }
        // A long run of redacted text before the token cannot pull a part of
        // it into the 48 characters either.
        let raw = format!("mcp:{}-{token}", "a".repeat(70));
        assert_eq!(actor_header(&raw), "mcp:[redacted]-[redacted]");
    }

    /// The first `max` characters of `text`.
    fn clip_to(text: &str, max: usize) -> String {
        text.chars().take(max).collect()
    }

    #[test]
    fn target_names_are_shown_as_given_without_the_session_token() {
        let token = "0123456789abcdef".repeat(3);
        let fleet = Fleet::default();
        let desk = Arc::new(Desk::new(fleet).with_secret(&token.to_ascii_uppercase()));
        let tap = |target: &str| json!({"target": target, "x": 1, "y": 2});
        // A name such as uuid4().hex, or a SHA-256, stays as it is.
        let uuid = "6f1c2b0e9d4a4c1b8e7f0a2d3c4b5a69";
        let sha = "ab".repeat(32);
        let names = [
            uuid.to_owned(),
            format!("pixel-{sha}"),
            format!("t-{token}"),
            format!("t-{}", token.to_ascii_uppercase()),
            // Over 80 bytes: no session has this name. Redacted, then clipped,
            // so not a character of the token is left.
            format!("{}{token}", "x".repeat(48)),
            format!("{}{token}", "x".repeat(70)),
        ];
        for name in &names {
            record(&desk, Some("mcp:Claude Code"), "tap", tap(name), done()).unwrap();
        }
        let shown: Vec<String> = events(&desk)
            .iter()
            .map(|e| e["target"].as_str().unwrap().to_owned())
            .collect();
        assert_eq!(
            shown,
            [
                uuid.to_owned(),
                format!("pixel-{sha}"),
                "t-[redacted]".into(),
                "t-[redacted]".into(),
                format!("{}[redacted]", "x".repeat(48)),
                format!("{}[redacted]", "x".repeat(70)),
            ]
        );
        // `running` and the boot list show the same names.
        let pair = json!({"android_target": format!("a-{token}"), "ios_target": uuid});
        let ticket = desk.admit(None, Info::new("start_pair", &pair)).unwrap();
        assert_eq!(
            ticket.info.shown,
            ["a-[redacted]".to_owned(), uuid.to_owned()]
        );
        let running = desk.activity(0, 1)["running"].clone();
        assert_eq!(running[0]["targets"], json!(["a-[redacted]", uuid]));
        let _boot = desk.enqueue(ticket.info.shown.clone());
        assert_eq!(desk.boot_status(1)["queued"], json!(["a-[redacted]", uuid]));
        drop(ticket);
        // A Studio without the token (tests) masks nothing.
        let plain = desk_with(&[]);
        record(&plain, None, "tap", tap(&format!("t-{token}")), done()).unwrap();
        assert_eq!(events(&plain)[0]["target"], format!("t-{token}"));
        assert_eq!(mask_secret("aXb", ""), "aXb");
        assert_eq!(mask_secret("é-AB-ab", "ab"), "é-[redacted]-[redacted]");
    }

    #[test]
    fn summaries_never_hold_typed_text_or_paths() {
        let label = "L".repeat(70);
        let cases = [
            (
                "tap",
                json!({"target": "pixel-1", "x": 540, "y": 1200}),
                "Tap at 540, 1200",
            ),
            ("tap", json!({"x": -1, "y": 70000}), "Tap"),
            (
                "swipe",
                json!({"x": 1, "y": 2, "to_x": 3, "to_y": 4}),
                "Swipe from 1, 2 to 3, 4",
            ),
            (
                "tap_element",
                json!({"label": "Increment"}),
                "Tap \"Increment\"",
            ),
            (
                "tap_and_observe",
                json!({"x": 5, "y": 6}),
                "Tap at 5, 6 and watch the screen",
            ),
            (
                "tap_and_observe",
                json!({"label": "OK"}),
                "Tap \"OK\" and watch the screen",
            ),
            (
                "wait_for",
                json!({"label": "Fertig ✓"}),
                "Wait for \"Fertig ✓\"",
            ),
            (
                "type_text",
                json!({"text": "hunter2 🔑"}),
                "Type 9 characters",
            ),
            ("type_text", json!({"text": "x"}), "Type 1 character"),
            ("type_text", json!({"text": 42}), "Type text"),
            ("press_key", json!({"key": "volume_up"}), "Press volume up"),
            ("press_key", json!({"key": "s3cret"}), "Press a key"),
            (
                "install",
                json!({"path": "C:\\Users\\Jane Doe\\builds\\app-debug.apk"}),
                "Install app-debug.apk",
            ),
            (
                "reload_app",
                json!({"path": "/home/jane/out/App.ipa", "id": "org.demo"}),
                "Reload App.ipa",
            ),
            ("launch", json!({"id": "org.demo"}), "Launch org.demo"),
            (
                "start_android",
                json!({"avd": "Pixel_8"}),
                "Start Android Pixel_8",
            ),
            (
                "start_ios",
                json!({"path": "/vms/iPhone 15/"}),
                "Start iOS iPhone 15",
            ),
            (
                "start_ios",
                json!({"x86sim": "Phone A"}),
                "Start iOS Phone A",
            ),
            (
                "attach_vphone",
                json!({"endpoint": "tcp:127.0.0.1:4444"}),
                "Attach a running vphone",
            ),
            (
                "connect_ios",
                json!({"device": "iPhone 16", "app": "/a/b.ipa"}),
                "Connect iPhone 16 through Appium",
            ),
            (
                "run_matrix",
                json!({"targets": ["a", "b"], "steps": [{}, {}, {}]}),
                "Run 3 steps on 2 devices",
            ),
            (
                "run_matrix",
                json!({"targets": ["a"], "steps": [{}]}),
                "Run 1 step on 1 device",
            ),
            ("bogus tool!", json!({}), "Call bogustool"),
            ("", json!({}), "Call unknown"),
        ];
        for (name, args, summary) in cases {
            assert_eq!(Info::new(name, &args).summary, summary, "{name} {args}");
        }
        let long = Info::new("tap_element", &json!({"label": label}));
        assert_eq!(long.summary, format!("Tap \"{}…\"", "L".repeat(59)));
        // Native coordinates for the ghost cursor.
        let tap = serde_json::to_value(Info::new("tap", &json!({"x": 7, "y": 8})).coords).unwrap();
        assert_eq!(tap, json!({"x": 7, "y": 8}));
        let swipe = Info::new("swipe", &json!({"x": 1, "y": 2, "to_x": 3, "to_y": 65535}));
        let swipe = serde_json::to_value(swipe.coords).unwrap();
        assert_eq!(swipe, json!({"x": 1, "y": 2, "x2": 3, "y2": 65535}));
        let label = Info::new("tap_and_observe", &json!({"label": "OK", "x": 1, "y": 2}));
        assert_eq!(serde_json::to_value(label.coords).unwrap(), json!({}));
        // Targets follow the MCP scheduler.
        let targets = |name: &str, args: Value| Info::new(name, &args).targets;
        assert_eq!(targets("tap", json!({})), ["main"]);
        assert_eq!(targets("tap", json!({"target": "pixel-1"})), ["pixel-1"]);
        assert_eq!(targets("start_pair", json!({})), ["android", "ios"]);
        let nine: Vec<String> = (0..9).map(|i| format!("t{i}")).collect();
        assert_eq!(targets("run_matrix", json!({"targets": nine})).len(), 8);
        assert!(targets("devices", json!({"target": "x"})).is_empty());
        assert!(targets("create_android_avd", json!({})).is_empty());
        assert_eq!(targets("tap", json!({"target": "a\nb"})), ["a b"]);
        // URL credentials, queries, fragments and the session token never
        // show, wherever they are passed.
        let token = "0123456789abcdef".repeat(3);
        let signed = "https://u:p@cdn.example/b/app.ipa?token=SECRET#frag";
        let studio = format!("http://127.0.0.1:1/#{token}");
        for (name, args, summary) in [
            ("install", json!({"path": signed}), "Install app.ipa"),
            (
                "reload_app",
                json!({"path": signed, "id": "org.demo"}),
                "Reload app.ipa",
            ),
            ("install", json!({"path": studio}), "Install an app"),
            (
                "install",
                json!({"path": "https://cdn.example"}),
                "Install an app",
            ),
            (
                "start_ios",
                json!({"path": "https://cdn.example/vms/iPhone%2015.zip?sig=1"}),
                "Start iOS iPhone%2015.zip",
            ),
            ("launch", json!({"id": token}), "Launch [redacted]"),
            (
                "launch",
                json!({"id": format!("org.demo.{token}x")}),
                "Launch org.demo.[redacted]x",
            ),
            (
                "tap_element",
                json!({"label": "Open https://u:p@x.example/a?sig=1#f now"}),
                "Tap \"Open https://x.example/a now\"",
            ),
            (
                "wait_for",
                json!({"label": format!("\"{studio}\"")}),
                "Wait for \"\"http://127.0.0.1:1/\"\"",
            ),
        ] {
            let info = Info::new(name, &args);
            assert_eq!(info.summary, summary, "{name} {args}");
            for secret in ["SECRET", "u:p", "frag", "sig=", &token[..20]] {
                assert!(
                    !info.summary.contains(secret),
                    "{secret} in {}",
                    info.summary
                );
            }
        }
        let serial = format!("{}{token}", "x".repeat(40));
        let attach = Info::new("attach_android", &json!({ "serial": serial }));
        assert_eq!(
            attach.summary,
            format!("Attach {}[redacted]", "x".repeat(40))
        );
        // A target name the fleet accepts is shown as given, so the page can
        // match it to its card; the desk masks the session token in it (see
        // `target_names_are_shown_as_given_without_the_session_token`).
        let named = Info::new("tap", &json!({"target": format!("t-{token}")}));
        assert_eq!(named.targets, [format!("t-{token}")]);
        assert_eq!(named.shown, [format!("t-{token}")]);
        assert_eq!(actor_header(&format!("mcp:{token}")), "mcp:[redacted]");
        assert_eq!(redact("a  b\tc"), "a  b\tc");
        assert_eq!(redact("(https://x/y?q),"), "(https://x/y),");
        assert_eq!(shown_file("C:\\a\\b#1.apk").as_deref(), Some("b#1.apk"));
        assert_eq!(shown_file("/"), None);
    }

    #[test]
    fn activity_ring_is_bounded_and_pages_from_the_newest() {
        let desk = desk_with(&[]);
        for i in 0..250u16 {
            let args = json!({"target": "pixel-1", "x": i, "y": 1});
            record(&desk, None, "tap", args, done()).unwrap();
        }
        assert_eq!(desk.board().events.len(), ACTIVITY_MAX);
        let ids = |reply: &Value| -> Vec<u64> {
            reply["events"]
                .as_array()
                .unwrap()
                .iter()
                .map(|e| e["id"].as_u64().unwrap())
                .collect()
        };
        let all = desk.activity(0, ACTIVITY_MAX);
        assert_eq!(ids(&all), (51..=250).collect::<Vec<_>>());
        assert_eq!(
            (all["next"].as_u64(), all["truncated"].as_bool()),
            (Some(250), Some(true))
        );
        let mut newest = all["events"][199].clone();
        assert!(newest["ts_ms"].as_u64().unwrap() > 1_700_000_000_000);
        newest["ts_ms"] = json!(0);
        newest["duration_ms"] = json!(0);
        assert_eq!(
            newest,
            json!({"id": 250, "ts_ms": 0, "actor": "studio", "target": "pixel-1", "tool": "tap",
                   "summary": "Tap at 249, 1", "x": 249, "y": 1, "ok": true, "duration_ms": 0})
        );
        let reply = desk.activity(240, 5);
        assert_eq!(ids(&reply), (246..=250).collect::<Vec<_>>());
        assert_eq!(reply["truncated"], true);
        let reply = desk.activity(245, 5);
        assert_eq!(ids(&reply), (246..=250).collect::<Vec<_>>());
        assert_eq!(reply["truncated"], false);
        let reply = desk.activity(250, 5);
        assert!(ids(&reply).is_empty() && reply["truncated"] == false && reply["next"] == 250);
        // A cursor from before a Studio restart reads as 0.
        let reply = desk.activity(9_999, 3);
        assert_eq!(ids(&reply), [248, 249, 250]);
        assert_eq!(
            (reply["next"].as_u64(), reply["truncated"].as_bool()),
            (Some(250), Some(true))
        );
        // Query strings.
        assert_eq!(page("/activity"), Ok((0, ACTIVITY_PAGE)));
        assert_eq!(page("/activity?"), Ok((0, ACTIVITY_PAGE)));
        assert_eq!(page("/activity?since=7&limit=200&x=1"), Ok((7, 200)));
        assert_eq!(page("/activity?limit=1&since=0"), Ok((0, 1)));
        for bad in [
            "/activity?limit=0",
            "/activity?limit=201",
            "/activity?limit=",
            "/activity?limit=ten",
            "/activity?since=-1",
            "/activity?since=abc",
            "/activity?since",
        ] {
            assert!(page(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn activity_errors_hide_typed_text_paths_urls_and_tokens() {
        let desk = desk_with(&[]);
        let agent = Some("mcp:Claude Code");
        let token = "0123456789abcdef".repeat(3);
        let path = "C:\\Users\\Jane Doe\\builds\\app.apk";
        let typing = json!({"target": "pixel-1", "text": "hunter2"});
        let failed = Err(anyhow::anyhow!("adb input text 'hunter2' failed"));
        record(&desk, agent, "type_text", typing, failed).unwrap();
        let message = format!(
            "could not read {path}: see http://127.0.0.1:5000/#{token} and /tmp/jane/secret.log, token {token}."
        );
        let install = json!({"target": "pixel-1", "path": path});
        record(
            &desk,
            agent,
            "install",
            install,
            Err(anyhow::anyhow!(message)),
        )
        .unwrap();
        let long = Err(anyhow::anyhow!("{}", "line\nbreak ".repeat(60)));
        record(&desk, agent, "launch", json!({"id": "org.demo"}), long).unwrap();
        // A failed matrix or pair never copies per-device errors.
        let matrix = json!({"targets": ["a", "b"], "steps": [{"name": "type_text", "arguments": {"text": "hunter2"}}]});
        let rows = json!({"ok": false, "results": [{"ok": true}, {"ok": false, "error": "typed hunter2"}]});
        record(&desk, agent, "run_matrix", matrix, Ok(rows.into())).unwrap();
        let pair = json!({"ok": false, "results": [{"ok": false}, {"ok": true}]});
        record(&desk, agent, "start_pair", json!({}), Ok(pair.into())).unwrap();
        let fine = json!({"ok": true, "results": [{"ok": true}]});
        record(
            &desk,
            agent,
            "run_matrix",
            json!({"targets": ["a"]}),
            Ok(fine.into()),
        )
        .unwrap();
        let feed = desk.activity(0, ACTIVITY_MAX).to_string();
        for secret in ["hunter2", "Jane", token.as_str(), "127.0.0.1", "/tmp"] {
            assert!(!feed.contains(secret), "{secret} in {feed}");
        }
        let events = events(&desk);
        assert_eq!(events[0]["summary"], "Type 7 characters");
        assert_eq!(
            events[0]["error"],
            "Typing failed. Details are hidden because they can contain the typed text."
        );
        assert_eq!(events[1]["summary"], "Install app.apk");
        assert_eq!(
            events[1]["error"],
            "could not read app.apk: see [url] and secret.log, token [redacted]."
        );
        let error = events[2]["error"].as_str().unwrap();
        assert_eq!(error.chars().count(), ERROR_MAX);
        assert!(error.starts_with("line break line") && error.ends_with('…'));
        assert_eq!(
            (events[3]["ok"].as_bool(), events[3]["error"].as_str()),
            (Some(false), Some("1 of 2 targets failed"))
        );
        assert_eq!(events[3]["targets"], json!(["a", "b"]));
        assert!(events[3].get("target").is_none());
        assert_eq!(events[4]["error"], "1 of 2 devices failed to start");
        assert_eq!(events[4]["targets"], json!(["android", "ios"]));
        assert_eq!(
            (events[5]["ok"].as_bool(), events[5].get("error")),
            (Some(true), None)
        );
        assert_eq!(scrub_word("(C:/x/y.txt),"), "(y.txt),");
        assert_eq!(scrub_word("\\\\server\\share\\f.log"), "f.log");
        assert_eq!(scrub_word("a/b"), "a/b");
        assert_eq!(scrub_word("/"), "/");
    }

    #[test]
    fn polling_is_not_recorded_but_agents_are_seen() {
        let desk = desk_with(&[]);
        let agent = Some("mcp:Claude Code");
        for name in QUIET {
            record(&desk, agent, name, json!({}), done()).unwrap();
        }
        record(&desk, None, "sessions", json!({}), done()).unwrap();
        let feed = desk.activity(0, ACTIVITY_MAX);
        assert_eq!(
            (feed["events"].clone(), feed["next"].clone()),
            (json!([]), json!(0))
        );
        assert_eq!(feed["agents"].as_array().unwrap().len(), 1);
        assert_eq!(feed["agents"][0]["actor"], "mcp:Claude Code");
        assert_eq!(feed["agents"][0]["calls"], QUIET.len());
        assert_eq!(feed["running"], json!([]));
        // Read-only calls are recorded and marked. Studio is never an agent.
        record(
            &desk,
            Some("run"),
            "snapshot",
            json!({"target": "a"}),
            done(),
        )
        .unwrap();
        record(
            &desk,
            None,
            "tap",
            json!({"target": "a", "x": 1, "y": 1}),
            done(),
        )
        .unwrap();
        let events = events(&desk);
        assert_eq!(
            (
                events[0]["actor"].as_str(),
                events[0]["read_only"].as_bool()
            ),
            (Some("run"), Some(true))
        );
        assert!(events[1].get("read_only").is_none() && events[1]["actor"] == STUDIO);
        let actors: Vec<Value> = desk.activity(0, 1)["agents"]
            .as_array()
            .unwrap()
            .iter()
            .map(|a| a["actor"].clone())
            .collect();
        assert_eq!(actors, [json!("run"), json!("mcp:Claude Code")]);
        // Agents drop out after 10 minutes unless a call is still running.
        let later = Instant::now() + AGENT_WINDOW;
        assert_eq!(desk.activity_at(0, 1, later)["agents"], json!([]));
        let wait = Info::new("wait_for", &json!({"target": "a", "label": "Done"}));
        let ticket = desk.admit(Some("mcp:Busy".into()), wait).unwrap();
        let reply = desk.activity_at(0, 1, later + AGENT_WINDOW);
        assert_eq!(reply["agents"].as_array().unwrap().len(), 1);
        assert_eq!(reply["agents"][0]["actor"], "mcp:Busy");
        let mut running = reply["running"].clone();
        assert!(running[0]["since_ms"].as_u64().unwrap() > 0);
        running[0]["since_ms"] = json!(0);
        assert_eq!(
            running,
            json!([{"actor": "mcp:Busy", "target": "a", "tool": "wait_for",
                    "summary": "Wait for \"Done\"", "since_ms": 0}])
        );
        // Dropping a ticket without finishing it still clears `running`.
        drop(ticket);
        assert_eq!(desk.activity(0, 1)["running"], json!([]));
        // The actor table is bounded.
        for i in 0..AGENTS_MAX + 8 {
            record(
                &desk,
                Some(&format!("mcp:a{i}")),
                "sessions",
                json!({}),
                done(),
            )
            .unwrap();
        }
        assert_eq!(desk.board().agents.len(), AGENTS_MAX);
        assert_eq!(
            desk.activity(0, 1)["agents"][0]["actor"],
            format!("mcp:a{}", AGENTS_MAX + 7)
        );
    }

    #[test]
    fn manual_control_refuses_only_agent_actions_on_the_held_target() {
        let desk = desk_with(&["pixel-1", "ios"]);
        assert_eq!(
            desk.control("ghost", true),
            Err("ghost has no session".into())
        );
        desk.control("pixel-1", true).unwrap();
        let agent = Some("mcp:Claude Code");
        let held = |extra: Value| {
            let mut args = json!({"target": "pixel-1"});
            args.as_object_mut()
                .unwrap()
                .extend(extra.as_object().unwrap().clone());
            args
        };
        let refused = [
            ("tap", held(json!({"x": 1, "y": 2}))),
            ("swipe", held(json!({"x": 1, "y": 2, "to_x": 3, "to_y": 4}))),
            ("tap_element", held(json!({"label": "OK"}))),
            ("tap_and_observe", held(json!({"label": "OK"}))),
            ("type_text", held(json!({"text": "secret"}))),
            ("press_key", held(json!({"key": "back"}))),
            ("install", held(json!({"path": "C:/a.apk"}))),
            ("launch", held(json!({"id": "org.demo"}))),
            (
                "reload_app",
                held(json!({"path": "C:/a.apk", "id": "org.demo"})),
            ),
            ("wait_for", held(json!({"label": "OK"}))),
            ("wait_ready", held(json!({}))),
            ("vphone_logs", held(json!({"process": "App"}))),
            ("pause_device", held(json!({}))),
            ("resume_device", held(json!({}))),
            ("stop", held(json!({}))),
            ("start_android", held(json!({"avd": "Pixel"}))),
            ("made_up_tool", held(json!({}))),
            (
                "run_matrix",
                json!({"targets": ["ios", "pixel-1"], "steps": []}),
            ),
            (
                "start_pair",
                json!({"android_target": "pixel-1", "ios_target": "ios-2"}),
            ),
        ];
        for (name, args) in &refused {
            let result = record(&desk, agent, name, args.clone(), done());
            assert_eq!(result, Err(REFUSED.into()), "{name}");
        }
        let allowed = [
            ("screenshot", held(json!({}))),
            ("snapshot", held(json!({"limit": 5}))),
            ("source", held(json!({}))),
            ("logcat", held(json!({}))),
            ("device_logs", held(json!({}))),
            ("vphone_apps", held(json!({}))),
            ("sessions", json!({})),
            ("devices", json!({})),
            ("create_android_avd", json!({"name": "pixel-1"})),
            ("tap", json!({"target": "ios", "x": 1, "y": 1})),
            ("tap", json!({"x": 1, "y": 1})),
            ("run_matrix", json!({"targets": ["ios"], "steps": []})),
        ];
        for (name, args) in &allowed {
            assert!(
                record(&desk, agent, name, args.clone(), done()).is_ok(),
                "{name}"
            );
        }
        // Studio's own page is never refused.
        for (name, args) in &refused {
            assert!(
                record(&desk, None, name, args.clone(), done()).is_ok(),
                "{name}"
            );
        }
        let events = events(&desk);
        assert_eq!(
            (
                events[0]["actor"].as_str(),
                events[0]["tool"].as_str(),
                events[0]["summary"].as_str()
            ),
            (Some(STUDIO), Some("control"), Some("Took over pixel-1"))
        );
        let blocked: Vec<&Value> = events.iter().filter(|e| e["blocked"] == true).collect();
        assert_eq!(blocked.len(), refused.len());
        let mut first = blocked[0].clone();
        first["ts_ms"] = json!(0);
        assert_eq!(
            first,
            json!({"id": 2, "ts_ms": 0, "actor": "mcp:Claude Code", "target": "pixel-1", "tool": "tap",
                   "summary": "Tap at 1, 2", "x": 1, "y": 2, "ok": false, "duration_ms": 0,
                   "error": REFUSED, "blocked": true})
        );
        assert!(!desk
            .activity(0, ACTIVITY_MAX)
            .to_string()
            .contains("secret"));
        // Handing back is idempotent and lets agents act again.
        desk.control("pixel-1", false).unwrap();
        desk.control("pixel-1", false).unwrap();
        desk.control("never-held", false).unwrap();
        assert_eq!(desk.held(), json!({"held": []}));
        assert!(record(&desk, agent, "tap", held(json!({"x": 1, "y": 2})), done()).is_ok());
        let backs = summaries(&desk)
            .iter()
            .filter(|s| s.starts_with("Handed"))
            .count();
        assert_eq!(backs, 1);
    }

    #[test]
    fn manual_control_expires_and_ends_with_the_session() {
        let alive = Arc::new(std::sync::atomic::AtomicBool::new(true));
        let desk = Arc::new(Desk::with_live(Box::new({
            let alive = alive.clone();
            move |t| t == "pixel-1" && alive.load(std::sync::atomic::Ordering::SeqCst)
        })));
        desk.control("pixel-1", true).unwrap();
        let held = desk.held_at(Instant::now() + HOLD_TTL - Duration::from_secs(60));
        let since = held["held"][0]["since_ms"].as_u64().unwrap();
        assert_eq!(
            held,
            json!({"held": [{"target": "pixel-1", "since_ms": since, "expires_ms": since + 1_800_000}]})
        );
        // Taking over again renews the hold without a second event.
        desk.control("pixel-1", true).unwrap();
        assert_eq!(summaries(&desk), ["Took over pixel-1"]);
        assert_eq!(desk.held_at(Instant::now() + HOLD_TTL), json!({"held": []}));
        assert_eq!(
            summaries(&desk).last().unwrap(),
            "Handed pixel-1 back automatically after 30 minutes"
        );
        // A hold ends with its session, at the latest on the next agent call.
        desk.control("pixel-1", true).unwrap();
        alive.store(false, std::sync::atomic::Ordering::SeqCst);
        let tap = json!({"target": "pixel-1", "x": 1, "y": 2});
        assert!(record(&desk, Some("mcp:Claude Code"), "tap", tap, done()).is_ok());
        let summaries = summaries(&desk);
        assert_eq!(
            summaries[summaries.len() - 2..],
            ["Released pixel-1 because its session ended", "Tap at 1, 2"]
        );
        assert_eq!(desk.held(), json!({"held": []}));
        assert_eq!(
            desk.control("pixel-1", true),
            Err("pixel-1 has no session".into())
        );
    }

    #[test]
    fn sessions_mark_targets_under_manual_control() {
        let desk = desk_with(&["pixel-1"]);
        let rows = json!([{"target": "ios", "engine": "vphone"}, {"target": "pixel-1", "engine": "Android", "paused": false}]);
        let list = |actor: Option<&str>| {
            let ticket = desk
                .admit(actor.map(str::to_owned), Info::new("sessions", &json!({})))
                .unwrap();
            match ticket.finish(Ok(Reply::Text(rows.to_string()))) {
                Ok(Reply::Text(text)) => serde_json::from_str::<Value>(&text).unwrap(),
                _ => panic!("sessions must reply with text"),
            }
        };
        assert_eq!(list(None), rows);
        desk.control("pixel-1", true).unwrap();
        for actor in [None, Some("mcp:Claude Code")] {
            let mut marked = rows.clone();
            marked[1]["held_by_human"] = json!(true);
            assert_eq!(list(actor), marked);
        }
        assert_eq!(mark_held("not json".into(), &BTreeMap::new()), "not json");
    }

    #[test]
    fn activity_and_control_routes_check_auth_and_refuse_agents() {
        let dir = tempfile::tempdir().unwrap();
        let desk = desk_with(&["pixel-1"]);
        let reports = dir.path().join("reports");
        let (host, token) = serve_with(&dir.path().join("prefs.json"), &reports, desk.clone());
        let agent = ureq::AgentBuilder::new().redirects(0).build();
        let call = |method: &str, path: &str, headers: &[(&str, &str)], body: &str| {
            let mut req = agent.request(method, &format!("http://{host}{path}"));
            for (k, v) in headers {
                req = req.set(k, v);
            }
            let res = match req.send_string(body) {
                Ok(res) | Err(ureq::Error::Status(_, res)) => res,
                Err(e) => panic!("{e}"),
            };
            let status = res.status();
            let mime = res.header("Content-Type").unwrap_or_default().to_owned();
            let nosniff = res.header("X-Content-Type-Options") == Some("nosniff");
            let no_store = res.header("Cache-Control") == Some("no-store");
            let no_frames = res.header("X-Frame-Options") == Some("DENY")
                && res.header("Content-Security-Policy") == Some(studio_csp());
            assert!(
                nosniff && no_store && no_frames,
                "security headers on {method} {path}"
            );
            (status, mime, res.into_string().unwrap())
        };
        let json_of = |body: &str| serde_json::from_str::<Value>(body).unwrap();
        let auth = ("X-Mobile-Token", token.as_str());
        let actor = ("X-Mobile-Actor", "mcp:Claude Code");
        for (method, path) in [
            ("GET", "/activity"),
            ("GET", "/control"),
            ("POST", "/control"),
        ] {
            assert_eq!(call(method, path, &[], "").0, 403, "{method} {path}");
            let rebound = [auth, ("Host", "attacker.example")];
            assert_eq!(call(method, path, &rebound, "").0, 403, "{method} {path}");
        }
        let (status, mime, body) = call("GET", "/activity", &[auth], "");
        assert_eq!((status, mime.as_str()), (200, "application/json"));
        let feed = json_of(&body);
        assert_eq!(
            (
                &feed["events"],
                &feed["next"],
                &feed["truncated"],
                &feed["agents"],
                &feed["running"]
            ),
            (&json!([]), &json!(0), &json!(false), &json!([]), &json!([]))
        );
        // Take over.
        let take = r#"{"target":"pixel-1","owner":"human"}"#;
        let (status, mime, body) = call("POST", "/control", &[auth], take);
        assert_eq!((status, mime.as_str()), (200, "application/json"));
        let reply = json_of(&body);
        assert_eq!(
            (&reply["ok"], &reply["target"], &reply["owner"]),
            (&json!(true), &json!("pixel-1"), &json!("human"))
        );
        assert_eq!(reply["held"][0]["target"], "pixel-1");
        let usage = r#"send {"target":"<target>","owner":"human"} or "owner":"agent""#;
        let oversized = format!(
            r#"{{"target":"pixel-1","owner":"human","pad":"{}"}}"#,
            "x".repeat(1024)
        );
        for (body, message) in [
            (
                r#"{"target":"ghost","owner":"human"}"#,
                "ghost has no session",
            ),
            (
                r#"{"target":"pixel-1","owner":"robot"}"#,
                r#"owner must be "human" or "agent""#,
            ),
            (r#"{"target":"","owner":"human"}"#, "invalid target name"),
            (
                r#"{"target":"a\nb","owner":"agent"}"#,
                "invalid target name",
            ),
            (r#"{"target":"pixel-1"}"#, usage),
            (r#"{"target":"pixel-1","owner":"human","extra":1}"#, usage),
            ("[]", usage),
            ("", usage),
            (oversized.as_str(), "control requests are limited to 1 KiB"),
        ] {
            let (status, mime, text) = call("POST", "/control", &[auth], body);
            assert_eq!(
                (status, mime.as_str(), text.as_str()),
                (400, TEXT, message),
                "{body}"
            );
        }
        assert_eq!(call("DELETE", "/control", &[auth], "").0, 405);
        assert_eq!(call("POST", "/activity", &[auth], "").0, 405);
        assert_eq!(call("GET", "/activity?limit=0", &[auth], "").0, 400);
        let (_, _, body) = call("GET", "/control", &[auth], "");
        assert_eq!(json_of(&body)["held"][0]["target"], "pixel-1");
        // An agent's action on the held target is refused. Studio's is not,
        // and neither is a read-only call: both reach the (empty) fleet.
        let tap = r#"{"name":"tap","arguments":{"target":"pixel-1","x":10,"y":20}}"#;
        assert_eq!(
            call("POST", "/call", &[auth, actor], tap),
            (409, TEXT.into(), REFUSED.into())
        );
        let (status, _, body) = call("POST", "/call", &[auth], tap);
        assert!(
            status == 400 && body.contains("has no session"),
            "{status} {body}"
        );
        let snapshot = r#"{"name":"snapshot","arguments":{"target":"pixel-1"}}"#;
        let (status, _, body) = call("POST", "/call", &[auth, actor], snapshot);
        assert!(
            status == 400 && body.contains("has no session"),
            "{status} {body}"
        );
        let upload = [auth, actor, ("X-Mobile-Target", "pixel-1")];
        assert_eq!(
            call("POST", "/upload", &upload, "PK"),
            (409, TEXT.into(), REFUSED.into())
        );
        let sessions = r#"{"name":"sessions"}"#;
        assert_eq!(call("POST", "/call", &[auth, actor], sessions).2, "[]");
        let typing = r#"{"name":"type_text","arguments":{"target":"other","text":"hunter2"}}"#;
        assert_eq!(call("POST", "/call", &[auth, actor], typing).0, 400);
        let (_, _, body) = call("GET", "/activity?since=0&limit=200", &[auth], "");
        assert!(
            !body.contains("hunter2") && !body.contains(&token),
            "{body}"
        );
        let feed = json_of(&body);
        let events = feed["events"].as_array().unwrap();
        let shown: Vec<(&str, &str, bool)> = events
            .iter()
            .map(|e| {
                let actor = e["actor"].as_str().unwrap();
                (actor, e["summary"].as_str().unwrap(), e["blocked"] == true)
            })
            .collect();
        assert_eq!(
            shown,
            [
                ("studio", "Took over pixel-1", false),
                ("mcp:Claude Code", "Tap at 10, 20", true),
                ("studio", "Tap at 10, 20", false),
                ("mcp:Claude Code", "Read the screen", false),
                ("mcp:Claude Code", "Install an uploaded .apk file", true),
                ("mcp:Claude Code", "Type 7 characters", false),
            ]
        );
        assert!(events[2]["error"]
            .as_str()
            .unwrap()
            .contains("has no session"));
        assert_eq!((&events[1]["x"], &events[1]["y"]), (&json!(10), &json!(20)));
        assert_eq!(feed["agents"].as_array().unwrap().len(), 1);
        assert_eq!(
            (&feed["agents"][0]["actor"], &feed["agents"][0]["calls"]),
            (&json!("mcp:Claude Code"), &json!(5))
        );
        let (_, _, body) = call("GET", "/activity?since=2&limit=2", &[auth], "");
        let page = json_of(&body);
        let ids: Vec<&Value> = page["events"]
            .as_array()
            .unwrap()
            .iter()
            .map(|e| &e["id"])
            .collect();
        assert_eq!(ids, [&json!(5), &json!(6)]);
        assert_eq!(
            (&page["next"], &page["truncated"]),
            (&json!(6), &json!(true))
        );
        // Hand back.
        let back = r#"{"target":"pixel-1","owner":"agent"}"#;
        let (status, _, body) = call("POST", "/control", &[auth], back);
        assert_eq!((status, json_of(&body)["held"].clone()), (200, json!([])));
        let (status, _, body) = call("POST", "/call", &[auth, actor], tap);
        assert!(
            status == 400 && body.contains("has no session"),
            "{status} {body}"
        );
    }

    #[test]
    fn joined_clients_name_themselves_and_respect_manual_control() {
        let dir = tempfile::tempdir().unwrap();
        let desk = desk_with(&["pixel-1"]);
        desk.control("pixel-1", true).unwrap();
        let (host, token) = serve_with(&dir.path().join("prefs.json"), dir.path(), desk.clone());
        let client = Client {
            agent: ureq::AgentBuilder::new().redirects(0).build(),
            url: format!("http://{host}/call"),
            token,
        };
        match client.call("tap", json!({"target": "pixel-1", "x": 1, "y": 2})) {
            Err(e) => assert_eq!(format!("{e:#}"), REFUSED),
            Ok(_) => panic!("a held target must refuse a joined client"),
        }
        let Ok(Reply::Text(sessions)) = client.call("sessions", json!({})) else {
            panic!("sessions must reply with text");
        };
        assert_eq!(sessions, "[]");
        let feed = desk.activity(0, ACTIVITY_MAX);
        let actor = feed["events"][1]["actor"].as_str().unwrap();
        // `run` until an MCP client in this test process has initialized.
        assert!(matches!(actor, "run" | "mcp:Test Client 1"), "{actor}");
        assert_eq!(
            (&feed["agents"][0]["actor"], &feed["agents"][0]["calls"]),
            (&json!(actor), &json!(2))
        );
    }

    #[test]
    fn in_process_mcp_calls_use_the_running_studio() {
        let desk = desk_with(&["in-process"]);
        assert!(LOCAL.set(desk.clone()).is_ok(), "only this test sets LOCAL");
        desk.control("in-process", true).unwrap();
        let mut called = false;
        let tap = json!({"target": "in-process", "x": 3, "y": 4});
        let refused = observe("tap", tap, |_, _| {
            called = true;
            done()
        });
        let message =
            "in-process is under manual control in Studio. Retry after the user hands it back.";
        assert_eq!(
            refused.err().map(|e| e.to_string()).as_deref(),
            Some(message)
        );
        assert!(!called);
        let reply = observe("snapshot", json!({"target": "in-process"}), |name, args| {
            assert_eq!((name, &args["target"]), ("snapshot", &json!("in-process")));
            done()
        });
        assert!(reply.is_ok());
        let events = events(&desk);
        assert_eq!(events.len(), 3);
        assert!(events[1]["actor"].as_str().unwrap().starts_with("mcp"));
        assert_eq!(
            (&events[1]["blocked"], &events[2]["read_only"]),
            (&json!(true), &json!(true))
        );
    }

    #[test]
    fn matrix_step_labels_never_hold_typed_text_or_paths() {
        for (tool, args, label) in [
            (
                "tap_element",
                json!({"label": "Count 0"}),
                "Tap \"Count 0\"",
            ),
            (
                "type_text",
                json!({"text": "hunter2 🔑"}),
                "Type 9 characters",
            ),
            (
                "install",
                json!({"path": "C:\\Users\\Jane Doe\\app-debug.apk"}),
                "Install app-debug.apk",
            ),
            ("wait_ready", json!({}), "Wait until ready"),
            (
                "wait_for",
                json!({"label": "Fertig ✓"}),
                "Wait for \"Fertig ✓\"",
            ),
            ("press_key", json!({"key": "back"}), "Press back"),
            ("launch", json!({"id": "org.demo"}), "Launch org.demo"),
            (
                "swipe",
                json!({"x": 1, "y": 2, "to_x": 3, "to_y": 4}),
                "Swipe from 1, 2 to 3, 4",
            ),
        ] {
            assert_eq!(step_label(tool, &args), label, "{tool}");
        }
        let long = step_label("tap_element", &json!({"label": "L".repeat(70)}));
        assert_eq!(long, format!("Tap \"{}…\"", "L".repeat(59)));
        // Matrix progress reaches `/matrix-status` and `sessions` rows, so it
        // is redacted like the feed.
        let token = "abcdef0123456789".repeat(3);
        let signed = "https://u:p@cdn.example/b/app.ipa?token=SECRET#frag";
        for (tool, args, label) in [
            ("install", json!({"path": signed}), "Install app.ipa"),
            (
                "install",
                json!({"path": format!("http://127.0.0.1:1/#{token}")}),
                "Install an app",
            ),
            ("launch", json!({"id": token}), "Launch [redacted]"),
        ] {
            assert_eq!(step_label(tool, &args), label, "{tool}");
        }
        let label = json!({"label": format!("{}{token}", "L".repeat(40))});
        assert_eq!(
            step_label("tap_element", &label),
            format!("Tap \"{}[redacted]\"", "L".repeat(40))
        );
    }

    #[test]
    fn boot_line_lists_queued_and_running_boots_in_order() {
        let desk = desk_with(&[]);
        let status = || desk.boot_status(2);
        let idle = json!({"limit": 2, "queue_max": BOOT_QUEUE, "running": 0, "running_targets": [], "queued": []});
        assert_eq!(status(), idle);
        let first = desk.enqueue(vec!["pixel-1".into()]);
        let pair = desk.enqueue(vec!["android".into(), "ios".into()]);
        let third = desk.enqueue(vec!["pixel-3".into()]);
        assert_eq!(
            status()["queued"],
            json!(["pixel-1", "android", "ios", "pixel-3"])
        );
        first.start();
        let now = status();
        assert_eq!(
            (&now["running"], &now["running_targets"], &now["queued"]),
            (
                &json!(1),
                &json!(["pixel-1"]),
                &json!(["android", "ios", "pixel-3"])
            )
        );
        // A boot that is refused or abandoned leaves the queue.
        drop(third);
        pair.start();
        pair.start();
        let now = status();
        assert_eq!(
            (&now["running"], &now["running_targets"], &now["queued"]),
            (&json!(2), &json!(["pixel-1", "android", "ios"]), &json!([]))
        );
        drop(first);
        assert_eq!(status()["running_targets"], json!(["android", "ios"]));
        drop(pair);
        assert_eq!(status(), idle);
    }

    #[test]
    fn host_memory_parsers_read_linux_and_macos_formats() {
        let meminfo = "MemTotal:       32604160 kB\nMemFree:         1048576 kB\n\
                       MemAvailable:   11929600 kB\nBuffers:          204800 kB\n\
                       Cached:          4096000 kB\nHugePages_Total:       0\n\
                       Hugepagesize:       2048 kB\n";
        let expected = Memory {
            total_mib: Some(31840),
            available_mib: Some(11650),
            ..Memory::default()
        };
        assert_eq!(parse_meminfo(meminfo), expected);
        // Kernels before 3.14: free memory, buffers and page cache.
        let old =
            "MemTotal: 2097152 kB\nMemFree: 524288 kB\nBuffers: 102400 kB\nCached: 409600 kB\n";
        assert_eq!(parse_meminfo(old).available_mib, Some(1012));
        for bad in [
            "",
            "MemTotal: lots kB\nMemAvailable: 5 MB\n",
            "MemTotal 5 kB",
            "\0\u{feff}",
        ] {
            assert_eq!(parse_meminfo(bad), Memory::default(), "{bad:?}");
        }
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("meminfo");
        std::fs::write(&path, meminfo).unwrap();
        assert_eq!(read_meminfo(&path), expected);
        assert_eq!(read_meminfo(&dir.path().join("missing")), Memory::default());
        // Reads are bounded: an oversized file gives nulls.
        let padded = format!("{meminfo}{}", "Pad: 1 kB\n".repeat(8 * 1024));
        std::fs::write(&path, padded).unwrap();
        assert_eq!(read_meminfo(&path), Memory::default());
        let vm_stat = "Mach Virtual Memory Statistics: (page size of 16384 bytes)\n\
                       Pages free:                               12000.\n\
                       Pages active:                            500000.\n\
                       Pages inactive:                           40000.\n\
                       Pages speculative:                         8000.\n\
                       Pages throttled:                              0.\n";
        assert_eq!(parse_vm_stat(vm_stat), Some(60_000 * 16_384));
        for bad in [
            "",
            "Mach Virtual Memory Statistics: (page size of 4096 bytes)\n",
            "Pages free: 1.\n",
            "Mach Virtual Memory Statistics: (page size of 4096 bytes)\nPages free: many.\n",
        ] {
            assert_eq!(parse_vm_stat(bad), None, "{bad:?}");
        }
    }

    #[test]
    fn host_memory_is_reported_on_this_platform() {
        let memory = memory();
        if cfg!(any(windows, target_os = "linux")) {
            let total = memory.total_mib.unwrap();
            assert!(
                total > 0 && memory.available_mib.unwrap() <= total,
                "{memory:?}"
            );
        }
        if cfg!(windows) {
            let limit = memory.commit_limit_mib.unwrap();
            assert!(memory.commit_available_mib.unwrap() <= limit, "{memory:?}");
        } else {
            assert_eq!(
                (memory.commit_limit_mib, memory.commit_available_mib),
                (None, None)
            );
        }
    }

    #[test]
    fn host_matrix_status_and_keep_awake_routes() {
        let dir = tempfile::tempdir().unwrap();
        let fleet = Fleet::default();
        let held = fleet.test_slot("pixel-1");
        let busy = held.lock().unwrap();
        let desk = desk_with(&[]);
        let (host, token) = serve_fleet(&dir.path().join("prefs.json"), dir.path(), desk, fleet);
        let agent = ureq::AgentBuilder::new().redirects(0).build();
        let call = |method: &str, path: &str, headers: &[(&str, &str)], body: &str| {
            let mut req = agent.request(method, &format!("http://{host}{path}"));
            for (k, v) in headers {
                req = req.set(k, v);
            }
            let res = match req.send_string(body) {
                Ok(res) | Err(ureq::Error::Status(_, res)) => res,
                Err(e) => panic!("{e}"),
            };
            let status = res.status();
            let mime = res.header("Content-Type").unwrap_or_default().to_owned();
            let secure = res.header("X-Content-Type-Options") == Some("nosniff")
                && res.header("Cache-Control") == Some("no-store")
                && res.header("X-Frame-Options") == Some("DENY")
                && res.header("Content-Security-Policy") == Some(studio_csp());
            assert!(secure, "security headers on {method} {path}");
            (status, mime, res.into_string().unwrap())
        };
        let json_of = |body: &str| serde_json::from_str::<Value>(body).unwrap();
        let auth = ("X-Mobile-Token", token.as_str());
        let awake = r#"{"target":"pixel-1","on":true}"#;
        for (method, path) in [
            ("GET", "/host"),
            ("GET", "/matrix-status"),
            ("POST", "/keep-awake"),
        ] {
            let body = if method == "POST" { awake } else { "" };
            assert_eq!(call(method, path, &[], body).0, 403, "{method} {path}");
            let rebound = [auth, ("Host", "attacker.example")];
            assert_eq!(call(method, path, &rebound, body).0, 403, "{method} {path}");
        }
        // GET /host
        let (status, mime, body) = call("GET", "/host", &[auth], "");
        assert_eq!((status, mime.as_str()), (200, "application/json"));
        assert!(!body.contains(&token), "{body}");
        let hostinfo = json_of(&body);
        assert_eq!(hostinfo["os"], std::env::consts::OS);
        assert_eq!(
            hostinfo["boot"],
            json!({"limit": boot_workers(), "queue_max": BOOT_QUEUE, "running": 0,
                   "running_targets": [], "queued": []})
        );
        assert_eq!(hostinfo["idle_pause_secs"], crate::fleet::idle_pause_secs());
        for key in [
            "total_mib",
            "available_mib",
            "commit_limit_mib",
            "commit_available_mib",
        ] {
            let value = &hostinfo[key];
            assert!(value.is_u64() || value.is_null(), "{key}: {value}");
        }
        assert_eq!(hostinfo.as_object().unwrap().len(), 7);
        assert_eq!(
            call("POST", "/host", &[auth], ""),
            (405, TEXT.into(), "Use GET for /host".into())
        );
        // GET /matrix-status
        let (status, mime, body) = call("GET", "/matrix-status", &[auth], "");
        assert_eq!((status, mime.as_str()), (200, "application/json"));
        let matrices = json_of(&body);
        assert_eq!(matrices["targets"], json!({}));
        assert!(matrices["now_ms"].as_u64().unwrap() > 1_700_000_000_000);
        assert_eq!(
            call("POST", "/matrix-status", &[auth], ""),
            (405, TEXT.into(), "Use GET for /matrix-status".into())
        );
        // POST /keep-awake
        let (status, mime, body) = call("POST", "/keep-awake", &[auth], awake);
        assert_eq!((status, mime.as_str()), (200, "application/json"));
        assert_eq!(
            json_of(&body),
            json!({"ok": true, "target": "pixel-1", "on": true, "keep_awake": ["pixel-1"]})
        );
        let usage = r#"send {"target":"<target>","on":true} or "on":false"#;
        let oversized = format!(r#"{{"target":"{}","on":true}}"#, "x".repeat(1024));
        for (body, message) in [
            (r#"{"target":"ghost","on":true}"#, "ghost has no session"),
            (r#"{"target":"","on":false}"#, "invalid target name"),
            (r#"{"target":"a\nb","on":true}"#, "invalid target name"),
            (r#"{"target":"pixel-1"}"#, usage),
            (r#"{"target":"pixel-1","on":"yes"}"#, usage),
            (r#"{"target":"pixel-1","on":true,"extra":1}"#, usage),
            ("[]", usage),
            ("", usage),
            (
                oversized.as_str(),
                "keep-awake requests are limited to 1 KiB",
            ),
        ] {
            let (status, mime, text) = call("POST", "/keep-awake", &[auth], body);
            assert_eq!(
                (status, mime.as_str(), text.as_str()),
                (400, TEXT, message),
                "{body}"
            );
        }
        assert_eq!(
            call("GET", "/keep-awake", &[auth], ""),
            (405, TEXT.into(), "Use POST for /keep-awake".into())
        );
        // `sessions` shows the flag on the busy device.
        let sessions = r#"{"name":"sessions"}"#;
        let rows = json_of(&call("POST", "/call", &[auth], sessions).2);
        assert_eq!(
            (
                &rows[0]["engine"],
                &rows[0]["keep_awake"],
                &rows[0]["sleeping"]
            ),
            (&json!("Busy"), &json!(true), &json!(false))
        );
        let off = r#"{"target":"pixel-1","on":false}"#;
        let (status, _, body) = call("POST", "/keep-awake", &[auth], off);
        assert_eq!(
            (status, json_of(&body)["keep_awake"].clone()),
            (200, json!([]))
        );
        drop(busy);
        // A boot waits in the queue, which nobody reads in this test, until
        // its client gives up. /host lists it.
        let waiting = thread::spawn({
            let (host, token) = (host.clone(), token.clone());
            move || {
                let start =
                    r#"{"name":"start_android","arguments":{"target":"pixel-2","avd":"Pixel"}}"#;
                let _ = ureq::post(&format!("http://{host}/call"))
                    .timeout(Duration::from_secs(1))
                    .set("X-Mobile-Token", &token)
                    .send_string(start);
            }
        });
        let deadline = Instant::now() + Duration::from_secs(10);
        let queued = loop {
            let boot = json_of(&call("GET", "/host", &[auth], "").2)["boot"].clone();
            if boot["queued"] != json!([]) || Instant::now() > deadline {
                break boot["queued"].clone();
            }
            thread::sleep(Duration::from_millis(20));
        };
        assert_eq!(queued, json!(["pixel-2"]));
        // The queue holds one boot here, so the next is refused and not listed.
        let next = r#"{"name":"start_pair","arguments":{"android_target":"a","ios_target":"b"}}"#;
        let (status, _, body) = call("POST", "/call", &[auth], next);
        assert_eq!(
            (status, body.as_str()),
            (503, "Android boot queue full, retry later")
        );
        let boot = json_of(&call("GET", "/host", &[auth], "").2)["boot"].clone();
        assert_eq!(
            (&boot["queued"], &boot["running"]),
            (&json!(["pixel-2"]), &json!(0))
        );
        waiting.join().unwrap();
    }

    /// Sessions with fixed targets and devices.
    struct Fixed {
        live: &'static [&'static str],
        devices: &'static [(&'static str, &'static str)],
    }

    impl Sessions for Fixed {
        fn live(&self, target: &str) -> bool {
            self.live.contains(&target)
        }
        fn devices(&self, target: &str) -> Vec<String> {
            let found = self.devices.iter().filter(|(t, _)| *t == target);
            found.map(|(_, device)| (*device).to_owned()).collect()
        }
        fn session_id(&self, _: &str) -> Option<u64> {
            None
        }
    }

    fn desk_of(
        live: &'static [&'static str],
        devices: &'static [(&'static str, &'static str)],
    ) -> Arc<Desk> {
        Arc::new(Desk::with_sessions(Box::new(Fixed { live, devices })))
    }

    /// One request to a test Studio, with its security headers checked.
    fn http(
        host: &str,
        method: &str,
        path: &str,
        headers: &[(&str, &str)],
        body: &str,
    ) -> (u16, String) {
        let mut req =
            ureq::request(method, &format!("http://{host}{path}")).timeout(Duration::from_secs(30));
        for (k, v) in headers {
            req = req.set(k, v);
        }
        let res = match req.send_string(body) {
            Ok(res) | Err(ureq::Error::Status(_, res)) => res,
            Err(e) => panic!("{e}"),
        };
        let nosniff = res.header("X-Content-Type-Options") == Some("nosniff");
        assert!(nosniff, "security headers on {method} {path}");
        (res.status(), res.into_string().unwrap())
    }

    /// Serves `route` as Studio does, on `HTTP_WORKERS` detached threads,
    /// with one boot worker reading a full-size boot queue.
    fn serve_studio(dir: &Path, desk: Arc<Desk>, fleet: Fleet) -> (String, String) {
        let server = Arc::new(Server::http(("127.0.0.1", 0)).unwrap());
        let host = server.server_addr().to_ip().unwrap().to_string();
        let token = "cd".repeat(24);
        let (boots, queue) = mpsc::sync_channel::<Booting>(BOOT_QUEUE);
        thread::spawn({
            let fleet = fleet.clone();
            move || boot_worker(&Mutex::new(queue), &fleet)
        });
        for _ in 0..HTTP_WORKERS {
            let (server, boots) = (server.clone(), boots.clone());
            let (desk, fleet) = (desk.clone(), fleet.clone());
            let (host, token) = (host.clone(), token.clone());
            let (prefs, reports) = (dir.join("prefs.json"), dir.join("reports"));
            thread::spawn(move || {
                for req in server.incoming_requests() {
                    route(req, &fleet, &token, &host, &boots, &prefs, &reports, &desk);
                }
            });
        }
        (host, token)
    }

    /// Polls `check` every 10 ms for up to 10 s.
    fn eventually(what: &str, mut check: impl FnMut() -> bool) {
        let deadline = Instant::now() + Duration::from_secs(10);
        while !check() {
            assert!(Instant::now() < deadline, "timed out waiting: {what}");
            thread::sleep(Duration::from_millis(10));
        }
    }

    #[test]
    fn manual_control_covers_the_held_device_under_every_name() {
        let desk = desk_of(
            &["pixel-1", "pixel-1b", "pixel-2"],
            &[
                ("pixel-1", "adb:emulator-5554"),
                ("pixel-1b", "adb:emulator-5554"),
                ("pixel-2", "adb:emulator-5556"),
            ],
        );
        desk.control("pixel-1", true).unwrap();
        let agent = Some("mcp:Claude Code");
        let alias = |target: &str| {
            format!("{target} uses the same device as pixel-1, which is under manual control in Studio. Retry after the user hands it back.")
        };
        // Attaching the held device under a new name.
        let attach = json!({"target": "pixel-1c", "serial": "emulator-5554"});
        assert_eq!(
            record(&desk, agent, "attach_android", attach.clone(), done()),
            Err(alias("pixel-1c"))
        );
        // Acting through a name that already drives it.
        for (name, args) in [
            ("tap", json!({"target": "pixel-1b", "x": 1, "y": 2})),
            (
                "type_text",
                json!({"target": "pixel-1b", "text": "hunter2"}),
            ),
            ("install", json!({"target": "pixel-1b", "path": "C:/a.apk"})),
            (
                "run_matrix",
                json!({"targets": ["pixel-2", "pixel-1b"], "steps": []}),
            ),
        ] {
            let result = record(&desk, agent, name, args, done());
            assert_eq!(result, Err(alias("pixel-1b")), "{name}");
        }
        // Other devices, read-only calls and Studio's own page pass.
        let other = json!({"target": "pixel-3", "serial": "emulator-5558"});
        for (actor, name, args) in [
            (agent, "attach_android", other),
            (agent, "tap", json!({"target": "pixel-2", "x": 1, "y": 1})),
            (agent, "snapshot", json!({"target": "pixel-1b"})),
            (None, "attach_android", attach.clone()),
            (None, "tap", json!({"target": "pixel-1b", "x": 1, "y": 1})),
        ] {
            assert!(record(&desk, actor, name, args, done()).is_ok(), "{name}");
        }
        let feed = desk.activity(0, ACTIVITY_MAX);
        assert!(!feed.to_string().contains("hunter2"));
        let blocked = feed["events"].as_array().unwrap().iter();
        assert_eq!(blocked.filter(|e| e["blocked"] == true).count(), 5);
        // Once a call holds the device, the same rule applies.
        let recheck = |target: &str, read_only: bool| {
            let access = desk.recheck(target, read_only, false, &[]);
            access.map_err(|e| e.to_string())
        };
        assert_eq!(recheck("pixel-1b", false), Err(alias("pixel-1b")));
        assert_eq!(recheck("pixel-1b", true), Ok(Access::Watch));
        assert_eq!(recheck("pixel-2", false), Ok(Access::Act));
        // Handing back releases every name.
        desk.control("pixel-1", false).unwrap();
        assert_eq!(recheck("pixel-1b", false), Ok(Access::Act));
        assert!(record(&desk, agent, "attach_android", attach, done()).is_ok());
    }

    #[test]
    fn agents_cannot_attach_a_held_device_under_another_name() {
        let dir = tempfile::tempdir().unwrap();
        let fleet = Fleet::default();
        let slot = fleet.test_slot("pixel-1");
        // A busy runner has a session, so it can be taken over.
        let busy = slot.lock().unwrap();
        fleet.test_device("pixel-1", "adb:emulator-5554");
        let desk = Arc::new(Desk::new(fleet.clone()));
        let prefs = dir.path().join("prefs.json");
        let (host, token) = serve_fleet(&prefs, dir.path(), desk.clone(), fleet);
        let auth = ("X-Mobile-Token", token.as_str());
        let actor = ("X-Mobile-Actor", "mcp:Claude Code");
        let take = r#"{"target":"pixel-1","owner":"human"}"#;
        assert_eq!(http(&host, "POST", "/control", &[auth], take).0, 200);
        let attach = r#"{"name":"attach_android","arguments":{"target":"pixel-1b","serial":"emulator-5554"}}"#;
        let alias = "pixel-1b uses the same device as pixel-1, which is under manual control in Studio. Retry after the user hands it back.";
        assert_eq!(
            http(&host, "POST", "/call", &[auth, actor], attach),
            (409, alias.into())
        );
        // Studio's own page is not held back, but one device never gets a
        // second name. The refusal comes before adb.
        let taken =
            "emulator-5554 is already attached as pixel-1. Use that target or stop it first";
        assert_eq!(
            http(&host, "POST", "/call", &[auth], attach),
            (400, taken.into())
        );
        let back = r#"{"target":"pixel-1","owner":"agent"}"#;
        assert_eq!(http(&host, "POST", "/control", &[auth], back).0, 200);
        assert_eq!(
            http(&host, "POST", "/call", &[auth, actor], attach),
            (400, taken.into())
        );
        let events = events(&desk);
        let blocked: Vec<&Value> = events.iter().filter(|e| e["blocked"] == true).collect();
        assert_eq!(blocked.len(), 1);
        assert_eq!(
            (&blocked[0]["summary"], &blocked[0]["error"]),
            (&json!("Attach emulator-5554"), &json!(alias))
        );
        drop(busy);
    }

    #[test]
    fn agent_calls_that_waited_for_the_device_respect_a_new_hold() {
        let dir = tempfile::tempdir().unwrap();
        let fleet = Fleet::default();
        let slot = fleet.test_slot("pixel-1");
        // Another call, such as a long install from the page, holds the device.
        let busy = slot.lock().unwrap();
        let desk = desk_of(&["pixel-1"], &[]);
        let (host, token) = serve_studio(dir.path(), desk.clone(), fleet);
        // Sends one request and waits until Studio admitted it. tiny_http
        // can leave a connection unserved when several arrive at once while
        // the others block.
        let admitted = || desk.activity(0, 1)["running"].as_array().unwrap().len();
        let send =
            |path: &'static str, headers: Vec<(&'static str, &'static str)>, body: &'static str| {
                let (host, token) = (host.clone(), token.clone());
                let before = admitted();
                let call = thread::spawn(move || {
                    let mut all = vec![("X-Mobile-Token", token.as_str())];
                    all.extend(headers);
                    http(&host, "POST", path, &all, body)
                });
                eventually("an admitted call", || admitted() > before);
                call
            };
        let agent = ("X-Mobile-Actor", "mcp:Claude Code");
        let tap = send(
            "/call",
            vec![agent],
            r#"{"name":"tap","arguments":{"target":"pixel-1","x":1,"y":2}}"#,
        );
        let matrix = send(
            "/call",
            vec![agent],
            r#"{"name":"run_matrix","arguments":{"targets":["pixel-1"],"steps":[{"name":"type_text","arguments":{"text":"hunter2"}}]}}"#,
        );
        let upload = send("/upload", vec![agent, ("X-Mobile-Target", "pixel-1")], "PK");
        let watch = send(
            "/call",
            vec![agent],
            r#"{"name":"snapshot","arguments":{"target":"pixel-1"}}"#,
        );
        let own = send(
            "/call",
            vec![],
            r#"{"name":"tap","arguments":{"target":"pixel-1","x":3,"y":4}}"#,
        );
        // All five were admitted, and wait for the device, before the person
        // takes over.
        assert_eq!(admitted(), 5);
        desk.control("pixel-1", true).unwrap();
        drop(busy);
        assert_eq!(tap.join().unwrap(), (409, REFUSED.into()));
        assert_eq!(upload.join().unwrap(), (409, REFUSED.into()));
        let (status, body) = matrix.join().unwrap();
        assert_eq!(status, 200, "{body}");
        let reply: Value = serde_json::from_str(&body).unwrap();
        assert_eq!(
            reply["results"],
            json!([{"target": "pixel-1", "ok": false, "completed": 0, "blocked": true, "error": REFUSED}])
        );
        // A read-only call only watches, and Studio's own call acts. Both
        // reach the runner, which has no device.
        for call in [watch, own] {
            let (status, body) = call.join().unwrap();
            assert_eq!(
                (status, body.as_str()),
                (400, "start or attach a device first")
            );
        }
        let feed = desk.activity(0, ACTIVITY_MAX);
        assert!(!feed.to_string().contains("hunter2"));
        assert_eq!(feed["running"], json!([]));
        let events = feed["events"].as_array().unwrap();
        let find = |tool: &str, actor: &str| {
            let found = events
                .iter()
                .find(|e| e["tool"] == tool && e["actor"] == actor);
            found.unwrap_or_else(|| panic!("no {tool} event from {actor}"))
        };
        for tool in ["tap", "install"] {
            let event = find(tool, "mcp:Claude Code");
            assert_eq!(
                (&event["ok"], &event["blocked"], &event["error"]),
                (&json!(false), &json!(true), &json!(REFUSED)),
                "{tool}"
            );
        }
        let event = find("run_matrix", "mcp:Claude Code");
        assert_eq!(
            (event.get("blocked"), &event["error"]),
            (None, &json!("1 of 1 targets failed"))
        );
        let event = find("snapshot", "mcp:Claude Code");
        assert_eq!(
            (event.get("blocked"), &event["read_only"]),
            (None, &json!(true))
        );
        assert!(find("tap", STUDIO).get("blocked").is_none());
    }

    #[test]
    fn agents_only_watch_a_held_device_and_never_wake_it() {
        let desk = desk_with(&["pixel-1"]);
        desk.control("pixel-1", true).unwrap();
        let paused = "pixel-1 is paused under manual control in Studio. Retry after the user resumes it or hands it back.";
        assert_eq!(
            desk.recheck("pixel-1", true, false, &[]).unwrap(),
            Access::Watch
        );
        let refusal = desk.recheck("pixel-1", true, true, &[]).unwrap_err();
        assert!(refusal.is::<Refusal>());
        assert_eq!(refusal.to_string(), paused);
        let refusal = desk.recheck("pixel-1", false, false, &[]).unwrap_err();
        assert_eq!(refusal.to_string(), REFUSED);
        // Targets that are not held act as usual, paused or not.
        assert_eq!(
            desk.recheck("pixel-2", true, true, &[]).unwrap(),
            Access::Act
        );
        // Studio's own page has no gate.
        let snapshot = || Info::new("snapshot", &json!({"target": "pixel-1"}));
        assert!(desk.admit(None, snapshot()).unwrap().gate().is_none());
        // An agent's read-only call is admitted. Its gate refuses it when the
        // device is paused, and the feed shows it as blocked.
        let ticket = desk
            .admit(Some("mcp:Claude Code".into()), snapshot())
            .unwrap();
        let gate = ticket.gate().unwrap();
        assert_eq!(gate("pixel-1", false).unwrap(), Access::Watch);
        let result = ticket.finish(Err(gate("pixel-1", true).unwrap_err()));
        assert!(result.is_err_and(|e| e.is::<Refusal>()));
        let last = events(&desk).pop().unwrap();
        assert_eq!(
            (
                &last["tool"],
                &last["ok"],
                &last["read_only"],
                &last["blocked"],
                &last["error"]
            ),
            (
                &json!("snapshot"),
                &json!(false),
                &json!(true),
                &json!(true),
                &json!(paused)
            )
        );
        // Handed back, the call may wake the device again.
        desk.control("pixel-1", false).unwrap();
        assert_eq!(gate("pixel-1", true).unwrap(), Access::Act);
    }

    #[test]
    fn boot_workers_list_a_boot_as_running_until_its_reply() {
        let dir = tempfile::tempdir().unwrap();
        let fleet = Fleet::default();
        let slot = fleet.test_slot("pixel-2");
        // The boot waits for this runner, so the test can watch it run.
        let busy = slot.lock().unwrap();
        let desk = desk_with(&[]);
        let (host, token) = serve_studio(dir.path(), desk.clone(), fleet);
        let auth = [("X-Mobile-Token", token.as_str())];
        let boot = || {
            let (_, body) = http(&host, "GET", "/host", &auth, "");
            serde_json::from_str::<Value>(&body).unwrap()["boot"].clone()
        };
        // The extra argument fails in the runner, so no emulator starts.
        let start = thread::spawn({
            let (host, token) = (host.clone(), token.clone());
            move || {
                let body = r#"{"name":"start_android","arguments":{"target":"pixel-2","avd":"Pixel","extra":true}}"#;
                http(
                    &host,
                    "POST",
                    "/call",
                    &[("X-Mobile-Token", token.as_str())],
                    body,
                )
            }
        });
        eventually("a running boot", || boot()["running"] == 1);
        let now = boot();
        assert_eq!(
            (&now["running_targets"], &now["queued"]),
            (&json!(["pixel-2"]), &json!([]))
        );
        let running = desk.activity(0, 1)["running"].clone();
        assert_eq!(
            (&running[0]["tool"], &running[0]["target"]),
            (&json!("start_android"), &json!("pixel-2"))
        );
        drop(busy);
        let (status, body) = start.join().unwrap();
        assert_eq!(status, 400);
        assert!(body.starts_with("invalid tool arguments"), "{body}");
        // The boot leaves `running` once its reply has been sent.
        eventually("an idle boot queue", || boot()["running"] == 0);
        let idle = boot();
        assert_eq!(
            (&idle["running_targets"], &idle["queued"]),
            (&json!([]), &json!([]))
        );
        let feed = desk.activity(0, ACTIVITY_MAX);
        assert_eq!(feed["running"], json!([]));
        let events = feed["events"].as_array().unwrap();
        assert_eq!(events.len(), 1);
        assert_eq!(
            (&events[0]["tool"], &events[0]["target"], &events[0]["ok"]),
            (&json!("start_android"), &json!("pixel-2"), &json!(false))
        );
        // A worker stops when the queue closes.
        let (closed, queue) = mpsc::sync_channel::<Booting>(1);
        drop(closed);
        boot_worker(&Mutex::new(queue), &Fleet::default());
    }

    #[test]
    fn prefs_limits_apply_to_the_document_as_get_returns_it() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("studio-prefs.json");
        // 13,000 exponent literals fit as sent, but not as GET returns them.
        let bloated = format!(r#"{{"a":[{}]}}"#, vec!["1e15"; 13_000].join(","));
        assert!(bloated.len() <= PREFS_MAX);
        for method in [Method::Put, Method::Post] {
            let (status, _, message) = call_prefs(method, bloated.as_bytes(), &path);
            assert_eq!(
                (status, message.as_str()),
                (400, "preferences exceed 64 KiB")
            );
        }
        assert!(
            !path.exists(),
            "a rejected update must not create the store"
        );
        // PUT stores the document as GET returns it, byte for byte.
        let doc = r#"{ "theme": "dark",
                       "n": 1e15, "m": [1E2, 2.50], "names": {"avd:Pixel_8": "Pixel ✓"} }"#;
        assert_eq!(call_prefs(Method::Put, doc.as_bytes(), &path).0, 200);
        let saved = std::fs::read_to_string(&path).unwrap();
        assert_eq!(
            saved,
            r#"{"m":[100.0,2.5],"n":1000000000000000.0,"names":{"avd:Pixel_8":"Pixel ✓"},"theme":"dark"}"#
        );
        assert_eq!(call_prefs(Method::Get, b"", &path).2, saved);
        // A store an older binary wrote as sent is unusable, and PATCH
        // replaces it, so PATCH never fails on a store that PUT accepted.
        std::fs::write(&path, &bloated).unwrap();
        assert_eq!(stored(&path), json!({}));
        assert_eq!(
            patch(&path, json!({"theme": "dark"})),
            json!({"theme": "dark"})
        );
    }

    #[test]
    fn prefs_never_store_the_session_token() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("studio-prefs.json");
        let doc = json!({"theme": "dark", "names": {"adb:emulator-5554": "Pixel"}});
        let body = doc.to_string();
        assert_eq!(call_prefs(Method::Put, body.as_bytes(), &path).0, 200);
        let url = format!("http://127.0.0.1:4100/#{PREFS_TOKEN}");
        let steps = json!([{"name": "type_text", "arguments": {"text": PREFS_TOKEN}}]);
        for update in [
            json!({"test": {"steps": steps}}),
            json!({"names": {PREFS_TOKEN: "x"}}),
            json!({"agent": url}),
            json!({"note": format!("see {}", PREFS_TOKEN.to_ascii_uppercase())}),
        ] {
            for method in [Method::Put, Method::Post, Method::Patch] {
                let body = update.to_string();
                let (status, mime, message) = call_prefs(method, body.as_bytes(), &path);
                assert_eq!(
                    (status, mime, message.as_str()),
                    (400, TEXT, "preferences must not contain the session token"),
                    "{update}"
                );
            }
        }
        assert_eq!(stored(&path), doc, "the store is unchanged");
        // Other long hex text, such as a udid, is kept.
        let other = json!({"names": {"udid:00008110": "A"}, "hash": "f".repeat(48)});
        assert_eq!(patch(&path, other)["hash"], "f".repeat(48));
        assert!(!holds_token(&json!({"a": ""}), ""));
        // Re-review F03: part of the token is refused too. A Studio URL cut
        // to a 60-character device name keeps 36 of its 48 characters.
        let clipped: String = url.chars().take(60).collect();
        let piece = &PREFS_TOKEN[20..36];
        for update in [
            json!({"names": {"adb:emulator-5556": clipped}}),
            json!({"names": {"x": format!("pre {} post", piece.to_ascii_uppercase())}}),
            json!({"names": {piece: "x"}}),
        ] {
            let (status, _, message) =
                call_prefs(Method::Patch, update.to_string().as_bytes(), &path);
            assert_eq!(
                (status, message.as_str()),
                (400, "preferences must not contain the session token"),
                "{update}"
            );
        }
        // 15 characters of it are ordinary text.
        let short = json!({"names": {"y": &PREFS_TOKEN[20..35]}});
        assert_eq!(patch(&path, short)["names"]["y"], &PREFS_TOKEN[20..35]);
    }

    #[test]
    fn prefs_patches_wait_for_other_studio_processes() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("studio-prefs.json");
        assert_eq!(
            call_prefs(Method::Put, br#"{"theme":"dark"}"#, &path).0,
            200
        );
        // Another Studio process on the same home holds the lock file, which
        // the lock of this process does not cover.
        let other = std::fs::OpenOptions::new()
            .read(true)
            .write(true)
            .open(lock_path(&path))
            .unwrap();
        other.lock().unwrap();
        let (finished, done) = mpsc::channel();
        let patcher = thread::spawn({
            let path = path.clone();
            move || {
                let reply = call_prefs(Method::Patch, br#"{"layout":"grid"}"#, &path);
                finished.send(()).unwrap();
                reply
            }
        });
        assert!(
            done.recv_timeout(Duration::from_millis(300)).is_err(),
            "the patch waits for the other process"
        );
        // The other process replaces the store meanwhile, then unlocks.
        write_store(&path, br#"{"theme":"dark","names":{"a":"b"}}"#).unwrap();
        other.unlock().unwrap();
        let (status, _, message) = patcher.join().unwrap();
        assert_eq!(status, 200, "{message}");
        assert_eq!(
            stored(&path),
            json!({"theme": "dark", "names": {"a": "b"}, "layout": "grid"})
        );
    }

    #[test]
    fn prefs_requests_never_wait_long_for_a_stalled_process() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("studio-prefs.json");
        assert_eq!(
            call_prefs(Method::Put, br#"{"theme":"dark"}"#, &path).0,
            200
        );
        // Another Studio process holds the lock file and stalls.
        let other = std::fs::OpenOptions::new()
            .read(true)
            .write(true)
            .open(lock_path(&path))
            .unwrap();
        other.lock().unwrap();
        let timed = |method: Method, body: &[u8]| {
            let started = Instant::now();
            let reply = call_prefs(method, body, &path);
            let waited = started.elapsed();
            assert!(
                waited >= PREFS_WAIT && waited < PREFS_WAIT * 3,
                "{waited:?}"
            );
            reply
        };
        let busy = (503, TEXT, PREFS_BUSY.to_owned());
        thread::scope(|scope| {
            let waiting = scope.spawn(|| timed(Method::Patch, br#"{"layout":"grid"}"#));
            // The wait holds no lock of this process: another store is free.
            thread::sleep(Duration::from_millis(200));
            let elsewhere = dir.path().join("other-prefs.json");
            let started = Instant::now();
            assert_eq!(patch(&elsewhere, json!({"a": 1})), json!({"a": 1}));
            assert!(started.elapsed() < PREFS_WAIT / 2);
            assert_eq!(waiting.join().unwrap(), busy);
        });
        assert_eq!(timed(Method::Put, br#"{"layout":"grid"}"#), busy);
        // A read gets the store as it is: it is replaced by a rename.
        let read = timed(Method::Get, b"");
        assert_eq!((read.0, read.2.as_str()), (200, r#"{"theme":"dark"}"#));
        other.unlock().unwrap();
        assert_eq!(
            patch(&path, json!({"layout": "grid"})),
            json!({"theme": "dark", "layout": "grid"})
        );
    }

    #[test]
    fn prefs_fall_back_to_the_process_lock_where_files_cannot_be_locked() {
        static WAITERS: AtomicUsize = AtomicUsize::new(0);
        let soon = || Instant::now() + Duration::from_millis(100);
        // ENOLCK on NFS without a lock daemon, or a file system that rejects
        // flock or LockFileEx: saves go on under this process's lock alone.
        for error in [
            std::io::Error::from(ErrorKind::Unsupported),
            std::io::Error::other("no locks available"),
        ] {
            let held = lock_within(soon(), &WAITERS, move || Err::<(), _>(error));
            assert!(matches!(held, Ok(None)));
        }
        assert!(matches!(
            lock_within(soon(), &WAITERS, || Ok(7)),
            Ok(Some(7))
        ));
        // A lock that comes too late is released as soon as it is taken.
        let (taken, released) = mpsc::channel();
        struct Held(mpsc::Sender<()>);
        impl Drop for Held {
            fn drop(&mut self) {
                let _ = self.0.send(());
            }
        }
        let started = Instant::now();
        let late = lock_within(soon(), &WAITERS, move || {
            thread::sleep(Duration::from_millis(400));
            Ok(Held(taken))
        });
        assert!(matches!(late, Err(Busy)));
        let waited = started.elapsed();
        assert!(waited >= Duration::from_millis(100) && waited < Duration::from_millis(400));
        released.recv_timeout(Duration::from_secs(5)).unwrap();
        // A process that never releases the lock cannot pile up threads: with
        // `PREFS_STALLED_MAX` waits that gave up still hanging, the next
        // request is busy at once and nothing more is started.
        static STALLED: AtomicUsize = AtomicUsize::new(0);
        let (release, stalled) = mpsc::channel::<()>();
        let stalled = Arc::new(Mutex::new(stalled));
        for _ in 0..PREFS_STALLED_MAX {
            let stalled = Arc::clone(&stalled);
            let wait = lock_within(soon(), &STALLED, move || {
                let _ = stalled.lock().unwrap().recv();
                Ok(())
            });
            assert!(matches!(wait, Err(Busy)));
        }
        let started = Instant::now();
        let ran = Arc::new(AtomicUsize::new(0));
        let counted = Arc::clone(&ran);
        let refused = lock_within(soon(), &STALLED, move || {
            counted.fetch_add(1, Ordering::SeqCst);
            Ok(())
        });
        assert!(matches!(refused, Err(Busy)));
        assert!(started.elapsed() < Duration::from_millis(50));
        // Once the other process lets go, the waits end and locking works again.
        drop(release);
        let deadline = Instant::now() + Duration::from_secs(5);
        while STALLED.load(Ordering::SeqCst) > 0 && Instant::now() < deadline {
            thread::sleep(Duration::from_millis(10));
        }
        assert_eq!(STALLED.load(Ordering::SeqCst), 0);
        assert!(matches!(
            lock_within(soon(), &STALLED, || Ok(1)),
            Ok(Some(1))
        ));
        assert_eq!(ran.load(Ordering::SeqCst), 0);
        // The real thing: a full patch where locking works is covered by
        // every other prefs test.
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("studio-prefs.json");
        let lock = lock_store(&path, false).unwrap();
        assert!(lock._file.is_some(), "this file system locks files");
    }

    #[test]
    fn every_reply_carries_the_page_policy_and_frame_ancestors() {
        let page = std::str::from_utf8(PAGE).unwrap();
        let meta = meta_csp(page).expect("the page has a CSP meta tag");
        assert!(meta.starts_with("default-src 'none'"), "{meta}");
        assert!(!meta.ends_with(';') && meta.is_ascii());
        assert_eq!(studio_csp(), format!("{meta}; frame-ancestors 'none'"));
        // A header value is printable ASCII: no CR or LF can split the reply.
        let printable = |text: &str| text.bytes().all(|b| (0x20..=0x7e).contains(&b));
        assert!(printable(studio_csp()), "{}", studio_csp());
        let tag = r#"<meta charset="utf-8"><META HTTP-EQUIV="Content-Security-Policy" CONTENT=" default-src 'none'; img-src data:; ">"#;
        assert_eq!(meta_csp(tag), Some("default-src 'none'; img-src data:"));
        assert_eq!(meta_csp(r#"<meta name="viewport" content="x">"#), None);
        assert_eq!(meta_csp("<meta"), None);
        // A policy wrapped over several lines is sent on one line.
        let wrapped = "<meta http-equiv=\"Content-Security-Policy\" content=\"default-src 'none';\r\n  img-src data:;\n\tfont-src data:\">";
        let header = header_policy(meta_csp(wrapped));
        assert_eq!(
            header,
            "default-src 'none'; img-src data:; font-src data:; frame-ancestors 'none'"
        );
        // Anything else that is not printable ASCII falls back to nothing.
        let none = "default-src 'none'; frame-ancestors 'none'";
        for bad in [
            "default-src 'none'; img-src d\u{e4}ta:",
            "default-src\u{7} 'none'",
            "",
        ] {
            assert_eq!(header_policy(Some(bad)), none, "{bad:?}");
            assert!(printable(&header_policy(Some(bad))));
        }
        assert_eq!(header_policy(None), none);
        let dir = tempfile::tempdir().unwrap();
        let (host, token) = serve_routes(&dir.path().join("p.json"), &dir.path().join("r"));
        let auth = ("X-Mobile-Token", token.as_str());
        for (path, headers) in [
            ("/", vec![]),
            ("/activity", vec![auth]),
            ("/prefs", vec![]),
            ("/nothing", vec![auth]),
        ] {
            let mut req = ureq::get(&format!("http://{host}{path}"));
            for (k, v) in headers {
                req = req.set(k, v);
            }
            let res = match req.call() {
                Ok(res) | Err(ureq::Error::Status(_, res)) => res,
                Err(e) => panic!("{e}"),
            };
            assert_eq!(
                res.header("Content-Security-Policy"),
                Some(studio_csp()),
                "{path}"
            );
        }
    }

    #[test]
    fn upload_targets_are_decoded_exactly() {
        let decode = |encoded: &str| upload_target(Some(encoded), Some("main"));
        assert_eq!(decode("%20pixel-1"), Ok(" pixel-1".into()));
        assert_eq!(decode("Pixel%20%E2%9C%93"), Ok("Pixel ✓".into()));
        assert_eq!(decode("a+b%2fc"), Ok("a+b/c".into()));
        assert_eq!(decode(""), Ok(String::new()));
        for bad in ["%G1", "%FF", "%2", "%", "%%41", "%e2%9c"] {
            assert_eq!(decode(bad), Err("invalid X-Mobile-Target-Uri"), "{bad}");
        }
        // Clients that only send the plain header keep working.
        assert_eq!(upload_target(None, Some(" raw ")), Ok(" raw ".into()));
        assert_eq!(upload_target(None, None), Ok("main".into()));
    }

    #[test]
    fn uploads_go_to_the_target_named_exactly() {
        let dir = tempfile::tempdir().unwrap();
        let fleet = Fleet::default();
        let _slot = fleet.test_slot("pixel-1");
        let desk = Arc::new(Desk::new(fleet.clone()));
        let (host, token) = serve_studio(dir.path(), desk.clone(), fleet);
        let upload = |headers: &[(&str, &str)]| {
            let mut all = vec![("X-Mobile-Token", token.as_str())];
            all.extend_from_slice(headers);
            http(&host, "POST", "/upload", &all, "PK")
        };
        // A name with a leading space never reaches pixel-1.
        let spaced = [
            ("X-Mobile-Target-Uri", "%20pixel-1"),
            ("X-Mobile-Target", "pixel-1"),
        ];
        assert_eq!(
            upload(&spaced),
            (400, r#"target " pixel-1" has no session"#.into())
        );
        assert_eq!(
            upload(&[("X-Mobile-Target-Uri", "Pixel%20%E2%9C%93")]),
            (400, r#"target "Pixel ✓" has no session"#.into())
        );
        assert_eq!(
            upload(&[("X-Mobile-Target-Uri", "pixel%2")]),
            (400, "invalid X-Mobile-Target-Uri".into())
        );
        // Without the encoded header, the plain one applies as before.
        assert_eq!(
            upload(&[("X-Mobile-Target", "pixel-1")]),
            (400, "start or attach a device first".into())
        );
        let targets: Vec<Value> = events(&desk).iter().map(|e| e["target"].clone()).collect();
        assert_eq!(
            targets,
            [json!(" pixel-1"), json!("Pixel ✓"), json!("pixel-1")]
        );
    }

    #[test]
    fn waiting_calls_never_hold_the_http_workers() {
        let dir = tempfile::tempdir().unwrap();
        let fleet = Fleet::default();
        let slot = fleet.test_slot("pixel-1");
        // Every call on pixel-1 waits for this runner.
        let busy = slot.lock().unwrap();
        let desk = desk_of(&["pixel-1"], &[]);
        let (host, token) = serve_studio(dir.path(), desk.clone(), fleet);
        let admitted = || desk.activity(0, 1)["running"].as_array().unwrap().len();
        let calls: Vec<_> = (0..HTTP_WORKERS + 2)
            .map(|x| {
                let (host, token) = (host.clone(), token.clone());
                let before = admitted();
                let call = thread::spawn(move || {
                    let body = format!(
                        r#"{{"name":"tap","arguments":{{"target":"pixel-1","x":{x},"y":1}}}}"#
                    );
                    let headers = [
                        ("X-Mobile-Token", token.as_str()),
                        ("X-Mobile-Actor", "mcp:Claude Code"),
                    ];
                    http(&host, "POST", "/call", &headers, &body)
                });
                eventually("an admitted call", || admitted() > before);
                call
            })
            .collect();
        // More calls wait than there are HTTP workers. The page still gets
        // its feed, its status and manual control at once.
        let auth = [("X-Mobile-Token", token.as_str())];
        let quick = |method: &str, path: &str, body: &str| {
            let started = Instant::now();
            let (status, reply) = http(&host, method, path, &auth, body);
            let waited = started.elapsed();
            assert!(
                waited < Duration::from_secs(2),
                "{method} {path} took {waited:?}"
            );
            (status, reply)
        };
        assert_eq!(quick("GET", "/activity", "").0, 200);
        assert_eq!(quick("GET", "/control", "").0, 200);
        assert_eq!(quick("GET", "/matrix-status", "").0, 200);
        let take = r#"{"target":"pixel-1","owner":"human"}"#;
        assert_eq!(quick("POST", "/control", take).0, 200);
        let back = r#"{"target":"pixel-1","owner":"agent"}"#;
        assert_eq!(quick("POST", "/control", back).0, 200);
        drop(busy);
        for call in calls {
            assert_eq!(
                call.join().unwrap(),
                (400, "start or attach a device first".into())
            );
        }
        eventually("every call left running", || admitted() == 0);
        assert_eq!(desk.calls.load(Ordering::Acquire), 0);
        // Past `CALLS_MAX` running calls, a call is refused at once.
        let running: Vec<CallSlot> = (0..CALLS_MAX)
            .map(|_| CallSlot::take(&desk).unwrap())
            .collect();
        assert!(CallSlot::take(&desk).is_none());
        let headers = [auth[0], ("X-Mobile-Actor", "mcp:Claude Code")];
        let tap = r#"{"name":"tap","arguments":{"target":"pixel-1","x":1,"y":1}}"#;
        assert_eq!(
            http(&host, "POST", "/call", &headers, tap),
            (503, "Studio is busy, retry later".into())
        );
        drop(running);
        assert_eq!(desk.calls.load(Ordering::Acquire), 0);
        let last = events(&desk).pop().unwrap();
        assert_eq!(
            (&last["ok"], &last["error"]),
            (&json!(false), &json!("Studio is busy, retry later"))
        );
        assert_eq!(desk.activity(0, 1)["running"], json!([]));
    }

    /// An error message of `size` bytes, written 1 KiB at a time, that
    /// counts the bytes it was allowed to write.
    #[derive(Debug)]
    struct Huge {
        size: usize,
        written: Arc<AtomicUsize>,
    }

    impl std::fmt::Display for Huge {
        fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            let chunk = "x".repeat(1024);
            let mut left = self.size;
            while left > 0 {
                let n = left.min(chunk.len());
                f.write_str(&chunk[..n])?;
                self.written.fetch_add(n, Ordering::Relaxed);
                left -= n;
            }
            Ok(())
        }
    }

    impl std::error::Error for Huge {}

    /// An error that must never be formatted.
    #[derive(Debug)]
    struct Unformattable;

    impl std::fmt::Display for Unformattable {
        fn fmt(&self, _: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            panic!("this error must never be formatted")
        }
    }

    impl std::error::Error for Unformattable {}

    #[test]
    fn activity_errors_format_only_the_start_of_a_message() {
        let written = Arc::new(AtomicUsize::new(0));
        let huge = Huge {
            size: 1 << 30,
            written: written.clone(),
        };
        let info = Info::new("install", &json!({"target": "pixel-1"}));
        let error = anyhow::Error::new(huge).context("install failed");
        let (ok, message) = outcome(&info, &Err(error));
        let message = message.unwrap();
        assert!(!ok);
        assert!(
            written.load(Ordering::Relaxed) <= ERROR_INPUT_MAX,
            "formatted the whole error"
        );
        assert!(message.starts_with("install failed: xxx"), "{message}");
        assert_eq!(message.chars().count(), ERROR_MAX);
        // A multi-byte character at the cut is never split.
        let mut bounded = Bounded("a".repeat(ERROR_INPUT_MAX - 1));
        assert!(std::fmt::Write::write_str(&mut bounded, "é").is_err());
        assert_eq!(bounded.0.len(), ERROR_INPUT_MAX - 1);
        // A typing error is never formatted at all.
        let typed = Info::new("type_text", &json!({"text": "hunter2"}));
        assert_eq!(
            outcome(&typed, &Err(anyhow::Error::new(Unformattable))),
            (false, Some(TYPING_FAILED.into()))
        );
    }

    #[test]
    fn a_hold_ends_with_its_session_even_when_the_name_comes_back() {
        let fleet = Fleet::default();
        let desk = Arc::new(Desk::new(fleet.clone()));
        let attached = || {
            let device = crate::android::Android::test("emulator-5554", false, None);
            crate::actions::Runner::test_android(device)
        };
        let agent = Some("mcp:Claude Code");
        let tap = || json!({"target": "pixel-1", "x": 1, "y": 2});
        let stop = || json!({"target": "pixel-1"});
        fleet.test_runner("pixel-1", attached());
        desk.control("pixel-1", true).unwrap();
        assert_eq!(
            record(&desk, agent, "tap", tap(), done()),
            Err(REFUSED.into())
        );
        // Studio stops the device. Its hold ends with the call, before a new
        // session can take the name: read without `held()` or `activity()`,
        // which prune by themselves.
        let stopped = fleet.call("stop", stop());
        assert!(record(&desk, None, "stop", stop(), stopped).is_ok());
        {
            let board = desk.board();
            assert!(board.holds.is_empty(), "released at the end of the call");
            let last = board.events.back().unwrap();
            assert_eq!(last.summary, "Released pixel-1 because its session ended");
        }
        assert_eq!(desk.held(), json!({"held": []}));
        fleet.test_runner("pixel-1", attached());
        assert!(record(&desk, agent, "tap", tap(), done()).is_ok());
        // A session that ends outside Studio, followed by a new one under the
        // same name before Studio looks, ends the hold too.
        desk.control("pixel-1", true).unwrap();
        fleet.call("stop", stop()).unwrap();
        fleet.test_runner("pixel-1", attached());
        assert!(record(&desk, agent, "tap", tap(), done()).is_ok());
        let summaries = summaries(&desk);
        let released = "Released pixel-1 because its session ended";
        assert_eq!(summaries.iter().filter(|s| *s == released).count(), 2);
        // A hold on a session that goes on stays.
        desk.control("pixel-1", true).unwrap();
        assert!(fleet.call("pause_vphone", stop()).is_err());
        assert_eq!(desk.held()["held"].as_array().unwrap().len(), 1);
        assert_eq!(
            record(&desk, agent, "tap", tap(), done()),
            Err(REFUSED.into())
        );
    }

    #[test]
    fn a_session_whose_emulator_exited_ends_in_the_feed_when_a_start_takes_its_port() {
        let fleet = Fleet::default();
        let desk = Arc::new(Desk::new(fleet.clone()));
        // pixel-1's emulator, on port 5554, exited. The person had taken it over.
        fleet.test_runner("pixel-1", Fleet::test_android("emulator-5554", false, true));
        fleet.test_device("pixel-1", "adb:emulator-5554");
        desk.control("pixel-1", true).unwrap();
        // pixel-2's start reserves port 5554 for its new emulator.
        let slot = fleet.test_slot("pixel-2");
        let booting = slot.lock().unwrap();
        fleet.test_reserve("pixel-2", "adb:emulator-5554").unwrap();
        drop(booting);
        let start = json!({"target": "pixel-2", "avd": "Pixel_9"});
        record(&desk, None, "start_android", start, done()).unwrap();
        let tail: Vec<(String, String)> = events(&desk)
            .iter()
            .map(|e| {
                (
                    e["tool"].as_str().unwrap().into(),
                    e["summary"].as_str().unwrap().into(),
                )
            })
            .collect();
        assert_eq!(
            tail[1..],
            [
                (
                    "control".into(),
                    "Ended pixel-1 because its emulator exited".into()
                ),
                ("start_android".into(), "Start Android Pixel_9".into()),
                (
                    "control".into(),
                    "Released pixel-1 because its session ended".into()
                ),
            ]
        );
        assert_eq!(desk.held(), json!({"held": []}));
        assert!(!fleet.has_session("pixel-1"));
    }

    #[test]
    fn an_attach_that_waited_respects_a_hold_on_its_device() {
        let dir = tempfile::tempdir().unwrap();
        let fleet = Fleet::default();
        let held = fleet.test_slot("pixel-1");
        let held_busy = held.lock().unwrap();
        fleet.test_device("pixel-1", "adb:emulator-5554");
        // pixel-1b is busy too, so the attach waits for its runner.
        let waiting = fleet.test_slot("pixel-1b");
        let busy = waiting.lock().unwrap();
        let desk = Arc::new(Desk::new(fleet.clone()));
        let (host, token) = serve_studio(dir.path(), desk.clone(), fleet.clone());
        let admitted = || desk.activity(0, 1)["running"].as_array().unwrap().len();
        let attach = thread::spawn(move || {
            let body = r#"{"name":"attach_android","arguments":{"target":"pixel-1b","serial":"emulator-5554"}}"#;
            let headers = [
                ("X-Mobile-Token", token.as_str()),
                ("X-Mobile-Actor", "mcp:Claude Code"),
            ];
            http(&host, "POST", "/call", &headers, body)
        });
        eventually("the attach is admitted", || admitted() == 1);
        // The person takes the device over while the attach waits.
        desk.control("pixel-1", true).unwrap();
        drop(busy);
        let alias = "pixel-1b uses the same device as pixel-1, which is under manual control in Studio. Retry after the user hands it back.";
        assert_eq!(attach.join().unwrap(), (409, alias.into()));
        let last = events(&desk).pop().unwrap();
        assert_eq!(
            (&last["tool"], &last["blocked"], &last["error"]),
            (&json!("attach_android"), &json!(true), &json!(alias))
        );
        assert!(fleet.devices("pixel-1b").is_empty());
        drop(held_busy);
    }

    #[test]
    fn manual_control_covers_a_vphone_under_its_guest_channel() {
        let fleet = Fleet::default();
        let slot = fleet.test_slot("vp-a");
        let busy = slot.lock().unwrap();
        let attach = |endpoint: &str, control: &str| json!({"target": "vp-b", "endpoint": endpoint, "control": control});
        let first = attach("tcp:127.0.0.1:5000", "tcp:127.0.0.1:5001");
        for device in crate::fleet::requested_devices("attach_vphone", &first) {
            fleet.test_device("vp-a", &device);
        }
        let desk = Arc::new(Desk::new(fleet));
        desk.control("vp-a", true).unwrap();
        let agent = Some("mcp:Claude Code");
        let alias = "vp-b uses the same device as vp-a, which is under manual control in Studio. Retry after the user hands it back.";
        // Another QMP endpoint with the same guest channel, however written.
        for control in ["tcp:127.0.0.1:5001", " tcp:127.0.0.1:05001"] {
            let other = attach("tcp:127.0.0.1:6000", control);
            assert_eq!(
                record(&desk, agent, "attach_vphone", other, done()),
                Err(alias.into()),
                "{control}"
            );
        }
        // Another guest channel is another device.
        let other = attach("tcp:127.0.0.1:6000", "tcp:127.0.0.1:6001");
        assert!(record(&desk, agent, "attach_vphone", other, done()).is_ok());
        drop(busy);
    }

    /// The access list of `path`, as SDDL (`D:<flags>(<ace>)...`).
    #[cfg(windows)]
    fn file_dacl(path: &Path) -> String {
        use std::os::windows::ffi::OsStrExt;
        use windows_sys::Win32::Foundation::LocalFree;
        use windows_sys::Win32::Security::Authorization::{
            ConvertSecurityDescriptorToStringSecurityDescriptorW, GetNamedSecurityInfoW,
            SDDL_REVISION_1, SE_FILE_OBJECT,
        };
        use windows_sys::Win32::Security::DACL_SECURITY_INFORMATION;
        let name: Vec<u16> = path.as_os_str().encode_wide().chain([0]).collect();
        let mut descriptor = std::ptr::null_mut();
        let null = std::ptr::null_mut();
        // SAFETY: `name` is NUL-terminated; `descriptor` is freed below.
        let status = unsafe {
            GetNamedSecurityInfoW(
                name.as_ptr(),
                SE_FILE_OBJECT,
                DACL_SECURITY_INFORMATION,
                null,
                null,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                &mut descriptor,
            )
        };
        assert_eq!(status, 0, "GetNamedSecurityInfoW");
        let mut text = std::ptr::null_mut();
        // SAFETY: `descriptor` is valid; `text` is freed below.
        let ok = unsafe {
            ConvertSecurityDescriptorToStringSecurityDescriptorW(
                descriptor,
                SDDL_REVISION_1,
                DACL_SECURITY_INFORMATION,
                &mut text,
                std::ptr::null_mut(),
            )
        };
        assert_ne!(
            ok, 0,
            "ConvertSecurityDescriptorToStringSecurityDescriptorW"
        );
        // SAFETY: `text` is NUL-terminated, and both were allocated above.
        unsafe {
            let len = (0..).take_while(|&i| *text.add(i) != 0).count();
            let sddl = String::from_utf16_lossy(std::slice::from_raw_parts(text, len));
            LocalFree(text.cast());
            LocalFree(descriptor);
            sddl
        }
    }

    #[test]
    fn the_studio_link_file_is_private_and_replaces_what_was_there() {
        let dir = tempfile::tempdir().unwrap();
        let home = dir.path().join("runner home");
        let name = link_name("127.0.0.1:4100");
        let path = home.join(&name);
        let url = format!("http://127.0.0.1:4100/#{PREFS_TOKEN}");
        // A missing home is created, and a stale link from a crash is replaced.
        save_link(&path, "http://127.0.0.1:4100/#stale").unwrap();
        save_link(&path, &url).unwrap();
        assert_eq!(std::fs::read_to_string(&path).unwrap(), format!("{url}\n"));
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(&path).unwrap().permissions().mode();
            assert_eq!(mode & 0o777, 0o600);
        }
        // Only this user, whatever the folder allows: a protected access
        // list with one entry, kept by the rename. The entry is compared as
        // the system writes it back: the built-in Administrator (RID 500, as
        // on GitHub's Windows runners) comes back as `LA`, not as its SID.
        #[cfg(windows)]
        {
            let entries = |sddl: &str| {
                sddl.strip_prefix("D:")
                    .and_then(|rest| rest.split_once('('))
                    .map(|(flags, aces)| (flags.to_owned(), aces.to_owned()))
                    .unwrap_or_else(|| panic!("unexpected access list {sddl}"))
            };
            let dacl = file_dacl(&path);
            let want = private_sddl()
                .and_then(|sddl| with_descriptor(&sddl, dacl_sddl)?)
                .unwrap();
            let (flags, aces) = entries(&dacl);
            assert!(flags.contains('P'), "{dacl} is not protected");
            assert_eq!(aces, entries(&want).1, "{dacl}");
            assert!(!aces.contains(")("), "{dacl} has more than one entry");
        }
        // The check that runs before the link is written passes on it, and
        // refuses a file that others could open: here one made the usual
        // way, which takes its folder's access list (Windows) or mode 0644.
        assert_eq!(verify_private(&std::fs::File::open(&path).unwrap()), Ok(()));
        let open = dir.path().join("open.txt");
        let file = std::fs::File::create(&open).unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&open, std::fs::Permissions::from_mode(0o644)).unwrap();
        }
        let refused = verify_private(&file).unwrap_err();
        #[cfg(unix)]
        assert_eq!(refused, "its file system gives it mode 644");
        #[cfg(windows)]
        assert!(refused.starts_with("its access list is D:"), "{refused}");
        drop(file);
        std::fs::remove_file(&open).unwrap();
        let names = || -> Vec<String> {
            let entries = std::fs::read_dir(&home).unwrap();
            entries
                .map(|e| e.unwrap().file_name().into_string().unwrap())
                .collect()
        };
        assert_eq!(names(), [name.as_str()], "no temporary file is left");

        // A symbolic link in its place is replaced, not written through.
        // Windows needs Developer Mode or an administrator to create one.
        let target = dir.path().join("target.txt");
        std::fs::write(&target, "keep").unwrap();
        std::fs::remove_file(&path).unwrap();
        #[cfg(unix)]
        let linked = std::os::unix::fs::symlink(&target, &path).is_ok();
        #[cfg(windows)]
        let linked = std::os::windows::fs::symlink_file(&target, &path).is_ok();
        assert!(linked || cfg!(windows));
        if linked {
            save_link(&path, &url).unwrap();
            assert_eq!(std::fs::read_to_string(&target).unwrap(), "keep");
            assert!(std::fs::symlink_metadata(&path).unwrap().is_file());
            assert_eq!(std::fs::read_to_string(&path).unwrap(), format!("{url}\n"));
            assert_eq!(names(), [name.as_str()]);
        }
    }

    #[test]
    fn the_studio_link_file_is_removed_only_while_it_holds_this_studio() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(link_name("127.0.0.1:4100"));
        let ours = format!("http://127.0.0.1:4100/#{PREFS_TOKEN}");
        let theirs = format!("http://127.0.0.1:4100/#{}", "cd".repeat(24));
        remove_link(&path, &ours);
        // A later Studio on the same port, after this one ended, saved its
        // link there.
        save_link(&path, &theirs).unwrap();
        remove_link(&path, &ours);
        assert_eq!(
            std::fs::read_to_string(&path).unwrap(),
            format!("{theirs}\n")
        );
        // The same link with more after it is not this Studio's either.
        std::fs::write(&path, format!("{ours}\n\n")).unwrap();
        remove_link(&path, &ours);
        assert!(path.is_file());
        std::fs::remove_file(&path).unwrap();

        let mut saved = SavedLink {
            link: None,
            closed: false,
        };
        saved.save(&path, &ours).unwrap().unwrap();
        assert!(path.is_file());
        saved.forget();
        assert!(!path.exists());
        // Once Studio is closing (Ctrl+C came first), nothing is saved, as
        // nothing would remove it. Exit after Ctrl+C forgets a second time.
        assert!(saved.save(&path, &ours).is_none());
        assert!(!path.exists());
        saved.forget();
    }

    #[test]
    fn link_files_are_named_by_port_and_only_dead_studios_files_are_pruned() {
        assert_eq!(link_name("127.0.0.1:4100"), "studio-url-4100.txt");
        assert_eq!(link_port("studio-url-4100.txt"), Some(4100));
        for name in [
            "studio-url.txt",
            "studio-url-.txt",
            "studio-url-+4100.txt",
            "studio-url-04100.txt",
            "studio-url-0.txt",
            "studio-url-70000.txt",
            "studio-url-4100.txt.bak",
            ".studio-url-4100.txt",
            "studio-prefs.json",
        ] {
            assert_eq!(link_port(name), None, "{name}");
        }
        let token = "ab".repeat(24);
        let url = |port: u16| format!("http://127.0.0.1:{port}/#{token}");
        let link = |port: u16| format!("{}\n", url(port));
        assert!(is_link_for(&link(4100), 4100));
        for text in [
            link(4101),
            link(4100).trim_end().to_owned(),
            format!("{}\n", link(4100)),
            link(4100).to_uppercase().replace("HTTP", "http"),
            format!("http://127.0.0.1:4100/#{}\n", "ab".repeat(23)),
            "notes\n".to_owned(),
        ] {
            assert!(!is_link_for(&text, 4100), "{text}");
        }

        // Each port stays bound until its file is checked, so no other test
        // takes it meanwhile; `busy` stands for a Studio still listening.
        let dir = tempfile::tempdir().unwrap();
        let bind = || std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = |listener: &std::net::TcpListener| listener.local_addr().unwrap().port();
        let (own_port, busy) = (bind(), bind());
        let freed: Vec<_> = (0..4).map(|_| bind()).collect();
        let file = |port: u16| dir.path().join(link_name(&format!("127.0.0.1:{port}")));
        let own = file(port(&own_port));
        let alive = file(port(&busy));
        let [dead, locked, notes, folder] = [0, 1, 2, 3].map(|n| file(port(&freed[n])));
        for path in [&own, &alive, &dead, &locked] {
            let port = link_port(&path.file_name().unwrap().to_string_lossy()).unwrap();
            std::fs::write(path, link(port)).unwrap();
        }
        std::fs::write(&notes, "notes\n").unwrap();
        std::fs::create_dir(&folder).unwrap();
        std::fs::write(dir.path().join("studio-url.txt"), "other").unwrap();
        std::fs::write(dir.path().join("studio-prefs.json"), "{}").unwrap();
        // A Studio in another container, or on another computer that shares
        // this folder, holds the lock of its file, and its port is free here.
        let elsewhere = std::fs::File::open(&locked).unwrap();
        elsewhere.lock_shared().unwrap();
        drop(freed);
        prune_links(dir.path(), &own);
        // Only the file of a dead Studio goes: unlocked, its port free, and
        // holding a Studio link for it.
        assert!(!dead.exists());
        for kept in [&own, &alive, &locked, &notes] {
            assert!(kept.is_file(), "{}", kept.display());
        }
        assert!(folder.is_dir());
        assert!(dir.path().join("studio-url.txt").is_file());
        assert!(dir.path().join("studio-prefs.json").is_file());
        // Once those Studios end, their files go too; this Studio's own file
        // never does.
        drop((elsewhere, busy));
        prune_links(dir.path(), &own);
        assert!(!alive.exists() && !locked.exists());
        assert!(own.is_file() && notes.is_file());
        drop(own_port);

        // A Studio's own file is locked while it runs, and so never pruned.
        let held = bind();
        let path = file(port(&held));
        let saved = save_link(&path, &url(port(&held))).unwrap();
        drop(held);
        prune_links(dir.path(), &own);
        assert!(path.is_file());
        drop(saved);
        prune_links(dir.path(), &own);
        assert!(!path.exists());
    }

    #[test]
    fn the_studio_link_notice_names_the_address_and_ends_with_the_file() {
        let path = Path::new("/home/someone/runner home/studio-url-4100.txt");
        let line = link_notice("127.0.0.1:4100", path);
        assert_eq!(
            line,
            "Mobile Runner Studio is running on 127.0.0.1:4100. Open the private link saved in /home/someone/runner home/studio-url-4100.txt"
        );
        assert_eq!(
            line.split_once(" saved in ").unwrap().1,
            path.display().to_string()
        );
    }

    #[test]
    fn artifacts_endpoint_deduplicates_identical_uploads_by_sha256() {
        let dir = tempfile::tempdir().unwrap();
        let fleet = Fleet::default();
        let desk = Arc::new(Desk::new(fleet.clone()));
        let (host, token) = serve_studio(dir.path(), desk, fleet);
        let auth = ("X-Mobile-Token", token.as_str());
        // Unsupported extension is rejected up front.
        assert_eq!(
            http(&host, "POST", "/artifacts", &[auth, ("X-Mobile-Ext", "exe")], "bad").0,
            400
        );
        // Unique payload per test run so prior test runs in home/artifacts don't collide.
        let payload = format!("FAKE-APK-TRACK-M2-{}-{}", std::process::id(), now_ms());
        let (s1, b1) = http(
            &host,
            "POST",
            "/artifacts",
            &[auth, ("X-Mobile-Ext", "apk")],
            &payload,
        );
        assert_eq!(s1, 200, "{b1}");
        let v1: Value = serde_json::from_str(&b1).unwrap();
        assert_eq!(v1["ok"], true);
        assert_eq!(v1["deduplicated"], false);
        assert_eq!(v1["bytes"], payload.len());
        let path1 = v1["path"].as_str().unwrap().to_owned();
        assert!(std::path::Path::new(&path1).is_file());

        let (s2, b2) = http(
            &host,
            "POST",
            "/artifacts",
            &[auth, ("X-Mobile-Ext", "apk")],
            &payload,
        );
        assert_eq!(s2, 200, "{b2}");
        let v2: Value = serde_json::from_str(&b2).unwrap();
        assert_eq!(v2["deduplicated"], true);
        assert_eq!(v2["sha256"], v1["sha256"]);
        assert_eq!(v2["path"], v1["path"]);
        let _ = std::fs::remove_file(&path1);
    }
}
