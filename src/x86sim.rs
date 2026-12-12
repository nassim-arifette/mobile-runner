//! x86Sim 0.13.2, over a single local MCP stdio connection per session.
//! See tools/launcher/core/src/bin/mcp_parts/mod.rs and docs/JSON.md upstream.

use crate::{
    proc::{self, OwnedChild},
    snapshot::{self, Snapshot},
};
use anyhow::{bail, ensure, Context, Result};
use base64::{engine::general_purpose::STANDARD, Engine};
use serde_json::{json, Value};
use std::{
    env,
    fs::{self, File},
    hash::{DefaultHasher, Hash, Hasher},
    io::{BufRead, BufReader, Read, Write},
    path::Path,
    process::{Command, Stdio},
    sync::mpsc::{self, Receiver, SyncSender},
    thread,
    time::{Duration, Instant},
};
use wait_timeout::ChildExt;

const RPC_TIMEOUT: Duration = Duration::from_secs(20);
const MAX_REQUEST: usize = 128 * 1024;
const MAX_IMAGE: usize = 16 * 1024 * 1024;

#[cfg(windows)]
fn wsl() -> Result<Command> {
    let mut cmd = Command::new("wsl.exe");
    if let Ok(distro) = env::var("MOBILE_X86SIM_DISTRO") {
        ensure!(
            !distro.trim().is_empty()
                && !distro.starts_with('-')
                && !distro.contains(char::is_control),
            "invalid MOBILE_X86SIM_DISTRO"
        );
        cmd.arg("--distribution").arg(distro);
    }
    cmd.arg("--exec");
    Ok(cmd)
}

fn launcher() -> Result<Command> {
    ensure!(
        cfg!(any(windows, target_os = "linux")),
        "x86Sim requires Linux or WSL2"
    );
    #[cfg(windows)]
    let mut cmd = {
        let bin = env::var("MOBILE_X86SIM_BIN").unwrap_or_default();
        ensure!(
            bin.starts_with('/') && !bin.contains(char::is_control),
            "set MOBILE_X86SIM_BIN to the absolute Linux path of x86sim inside WSL2"
        );
        let mut cmd = wsl()?;
        cmd.arg(bin);
        cmd
    };
    #[cfg(not(windows))]
    let mut cmd = Command::new(env::var_os("MOBILE_X86SIM_BIN").unwrap_or_else(|| "x86sim".into()));
    cmd.arg("mcp");
    Ok(cmd)
}

fn app_path(path: &Path) -> Result<String> {
    let ext = path
        .extension()
        .and_then(|v| v.to_str())
        .unwrap_or_default();
    ensure!(
        (ext.eq_ignore_ascii_case("app") && path.is_dir())
            || (ext.eq_ignore_ascii_case("ipa") && path.is_file()),
        "x86Sim expects a local .app directory or .ipa file"
    );
    let path = path.canonicalize()?;
    let path = path.to_str().context("app path must be UTF-8")?;
    #[cfg(windows)]
    {
        let path = path.strip_prefix(r"\\?\").unwrap_or(path);
        ensure!(
            path.as_bytes().get(1) == Some(&b':'),
            "use an app on a local Windows drive"
        );
        let mut cmd = wsl()?;
        cmd.args(["wslpath", "-a", "-u", "--", path]);
        let output = String::from_utf8(proc::output(&mut cmd, RPC_TIMEOUT)?)?;
        let linux = output.trim_end_matches(['\r', '\n']);
        ensure!(
            linux.starts_with('/') && !linux.contains(char::is_control),
            "invalid wslpath response"
        );
        Ok(linux.to_owned())
    }
    #[cfg(not(windows))]
    Ok(path.to_owned())
}

// Each worker has at most one outstanding request. Both writing stdin and
// reading stdout can block, so keep both on the same deadline-bound worker.
struct Request {
    bytes: Vec<u8>,
    id: Option<u64>,
}

fn exchange(input: &mut impl Write, output: &mut impl BufRead, req: Request) -> Result<Value> {
    input.write_all(&req.bytes)?;
    input.flush()?;
    let Some(id) = req.id else {
        return Ok(Value::Null);
    };
    let mut bytes = Vec::new();
    for _ in 0..64 {
        bytes.clear();
        output
            .by_ref()
            .take(proc::LIMIT as u64 + 1)
            .read_until(b'\n', &mut bytes)?;
        ensure!(bytes.len() <= proc::LIMIT, "x86Sim response exceeds 32 MiB");
        ensure!(
            bytes.last() == Some(&b'\n'),
            "x86Sim disconnected during request {id}"
        );
        let mut frame: Value =
            serde_json::from_slice(&bytes).context("invalid x86Sim MCP frame")?;
        ensure!(frame["jsonrpc"] == "2.0", "invalid x86Sim JSON-RPC version");
        if frame.get("id").is_none()
            && frame["method"]
                .as_str()
                .is_some_and(|s| s.starts_with("notifications/"))
        {
            continue;
        }
        ensure!(frame["id"] == id, "unexpected x86Sim response id");
        if let Some(err) = frame.get("error") {
            bail!("x86Sim RPC error: {}", diagnostic(&err["message"]));
        }
        ensure!(frame["result"].is_object(), "invalid x86Sim response");
        return Ok(frame["result"].take());
    }
    bail!("excessive x86Sim notifications")
}

fn diagnostic(text: &Value) -> String {
    text.as_str()
        .unwrap_or("missing error details")
        .chars()
        .take(1024)
        .collect()
}

struct Mcp {
    child: OwnedChild,
    send: Option<SyncSender<Request>>,
    receive: Receiver<Result<Value>>,
    sequence: u64,
}

impl Mcp {
    fn open() -> Result<Self> {
        let mut child = OwnedChild(
            launcher()?
                .stdin(Stdio::piped())
                .stdout(Stdio::piped())
                .stderr(Stdio::inherit())
                .spawn()
                .context("starting x86sim mcp (check MOBILE_X86SIM_BIN)")?,
        );
        let mut input = child.0.stdin.take().context("x86Sim stdin")?;
        let mut output = BufReader::new(child.0.stdout.take().context("x86Sim stdout")?);
        let (send, requests) = mpsc::sync_channel(1);
        let (replies, receive) = mpsc::sync_channel(1);
        thread::Builder::new()
            .name("x86sim-mcp".into())
            .spawn(move || {
                for req in requests {
                    let reply = exchange(&mut input, &mut output, req);
                    let failed = reply.is_err();
                    if replies.send(reply).is_err() || failed {
                        break;
                    }
                }
            })?;
        let mut client = Self {
            child,
            send: Some(send),
            receive,
            sequence: 0,
        };
        let hello = client.request(
            "initialize",
            json!({
                "protocolVersion":"2025-06-18", "capabilities":{},
                "clientInfo":{"name":"mobile-runner","version":env!("CARGO_PKG_VERSION")}
            }),
            Duration::from_secs(45),
        )?;
        ensure!(
            hello["capabilities"]["tools"].is_object(),
            "x86Sim MCP tools unavailable"
        );
        client.request("notifications/initialized", json!({}), RPC_TIMEOUT)?;
        Ok(client)
    }

    fn request(&mut self, method: &str, params: Value, timeout: Duration) -> Result<Value> {
        let send = self
            .send
            .as_ref()
            .context("x86Sim disconnected, start a new session")?;
        let mut frame = json!({"jsonrpc":"2.0","method":method,"params":params});
        let id = if method.starts_with("notifications/") {
            None
        } else {
            self.sequence += 1;
            frame["id"] = json!(self.sequence);
            Some(self.sequence)
        };
        let mut bytes = serde_json::to_vec(&frame)?;
        ensure!(bytes.len() < MAX_REQUEST, "x86Sim request exceeds 128 KiB");
        bytes.push(b'\n');
        send.try_send(Request { bytes, id })
            .map_err(|_| anyhow::anyhow!("x86Sim MCP worker disconnected"))?;
        let result = self
            .receive
            .recv_timeout(timeout)
            .context("x86Sim MCP deadline exceeded or disconnected")
            .and_then(|r| r);
        if result.is_err() {
            // A gesture or install may already have run. Never re-send it, or
            // let a late response belong to the next command on this session.
            self.send.take();
            let _ = self.child.0.kill();
        }
        result
    }

    fn call(&mut self, name: &str, args: Value, timeout: Duration) -> Result<Value> {
        let result = self
            .request("tools/call", json!({"name":name,"arguments":args}), timeout)
            .with_context(|| format!("x86Sim {name}"))?;
        if result["isError"] == true {
            bail!(
                "x86Sim {name}: {}",
                diagnostic(&result["content"][0]["text"])
            );
        }
        ensure!(
            result["content"].is_array() || result["structuredContent"].is_object(),
            "empty x86Sim {name} result"
        );
        Ok(result)
    }

    fn phones(&mut self, timeout: Duration) -> Result<Value> {
        let mut result = self.call("phones_list", json!({}), timeout)?;
        let data = result["structuredContent"].take();
        ensure!(
            data["phones"].is_array(),
            "x86Sim phones_list did not return a phones array"
        );
        Ok(data)
    }
}

impl Drop for Mcp {
    fn drop(&mut self) {
        // EOF lets the server release its leases. OwnedChild reaps it if stuck.
        self.send.take();
        let _ = self.child.0.wait_timeout(Duration::from_millis(750));
    }
}

pub fn list_phones() -> Result<Value> {
    // phones_list deliberately spends one second sampling CPU, even with no
    // devices. The picker only needs names and installed runtimes. Keep the
    // live state query for start(), where ownership depends on that state.
    let response = Mcp::open()?.call("sim_devices", json!({}), RPC_TIMEOUT)?;
    let devices = response["structuredContent"]["devices"]
        .as_array()
        .context("x86Sim sim_devices did not return a devices array")?;
    let phones = devices
        .iter()
        .map(|device| {
            let name = device["name"]
                .as_str()
                .context("missing x86Sim phone name")?;
            let model = device["label"]
                .as_str()
                .and_then(|label| label.strip_suffix(&format!(" · {name}")));
            Ok(
                json!({"name":name, "model":model, "id":device["id"], "os":device["os"],
                  "installed":device["installed"] == true, "unavailable":device["unavailable"]}),
            )
        })
        .collect::<Result<Vec<_>>>()?;
    Ok(json!({"schema":1,"phones":phones}))
}

fn select_phone<'a>(list: &'a Value, name: &str) -> Result<&'a Value> {
    let rows = list["phones"].as_array().context("missing x86Sim phones")?;
    // Upstream also accepts folder names and folds case. Reject any collision
    // with an alias to avoid directing an action to a different device.
    let mut matched = rows.iter().filter(|v| {
        v["id"] == name
            || v["name"]
                .as_str()
                .is_some_and(|s| s.eq_ignore_ascii_case(name))
    });
    let phone = matched
        .next()
        .filter(|v| v["name"] == name)
        .with_context(|| format!("no exact x86Sim phone named {name:?}, check list_x86sim"))?;
    ensure!(matched.next().is_none(), "ambiguous x86Sim phone {name:?}");
    ensure!(
        phone["installed"] == true,
        "x86Sim runtime for {name:?} is not installed"
    );
    if let Some(reason) = phone["unavailable"].as_str().filter(|s| !s.is_empty()) {
        bail!("x86Sim {name:?} unavailable: {reason}");
    }
    ensure!(
        phone["paused"] != true && phone["hung"] != true,
        "x86Sim {name:?} is paused or unresponsive"
    );
    Ok(phone)
}

fn lock_phone(dir: &Path, phone: &str) -> Result<File> {
    fs::create_dir_all(dir)?;
    let mut key = DefaultHasher::new();
    phone.to_ascii_lowercase().hash(&mut key);
    let lock = File::options()
        .create(true)
        .truncate(false)
        .read(true)
        .write(true)
        .open(dir.join(format!("{:016x}.lock", key.finish())))?;
    lock.try_lock()
        .with_context(|| format!("x86Sim phone {phone:?} is already in use"))?;
    Ok(lock)
}

pub struct X86Sim {
    pub phone: String,
    client: Mcp,
    started: bool,
    _lock: File,
}

impl X86Sim {
    pub fn start(phone: &str) -> Result<Self> {
        ensure!(
            phone == phone.trim()
                && (1..=256).contains(&phone.len())
                && !phone.contains(['/', '\\'])
                && !phone.contains(char::is_control),
            "provide the exact x86Sim phone name from list_x86sim"
        );
        let lock = lock_phone(&proc::home().join("x86sim"), phone)?;
        let mut sim = Self {
            phone: phone.into(),
            client: Mcp::open()?,
            started: false,
            _lock: lock,
        };
        let mut first = true;
        let mut grace = Instant::now();
        let deadline = grace + Duration::from_secs(240);
        loop {
            let remaining = deadline.saturating_duration_since(Instant::now());
            ensure!(
                !remaining.is_zero(),
                "x86Sim {phone:?} did not reach the home screen in 240s"
            );
            let list = sim.client.phones(remaining.min(RPC_TIMEOUT))?;
            let device = select_phone(&list, phone)?;
            match device["state"].as_str() {
                Some("off") if first => {
                    let r = sim.call("sim_start", json!({}), RPC_TIMEOUT)?;
                    ensure!(
                        r["structuredContent"]["starting"] == true,
                        "x86Sim did not confirm startup"
                    );
                    sim.started = true;
                    // sim_start returns when the launcher forks. The device
                    // can still report off until the boot process registers.
                    grace = Instant::now() + Duration::from_secs(10);
                }
                Some("running") if device["home"] == true && device["responsive"] != false => {
                    return Ok(sim)
                }
                Some("starting" | "running") => grace = Instant::now(),
                Some("off") if Instant::now() < grace => {}
                Some("off") => bail!("x86Sim {phone:?} stopped during boot"),
                state => bail!("x86Sim {phone:?} cannot start in state {state:?}"),
            }
            first = false;
            thread::sleep(
                Duration::from_millis(400).min(deadline.saturating_duration_since(Instant::now())),
            );
        }
    }

    fn call(&mut self, name: &str, mut args: Value, timeout: Duration) -> Result<Value> {
        args["phone"] = json!(self.phone);
        let reply = self.client.call(name, args, timeout)?;
        if let Some(target) = reply["structuredContent"].get("phone") {
            ensure!(
                *target == self.phone,
                "x86Sim returned a different phone for {name}"
            );
        }
        Ok(reply)
    }

    pub fn stop(&mut self) -> Result<()> {
        if std::mem::take(&mut self.started) {
            let r = self.call("sim_stop", json!({}), RPC_TIMEOUT)?;
            ensure!(
                r["structuredContent"]["stopped"] == true,
                "x86Sim did not confirm shutdown"
            );
        }
        Ok(())
    }

    fn action(&mut self, name: &str, mut args: Value) -> Result<()> {
        // Skip the default full accessibility dump after each input.
        args["after"] = json!("none");
        self.call(name, args, RPC_TIMEOUT)?;
        Ok(())
    }

    pub fn install(&mut self, path: &Path) -> Result<()> {
        self.call(
            "app_install",
            json!({"path":app_path(path)?}),
            Duration::from_secs(180),
        )?;
        Ok(())
    }

    pub fn launch(&mut self, id: &str) -> Result<()> {
        ensure!(!id.trim().is_empty(), "bundle id required");
        self.action("app_launch", json!({"bundle_id":id}))
    }

    pub fn tap(&mut self, x: i32, y: i32) -> Result<()> {
        self.action("tap", json!({"x":x, "y":y}))
    }

    pub fn swipe(&mut self, x: i32, y: i32, to_x: i32, to_y: i32, ms: u32) -> Result<()> {
        self.action(
            "swipe",
            json!({"x1":x, "y1":y, "x2":to_x, "y2":to_y, "ms":ms}),
        )
    }

    pub fn type_text(&mut self, text: &str) -> Result<()> {
        self.action("type", json!({"text":text}))
    }

    pub fn key(&mut self, key: &str) -> Result<()> {
        let button = match key {
            "home" => "home",
            "power" | "lock" => "lock",
            "volume_up" => "volup",
            "volume_down" => "voldown",
            "back" => return self.action("swipe", json!({"direction":"back"})),
            "recents" => {
                self.call("sim_system", json!({"action":"app_switcher"}), RPC_TIMEOUT)?;
                return Ok(());
            }
            "enter" | "backspace" => return self.action("key", json!({"key":key})),
            _ => bail!("unsupported x86Sim key: {key}"),
        };
        self.action("press", json!({"button":button}))
    }

    pub fn wait_for(&mut self, label: &str, timeout: Duration) -> Result<()> {
        let wait = timeout.clamp(Duration::from_millis(100), Duration::from_secs(120));
        self.call(
            "wait_for",
            json!({"target":label, "timeout":wait.as_secs_f64()}),
            wait + Duration::from_secs(3),
        )?;
        Ok(())
    }

    pub fn screenshot(&mut self) -> Result<Vec<u8>> {
        // Default scale is one pixel per point, as used by tap, swipe and snapshot.
        let reply = self.call("screenshot", json!({"format":"png"}), RPC_TIMEOUT)?;
        png_image(&reply)
    }

    fn screen(&mut self) -> Result<Value> {
        let mut reply = self.call("snapshot", json!({"json":true}), RPC_TIMEOUT)?;
        let data = reply["structuredContent"].take();
        ensure!(
            data["phone"] == self.phone && data["elements"].is_array(),
            "invalid x86Sim snapshot"
        );
        Ok(data)
    }

    pub fn snapshot(&mut self, options: &Snapshot) -> Result<Value> {
        options.validate()?;
        let screen = self.screen()?;
        let rows = screen["elements"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(element);
        Ok(options.page("x86sim", rows, screen["truncated"] == true))
    }

    pub fn tap_label(&mut self, label: &str) -> Result<()> {
        // A text target can match a substring or OCR fallback upstream. Resolve
        // an exact label or identifier from this frame and send only its ref.
        let screen = self.screen()?;
        let target = exact_ref(&screen, label)?;
        self.action("tap", json!({"target":target}))
    }
}

impl Drop for X86Sim {
    fn drop(&mut self) {
        if let Err(e) = self.stop() {
            eprintln!("x86Sim {:?} may still be running: {e:#}", self.phone);
        }
    }
}

fn png_image(reply: &Value) -> Result<Vec<u8>> {
    let data = reply["content"]
        .as_array()
        .and_then(|parts| {
            parts
                .iter()
                .find(|p| p["type"] == "image" && p["mimeType"] == "image/png")
        })
        .and_then(|p| p["data"].as_str())
        .context("missing x86Sim PNG image")?;
    ensure!(
        data.len() <= MAX_IMAGE.div_ceil(3) * 4,
        "x86Sim PNG exceeds 16 MiB"
    );
    let bytes = STANDARD.decode(data)?;
    ensure!(
        bytes.len() <= MAX_IMAGE
            && bytes.starts_with(b"\x89PNG\r\n\x1a\n")
            && bytes.ends_with(b"IEND\xaeB\x60\x82"),
        "invalid x86Sim PNG"
    );
    let reader = png::Decoder::new(bytes.as_slice()).read_info()?;
    let info = reader.info();
    ensure!(
        u64::from(info.width) * u64::from(info.height) <= 16_777_216,
        "oversized x86Sim PNG dimensions"
    );
    Ok(bytes)
}

fn secure(row: &Value) -> bool {
    let role = row["role"].as_str().unwrap_or("").to_ascii_lowercase();
    row["secure"] == true || role.contains("secure") || role.contains("password")
}

fn visible(row: &Value) -> bool {
    row["covered"] != true && row["offscreen"] != true
}

fn exact_ref(screen: &Value, label: &str) -> Result<String> {
    ensure!(!label.trim().is_empty(), "empty x86Sim label");
    let row = screen["elements"]
        .as_array()
        .context("missing x86Sim elements")?
        .iter()
        .find(|row| {
            visible(row)
                && row["enabled"] != false
                && (row["id"] == label || (!secure(row) && row["label"] == label))
        })
        .context("no visible x86Sim element with that exact label or id")?;
    let reference = row["ref"]
        .as_str()
        .context("missing x86Sim element reference")?;
    ensure!(
        !reference.is_empty() && reference.len() <= 128 && !reference.contains(char::is_control),
        "invalid x86Sim reference"
    );
    Ok(format!("@{reference}"))
}

fn element(row: &Value) -> Option<Value> {
    if !visible(row) {
        return None;
    }
    let get = |key: &str| row[key].as_str().unwrap_or("");
    let mut out = snapshot::element(
        get("role"),
        get("id"),
        get("label"),
        get("value"),
        row["enabled"] != false && row["ref"].is_string(),
        secure(row),
    )?;
    for state in ["focused", "selected"] {
        if row[state] == true {
            out[state] = json!(true);
        }
    }
    let frame = &row["frame"];
    let center = |axis: usize| {
        row["hit"][axis]
            .as_f64()
            .or_else(|| Some(frame[axis].as_f64()? + frame[axis + 2].as_f64()? / 2.0))
    };
    if let (Some(x), Some(y)) = (center(0), center(1)) {
        if (0.0..=65535.0).contains(&x) && (0.0..=65535.0).contains(&y) {
            out["x"] = json!(x.round() as u16);
            out["y"] = json!(y.round() as u16);
        }
    }
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn exactly_one_installed_phone_and_one_local_owner() -> Result<()> {
        let mut list = json!({"phones":[
            {"id":"device-a64-busy","name":"busy","installed":true,"state":"running"},
            {"id":"device-a64-test","name":"Test","installed":true,"state":"off"}
        ]});
        assert_eq!(select_phone(&list, "Test")?["state"], "off");
        assert!(select_phone(&list, "test").is_err());
        assert!(select_phone(&list, "missing").is_err());
        list["phones"][1]["installed"] = json!(false);
        assert!(select_phone(&list, "Test").is_err());
        list["phones"][1]["name"] = json!("BUSY");
        assert!(select_phone(&list, "busy").is_err());
        let temp = tempfile::tempdir()?;
        let first = lock_phone(temp.path(), "busy")?;
        assert!(lock_phone(temp.path(), "BUSY").is_err());
        let _other = lock_phone(temp.path(), "Test")?;
        drop(first);
        lock_phone(temp.path(), "busy")?;
        Ok(())
    }

    #[test]
    fn one_write_per_exchange_even_with_unrelated_or_partial_frames() -> Result<()> {
        let packet = || Request {
            bytes: b"gesture\n".to_vec(),
            id: Some(3),
        };
        let mut output = Vec::new();
        let frames = concat!(
            "{\"jsonrpc\":\"2.0\",\"method\":\"notifications/progress\"}\n",
            "{\"jsonrpc\":\"2.0\",\"id\":3,\"result\":{\"ok\":true}}\r\n",
        );
        assert_eq!(
            exchange(&mut output, &mut frames.as_bytes(), packet())?["ok"],
            true
        );
        assert_eq!(output, b"gesture\n");
        for invalid in [
            "{\"jsonrpc\":\"2.0\",\"id\":2,\"result\":{}}\n",
            "{\"jsonrpc\":\"2.0\",\"id\":3,\"result\":{}}",
            "{\"jsonrpc\":\"2.0\",\"id\":3,\"error\":{\"message\":\"failed\"}}\n",
            "",
        ] {
            output.clear();
            assert!(exchange(&mut output, &mut invalid.as_bytes(), packet()).is_err());
            assert_eq!(output, b"gesture\n");
        }
        Ok(())
    }

    #[test]
    fn use_exact_visible_refs_and_keep_password_values_out_of_snapshots() -> Result<()> {
        let screen = json!({"elements":[
            {"role":"button","label":"Save","ref":"e1","covered":true},
            {"role":"button","label":"Save","ref":"e2","offscreen":true},
            {"role":"button","label":"Save","ref":"e3","enabled":false},
            {"role":"button","label":"Save","id":"confirm","ref":"e4","frame":[10,20,20,40],"selected":true},
            {"role":"securefield","label":"secret","value":"secret","id":"password","ref":"e5","hit":[11,22]}
        ]});
        assert_eq!(exact_ref(&screen, "Save")?, "@e4");
        assert_eq!(exact_ref(&screen, "confirm")?, "@e4");
        assert!(exact_ref(&screen, "Sav").is_err());
        assert!(exact_ref(&screen, "secret").is_err());
        assert!(element(&screen["elements"][1]).is_none());
        let button = element(&screen["elements"][3]).unwrap();
        assert_eq!(button["x"], 20);
        assert_eq!(button["y"], 40);
        assert_eq!(button["selected"], true);
        let field = element(&screen["elements"][4]).unwrap();
        assert!(!field.to_string().contains("secret"));
        assert_eq!(field["x"], 11);
        Ok(())
    }

    #[test]
    fn requires_a_real_png_image_part() -> Result<()> {
        let data = "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mNk+A8AAQUBAScY42YAAAAASUVORK5CYII=";
        let mut response = json!({"content":[{"type":"text","text":"caption"},
            {"type":"image","mimeType":"image/png","data":data}]});
        assert_eq!(png_image(&response)?, STANDARD.decode(data)?);
        response["content"][1]["mimeType"] = json!("image/jpeg");
        assert!(png_image(&response).is_err());
        response["content"][1]["mimeType"] = json!("image/png");
        response["content"][1]["data"] =
            json!(STANDARD.encode(b"\x89PNG\r\n\x1a\nIEND\xaeB\x60\x82"));
        assert!(png_image(&response).is_err());
        Ok(())
    }
}
