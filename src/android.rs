use crate::proc::{output, sdk_tool, OwnedChild};
use anyhow::{bail, ensure, Context, Result};
use std::{
    io::{ErrorKind, Read},
    net::TcpListener,
    path::Path,
    process::Command,
    thread,
    time::{Duration, Instant},
};
use wait_timeout::ChildExt;

pub fn adb() -> Command {
    Command::new(sdk_tool("platform-tools", "adb"))
}
pub fn emulator() -> Command {
    Command::new(sdk_tool("emulator", "emulator"))
}

#[derive(Clone, Debug, Default, serde::Serialize)]
pub struct DeviceInfo {
    pub model: String,
    pub android_version: Option<String>,
    pub api: Option<u32>,
    pub screen: Option<String>,
    pub abi: Option<String>,
    pub avd: Option<String>,
}

impl DeviceInfo {
    pub fn summary(&self) -> String {
        let mut parts = Vec::new();
        if !self.model.is_empty() {
            parts.push(self.model.clone());
        }
        match (&self.android_version, self.api) {
            (Some(v), Some(api)) => parts.push(format!("Android {v} (API {api})")),
            (Some(v), None) => parts.push(format!("Android {v}")),
            (None, Some(api)) => parts.push(format!("API {api}")),
            (None, None) => {}
        }
        if let Some(s) = &self.screen {
            parts.push(s.clone());
        }
        parts.join(" · ")
    }
}

fn api_to_android(api: u32) -> Option<&'static str> {
    Some(match api {
        29 => "10",
        30 => "11",
        31 => "12",
        32 => "12L",
        33 => "13",
        34 => "14",
        35 => "15",
        36 => "16",
        _ => return None,
    })
}

fn pretty_device_name(manufacturer: &str, name: &str) -> String {
    let clean = name
        .replace('_', " ")
        .split_whitespace()
        .map(|w| {
            let mut cs = w.chars();
            match cs.next() {
                Some(c) => format!("{}{}", c.to_uppercase(), cs.as_str()),
                None => String::new(),
            }
        })
        .collect::<Vec<_>>()
        .join(" ");
    let m = manufacturer.trim();
    if !m.is_empty()
        && !m.eq_ignore_ascii_case("unknown")
        && !clean.to_lowercase().starts_with(&m.to_lowercase())
    {
        format!("{m} {clean}").trim().to_string()
    } else {
        clean
    }
}

fn avd_home_dir() -> Option<std::path::PathBuf> {
    if let Some(p) = std::env::var_os("ANDROID_AVD_HOME") {
        return Some(std::path::PathBuf::from(p));
    }
    if let Some(p) = std::env::var_os("ANDROID_USER_HOME") {
        return Some(std::path::PathBuf::from(p).join("avd"));
    }
    let home = std::env::var_os("HOME").or_else(|| std::env::var_os("USERPROFILE"))?;
    Some(std::path::PathBuf::from(home).join(".android").join("avd"))
}

pub fn avd_info(avd: &str) -> DeviceInfo {
    let mut info = DeviceInfo {
        avd: Some(avd.to_string()),
        ..Default::default()
    };
    let Some(cfg_path) = avd_home_dir().map(|d| d.join(format!("{avd}.avd")).join("config.ini"))
    else {
        return info;
    };
    let Ok(text) = std::fs::read_to_string(cfg_path) else {
        return info;
    };
    let mut mfr = String::new();
    let mut dev = String::new();
    let mut w = None::<String>;
    let mut h = None::<String>;
    for line in text.lines() {
        let Some((k, v)) = line.split_once('=') else {
            continue;
        };
        let (k, v) = (k.trim(), v.trim());
        match k {
            "hw.device.manufacturer" => mfr = v.to_string(),
            "hw.device.name" => dev = v.to_string(),
            "hw.lcd.width" => w = Some(v.to_string()),
            "hw.lcd.height" => h = Some(v.to_string()),
            "abi.type" if !v.is_empty() => info.abi = Some(v.to_string()),
            "image.sysdir.1" => {
                if let Some(api) = v
                    .split('/')
                    .find_map(|seg| seg.strip_prefix("android-"))
                    .and_then(|n| n.split('-').next())
                    .and_then(|n| n.parse::<u32>().ok())
                {
                    info.api = Some(api);
                    info.android_version = api_to_android(api).map(str::to_string);
                }
            }
            _ => {}
        }
    }
    if !dev.is_empty() {
        info.model = pretty_device_name(&mfr, &dev);
    }
    if let (Some(w), Some(h)) = (w, h) {
        info.screen = Some(format!("{w}×{h}"));
    }
    info
}

fn running_avd(serial: &str) -> Option<String> {
    let name = output(
        adb().args(["-s", serial, "emu", "avd", "name"]),
        Duration::from_secs(2),
    )
    .ok()?;
    let first = std::str::from_utf8(&name).ok()?.lines().next()?.trim();
    (valid_name(first) && !first.eq_ignore_ascii_case("OK")).then(|| first.to_owned())
}

pub fn running_avds(devices: &str) -> std::collections::BTreeMap<&str, String> {
    devices
        .lines()
        .filter_map(|line| {
            let mut parts = line.split_whitespace();
            let serial = parts.next()?;
            if !serial.starts_with("emulator-") || parts.next()? != "device" {
                return None;
            }
            Some((serial, running_avd(serial)?))
        })
        .collect()
}

pub fn discover_avds(names: &str) -> Vec<serde_json::Value> {
    names
        .lines()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(|name| {
            let info = avd_info(name);
            serde_json::json!({
                "name": name,
                "model": info.model,
                "android_version": info.android_version,
                "api": info.api,
                "screen": info.screen,
                "abi": info.abi,
                "summary": info.summary(),
            })
        })
        .collect()
}

fn sdk_roots() -> Vec<std::path::PathBuf> {
    let mut roots = Vec::new();
    for var in ["ANDROID_HOME", "ANDROID_SDK_ROOT"] {
        if let Some(p) = std::env::var_os(var) {
            roots.push(std::path::PathBuf::from(p));
        }
    }
    if let Some(h) = std::env::var_os(if cfg!(windows) { "USERPROFILE" } else { "HOME" }) {
        let h = std::path::PathBuf::from(h);
        roots.push(h.join(".cache/mobile-qa/sdk"));
        roots.push(h.join("Android/Sdk"));
        roots.push(h.join("Library/Android/sdk"));
        roots.push(h.join("AppData/Local/Android/Sdk"));
    }
    roots.push(crate::proc::home().join("sdk"));
    roots
}

fn cmdline_tool(name: &str) -> std::path::PathBuf {
    let bin = if cfg!(windows) {
        format!("{name}.bat")
    } else {
        name.to_string()
    };
    for root in sdk_roots() {
        for rel in ["cmdline-tools/latest/bin", "tools/bin"] {
            let p = root.join(rel).join(&bin);
            if p.is_file() {
                return p;
            }
        }
    }
    std::path::PathBuf::from(bin)
}

pub fn host_abi() -> &'static str {
    if cfg!(target_arch = "aarch64") {
        "arm64-v8a"
    } else {
        "x86_64"
    }
}

pub fn list_device_profiles() -> Vec<serde_json::Value> {
    let mut cmd = Command::new(cmdline_tool("avdmanager"));
    cmd.args(["list", "device"]);
    let Ok(out) = output(&mut cmd, Duration::from_secs(15)) else {
        return Vec::new();
    };
    let mut items = Vec::new();
    let mut cur_id = String::new();
    let mut cur_name = String::new();
    let mut cur_oem = String::new();
    let flush = |items: &mut Vec<serde_json::Value>,
                 id: &mut String,
                 name: &mut String,
                 oem: &mut String| {
        if !id.is_empty() && !name.is_empty() {
            let lower = id.to_lowercase();
            let priority = if lower.starts_with("pixel_7")
                || lower.starts_with("pixel_8")
                || lower.starts_with("pixel_9")
            {
                0
            } else if lower.starts_with("pixel_6") || lower.starts_with("pixel_5") {
                1
            } else if lower.starts_with("pixel") {
                2
            } else if lower.contains("phone") || lower.contains("fold") || lower.contains("tablet")
            {
                3
            } else {
                4
            };
            items.push(serde_json::json!({
                "id": id.clone(),
                "name": name.clone(),
                "oem": oem.clone(),
                "priority": priority
            }));
        }
        id.clear();
        name.clear();
        oem.clear();
    };
    for line in String::from_utf8_lossy(&out).lines() {
        let t = line.trim();
        if let Some(rest) = t.strip_prefix("id:") {
            flush(&mut items, &mut cur_id, &mut cur_name, &mut cur_oem);
            if let Some(q1) = rest.find('"') {
                if let Some(q2) = rest[q1 + 1..].find('"') {
                    cur_id = rest[q1 + 1..q1 + 1 + q2].to_string();
                }
            }
        } else if let Some(rest) = t.strip_prefix("Name:") {
            cur_name = rest.trim().to_string();
        } else if let Some(rest) = t.strip_prefix("OEM :") {
            cur_oem = rest.trim().to_string();
        }
    }
    flush(&mut items, &mut cur_id, &mut cur_name, &mut cur_oem);
    items.sort_by(|a, b| {
        let pa = a["priority"].as_u64().unwrap_or(9);
        let pb = b["priority"].as_u64().unwrap_or(9);
        pa.cmp(&pb)
            .then_with(|| a["name"].as_str().cmp(&b["name"].as_str()))
    });
    items
}

pub fn installed_system_images() -> Vec<serde_json::Value> {
    let mut seen = std::collections::BTreeSet::new();
    let mut out = Vec::new();
    for root in sdk_roots() {
        let base = root.join("system-images");
        let Ok(apis) = std::fs::read_dir(&base) else {
            continue;
        };
        for api_dir in apis.flatten() {
            let api_name = api_dir.file_name().to_string_lossy().to_string();
            let Some(api) = api_name
                .strip_prefix("android-")
                .and_then(|s| s.split('-').next())
                .and_then(|s| s.parse::<u32>().ok())
            else {
                continue;
            };
            let Ok(variants) = std::fs::read_dir(api_dir.path()) else {
                continue;
            };
            for var_dir in variants.flatten() {
                let variant = var_dir.file_name().to_string_lossy().to_string();
                let Ok(abis) = std::fs::read_dir(var_dir.path()) else {
                    continue;
                };
                for abi_dir in abis.flatten() {
                    let abi = abi_dir.file_name().to_string_lossy().to_string();
                    if !abi_dir.path().is_dir() {
                        continue;
                    }
                    let pkg = format!("system-images;{api_name};{variant};{abi}");
                    if seen.insert(pkg.clone()) {
                        out.push(serde_json::json!({
                            "package": pkg,
                            "api": api,
                            "android_version": api_to_android(api).unwrap_or(""),
                            "variant": variant,
                            "abi": abi
                        }));
                    }
                }
            }
        }
    }
    out.sort_by(|a, b| b["api"].as_u64().cmp(&a["api"].as_u64()));
    out
}

pub fn catalog() -> serde_json::Value {
    let abi = host_abi();
    let installed = installed_system_images();
    let available_apis: Vec<serde_json::Value> = [35u32, 34, 33, 32, 31, 30, 29]
        .into_iter()
        .map(|api| {
            let ver = api_to_android(api).unwrap_or("");
            let installed_variants: Vec<String> = installed
                .iter()
                .filter(|img| {
                    img["api"].as_u64() == Some(api as u64) && img["abi"].as_str() == Some(abi)
                })
                .filter_map(|img| img["variant"].as_str().map(str::to_string))
                .collect();
            serde_json::json!({
                "api": api,
                "android_version": ver,
                "label": format!("Android {ver} (API {api})"),
                "installed_variants": installed_variants
            })
        })
        .collect();
    serde_json::json!({
        "abi": abi,
        "has_avdmanager": cmdline_tool("avdmanager").is_file() || which_exists("avdmanager"),
        "has_sdkmanager": cmdline_tool("sdkmanager").is_file() || which_exists("sdkmanager"),
        "profiles": list_device_profiles(),
        "installed_images": installed,
        "available_apis": available_apis
    })
}

fn which_exists(name: &str) -> bool {
    let bin = if cfg!(windows) {
        format!("{name}.bat")
    } else {
        name.to_string()
    };
    std::env::var_os("PATH")
        .map(|p| std::env::split_paths(&p).any(|d| d.join(&bin).is_file()))
        .unwrap_or(false)
}

fn valid_name(s: &str) -> bool {
    !s.is_empty()
        && s.len() <= 64
        && !s.starts_with('-')
        && s.chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | '.'))
}

fn run_with_stdin(cmd: &mut Command, input: &[u8], timeout: Duration) -> Result<String> {
    use std::io::Write;
    use std::process::Stdio;
    let mut child = cmd
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .with_context(|| format!("failed to start {:?}", cmd.get_program()))?;
    if let Some(mut stdin) = child.stdin.take() {
        let _ = stdin.write_all(input);
    }
    let status = match child.wait_timeout(timeout)? {
        Some(s) => s,
        None => {
            let _ = child.kill();
            let _ = child.wait();
            bail!("command timed out after {}s", timeout.as_secs());
        }
    };
    let mut stdout = Vec::new();
    let mut stderr = Vec::new();
    if let Some(mut o) = child.stdout.take() {
        let _ = o.read_to_end(&mut stdout);
    }
    if let Some(mut e) = child.stderr.take() {
        let _ = e.read_to_end(&mut stderr);
    }
    if !status.success() {
        bail!(
            "command failed ({status}): {}",
            String::from_utf8_lossy(&stderr).trim()
        );
    }
    Ok(String::from_utf8_lossy(&stdout).into_owned())
}

pub fn create_avd(
    name: &str,
    device: &str,
    api: u32,
    variant: &str,
    download: bool,
) -> Result<DeviceInfo> {
    ensure!(
        valid_name(name),
        "invalid AVD name (use letters, digits, _, -, .)"
    );
    ensure!(
        !device.is_empty() && !device.starts_with('-'),
        "invalid device profile"
    );
    ensure!(
        (29..=36).contains(&api),
        "supported Android API levels: 29..=36"
    );
    ensure!(
        matches!(variant, "default" | "google_apis" | "google_apis_playstore"),
        "variant must be default, google_apis, or google_apis_playstore"
    );
    let abi = host_abi();
    let pkg = format!("system-images;android-{api};{variant};{abi}");
    let is_installed = installed_system_images()
        .iter()
        .any(|img| img["package"].as_str() == Some(pkg.as_str()));
    if !is_installed {
        ensure!(
            download,
            "system image {pkg} is not installed (pass download: true to install via sdkmanager)"
        );
        let mut sdk = Command::new(cmdline_tool("sdkmanager"));
        sdk.args(["--install", &pkg]);
        run_with_stdin(
            &mut sdk,
            b"y
y
y
y
y
y
y
y
",
            Duration::from_secs(600),
        )
        .with_context(|| format!("failed to download Android image {pkg}"))?;
    }
    let mut avd = Command::new(cmdline_tool("avdmanager"));
    avd.args([
        "create", "avd", "--force", "-n", name, "-k", &pkg, "-d", device,
    ]);
    run_with_stdin(
        &mut avd,
        b"no
",
        Duration::from_secs(60),
    )
    .with_context(|| format!("failed to create AVD {name}"))?;
    Ok(avd_info(name))
}

pub fn delete_avd(name: &str) -> Result<()> {
    ensure!(valid_name(name), "invalid AVD name");
    let mut avd = Command::new(cmdline_tool("avdmanager"));
    avd.args(["delete", "avd", "-n", name]);
    output(&mut avd, Duration::from_secs(30))?;
    Ok(())
}

pub struct Android {
    pub serial: String,
    pub info: DeviceInfo,
    pub paused: bool,
    owned: Option<OwnedChild>,
    console_touch: bool,
    console_capture: bool,
    last_tap: Option<Instant>,
}
impl Android {
    pub fn attach(serial: String) -> Result<Self> {
        ensure!(!serial.is_empty(), "select an adb serial from devices");
        let mut device = Self {
            serial,
            info: DeviceInfo::default(),
            paused: false,
            owned: None,
            console_touch: false,
            console_capture: false,
            last_tap: None,
        };
        ensure!(
            device.text(&["get-state"])?.trim() == "device",
            "device unavailable"
        );
        device.probe_info(None);
        Ok(device)
    }
    fn probe_info(&mut self, avd: Option<&str>) {
        let mut info = avd.map(avd_info).unwrap_or_default();
        if info.avd.is_none() {
            if let Some(name) = running_avd(&self.serial) {
                info = avd_info(&name);
            }
        }
        if self
            .serial
            .strip_prefix("emulator-")
            .is_some_and(|port| port.parse::<u16>().is_ok())
            && std::env::var_os("ADB_SERVER_SOCKET").is_none()
            && std::env::var_os("ANDROID_ADB_SERVER_ADDRESS").is_none()
            && std::env::var("MOBILE_ANDROID_CONSOLE").as_deref() != Ok("0")
        {
            self.console_touch = self
                .text(&["emu", "help", "event", "mouse"])
                .is_ok_and(|help| help.contains("event mouse"));
            self.console_capture = true;
        }
        if self.serial.starts_with("emulator-") && self.owned.is_none() {
            // A paused guest cannot serve shell or getprop requests.
            self.paused = self
                .text(&["emu", "avd", "status"])
                .is_ok_and(|status| status.contains("virtual device is stopped"));
            if self.paused {
                self.info = info;
                return;
            }
        }
        if let Ok(raw) = self.text(&[
            "shell",
            "echo M=$(getprop ro.product.model); echo F=$(getprop ro.product.manufacturer); echo R=$(getprop ro.build.version.release); echo S=$(getprop ro.build.version.sdk); echo A=$(getprop ro.product.cpu.abi); wm size",
        ]) {
            let mut prop_model = String::new();
            let mut prop_mfr = String::new();
            for line in raw.lines().map(str::trim) {
                if let Some(v) = line.strip_prefix("M=") {
                    prop_model = v.trim().to_string();
                } else if let Some(v) = line.strip_prefix("F=") {
                    prop_mfr = v.trim().to_string();
                } else if let Some(v) = line.strip_prefix("R=").filter(|v| !v.is_empty()) {
                    info.android_version = Some(v.trim().to_string());
                } else if let Some(v) = line.strip_prefix("S=").and_then(|v| v.trim().parse::<u32>().ok()) {
                    info.api = Some(v);
                } else if let Some(v) = line.strip_prefix("A=").filter(|v| !v.is_empty()) {
                    info.abi = Some(v.trim().to_string());
                } else if let Some(v) = line.strip_prefix("Physical size:") {
                    info.screen = Some(v.trim().replace('x', "×"));
                }
            }
            if info.model.is_empty() && !prop_model.is_empty() {
                info.model = pretty_device_name(&prop_mfr, &prop_model);
            }
        }
        self.info = info;
    }
    pub fn start(avd: &str, window: bool, read_only: bool) -> Result<Self> {
        let gpu = std::env::var("MOBILE_ANDROID_GPU").unwrap_or_else(|_| "auto".into());
        ensure!(
            matches!(
                gpu.as_str(),
                "auto" | "host" | "software" | "lavapipe" | "swiftshader" | "swangle"
            ),
            "unsupported Android GPU mode"
        );
        ensure!(!avd.is_empty() && !avd.starts_with('-'), "invalid AVD name");
        let listener = TcpListener::bind(("127.0.0.1", 0))?;
        listener.set_nonblocking(true)?;
        let report = format!("tcp:{}", listener.local_addr()?.port());
        let mut cmd = emulator();
        let ram_mb = std::env::var("MOBILE_ANDROID_RAM_MB").unwrap_or_else(|_| "1024".to_string());
        let cores = std::env::var("MOBILE_ANDROID_CORES").unwrap_or_else(|_| "2".to_string());
        cmd.args([
            "-avd",
            avd,
            "-report-console",
            &report,
            "-no-audio",
            "-no-boot-anim",
            "-no-snapshot",
            "-no-metrics",
            "-camera-back",
            "none",
            "-camera-front",
            "none",
            "-cores",
            &cores,
            "-gpu",
            &gpu,
        ]);
        if !window {
            cmd.arg("-no-window");
        }
        if read_only {
            cmd.arg("-read-only");
        }
        cmd.args(["-qemu", "-m", &ram_mb]);
        let mut child = OwnedChild::spawn(&mut cmd)?;
        let until = Instant::now() + Duration::from_secs(180);
        let port = loop {
            child.alive()?;
            match listener.accept() {
                Ok((sock, _)) => {
                    sock.set_read_timeout(Some(Duration::from_secs(3)))?;
                    let mut value = String::new();
                    sock.take(16).read_to_string(&mut value)?;
                    break value
                        .trim()
                        .parse::<u16>()
                        .context("invalid emulator console port")?;
                }
                Err(e) if e.kind() == ErrorKind::WouldBlock => {}
                Err(e) => return Err(e.into()),
            }
            ensure!(Instant::now() < until, "emulator did not report its port");
            thread::sleep(Duration::from_millis(100));
        };
        let mut device = Self {
            serial: format!("emulator-{port}"),
            info: avd_info(avd),
            paused: false,
            owned: Some(child),
            console_touch: false,
            console_capture: false,
            last_tap: None,
        };
        loop {
            device.check()?;
            if device
                .text(&["shell", "getprop", "sys.boot_completed"])
                .is_ok_and(|v| v.trim() == "1")
            {
                device.probe_info(Some(avd));
                return Ok(device);
            }
            ensure!(Instant::now() < until, "Android boot timed out");
            thread::sleep(Duration::from_millis(400));
        }
    }
    pub fn check(&mut self) -> Result<()> {
        if let Some(c) = &mut self.owned {
            c.alive()?;
        }
        Ok(())
    }
    pub fn cmd(&self) -> Command {
        let mut c = adb();
        c.args(["-s", &self.serial]);
        c
    }
    pub fn text(&self, args: &[&str]) -> Result<String> {
        Ok(String::from_utf8(output(
            self.cmd().args(args),
            Duration::from_secs(15),
        )?)?)
    }
    pub fn install(&self, path: &Path) -> Result<()> {
        let path = path.canonicalize().context("APK path")?;
        let bytes = output(
            self.cmd().args(["install", "-r"]).arg(path),
            Duration::from_secs(120),
        )?;
        let text = String::from_utf8_lossy(&bytes);
        ensure!(
            text.lines().any(|s| s.trim() == "Success"),
            "install failed: {text}"
        );
        Ok(())
    }
    pub fn launch(&self, package: &str) -> Result<()> {
        ensure!(
            !package.is_empty()
                && package
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_')),
            "invalid Android package name"
        );
        // Resolve the launcher activity without starting a Java monkey process.
        // Fall back for older Android versions and ambiguous launcher intents.
        let launcher = self.text(&[
            "shell",
            "cmd",
            "package",
            "resolve-activity",
            "--brief",
            "-a",
            "android.intent.action.MAIN",
            "-c",
            "android.intent.category.LAUNCHER",
            "-p",
            package,
        ]);
        if let Some(component) = launcher
            .as_deref()
            .ok()
            .and_then(|s| s.lines().last())
            .map(str::trim)
        {
            if component.split_once('/').is_some_and(|(pkg, activity)| {
                pkg == package
                    && !activity.is_empty()
                    && activity
                        .bytes()
                        .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'$'))
            }) {
                let started = self.text(&[
                    "shell",
                    "am",
                    "start",
                    "-a",
                    "android.intent.action.MAIN",
                    "-c",
                    "android.intent.category.LAUNCHER",
                    "-f",
                    "0x10200000",
                    "-n",
                    &format!("'{component}'"),
                    "2>&1",
                ])?;
                ensure!(
                    started.contains("Starting: Intent") && !started.contains("Error:"),
                    "launch failed: {started}"
                );
                return Ok(());
            }
        }
        let text = self.text(&[
            "shell",
            "monkey",
            "-p",
            package,
            "-c",
            "android.intent.category.LAUNCHER",
            "1",
        ])?;
        ensure!(text.contains("Events injected: 1"), "launch failed: {text}");
        Ok(())
    }
    pub fn source(&self) -> Result<String> {
        // Unique device-side path avoids collisions with other test clients.
        static DUMP: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        let counter = DUMP.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let path = format!(
            "/data/local/tmp/mobile-runner-{}-{counter}.xml",
            std::process::id()
        );
        let result = (|| {
            self.text(&["shell", "uiautomator", "dump", &path])?;
            let xml = self.text(&["exec-out", "cat", &path])?;
            roxmltree::Document::parse(&xml).context("invalid UI hierarchy")?;
            Ok(xml)
        })();
        let _ = self.text(&["shell", "rm", "-f", &path]);
        result
    }
    fn touch(&self, x: i32, y: i32, down: bool) -> Result<()> {
        let state = if down { "1" } else { "0" };
        let reply = self.text(&[
            "emu",
            "event",
            "mouse",
            &x.to_string(),
            &y.to_string(),
            "0",
            state,
        ])?;
        ensure!(reply.trim() == "OK", "emulator touch failed: {reply}");
        Ok(())
    }
    pub fn tap(&mut self, x: i32, y: i32) -> Result<()> {
        if self.console_touch {
            self.touch(x, y, true)?;
            self.touch(x, y, false)?;
            self.last_tap = Some(Instant::now());
            return Ok(());
        }
        self.text(&["shell", "input", "tap", &x.to_string(), &y.to_string()])?;
        Ok(())
    }
    pub fn swipe(&self, x: i32, y: i32, x2: i32, y2: i32, ms: u32) -> Result<()> {
        if self.console_touch {
            self.touch(x, y, true)?;
            let mut last = (x, y);
            let moves = crate::proc::swipe_steps(x, y, x2, y2, ms, |px, py| {
                self.touch(px, py, true)?;
                last = (px, py);
                Ok(())
            });
            // Release even if an intermediate event failed. Never replay a partial swipe.
            return moves.and(self.touch(last.0, last.1, false));
        }
        self.text(&[
            "shell",
            "input",
            "swipe",
            &x.to_string(),
            &y.to_string(),
            &x2.to_string(),
            &y2.to_string(),
            &ms.to_string(),
        ])?;
        Ok(())
    }
    fn emulator_png(&self) -> Result<Vec<u8>> {
        // Emulator generates its own filename. A private empty directory prevents
        // name collisions between simultaneous sessions and stale frames on failure.
        let dir = crate::capture::directory()?;
        let path = dir.path().to_str().context("non-UTF8 capture path")?;
        let reply = self.text(&["emu", "screenrecord", "screenshot", path])?;
        ensure!(reply.trim() == "OK", "emulator screenshot failed");
        let file = dir.path().read_dir()?.next().context("no screenshot")??;
        ensure!(file.file_type()?.is_file(), "invalid screenshot");
        let image = crate::capture::read(&file.path())?;
        ensure!(
            image.starts_with(b"\x89PNG\r\n\x1a\n") && image.ends_with(b"IEND\xaeB\x60\x82"),
            "incomplete PNG"
        );
        Ok(image)
    }
    pub fn screenshot(&mut self) -> Result<Vec<u8>> {
        if self.console_capture {
            // Console input returns before the guest has drawn the result. Give
            // Android a few vsyncs before paying for a full-resolution PNG.
            if let Some(tap) = self.last_tap.take() {
                if let Some(delay) = Duration::from_millis(55).checked_sub(tap.elapsed()) {
                    thread::sleep(delay);
                }
            }
            if let Ok(image) = self.emulator_png() {
                return Ok(image);
            }
            self.console_capture = false;
        }
        output(
            self.cmd().args(["exec-out", "screencap", "-p"]),
            Duration::from_secs(15),
        )
    }
    pub fn key(&self, key: &str) -> Result<()> {
        let code = match key {
            "home" => "KEYCODE_HOME",
            "back" => "KEYCODE_BACK",
            "recents" => "KEYCODE_APP_SWITCH",
            "power" => "KEYCODE_POWER",
            "volume_up" => "KEYCODE_VOLUME_UP",
            "volume_down" => "KEYCODE_VOLUME_DOWN",
            "enter" => "KEYCODE_ENTER",
            "backspace" => "KEYCODE_DEL",
            _ => bail!("unsupported key: {key}"),
        };
        self.text(&["shell", "input", "keyevent", code])?;
        Ok(())
    }
    pub fn pause(&mut self) -> Result<()> {
        ensure!(
            self.serial.starts_with("emulator-"),
            "only emulators can pause"
        );
        if !self.paused {
            let _ = self.text(&["emu", "avd", "stop"])?;
            self.paused = true;
        }
        Ok(())
    }
    pub fn resume(&mut self) -> Result<()> {
        if self.paused {
            let _ = self.text(&["emu", "avd", "start"])?;
            self.paused = false;
        }
        Ok(())
    }
    pub fn stop(&mut self) -> Result<()> {
        if let Some(c) = &mut self.owned {
            if c.0.try_wait()?.is_some() {
                return Ok(());
            }
        }
        if self.owned.is_some() {
            self.text(&["emu", "kill"])?;
            if let Some(c) = &mut self.owned {
                let _ = c.0.wait_timeout(Duration::from_secs(8))?;
            }
        }
        Ok(())
    }
}

pub fn center(xml: &str, label: &str) -> Result<(i32, i32)> {
    let doc = roxmltree::Document::parse(xml)?;
    for node in doc.descendants().filter(|n| n.is_element()) {
        if ["text", "resource-id", "content-desc"]
            .iter()
            .any(|k| node.attribute(*k) == Some(label))
        {
            let bounds = node.attribute("bounds").context("element has no bounds")?;
            let values: Vec<i32> = bounds
                .split(['[', ']', ','])
                .filter(|v| !v.is_empty())
                .map(str::parse)
                .collect::<Result<_, _>>()?;
            if let [l, t, r, b] = values[..] {
                ensure!(r > l && b > t, "empty element bounds");
                return Ok((l + (r - l) / 2, t + (b - t) / 2));
            }
            bail!("invalid element bounds");
        }
    }
    bail!("element not found: {label}")
}
