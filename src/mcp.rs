use crate::{actions::Reply, fleet::catalog};
use anyhow::{ensure, Result};
use base64::{engine::general_purpose::STANDARD, write::EncoderWriter};
use serde_json::{json, Value};
use std::{
    collections::{HashSet, VecDeque},
    io::{self, BufRead, BufWriter, Read, Write},
    sync::{Arc, Condvar, Mutex, OnceLock},
    thread,
};

type Dispatch<'a> = dyn Fn(&str, Value) -> Result<Reply> + Sync + 'a;

/// How this MCP server identifies itself to Studio, set by the first
/// `initialize`. One process serves one MCP client.
static ACTOR: OnceLock<String> = OnceLock::new();

/// Longest client name kept in the actor.
const CLIENT_NAME_MAX: usize = 40;

/// How much of a client name is read before it is redacted and clipped. Any
/// run of hex digits that starts within the first 40 characters fits whole.
const CLIENT_NAME_SCAN: usize = 1024;

/// The `X-Mobile-Actor` value for calls from this MCP server, `mcp:<client
/// name>` or `mcp`. `None` until a client has sent `initialize`, which is
/// always the case for `run --join` scenarios.
pub fn actor() -> Option<&'static str> {
    ACTOR.get().map(String::as_str)
}

/// Builds the actor from `clientInfo.name`. Keeps ASCII letters, digits,
/// spaces, `.`, `_` and `-`, turns other whitespace into spaces and joins
/// runs of spaces. Redacts that as Studio's feed does, so a name that holds
/// the session token shows `[redacted]`, and only then keeps at most 40
/// characters, so no part of a token is left. An empty result gives `mcp`.
fn actor_for(name: Option<&str>) -> String {
    let mut label = String::new();
    for c in name.unwrap_or_default().chars() {
        if label.len() == CLIENT_NAME_SCAN {
            break;
        }
        if c.is_ascii_whitespace() {
            if !label.is_empty() && !label.ends_with(' ') {
                label.push(' ');
            }
        } else if c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-') {
            label.push(c);
        }
    }
    let label: String = crate::studio::redact(&label)
        .chars()
        .take(CLIENT_NAME_MAX)
        .collect();
    let label = label.trim_end();
    if label.is_empty() {
        "mcp".into()
    } else {
        format!("mcp:{label}")
    }
}

enum Response {
    Json(Value),
    Image(Value, Vec<u8>),
}

impl Response {
    // Lock stdout for exactly one complete frame, never while waiting for a phone.
    fn send(self) -> Result<()> {
        let mut out = BufWriter::with_capacity(64 * 1024, io::stdout().lock());
        self.write(&mut out)?;
        out.flush()?;
        Ok(())
    }

    fn write(self, out: &mut impl Write) -> Result<()> {
        match self {
            Self::Json(msg) => serde_json::to_writer(&mut *out, &msg)?,
            Self::Image(id, bytes) => {
                // A full-size base64 copy per concurrent screenshot can exhaust
                // the host's remaining memory. Stream directly into the frame.
                out.write_all(br#"{"jsonrpc":"2.0","id":"#)?;
                serde_json::to_writer(&mut *out, &id)?;
                out.write_all(
                    br#","result":{"content":[{"type":"image","mimeType":"image/png","data":""#,
                )?;
                let mut encoder = EncoderWriter::new(&mut *out, &STANDARD);
                encoder.write_all(&bytes)?;
                encoder.finish()?.write_all(br#""}]}}"#)?;
            }
        }
        out.write_all(b"\n")?;
        Ok(())
    }
}

fn err(id: &Value, code: i32, message: &str) -> Response {
    Response::Json(json!({"jsonrpc":"2.0","id":id,"error":{"code":code,"message":message}}))
}

fn handle(call: Option<&Dispatch<'_>>, mut r: Value) -> Option<Response> {
    if r["jsonrpc"] != "2.0" || !r["method"].is_string() {
        return Some(err(&r["id"], -32600, "Invalid request"));
    }
    let id = r.get_mut("id")?.take();
    let method = r["method"].take();
    let p = &mut r["params"];
    let result = match method.as_str()? {
        "initialize" => {
            let _ = ACTOR.set(actor_for(p["clientInfo"]["name"].as_str()));
            json!({"protocolVersion":match p["protocolVersion"].as_str(){Some("2025-11-25")=>"2025-11-25",Some("2024-11-05")=>"2024-11-05",_=>"2025-06-18"},"serverInfo":{"name":"mobile-runner","version":env!("CARGO_PKG_VERSION")},"capabilities":{"tools":{}},"instructions":"Start or attach each device with its own target name. Calls to different targets can run concurrently. Reuse the same target for ordered actions. Screenshots are returned inline."})
        }
        "ping" => json!({}),
        "tools/list" => json!({"tools":catalog()}),
        "tools/call" => {
            let args = p
                .get_mut("arguments")
                .map(Value::take)
                .unwrap_or_else(|| json!({}));
            let Some(name) = p["name"].as_str() else {
                return Some(err(&id, -32602, "Missing tool name"));
            };
            let call = call?;
            // With mcp --studio, Studio in this process records the call and
            // applies its manual-control holds. Otherwise this calls through.
            match crate::studio::observe(name, args, |name, args| call(name, args)) {
                Ok(Reply::Text(text)) => {
                    let mut response = json!({"content":[{"type":"text"}]});
                    response["content"][0]["text"] = Value::String(text);
                    response
                }
                Ok(Reply::Image(bytes)) => return Some(Response::Image(id, bytes)),
                Err(e) => {
                    json!({"isError":true,"content":[{"type":"text","text":format!("{e:#}")}]})
                }
            }
        }
        _ => return Some(err(&id, -32601, "Method not found")),
    };
    let mut message = json!({"jsonrpc":"2.0","id":id});
    message["result"] = result;
    Some(Response::Json(message))
}

struct Job {
    request: Value,
    targets: Vec<String>,
}

impl Job {
    fn boots_android(&self) -> bool {
        matches!(
            self.request["params"]["name"].as_str(),
            Some("start_android" | "start_pair")
        )
    }

    fn boots_ios(&self) -> bool {
        matches!(
            self.request["params"]["name"].as_str(),
            Some("start_ios" | "boot_vphone" | "start_pair")
        )
    }

    fn new(request: Value) -> Self {
        let params = &request["params"];
        let args = &params["arguments"];
        let targets = match params["name"].as_str() {
            Some("start_pair") => crate::fleet::pair_names(args),
            Some("run_matrix") => args["targets"]
                .as_array()
                .into_iter()
                .flatten()
                .take(64)
                .filter_map(Value::as_str)
                .map(str::to_owned)
                .collect(),
            // These tools operate on shared configuration, never a named session.
            Some("create_android_avd" | "delete_android_avd" | "clone_vphone") => {
                vec![String::new()]
            }
            Some(
                "devices" | "device_catalog" | "sessions" | "list_x86sim" | "check_x86sim"
                | "check_vphone" | "inspect_x86sim",
            ) => {
                vec![]
            }
            _ => vec![args["target"].as_str().unwrap_or("main").to_owned()],
        };
        Self { request, targets }
    }
}

const MAX_PENDING: usize = 64;

#[derive(Default)]
struct Queue {
    pending: VecDeque<Job>,
    busy: HashSet<String>,
    booting_android: usize,
    booting_ios: usize,
    boot_limit: usize,
    ios_boot_limit: usize,
    eof: bool,
    failure: Option<anyhow::Error>,
}

impl Queue {
    fn ios_limit(&self) -> usize {
        if self.ios_boot_limit == 0 {
            self.boot_limit.max(2)
        } else {
            self.ios_boot_limit
        }
    }

    // A queued matrix reserves its place on *all* its targets. Never park
    // workers on a hot target while another target has work ready.
    // Separate Android and iOS boot budgets so an x86Sim/vPhone start never
    // blocks behind a slow Android emulator cold boot.
    fn next_ready(&mut self) -> Option<Job> {
        let mut blocked = HashSet::new();
        let ios_lim = self.ios_limit();
        let index = self.pending.iter().position(|job| {
            // Waiting boots must not consume the workers needed to interact
            // with phones that are already running.
            let android_blocked = job.boots_android() && self.booting_android >= self.boot_limit;
            let ios_blocked = job.boots_ios() && self.booting_ios >= ios_lim;
            if android_blocked
                || ios_blocked
                || job
                    .targets
                    .iter()
                    .any(|key| self.busy.contains(key) || blocked.contains(key))
            {
                blocked.extend(&job.targets);
                false
            } else {
                true
            }
        })?;
        let job = self.pending.remove(index)?;
        self.booting_android += usize::from(job.boots_android());
        self.booting_ios += usize::from(job.boots_ios());
        self.busy.extend(job.targets.iter().cloned());
        Some(job)
    }
}

#[derive(Default)]
struct Pool {
    queue: Mutex<Queue>,
    changed: Condvar,
}

impl Pool {
    fn work(&self, call: &Dispatch<'_>) {
        let mut queue = self.queue.lock().unwrap();
        loop {
            if queue.failure.is_some() {
                return;
            }
            let Some(job) = queue.next_ready() else {
                if queue.eof && queue.pending.is_empty() {
                    return;
                }
                queue = self.changed.wait(queue).unwrap();
                continue;
            };
            if queue.pending.len() == MAX_PENDING - 1 {
                self.changed.notify_all();
            }
            drop(queue);
            let boot_android = job.boots_android();
            let boot_ios = job.boots_ios();
            let result = handle(Some(call), job.request)
                .map(Response::send)
                .transpose();
            queue = self.queue.lock().unwrap();
            queue.booting_android -= usize::from(boot_android);
            queue.booting_ios -= usize::from(boot_ios);
            for key in job.targets {
                queue.busy.remove(&key);
            }
            if let Err(e) = result {
                queue.failure = Some(e);
            }
            if !queue.pending.is_empty() || queue.eof || queue.failure.is_some() {
                self.changed.notify_all();
            }
        }
    }

    fn read(&self, mut input: impl BufRead) -> Result<()> {
        let mut line = Vec::new();
        loop {
            line.clear();
            if input
                .by_ref()
                .take(1024 * 1024 + 1)
                .read_until(b'\n', &mut line)?
                == 0
            {
                return Ok(());
            }
            ensure!(line.len() <= 1024 * 1024, "MCP frame too large");
            let Ok(r) = serde_json::from_slice::<Value>(&line) else {
                err(&Value::Null, -32700, "Parse error").send()?;
                continue;
            };
            if r["method"] != "tools/call" || r.get("id").is_none() {
                // Protocol messages (especially ping) don't wait on long boots.
                if let Some(response) = handle(None, r) {
                    response.send()?;
                }
                continue;
            }
            let mut queue = self
                .changed
                .wait_while(self.queue.lock().unwrap(), |q| {
                    q.pending.len() >= MAX_PENDING && q.failure.is_none()
                })
                .unwrap();
            if queue.failure.is_some() {
                return Ok(());
            }
            queue.pending.push_back(Job::new(r));
            self.changed.notify_one();
        }
    }
}

pub fn serve(call: &Dispatch<'_>) -> Result<()> {
    let default_workers = thread::available_parallelism()
        .map(|n| n.get())
        .unwrap_or(4)
        .clamp(4, 16);
    let count = std::env::var("MOBILE_MCP_WORKERS")
        .ok()
        .and_then(|s| s.parse::<usize>().ok())
        .unwrap_or(default_workers)
        .clamp(1, 32);
    let pool = Arc::new(Pool::default());
    {
        let mut q = pool.queue.lock().unwrap();
        q.boot_limit = crate::android::boot_parallelism().unwrap_or(1);
        q.ios_boot_limit = std::env::var("MOBILE_IOS_BOOT_WORKERS")
            .ok()
            .and_then(|s| s.parse::<usize>().ok())
            .unwrap_or_else(|| (default_workers / 2).clamp(2, 4))
            .clamp(1, 16);
    }
    // A client can close stdout while keeping stdin open. Let the worker
    // failure terminate the session even if the reader is still in read().
    let input = pool.clone();
    let reader = thread::spawn(move || {
        let result = input.read(io::stdin().lock());
        input.queue.lock().unwrap().eof = true;
        input.changed.notify_all();
        result
    });
    thread::scope(|scope| {
        for _ in 1..count {
            scope.spawn(|| pool.work(call));
        }
        pool.work(call);
    });
    if let Some(e) = pool.queue.lock().unwrap().failure.take() {
        return Err(e);
    }
    reader.join().unwrap()
}

#[cfg(test)]
mod tests {
    use super::*;
    use base64::Engine;

    #[test]
    fn streams_complete_images_and_escapes_request_ids() -> Result<()> {
        let id = json!("a\"b\nc");
        for len in [0, 1, 2, 3, 65537, 1024 * 1024] {
            let mut out = vec![];
            Response::Image(id.clone(), vec![0xfb; len]).write(&mut out)?;
            assert_eq!(out.iter().filter(|&&b| b == b'\n').count(), 1);
            let value: Value = serde_json::from_slice(&out)?;
            assert_eq!(value["id"], id);
            let image = &value["result"]["content"][0];
            assert_eq!(image["mimeType"], "image/png");
            assert_eq!(
                STANDARD.decode(image["data"].as_str().unwrap())?,
                vec![0xfb; len]
            );
        }
        Ok(())
    }

    #[test]
    fn client_names_become_short_ascii_actors() {
        let cases = [
            (Some("Claude Code"), "mcp:Claude Code"),
            (Some("codex-mcp-client"), "mcp:codex-mcp-client"),
            (Some("  Cursor (1.2)\t\n beta  "), "mcp:Cursor 1.2 beta"),
            (Some("Zed ✓ Éditeur"), "mcp:Zed diteur"),
            (Some("a\u{0}b\r\nc"), "mcp:ab c"),
            (Some("x: http://h/#tok"), "mcp:x httphtok"),
            (Some("!!! ???"), "mcp"),
            (Some("   "), "mcp"),
            (Some(""), "mcp"),
            (None, "mcp"),
        ];
        for (name, actor) in cases {
            assert_eq!(actor_for(name), actor, "{name:?}");
        }
        let long = actor_for(Some(&"VeryLongClientName ".repeat(8)));
        assert_eq!(long, "mcp:VeryLongClientName VeryLongClientName Ve");
        let exact = actor_for(Some(&"z".repeat(100)));
        assert_eq!(exact.len(), 4 + CLIENT_NAME_MAX);
        // A name that holds the session token (48 hex digits) is redacted
        // before it is clipped, wherever the 40 characters end, so no part of
        // the token reaches Studio's feed or an `X-Mobile-Actor` header.
        let token = "0123456789abcdef".repeat(3);
        assert_eq!(actor_for(Some(&token)), "mcp:[redacted]");
        assert_eq!(
            actor_for(Some(&format!("Agent {}", token.to_uppercase()))),
            "mcp:Agent [redacted]"
        );
        for before in [8, 20, 30, 39] {
            let actor = actor_for(Some(&format!("{}-{token} tail", "q".repeat(before))));
            let shown: String = format!("{}-[redacted] tail", "q".repeat(before))
                .chars()
                .take(CLIENT_NAME_MAX)
                .collect();
            assert_eq!(actor, format!("mcp:{}", shown.trim_end()), "{before}");
            assert!(!actor.contains("0123"), "{actor}");
        }
        // Text dropped by the filter cannot hide a token from the redaction.
        let spaced = format!("x{}{token}", " <>".repeat(400));
        assert_eq!(actor_for(Some(&spaced)), "mcp:x [redacted]");
    }

    #[test]
    fn initialize_sets_the_actor_once() {
        let init = |name: &str| {
            json!({"jsonrpc":"2.0","id":1,"method":"initialize",
                   "params":{"protocolVersion":"2025-06-18","clientInfo":{"name":name,"version":"1"}}})
        };
        let Some(Response::Json(reply)) = handle(None, init("Test Client <1>")) else {
            panic!("initialize must reply");
        };
        assert_eq!(reply["result"]["serverInfo"]["name"], "mobile-runner");
        assert_eq!(actor(), Some("mcp:Test Client 1"));
        // A second initialize in the same process keeps the first name.
        handle(None, init("Other"));
        assert_eq!(actor(), Some("mcp:Test Client 1"));
    }

    #[test]
    fn pair_orders_both_devices_and_leaves_other_workers_available() {
        let mut q = Queue {
            boot_limit: 1,
            ..Queue::default()
        };
        q.pending.push_back(Job::new(
            json!({"params":{"name":"start_pair","arguments":{"ios_target":"sim"}}}),
        ));
        for target in ["android", "sim", "another"] {
            q.pending.push_back(Job::new(
                json!({"params":{"name":"snapshot","arguments":{"target":target}}}),
            ));
        }
        assert_eq!(q.next_ready().unwrap().targets, ["android", "sim"]);
        assert_eq!(q.booting_android, 1);
        assert_eq!(q.booting_ios, 1);
        assert_eq!(q.next_ready().unwrap().targets, ["another"]);
        assert!(q.next_ready().is_none());
    }
    #[test]
    fn queued_boot_leaves_a_worker_free_for_active_devices() {
        let mut q = Queue {
            boot_limit: 1,
            ios_boot_limit: 2,
            ..Queue::default()
        };
        for (name, target) in [
            ("start_android", "a"),
            ("start_android", "b"),
            ("screenshot", "b"),
            ("tap", "c"),
            ("start_ios", "ios-1"),
        ] {
            q.pending.push_back(Job::new(
                json!({"params":{"name":name,"arguments":{"target":target}}}),
            ));
        }
        assert_eq!(q.next_ready().unwrap().targets, ["a"]);
        assert_eq!(q.next_ready().unwrap().targets, ["c"]);
        // iOS start runs concurrently without waiting behind the Android boot slot.
        assert_eq!(q.next_ready().unwrap().targets, ["ios-1"]);
        assert!(q.next_ready().is_none());
        q.booting_android = 0;
        assert!(q.next_ready().unwrap().boots_android());
        assert!(q.next_ready().is_none());
    }

    #[test]
    fn overlapping_matrices_keep_fifo_without_blocking_other_devices() {
        let mut q = Queue::default();
        for targets in [
            vec!["a"],
            vec!["a", "b"],
            vec!["b", "c"],
            vec!["c"],
            vec!["d"],
        ] {
            q.pending.push_back(Job::new(
                json!({"params":{"name":"run_matrix","arguments":{"targets":targets}}}),
            ));
        }
        assert_eq!(q.next_ready().unwrap().targets, ["a"]);
        assert_eq!(q.next_ready().unwrap().targets, ["d"]);
        assert!(q.next_ready().is_none());
        q.busy.remove("a");
        assert_eq!(q.next_ready().unwrap().targets, ["a", "b"]);
        assert!(q.next_ready().is_none());
        q.busy.remove("b");
        assert_eq!(q.next_ready().unwrap().targets, ["b", "c"]);
    }
}
