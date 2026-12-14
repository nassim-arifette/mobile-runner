use crate::{actions::Reply, fleet::Fleet, proc::read_limited};
use anyhow::{Context, Result};
use serde::Deserialize;
use serde_json::{json, Value};
use std::{
    io::Read,
    sync::{mpsc, Mutex},
    thread,
    time::Duration,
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
                for target in targets.iter().take(8) {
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
            .set("X-Mobile-Token", &self.token);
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
    ] {
        res.add_header(Header::from_bytes(k, v).unwrap());
    }
    let _ = req.respond(res);
}
const BOOT_QUEUE: usize = 8;

fn route(
    mut req: Request,
    f: &Fleet,
    token: &str,
    host: &str,
    boots: &mpsc::SyncSender<(Request, Call)>,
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
        return send(
            req,
            200,
            "text/html; charset=utf-8",
            include_bytes!("../studio/index.html").to_vec(),
        );
    }
    if get("X-Mobile-Token") != Some(token) {
        return send(req, 403, "text/plain", b"Session token required".to_vec());
    }
    if req.method() == &Method::Post && req.url() == "/preview" {
        let result = (|| -> Result<_> {
            let preview: Preview = serde_json::from_slice(&read_limited(req.as_reader(), 2048)?)?;
            anyhow::ensure!(
                preview.max_width.is_none_or(|w| (1..=8192).contains(&w)),
                "max_width must be between 1 and 8192"
            );
            let Some(frame) = f.preview(&preview.target, preview.live)? else {
                return Ok(None);
            };
            frame.preview(preview.max_width, preview.previous.as_deref())
        })();
        return match result {
            Ok(Some((tag, bytes, native))) => {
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
            Ok(None) => send(req, 204, "text/plain", vec![]),
            Err(e) => send(req, 400, "text/plain", format!("{e:#}").into_bytes()),
        };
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
        if req.method() == &Method::Post && req.url() == "/upload" {
            let target = get("X-Mobile-Target").unwrap_or("main").to_owned();
            let ext = get("X-Mobile-Ext").unwrap_or("apk").to_ascii_lowercase();
            if !matches!(ext.as_str(), "apk" | "ipa") {
                return send(
                    req,
                    400,
                    "text/plain; charset=utf-8",
                    b"Only .apk or .ipa files are supported".to_vec(),
                );
            }
            let result = (|| -> Result<Reply> {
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
                f.call("install", json!({"target": target, "path": path}))
            })();
            return respond(req, result);
        }
        return send(req, 404, "text/plain", vec![]);
    }
    let call = read_limited(req.as_reader(), 1024 * 1024)
        .and_then(|bytes| Ok(serde_json::from_slice::<Call>(&bytes)?));
    match call {
        Ok(call) if matches!(call.name.as_str(), "start_android" | "start_pair") => {
            if let Err(
                mpsc::TrySendError::Full((req, _)) | mpsc::TrySendError::Disconnected((req, _)),
            ) = boots.try_send((req, call))
            {
                send(
                    req,
                    503,
                    "text/plain",
                    b"Android boot queue full, retry later".to_vec(),
                );
            }
        }
        Ok(call) => respond(req, f.call(&call.name, call.arguments)),
        Err(error) => respond(req, Err(error)),
    }
}

fn respond(req: Request, result: Result<Reply>) {
    match result {
        Ok(Reply::Image(png)) => send(req, 200, "image/png", png),
        Ok(Reply::Text(s)) => send(req, 200, "text/plain; charset=utf-8", s.into_bytes()),
        Err(e) => send(
            req,
            400,
            "text/plain; charset=utf-8",
            format!("{e:#}").into_bytes(),
        ),
    }
}
pub struct Studio {
    pub url: String,
    server: Server,
    token: String,
    host: String,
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
        })
    }
    pub fn run(self, f: Fleet) {
        // A queue of cold boots must not starve taps, session discovery or
        // previews on devices that are already running.
        let (boots, rx) = mpsc::sync_channel::<(Request, Call)>(BOOT_QUEUE);
        let pending = Mutex::new(rx);
        let count = crate::android::boot_parallelism().unwrap_or(1).min(8);
        thread::scope(|scope| {
            for _ in 0..count {
                scope.spawn(|| loop {
                    let next = pending.lock().unwrap().recv();
                    let Ok((req, call)) = next else { break };
                    respond(req, f.call(&call.name, call.arguments));
                });
            }
            thread::scope(|http| {
                let serve = || {
                    for req in self.server.incoming_requests() {
                        route(req, &f, &self.token, &self.host, &boots);
                    }
                };
                for _ in 0..3 {
                    http.spawn(serve);
                }
                serve();
            });
            drop(boots);
        });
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
}
