//! Loopback HTTP transport. Check the Host and token before dispatching any
//! private route. Long-running fleet calls run outside the HTTP worker pool.

use super::{links, Desk, BOOT_QUEUE, LOCAL, PAGE, TEXT};
use crate::{actions::Reply, fleet::Fleet, proc::read_limited};
use anyhow::{Context, Result};
use serde::Deserialize;
use serde_json::json;
use std::{
    path::{Path, PathBuf},
    sync::{atomic::Ordering, mpsc, Arc, Mutex},
    thread,
};
use tiny_http::{Method, Request, Server};

mod body;
mod calls;
mod preview;
mod reply;
mod routes;
mod upload;

use calls::{boot_worker, Booting};
pub(super) use preview::PreviewPool;
use reply::{respond, send, HttpReply};

#[cfg(test)]
mod tests;

/// Threads that read HTTP requests. A `/call` or `/upload` runs on its own
/// thread once admitted, so these only ever serve short routes and stay free
/// for `/control`, `/activity` and the status routes.
const HTTP_WORKERS: usize = 4;
/// Admitted long requests running at once, the fleet's
/// session limit. Beyond it Studio answers 503.
const CALLS_MAX: usize = 64;

/// Boot workers in Studio: Android boots that run at once.
fn boot_workers() -> usize {
    crate::android::boot_parallelism().unwrap_or(1).min(8)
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
            return send(req, 403, "text/plain", "Invalid host");
        }
        if req.method() == &Method::Get && req.url() == "/" {
            return send(req, 200, "text/html; charset=utf-8", PAGE);
        }
        if header(&req, "X-Mobile-Token") != Some(self.token) {
            return send(req, 403, "text/plain", "Session token required");
        }

        if let Some(path) = req.url().strip_prefix("/evidence/") {
            // Read-only. Every refusal is the same empty 404.
            let file = (req.method() == &Method::Get)
                .then(|| crate::evidence::serve(self.reports, path))
                .flatten();
            return match file {
                Some((mime, bytes)) => send(req, 200, mime, bytes),
                None => send(req, 404, "text/plain", ""),
            };
        }

        let method = req.method().clone();
        let (status, mime, body) = match req.url() {
            "/control" => routes::control(&mut req, self.desk),
            url if url.split('?').next() == Some("/activity") => {
                routes::activity(&method, url, self.desk)
            }
            "/prefs" => routes::prefs(&mut req, &method, self.prefs, self.token),
            "/host" => routes::host(&method, self.desk),
            "/profile" => return self.profile(req),
            "/x86sim" => return self.x86sim(req),
            "/matrix-status" => routes::matrix_status(&method, self.fleet),
            "/keep-awake" => routes::keep_awake(&mut req, self.fleet),
            "/preview" if method == Method::Post => return self.desk.previews.submit(req, self),
            "/upload" if method == Method::Post => return self.upload(req, false),
            "/upload-group" if method == Method::Post => return self.upload(req, true),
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
            return send(req, 405, TEXT, "Use POST for /profile");
        }
        let query = body::json::<Query>(&mut req, 1024)
            .ok()
            .filter(|q| crate::fleet::valid_target(&q.target));
        let Some(Query { target }) = query else {
            return send(req, 400, TEXT, "Provide one valid target");
        };
        let Some((session, source)) = self.fleet.profile_source(&target) else {
            return send(req, 404, TEXT, "No active session");
        };
        let fleet = self.fleet.clone();
        let profiler = fleet.profiler.clone();
        let reply = move |reading: crate::profile::Reading| {
            if fleet.session_id(&target) != Some(session) {
                return send(req, 404, TEXT, "Session ended");
            }
            let mut row = serde_json::to_value(reading).unwrap();
            row["target"] = json!(target);
            row["session"] = json!(session);
            send(
                req,
                200,
                "application/json",
                serde_json::to_vec(&row).unwrap(),
            );
        };
        let Some(slot) = CallSlot::take(self.desk) else {
            return reply(crate::profile::Reading::empty("busy"));
        };
        let _ = thread::Builder::new()
            .name("studio-profile".into())
            .spawn(move || {
                let _slot = slot;
                reply(profiler.read(&source));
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
            return send(req, 403, TEXT, "Use the local Studio x86Sim panel");
        }
        const LIMIT: usize = 128 * 1024;
        if let Err(error) = body::check_size(&req, LIMIT) {
            return respond(req, Err(error));
        }
        let Some(slot) = CallSlot::take(self.desk) else {
            return send(req, 503, TEXT, "Studio is busy, retry later");
        };
        let _ = thread::Builder::new()
            .name("studio-x86sim".into())
            .spawn(move || {
                let desk = &slot.0;
                let result = read_limited(body::Body::new(&mut req), LIMIT)
                    .and_then(|bytes| {
                        desk.x86sim
                            .request(&bytes, |phone| desk.fleet.use_phone(phone))
                    })
                    .map(Reply::from);
                respond(req, result);
            });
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
