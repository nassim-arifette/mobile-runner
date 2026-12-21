//! x86Sim 0.13.2, over a single local MCP stdio connection per session.
//! See tools/launcher/core/src/bin/mcp_parts/mod.rs and docs/JSON.md upstream.

use crate::{
    linux_engine::{self, Engine as LinuxEngine},
    local_rpc::{diagnostic, Rpc},
    proc,
    snapshot::{self, Snapshot},
};
use anyhow::{bail, ensure, Context, Result};
use base64::{engine::general_purpose::STANDARD, Engine};
use serde_json::{json, Value};
use std::{
    fs::{self, File},
    hash::{DefaultHasher, Hash, Hasher},
    path::Path,
    sync::Arc,
    thread,
    time::{Duration, Instant},
};

const RPC_TIMEOUT: Duration = Duration::from_secs(20);
const MAX_IMAGE: usize = 16 * 1024 * 1024;

// x86Sim's devapp::prepare handles both Xcode directories and CI artifacts.
// Keep archives intact for the upstream format checks and extraction limits.
fn local_build(path: &Path) -> bool {
    let Some(value) = path.to_str() else {
        return false;
    };
    if value.contains("://") || value.contains(char::is_control) || value.starts_with("//") {
        return false;
    }
    #[cfg(windows)]
    if let Some(std::path::Component::Prefix(prefix)) = path.components().next() {
        use std::path::Prefix;
        if !matches!(prefix.kind(), Prefix::Disk(_) | Prefix::VerbatimDisk(_)) {
            return false;
        }
    }
    let ext = path
        .extension()
        .and_then(|v| v.to_str())
        .unwrap_or_default()
        .to_ascii_lowercase();
    match ext.as_str() {
        "app" | "xcarchive" => path.is_dir(),
        "ipa" | "zip" | "tar" | "tgz" => path.is_file(),
        "gz" => value.to_ascii_lowercase().ends_with(".tar.gz") && path.is_file(),
        _ => false,
    }
}

fn app_path(path: &Path, distro: Option<&str>) -> Result<String> {
    ensure!(
        local_build(path),
        "x86Sim expects a local .app or .xcarchive directory, or an .ipa, .zip, .tar, .tar.gz or .tgz file"
    );
    crate::local_rpc::app_path(path, distro)
}

/// On Windows WSL2, stage archive installs once into Linux-native ext4 under
/// `$X86SIM_CACHE/mobile-runner-stage/<sha256>.<ext>` so installing the same
/// build across N concurrent phones reads the slow 9P `/mnt/c` bridge only once.
#[cfg(windows)]
fn stage_app_path(path: &Path, distro: Option<&str>) -> Result<String> {
    use std::collections::HashMap;
    use std::sync::{LazyLock, Mutex};
    let linux = app_path(path, distro)?;
    if std::env::var("MOBILE_X86SIM_STAGE_CACHE").as_deref() == Ok("0") || !path.is_file() {
        return Ok(linux);
    }
    let Ok(canonical) = path.canonicalize() else {
        return Ok(linux);
    };
    let Ok(meta) = fs::metadata(&canonical) else {
        return Ok(linux);
    };
    let mtime = meta
        .modified()
        .ok()
        .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
        .map_or(0, |d| d.as_secs());
    let key = (
        distro.map(str::to_owned),
        canonical.clone(),
        meta.len(),
        mtime,
    );
    static STAGE_CACHE: LazyLock<
        Mutex<HashMap<(Option<String>, std::path::PathBuf, u64, u64), String>>,
    > = LazyLock::new(Default::default);
    if let Some(hit) = STAGE_CACHE
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get(&key)
        .cloned()
    {
        return Ok(hit);
    }
    let Ok(sha) = crate::hash::file_sha256(&canonical) else {
        return Ok(linux);
    };
    let lower = canonical
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();
    let suffix = if lower.ends_with(".tar.gz") {
        "tar.gz"
    } else {
        canonical
            .extension()
            .and_then(|e| e.to_str())
            .filter(|e| e.bytes().all(|b| b.is_ascii_alphanumeric()))
            .unwrap_or("ipa")
    };
    let Ok(mut cmd) = crate::local_rpc::wsl(distro) else {
        return Ok(linux);
    };
    cmd.args([
        "sh",
        "-c",
        concat!(
            "dir=\"${X86SIM_CACHE:-$HOME/.cache/x86sim}/mobile-runner-stage\"; ",
            "mkdir -p \"$dir\" && ",
            "dst=\"$dir/$2.$3\"; ",
            "if [ ! -f \"$dst\" ]; then cp -- \"$1\" \"$dst.tmp.$$\" && mv -f \"$dst.tmp.$$\" \"$dst\"; fi && ",
            "printf '%s' \"$dst\""
        ),
        "stage",
        &linux,
        &sha,
        suffix,
    ]);
    let Ok(out) = proc::output(&mut cmd, Duration::from_secs(60)) else {
        return Ok(linux);
    };
    let staged = String::from_utf8(out).unwrap_or_default();
    if staged.starts_with('/') && !staged.contains(char::is_control) {
        let mut cache = STAGE_CACHE.lock().unwrap_or_else(|e| e.into_inner());
        if cache.len() >= 64 {
            cache.clear();
        }
        cache.insert(key, staged.clone());
        return Ok(staged);
    }
    Ok(linux)
}

#[cfg(not(windows))]
fn stage_app_path(path: &Path, distro: Option<&str>) -> Result<String> {
    app_path(path, distro)
}

/// Ask the configured engine to parse a trusted local artifact, even on a host
/// with no simulator runtime. No VM, conversion, installation or launch.
pub fn inspect_build(path: &Path) -> Result<Value> {
    let install = LinuxEngine::X86Sim.resolve()?;
    let artifact = app_path(path, install.distro.as_deref())?;
    let mut cmd = linux_engine::command(install.distro.as_deref(), &install.bin)?;
    cmd.args(["devapp", "inspect", &artifact, "--json"]);
    let output = proc::output(&mut cmd, Duration::from_secs(120))
        .context("x86Sim could not inspect the build. Check the build format and Linux unzip, tar and gzip tools")?;
    let data: Value = serde_json::from_slice(&output).context("invalid x86Sim build report")?;
    build_report(path, &data)
}

fn build_report(path: &Path, data: &Value) -> Result<Value> {
    let binaries = data["binaries"]
        .as_array()
        .context("missing x86Sim binaries")?;
    ensure!(
        data["schema"] == 1
            && data["converted"] == false
            && data["kind"].is_string()
            && !binaries.is_empty()
            && binaries
                .iter()
                .all(|b| b["path"].is_string() && b["changed"] == false),
        "unexpected x86Sim inspection result"
    );
    // A simulator ZIP can use Payload/ and include a second x86_64 slice.
    // x86Sim labels such archives "ipa" and can emit the same conversion
    // notice as for device builds. Classify using all Mach-O platforms.
    let target = if binaries.iter().all(|b| b["platform"] == 7) {
        "ios_simulator"
    } else if binaries.iter().all(|b| b["platform"] == 2) {
        "ios_device"
    } else {
        "mixed_or_other"
    };
    let ext = path
        .extension()
        .and_then(|v| v.to_str())
        .unwrap_or_default();
    let format = if ext.eq_ignore_ascii_case("gz") {
        "tar.gz".to_string()
    } else {
        ext.to_ascii_lowercase()
    };
    // Omit temporary paths and bound the RPC response for large dependency trees.
    let rows: Vec<_> = binaries
        .iter()
        .take(64)
        .map(|b| {
            let extra: Vec<_> = b["dropped_slices"]
                .as_array()
                .into_iter()
                .flatten()
                .take(8)
                .map(diagnostic)
                .collect();
            json!({"path":diagnostic(&b["path"]), "platform":b["platform"].as_u64(),
               "platform_name":diagnostic(&b["platform_name"]), "changed":false,
               "encrypted":b["encrypted"].as_bool(), "extra_architectures":extra})
        })
        .collect();
    let notes = data["notes"]
        .as_array()
        .map(Vec::as_slice)
        .unwrap_or_default();
    let messages: Vec<_> = notes.iter().take(16).map(|note| {
        if target != "ios_device" && note == "a device build: install converts it for the simulator" {
            "x86Sim reports that installation needs a conversion. Inspection left the build unchanged.".to_owned()
        } else {
            diagnostic(note)
        }
    }).collect();
    Ok(json!({
        "schema":1,"scope":"metadata_only","kind":diagnostic(&data["kind"]),
        "format":format,"target_platform":target,
        "converted":false,"binary_count":binaries.len(),"binaries":rows,"notes":messages,
        "truncated":binaries.len()>64 || notes.len()>16
    }))
}

struct Mcp {
    rpc: Rpc,
    distro: Option<String>,
    exact_tap: bool,
    wave2: bool,
    m2: bool,
}
impl Mcp {
    fn open() -> Result<Self> {
        let install = LinuxEngine::X86Sim.resolve()?;
        let mut cmd = linux_engine::command(install.distro.as_deref(), &install.bin)?;
        cmd.arg("mcp");
        let client =
            Rpc::spawn(cmd).context("starting x86sim mcp (check MOBILE_X86SIM_BIN)")?;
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
        Ok(Self {
            rpc: client,
            distro: install.distro,
            exact_tap: hello["capabilities"]["experimental"]["mobileRunnerExactTap"] == true,
            wave2: hello["capabilities"]["experimental"]["mobileRunnerWave2"] == true,
            m2: hello["capabilities"]["experimental"]["mobileRunnerM2"] == true,
        })
    }

    fn is_dead(&self) -> bool {
        self.rpc.is_dead()
    }

    fn call(&self, name: &str, args: Value, timeout: Duration) -> Result<Value> {
        let result = self
            .rpc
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

    fn phones(&self, timeout: Duration) -> Result<Value> {
        let mut result = match self.call("phones_list", json!({"sample_cpu": false}), timeout) {
            Ok(r) => r,
            Err(_) => self.call("phones_list", json!({}), timeout)?,
        };
        let data = result["structuredContent"].take();
        ensure!(
            data["phones"].is_array(),
            "x86Sim phones_list did not return a phones array"
        );
        Ok(data)
    }

    /// Queries a single phone's status in O(1) when the server supports Track M2's
    /// `phone_status` tool, falling back to `phones_list` on older launchers.
    fn phone_status(&self, phone: &str, timeout: Duration) -> Result<Value> {
        if self.m2 {
            if let Ok(mut result) = self.call("phone_status", json!({"phone": phone}), timeout) {
                let data = result["structuredContent"].take();
                if data["phones"].is_array() {
                    return Ok(data);
                }
            }
        }
        self.phones(timeout)
    }
}

fn shared_mcp() -> Result<Arc<Mcp>> {
    use std::sync::{LazyLock, Mutex};
    static SHARED: LazyLock<Mutex<Option<Arc<Mcp>>>> = LazyLock::new(Default::default);
    let mut slot = SHARED.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(client) = slot.as_ref() {
        if !client.is_dead() {
            return Ok(client.clone());
        }
        *slot = None;
    }
    let fresh = Arc::new(Mcp::open()?);
    *slot = Some(fresh.clone());
    Ok(fresh)
}

fn with_shared_mcp<T>(f: impl Fn(&Mcp) -> Result<T>) -> Result<T> {
    let first = shared_mcp()?;
    match f(&first) {
        Ok(val) => Ok(val),
        Err(_err) if first.is_dead() => {
            let fresh = shared_mcp()?;
            f(&fresh)
        }
        Err(err) => Err(err),
    }
}

// Explicit check only. Starting WSL and probing Vulkan on each Studio refresh
// would be expensive. A missing runtime is a useful report, not an RPC error.
pub fn check_host() -> Result<Value> {
    let response = with_shared_mcp(|mcp| mcp.call("host_check", json!({"aot":false}), RPC_TIMEOUT))?;
    host_report(&response["structuredContent"])
}

fn host_report(data: &Value) -> Result<Value> {
    ensure!(
        data["schema"] == 1 && data["ready"].is_boolean(),
        "invalid x86Sim host_check report"
    );
    // Omit the duplicate prose report, paths, queue owners and GPU sockets.
    let mut report = json!({"schema":1,"ready":data["ready"]});
    let mut truncated = false;
    for key in ["checks", "phones"] {
        let rows = data[key]
            .as_array()
            .with_context(|| format!("missing x86Sim host_check {key}"))?;
        truncated |= rows.len() > 64;
        let mut items = Vec::new();
        for row in rows.iter().take(64) {
            ensure!(
                row["name"].is_string() && row["level"].is_string() && row["detail"].is_string(),
                "invalid x86Sim host_check {key} row"
            );
            let mut item = json!({});
            for field in ["name", "level", "detail", "fix", "model", "os", "state"] {
                if let Some(s) = row[field].as_str() {
                    let clipped = diagnostic(&row[field]);
                    truncated |= clipped.len() < s.len();
                    item[field] = Value::String(clipped);
                }
            }
            if key == "phones" {
                item["home"] = json!(row["home"].as_bool());
                item["responsive"] = json!(row["responsive"].as_bool());
            }
            items.push(item);
        }
        report[key] = Value::Array(items);
    }
    let limits = &data["limits"];
    if let Some(can_boot) = limits["can_boot"].as_bool() {
        let reasons = limits["reasons"]
            .as_array()
            .context("missing x86Sim limit reasons")?;
        truncated |= reasons.len() > 8;
        let reasons: Vec<_> = reasons
            .iter()
            .take(8)
            .map(|reason| {
                let clipped = diagnostic(reason);
                truncated |= reason.as_str().is_some_and(|s| clipped.len() < s.len());
                clipped
            })
            .collect();
        report["limits"] = json!({"can_boot":can_boot,"reasons":reasons});
    }
    if truncated {
        report["truncated"] = json!(true);
    }
    Ok(report)
}

pub fn list_phones() -> Result<Value> {
    // phones_list deliberately spends one second sampling CPU on older x86Sim.
    // The picker only needs names and installed runtimes. Reuse one persistent
    // MCP connection to avoid paying a cold WSL/x86sim startup per call.
    let response = with_shared_mcp(|mcp| mcp.call("sim_devices", json!({}), RPC_TIMEOUT))?;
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
        phone["hung"] != true,
        "x86Sim {name:?} is unresponsive"
    );
    Ok(phone)
}

// "home" is a marker for this boot, not a guarantee that input still works.
// v0.13.2 instance::Summary omits unprobed fields. health::InputState::None
// means input is unavailable by configuration, unlike a socket starting up.
fn input_ready(device: &Value, phone: &str) -> Result<bool> {
    ensure!(
        device["locked"] != true,
        "x86Sim {phone:?} is locked. Start and unlock it in x86Sim before retrying"
    );
    if let Some(input) = device["input"].as_str() {
        ensure!(
            !input.starts_with("none:"),
            "x86Sim {phone:?} has no input service. Check SimulatorHID and X86SIM_HID"
        );
        if input != "ready" {
            return Ok(false);
        }
    }
    Ok(device["backboardd"] != false)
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
    pub paused: bool,
    client: Arc<Mcp>,
    started: bool,
    last_launch: Option<String>,
    _lock: File,
}

/// Snapshot rows only. The original tap references and secure fields do not
/// survive the wait, even when another step follows it in the same matrix.
pub(crate) struct WaitScreen {
    rows: Vec<Value>,
    truncated: bool,
}

impl WaitScreen {
    pub(crate) fn snapshot(self, options: &Snapshot) -> Result<Value> {
        options.validate()?;
        Ok(options.page("x86sim", self.rows.into_iter(), self.truncated))
    }

    /// Returns the cached tap coordinates for an exact visible, actionable
    /// element so a matrix `wait_for` followed immediately by `tap_element`
    /// skips a second AX tree walk.
    pub(crate) fn center(&self, label: &str) -> Option<(i32, i32)> {
        let row = self.rows.iter().find(|r| {
            r["actionable"] == true && (r["id"] == label || r["label"] == label)
        })?;
        let x = row["x"].as_i64()? as i32;
        let y = row["y"].as_i64()? as i32;
        Some((x, y))
    }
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
            paused: false,
            client: shared_mcp()?,
            started: false,
            last_launch: None,
            _lock: lock,
        };
        let mut first = true;
        let mut grace = Instant::now();
        let deadline = grace + Duration::from_secs(240);
        let mut poll_ms = 250u64;
        loop {
            let remaining = deadline.saturating_duration_since(Instant::now());
            ensure!(
                !remaining.is_zero(),
                "x86Sim {phone:?} did not reach an interactive home screen (SpringBoard and input) in 240s"
            );
            let list = sim.client.phone_status(phone, remaining.min(RPC_TIMEOUT))?;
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
                    poll_ms = 250;
                }
                Some("running") if device["paused"] == true => {
                    let r = sim.call("sim_resume", json!({}), RPC_TIMEOUT)?;
                    ensure!(
                        r["structuredContent"]["paused"] == false,
                        "x86Sim did not confirm resume"
                    );
                    grace = Instant::now();
                    poll_ms = 100;
                }
                Some("running")
                    if device["home"] == true
                        && device["responsive"] != false
                        && input_ready(device, phone)? =>
                {
                    return Ok(sim)
                }
                Some("starting" | "running") => grace = Instant::now(),
                Some("off") if Instant::now() < grace => {}
                Some("off") => bail!("x86Sim {phone:?} stopped during boot"),
                state => bail!("x86Sim {phone:?} cannot start in state {state:?}"),
            }
            first = false;
            thread::sleep(
                Duration::from_millis(poll_ms).min(deadline.saturating_duration_since(Instant::now())),
            );
            poll_ms = (poll_ms * 2).min(1000);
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

    pub fn pause(&mut self) -> Result<()> {
        if !self.paused {
            let r = self.call("sim_pause", json!({}), RPC_TIMEOUT)?;
            ensure!(
                r["structuredContent"]["paused"] == true,
                "x86Sim did not confirm pause"
            );
            self.paused = true;
        }
        Ok(())
    }

    pub fn resume(&mut self) -> Result<()> {
        if self.paused {
            let r = self.call("sim_resume", json!({}), RPC_TIMEOUT)?;
            ensure!(
                r["structuredContent"]["paused"] == false,
                "x86Sim did not confirm resume"
            );
            self.paused = false;
        }
        Ok(())
    }

    pub fn stop(&mut self) -> Result<()> {
        self.paused = false;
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
        let staged = stage_app_path(path, self.client.distro.as_deref())?;
        self.call(
            "app_install",
            json!({"path": staged}),
            Duration::from_secs(180),
        )?;
        Ok(())
    }

    pub fn launch(&mut self, id: &str) -> Result<()> {
        ensure!(!id.trim().is_empty(), "bundle id required");
        // A crash during startup is reported as an app_launch failure. Keep
        // that bundle available for diagnostics without launching it again.
        self.last_launch = Some(id.to_owned());
        // x86Sim's simctl bridge can wait 50s for a launch, 120s for a
        // restarted SpringBoard and another 50s for its reply, then check
        // the PID and watch for crashes. A short RPC timeout kills the MCP
        // session, losing access to the result and logs. Send only once.
        self.call(
            "app_launch",
            json!({"bundle_id":id, "after":"none"}),
            Duration::from_secs(300),
        )?;
        Ok(())
    }

    pub fn logs(&mut self, lines: u16) -> Result<String> {
        let id = self
            .last_launch
            .as_deref()
            .context("no x86Sim launch request in this session to identify the app for logs")?;
        let lines = lines.clamp(1, 1000);
        let args =
            json!({"bundle_id":id,"lines":lines,"translator":lines.min(20),"relaunch":false});
        let reply = self.call("app_logs", args, RPC_TIMEOUT)?;
        let log = reply["structuredContent"]["log"]
            .as_str()
            .context("missing x86Sim app log")?;
        // recent_logs bounds the combined translator, crash and app output.
        Ok(log.to_owned())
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

    pub(crate) fn wait_for(
        &mut self,
        label: &str,
        timeout: Duration,
        poll_ms: Option<u32>,
    ) -> Result<WaitScreen> {
        ensure!(!label.trim().is_empty(), "empty x86Sim label");
        if self.client.wave2 {
            // Wave 2 runs exact find_exact polling in-process inside x86Sim,
            // avoiding repeated WSL2 pipe roundtrips and full tree serializations.
            let mut args = json!({
                "target": label,
                "exact": true,
                "json": true,
                "timeout": timeout.as_secs_f64().max(0.1)
            });
            if let Some(ms) = poll_ms {
                args["poll_ms"] = json!(ms.clamp(10, 5000));
            }
            let mut reply = self.call("wait_for", args, timeout + RPC_TIMEOUT)?;
            let data = reply["structuredContent"].take();
            if data["phone"] == self.phone && data["elements"].is_array() {
                let elements = data["elements"].as_array().unwrap();
                return Ok(WaitScreen {
                    rows: elements.iter().filter_map(element).collect(),
                    truncated: data["truncated"] == true,
                });
            }
        }
        // x86Sim's wait_for accepts substrings (e.g. "Saved" in "Not Saved")
        // and returns only prose. Check the original, uncropped records.
        let deadline = Instant::now() + timeout;
        let mut interval = Duration::from_millis(poll_ms.unwrap_or(100).clamp(50, 5000).into());
        loop {
            let screen = self.screen()?;
            let elements = screen["elements"].as_array().unwrap();
            if elements.iter().any(|row| matches_label(row, label)) {
                return Ok(WaitScreen {
                    rows: elements.iter().filter_map(element).collect(),
                    truncated: screen["truncated"] == true,
                });
            }
            let remaining = deadline.saturating_duration_since(Instant::now());
            ensure!(!remaining.is_zero(), "timed out waiting for {label:?}");
            thread::sleep(remaining.min(interval));
            ensure!(Instant::now() < deadline, "timed out waiting for {label:?}");
            if poll_ms.is_none() {
                interval = (interval * 2).min(Duration::from_millis(500));
            }
        }
    }

    pub fn preview_capture(
        &mut self,
        max_width: Option<u32>,
        previous: Option<&str>,
    ) -> Result<crate::capture::Frame> {
        if self.client.wave2 {
            let mut args = json!({"format": "png", "settle": false});
            if let Some(mw) = max_width {
                args["max_width"] = json!(mw);
            }
            if let Some(seq) = previous
                .and_then(|t| t.strip_prefix("x86-"))
                .and_then(|s| s.split('-').next())
                .and_then(|n| n.parse::<u64>().ok())
            {
                args["if_none_match"] = json!(seq);
            }
            if let Ok(reply) = self.call("screenshot", args, RPC_TIMEOUT) {
                let sc = &reply["structuredContent"];
                if sc["unchanged"] == true {
                    return Ok(crate::capture::Frame::Unchanged);
                }
                if let Ok(png) = png_image(&reply) {
                    if let Some(seq) = sc["seq"].as_u64() {
                        let native = sc["native_width"]
                            .as_u64()
                            .zip(sc["native_height"].as_u64())
                            .map(|(w, h)| (w as u32, h as u32));
                        let tag = format!("x86-{seq}-{}", max_width.unwrap_or(0));
                        return Ok(crate::capture::Frame::PreviewReady { tag, png, native });
                    }
                    return Ok(crate::capture::Frame::Png(png));
                }
            }
        }
        Ok(crate::capture::Frame::Png(self.screenshot()?))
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
        ensure!(!label.trim().is_empty(), "empty x86Sim label");
        if self.client.exact_tap {
            // The patched launcher resolves and presses on one fresh AX tree.
            // A lost response must never fall through to a second press.
            let hold_ms = if self.client.wave2 { 35 } else { 40 };
            return self.action("tap", json!({"exact_label":label, "hold_ms":hold_ms}));
        }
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

fn matches_label(row: &Value, label: &str) -> bool {
    visible(row) && (row["id"] == label || (row["label"] == label && !secure(row)))
}

fn exact_ref(screen: &Value, label: &str) -> Result<String> {
    ensure!(!label.trim().is_empty(), "empty x86Sim label");
    let row = screen["elements"]
        .as_array()
        .context("missing x86Sim elements")?
        .iter()
        .find(|row| row["enabled"] != false && matches_label(row, label))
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
    // The frame uses the same pixels as the center and the hit point.
    let edge = |i: usize| frame[i].as_f64();
    if let (Some(x), Some(y), Some(w), Some(h)) = (edge(0), edge(1), edge(2), edge(3)) {
        if let Some(bounds) = snapshot::pixel_bounds(x, y, w, h, 1.) {
            out["bounds"] = json!(bounds);
        }
    }
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn local_builds_match_x86sim_directory_and_archive_types() -> Result<()> {
        let dir = tempfile::tempdir()?;
        for ext in [
            "app",
            "XCARCHIVE",
            "ipa",
            "zip",
            "tar",
            "TAR.GZ",
            "tgz",
            "gz",
            "apk",
        ] {
            let file = dir.path().join(format!("CI build.{ext}"));
            let folder = dir.path().join(format!("Xcode build.{ext}"));
            fs::write(&file, b"fixture")?;
            fs::create_dir(&folder)?;
            assert_eq!(
                local_build(&file),
                matches!(ext, "ipa" | "zip" | "tar" | "TAR.GZ" | "tgz")
            );
            assert_eq!(local_build(&folder), matches!(ext, "app" | "XCARCHIVE"));
        }
        assert!(!local_build(&dir.path().join("missing.tar.gz")));
        assert!(!local_build(Path::new("https://example.invalid/app.zip")));
        Ok(())
    }

    #[test]
    fn host_report_bounds_diagnostics_and_requires_real_readiness() -> Result<()> {
        let phone = json!({"name":"qa","level":"ok","detail":"off","home":false,
            "responsive":null,"state":"off","path":"/private/path"});
        let mut data = json!({"schema":1,"ready":true,"phones":vec![phone; 65],
            "checks":[{"name":"GPU","level":"warn","detail":"λ".repeat(1030)}]});
        let report = host_report(&data)?;
        assert_eq!(report["truncated"], true);
        assert_eq!(report["phones"].as_array().unwrap().len(), 64);
        assert_eq!(report["phones"][0]["home"], false);
        assert!(report["phones"][0].get("path").is_none());
        assert_eq!(report["checks"][0]["detail"], "λ".repeat(1024));
        data["ready"] = json!("true");
        assert!(host_report(&data).is_err());
        Ok(())
    }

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
    fn use_exact_visible_refs_and_keep_password_values_out_of_snapshots() -> Result<()> {
        let screen = json!({"elements":[
            {"role":"button","label":"Save","ref":"e1","covered":true},
            {"role":"button","label":"Save","ref":"e2","offscreen":true},
            {"role":"button","label":"Save","ref":"e3","enabled":false},
            {"role":"button","label":"Save","id":"confirm","ref":"e4","frame":[10,20,20,40],"selected":true},
            {"role":"securefield","label":"secret","value":"secret","id":"password","ref":"e5","hit":[11,22]}
        ]});
        let rows = &screen["elements"];
        assert!(!matches_label(&rows[0], "Save"));
        assert!(!matches_label(&rows[1], "Save"));
        assert!(matches_label(&rows[2], "Save")); // visible but disabled
        assert!(!matches_label(&rows[3], "Sav"));
        assert!(!matches_label(&rows[3], "save"));
        assert!(matches_label(&rows[3], "confirm"));
        assert!(!matches_label(&rows[4], "secret"));
        assert!(matches_label(&rows[4], "password"));
        assert!(!matches_label(&json!({"value":"Save"}), "Save"));
        assert_eq!(exact_ref(&screen, "Save")?, "@e4");
        assert_eq!(exact_ref(&screen, "confirm")?, "@e4");
        assert!(exact_ref(&screen, "Sav").is_err());
        assert!(exact_ref(&screen, "secret").is_err());
        assert!(element(&screen["elements"][1]).is_none());
        let button = element(&screen["elements"][3]).unwrap();
        assert_eq!(button["x"], 20);
        assert_eq!(button["y"], 40);
        assert_eq!(button["bounds"], json!([10, 20, 20, 40]));
        assert_eq!(button["selected"], true);
        let field = element(&screen["elements"][4]).unwrap();
        assert!(!field.to_string().contains("secret"));
        assert_eq!(field["x"], 11);
        assert!(
            field.get("bounds").is_none(),
            "a hit point is not a rectangle"
        );
        Ok(())
    }

    #[test]
    fn classify_the_binaries_independently_of_the_archive_layout() -> Result<()> {
        let mut data = json!({
            "schema":1, "kind":"ipa", "converted":false,
            "notes":["a device build: install converts it for the simulator"],
            "binaries":[{"platform":7, "path":"Demo", "changed":false, "dropped_slices":["x86_64"]}]
        });
        let path = Path::new("Build.Simulator.ZIP");
        let report = build_report(path, &data)?;
        assert_eq!(report["kind"], "ipa");
        assert_eq!(report["format"], "zip");
        assert_eq!(report["target_platform"], "ios_simulator");
        assert_eq!(
            report["binaries"][0]["extra_architectures"],
            json!(["x86_64"])
        );
        assert!(!report["notes"].to_string().contains("device build"));
        data["binaries"][0]["platform"] = json!(2);
        assert_eq!(build_report(path, &data)?["target_platform"], "ios_device");
        let rows = data["binaries"].as_array_mut().unwrap();
        rows.resize(64, rows[0].clone());
        rows.push(json!({"path":"Framework", "platform":7, "changed":false}));
        let report = build_report(path, &data)?;
        assert_eq!(report["target_platform"], "mixed_or_other");
        assert_eq!(report["truncated"], true);
        assert_eq!(report["binaries"].as_array().unwrap().len(), 64);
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

    #[test]
    fn select_phone_allows_paused_standby_but_rejects_hung() -> Result<()> {
        let list = json!({"phones":[
            {"name":"mr-paused","id":"device-a64-mr-paused","installed":true,"paused":true,"hung":false,"state":"running"},
            {"name":"mr-hung","id":"device-a64-mr-hung","installed":true,"paused":false,"hung":true,"state":"running"}
        ]});
        assert_eq!(select_phone(&list, "mr-paused")?["paused"], true);
        assert!(select_phone(&list, "mr-hung").is_err());
        Ok(())
    }

    #[test]
    fn wait_screen_reuses_cached_exact_center_coordinates() {
        let screen = WaitScreen {
            rows: vec![
                json!({"role":"button","label":"General","actionable":true,"x":120,"y":340}),
                json!({"role":"text","label":"Heading","actionable":false,"x":50,"y":60}),
            ],
            truncated: false,
        };
        assert_eq!(screen.center("General"), Some((120, 340)));
        assert_eq!(screen.center("Heading"), None);
        assert_eq!(screen.center("Missing"), None);
    }
}
