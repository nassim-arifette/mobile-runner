use crate::proc::{output, output_with_input, read_limited, sdk_roots, sdk_tool, OwnedChild};
use anyhow::{bail, ensure, Context, Result};
use std::{
    io::{BufRead, BufReader, ErrorKind, Read, Write},
    net::{TcpListener, TcpStream},
    path::Path,
    process::Command,
    sync::{Condvar, Mutex},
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
    // The SDK image name can differ from the runtime SDK_INT on previews.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub image_version: Option<String>,
    pub screen: Option<String>,
    pub abi: Option<String>,
    pub avd: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub ui_reader: Option<&'static str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tap_backend: Option<&'static str>,
}

impl DeviceInfo {
    fn image_label(&self) -> Option<String> {
        Some(release_label(
            self.image_version.as_deref().unwrap_or_default(),
            self.android_version.as_deref()?,
        ))
    }

    pub fn summary(&self) -> String {
        let mut parts = Vec::new();
        if !self.model.is_empty() {
            parts.push(self.model.clone());
        }
        match (&self.android_version, self.api) {
            (Some(v), Some(api)) => {
                let image = self.image_version.as_deref().filter(|s| s.contains('.'));
                if let Some(version) = image {
                    let label = release_label(version, v);
                    parts.push(format!("{label} (image {version}, device API {api})"));
                } else {
                    parts.push(format!("Android {v} (API {api})"));
                }
            }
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

// On preview images ro.build.version.release and SDK_INT can still
// describe the previous stable release. Keep those raw fields intact.
fn release_label(version: &str, android_version: &str) -> String {
    match version {
        "38.0-beta1" => "Android 18 Beta 1".into(),
        "37.2" => "Android 17 QPR2".into(),
        "37.1" => "Android 17 QPR1".into(),
        _ => format!("Android {android_version}"),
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
        37 => "17",
        38 => "18",
        _ => return None,
    })
}

// sdkmanager names the base API 36 image android-36, while API 37
// uses android-37.0. Preserve the minor release when selecting an image.
const RELEASES: &[(u32, u32, Option<&str>)] = &[
    (38, 0, Some("beta1")),
    (37, 2, None),
    (37, 1, None),
    (37, 0, None),
    (36, 1, None),
    (36, 0, None),
    (35, 0, None),
    (34, 0, None),
    (33, 0, None),
    (32, 0, None),
    (31, 0, None),
    (30, 0, None),
    (29, 0, None),
];

fn image_version(api: u32, minor: u32, preview: Option<&str>) -> Result<String> {
    ensure!(
        RELEASES.contains(&(api, minor, preview)),
        "unsupported Android release. See device_catalog for api, api_minor and preview"
    );
    let mut version = if minor != 0 || api >= 37 {
        format!("{api}.{minor}")
    } else {
        api.to_string()
    };
    if let Some(tag) = preview {
        version.push('-');
        version.push_str(tag);
    }
    Ok(version)
}

fn image_variants(api: u32, minor: u32) -> &'static [&'static str] {
    match (api, minor) {
        (37, 1..) | (38.., _) => &["google_apis_ps16k", "google_apis_playstore_ps16k"],
        (36, 1) => &[
            "google_apis",
            "google_apis_playstore",
            "google_apis_ps16k",
            "google_apis_playstore_ps16k",
        ],
        (35.., _) => &[
            "default",
            "google_apis",
            "google_apis_playstore",
            "google_apis_ps16k",
            "google_apis_playstore_ps16k",
        ],
        _ => &["default", "google_apis", "google_apis_playstore"],
    }
}

fn image_api(dir: &str) -> Option<(u32, u32)> {
    let version = dir.strip_prefix("android-")?.split('-').next()?;
    let (api, minor) = version.split_once('.').unwrap_or((version, "0"));
    Some((api.parse().ok()?, minor.parse().ok()?))
}

fn guest_memory(api: Option<u32>, requested: Option<&str>) -> Result<String> {
    let mb: u32 = requested
        .unwrap_or("1024")
        .parse()
        .context("invalid MOBILE_ANDROID_RAM_MB")?;
    ensure!(mb > 0, "MOBILE_ANDROID_RAM_MB must be positive");
    // Android Emulator 37.1.11+ enforces a 4 GiB floor for API 37 phones.
    Ok(if api >= Some(37) { mb.max(4096) } else { mb }.to_string())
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

fn avd_has_quickboot(avd: &str) -> bool {
    avd_home_dir().is_some_and(|d| {
        d.join(format!("{avd}.avd"))
            .join("snapshots")
            .join("default_boot")
            .join("ram.img")
            .is_file()
    })
}

fn resolve_quickboot(avd: &str, env_val: Option<&str>) -> bool {
    match env_val {
        Some("1") => true,
        Some("0") => false,
        _ => avd_has_quickboot(avd),
    }
}

fn default_display_scale(window: bool, env_val: Option<String>) -> Option<String> {
    match env_val {
        Some(v) if v == "1" || v == "1.0" || v.eq_ignore_ascii_case("native") => None,
        Some(v) => Some(v),
        // Headless test workers default to 0.5x display scale (4x smaller framebuffer/GL memory).
        // Pass MOBILE_ANDROID_LCD_SCALE=1 or native for full-resolution captures.
        None if !window => Some("0.5".to_string()),
        None => None,
    }
}

fn validate_snapshot_tag(tag: &str) -> Result<()> {
    ensure!(
        !tag.is_empty()
            && tag.len() <= 64
            && tag
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-')),
        "snapshot tag must be 1..64 ASCII letters, digits, '_' or '-'"
    );
    Ok(())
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
                if let Some((dir, (api, _))) = v
                    .split(['/', '\\'])
                    .find_map(|dir| image_api(dir).map(|id| (dir, id)))
                {
                    info.image_version = dir.strip_prefix("android-").map(str::to_owned);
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
    let serials: Vec<&str> = devices
        .lines()
        .filter_map(|line| {
            let mut parts = line.split_whitespace();
            let serial = parts.next()?;
            (serial.starts_with("emulator-") && parts.next()? == "device").then_some(serial)
        })
        .collect();
    if serials.len() <= 1 {
        return serials
            .into_iter()
            .filter_map(|serial| Some((serial, running_avd(serial)?)))
            .collect();
    }
    std::thread::scope(|scope| {
        let jobs: Vec<_> = serials
            .into_iter()
            .map(|serial| (serial, scope.spawn(move || running_avd(serial))))
            .collect();
        jobs.into_iter()
            .filter_map(|(serial, handle)| Some((serial, handle.join().ok()??)))
            .collect()
    })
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
                "image_version": info.image_version,
                "image_label": info.image_label(),
                "screen": info.screen,
                "abi": info.abi,
                "summary": info.summary(),
            })
        })
        .collect()
}

fn cmdline_tool(name: &str) -> std::path::PathBuf {
    let bin = if cfg!(windows) {
        format!("{name}.bat")
    } else {
        name.to_string()
    };
    for root in sdk_roots() {
        // The SDK can install 22.0 alongside an older "latest" bootstrap.
        // Prefer a new enough latest, otherwise use the known decimal-aware SDK.
        let tools = root.join("cmdline-tools");
        let latest = std::fs::read_to_string(tools.join("latest/source.properties"))
            .ok()
            .and_then(|text| {
                text.lines().find_map(|line| {
                    let (key, value) = line.split_once('=')?;
                    if key.trim() != "Pkg.Revision" {
                        return None;
                    }
                    value.trim().split('.').next()?.parse::<u32>().ok()
                })
            });
        if latest.is_some_and(|version| version < 22) {
            let upgraded = tools.join("22.0/bin").join(&bin);
            if upgraded.is_file() {
                return upgraded;
            }
        }
        for rel in [
            "cmdline-tools/latest/bin",
            "cmdline-tools/22.0/bin",
            "tools/bin",
        ] {
            let p = root.join(rel).join(&bin);
            if p.is_file() {
                return p;
            }
        }
    }
    std::path::PathBuf::from(bin)
}

fn sdk_command(name: &str) -> Command {
    let mut command = Command::new(cmdline_tool(name));
    if cfg!(windows) && std::env::var_os("JAVA_HOME").is_none_or(|s| s.is_empty()) {
        let fallback = std::env::var_os("LOCALAPPDATA")
            .map(|dir| std::path::PathBuf::from(dir).join("mobile-runner/jdk"));
        if let Some(jdk) = std::iter::once(crate::proc::home().join("jdk"))
            .chain(fallback)
            .find(|dir| dir.join("bin/java.exe").is_file())
        {
            command.env("JAVA_HOME", jdk);
        }
    }
    command
}

pub fn host_abi() -> &'static str {
    if cfg!(target_arch = "aarch64") {
        "arm64-v8a"
    } else {
        "x86_64"
    }
}

pub fn list_device_profiles() -> Vec<serde_json::Value> {
    let mut cmd = sdk_command("avdmanager");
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
                || lower.starts_with("pixel_10")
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
            let Some((api, minor)) = image_api(&api_name) else {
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
                    if !abi_dir.path().join("system.img").is_file() {
                        continue;
                    }
                    let pkg = format!("system-images;{api_name};{variant};{abi}");
                    if seen.insert(pkg.clone()) {
                        out.push(serde_json::json!({
                            "package": pkg,
                            "api": api,
                            "api_minor": minor,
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

fn available_apis(installed: &[serde_json::Value], abi: &str) -> Vec<serde_json::Value> {
    RELEASES
        .iter()
        .map(|&(api, minor, preview)| {
            let ver = api_to_android(api).unwrap_or("");
            let version = image_version(api, minor, preview).expect("supported catalog version");
            let level = version.split('-').next().unwrap();
            let label = format!("{} (API {level})", release_label(&version, ver));
            let variants = image_variants(api, minor);
            let prefix = format!("system-images;android-{version};");
            let installed_variants: Vec<String> = installed
                .iter()
                .filter(|img| {
                    img["package"]
                        .as_str()
                        .is_some_and(|p| p.starts_with(&prefix))
                        && img["abi"].as_str() == Some(abi)
                })
                .filter_map(|img| img["variant"].as_str().map(str::to_string))
                .collect();
            serde_json::json!({
                "api": api,
                "api_minor": minor,
                "android_version": ver,
                "label": label,
                "preview": preview,
                "variants": variants,
                "installed_variants": installed_variants
            })
        })
        .collect()
}

pub fn catalog() -> serde_json::Value {
    let abi = host_abi();
    let installed = installed_system_images();
    let available_apis = available_apis(&installed, abi);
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

pub fn create_avd(
    name: &str,
    device: &str,
    api: u32,
    minor: u32,
    preview: Option<&str>,
    variant: Option<&str>,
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
    let version = image_version(api, minor, preview)?;
    let choices = image_variants(api, minor);
    let variant = variant.unwrap_or(choices[0]);
    ensure!(
        choices.contains(&variant),
        "Android image {version} requires one of: {}",
        choices.join(", ")
    );
    let abi = host_abi();
    let pkg = format!("system-images;android-{version};{variant};{abi}");
    let is_installed = installed_system_images()
        .iter()
        .any(|img| img["package"].as_str() == Some(pkg.as_str()));
    if !is_installed {
        ensure!(
            download,
            "system image {pkg} is not installed (pass download: true to install via sdkmanager)"
        );
        let mut sdk = sdk_command("sdkmanager");
        sdk.args(["--install", &pkg]);
        // An agent may download packages under a license the developer has
        // reviewed. Only interactive setup may prompt for additional terms.
        output(&mut sdk, Duration::from_secs(1200)).with_context(|| {
            format!(
                "failed to download {pkg}. Check SDK licenses using mobile-runner setup android"
            )
        })?;
        ensure!(
            installed_system_images()
                .iter()
                .any(|img| img["package"] == pkg),
            "image {pkg} was skipped. Run sdkmanager interactively to review the required license"
        );
    }
    let mut avd = sdk_command("avdmanager");
    avd.args(["create", "avd", "-n", name, "-k", &pkg, "-d", device]);
    output_with_input(&mut avd, Duration::from_secs(60), b"no\n")
        .with_context(|| format!("failed to create AVD {name}"))?;
    if api >= 35 {
        // Only edit a newly created template, before the first boot. The
        // SDK's 800 MiB Pixel default can fill up during Android 17 setup.
        let home = avd_home_dir().context("missing AVD home")?;
        if version.contains('.') {
            fix_new_target(&home.join(format!("{name}.ini")), &version)?;
        }
        let cfg = home.join(format!("{name}.avd")).join("config.ini");
        let original = std::fs::read_to_string(&cfg).context("read new AVD config")?;
        std::fs::write(&cfg, new_profile(&original, api)).context("size new AVD")?;
    }
    Ok(avd_info(name))
}

// Older SDK tools can write android-0 for decimal API levels. On API 37
// this can put SurfaceFlinger in a restart loop, even with working graphics.
// Only correct the exact placeholder on a template we have just created.
fn fix_new_target(path: &Path, version: &str) -> Result<()> {
    let text = std::fs::read_to_string(path).context("read new AVD target")?;
    let expected = format!("target=android-{version}");
    let mut lines: Vec<_> = text.lines().collect();
    if lines.contains(&expected.as_str()) {
        return Ok(());
    }
    let target = lines
        .iter_mut()
        .find(|line| **line == "target=android-0")
        .context("unexpected AVD target. Use Android SDK Command-line Tools 22.0 or later")?;
    *target = &expected;
    std::fs::write(path, lines.join("\n") + "\n").context("write new AVD target")
}

fn new_profile(text: &str, api: u32) -> String {
    let mut result = String::new();
    for line in text.lines() {
        if let Some((key, _)) = line.split_once('=') {
            if key.trim() == "disk.dataPartition.size" || (api >= 37 && key.trim() == "hw.ramSize")
            {
                continue;
            }
        }
        result.push_str(line);
        result.push('\n');
    }
    result.push_str("disk.dataPartition.size=6442450944\n");
    if api >= 37 {
        result.push_str("hw.ramSize=4096M\n");
    }
    result
}

pub fn delete_avd(name: &str) -> Result<()> {
    ensure!(valid_name(name), "invalid AVD name");
    let mut avd = sdk_command("avdmanager");
    avd.args(["delete", "avd", "-n", name]);
    output(&mut avd, Duration::from_secs(30))?;
    Ok(())
}

// Booting several cold guests simultaneously is much more demanding than
// running them. Hold a permit only until the guest has finished starting up.
#[derive(Default)]
struct BootGate {
    active: Mutex<usize>,
    available: Condvar,
}

struct BootPermit<'a>(&'a BootGate);

impl BootGate {
    fn acquire(&self, limit: usize) -> BootPermit<'_> {
        let mut active = self.active.lock().unwrap();
        while *active >= limit {
            active = self.available.wait(active).unwrap();
        }
        *active += 1;
        BootPermit(self)
    }
}

impl Drop for BootPermit<'_> {
    fn drop(&mut self) {
        *self.0.active.lock().unwrap() -= 1;
        self.0.available.notify_one();
    }
}

fn snapshot_args(cmd: &mut Command, read_only: bool, quickboot: bool) {
    if read_only {
        cmd.arg("-read-only");
    }
    if !quickboot {
        cmd.arg("-no-snapshot");
    } else if read_only {
        // A prepared Quick Boot image can share file-backed guest RAM across
        // instances. Never write a worker's state back to the template.
        cmd.arg("-no-snapshot-save");
    }
}

pub fn boot_parallelism() -> Result<usize> {
    std::env::var("MOBILE_ANDROID_BOOT_PARALLELISM")
        .unwrap_or_else(|_| "2".into())
        .parse::<usize>()
        .ok()
        .filter(|n| (1..=64).contains(n))
        .context("MOBILE_ANDROID_BOOT_PARALLELISM must be 1..64")
}

fn configure_vulkan(cmd: &mut Command, mode: Option<&str>) -> Result<()> {
    match mode {
        None | Some("auto") => {}
        Some("0") => {
            cmd.args(["-feature", "-Vulkan"]);
        }
        _ => bail!("MOBILE_ANDROID_VULKAN must be auto or 0"),
    }
    Ok(())
}

fn configure_display(cmd: &mut Command, scale: Option<&str>, native: Option<&str>) -> Result<()> {
    if let Some(scale) = scale {
        let factor: f32 = scale.parse().context("invalid MOBILE_ANDROID_LCD_SCALE")?;
        ensure!(
            factor > 0. && factor <= 1.,
            "MOBILE_ANDROID_LCD_SCALE must be > 0 and <= 1"
        );
        // Scale density together with the framebuffer to preserve logical layout.
        cmd.args(["-lcd-scaling-factor", &factor.to_string()]);
        // A numeric AVD skin otherwise overrides the scaled dimensions while
        // retaining the new density. Match the SDK's scaled framebuffer.
        if let Some((w, h)) = native.and_then(|size| size.split_once('×')) {
            let dimension = |s: &str| -> Result<u32> {
                let px = (s.parse::<u32>()? as f32 * factor) as u32;
                ensure!(px > 0, "scaled screen is too small");
                Ok(px)
            };
            cmd.args(["-skin", &format!("{}x{}", dimension(w)?, dimension(h)?)]);
        }
    }
    Ok(())
}

fn configure_acceleration(
    cmd: &mut Command,
    accel: Option<&str>,
    timeout: Option<&str>,
) -> Result<Duration> {
    if let Some(mode) = accel {
        ensure!(
            matches!(mode, "auto" | "on" | "off"),
            "MOBILE_ANDROID_ACCEL must be auto, on or off"
        );
        cmd.args(["-accel", mode]);
        if mode == "off" {
            // Some SDK releases require explicit consent for software translation.
            cmd.env("ANDROID_I_WANT_MY_TCG", "yes");
        }
    }
    let default = if accel == Some("off") { "480" } else { "180" };
    let secs = timeout
        .unwrap_or(default)
        .parse::<u64>()
        .ok()
        .filter(|s| (1..=1800).contains(s))
        .context("MOBILE_ANDROID_BOOT_TIMEOUT_SECS must be 1..1800")?;
    Ok(Duration::from_secs(secs))
}

// Reuse the same authenticated loopback console for gestures and screenshots.
// Only connect to standard SDK ports reported by an emulator we spawned.
struct Console(BufReader<TcpStream>);

impl Console {
    fn connect(port: u16) -> Result<Self> {
        ensure!(
            (5554..=5584).contains(&port) && port.is_multiple_of(2),
            "nonstandard console port"
        );
        let socket =
            TcpStream::connect_timeout(&([127, 0, 0, 1], port).into(), Duration::from_secs(1))?;
        Self::handshake(socket, || {
            let home = std::env::var_os(if cfg!(windows) { "USERPROFILE" } else { "HOME" })
                .context("missing user home")?;
            let path = Path::new(&home).join(".emulator_console_auth_token");
            let bytes = read_limited(std::fs::File::open(path)?, 4096)?;
            Ok(String::from_utf8(bytes)?)
        })
    }

    fn handshake(socket: TcpStream, token: impl FnOnce() -> Result<String>) -> Result<Self> {
        socket.set_nodelay(true)?;
        socket.set_read_timeout(Some(Duration::from_secs(3)))?;
        socket.set_write_timeout(Some(Duration::from_secs(3)))?;
        let mut console = Self(BufReader::new(socket));
        let greeting = console.receive()?;
        ensure!(
            greeting.starts_with("Android Console: "),
            "unexpected console greeting"
        );
        if greeting.lines().next() == Some("Android Console: Authentication required") {
            let token = token()?;
            let token = token.trim();
            ensure!(
                !token.is_empty() && token.bytes().all(|b| b.is_ascii_graphic()),
                "invalid console token"
            );
            console.command(&format!("auth {token}"))?;
        }
        Ok(console)
    }

    fn receive(&mut self) -> Result<String> {
        let mut input = self.0.by_ref().take(16 * 1024);
        let mut reply = String::new();
        loop {
            let start = reply.len();
            ensure!(
                input.read_line(&mut reply)? > 0 && reply.ends_with('\n'),
                "incomplete console response"
            );
            let line = reply[start..].trim_end();
            if line == "OK" {
                return Ok(reply);
            }
            // Never include a command or authentication reply in errors.
            ensure!(!line.starts_with("KO"), "emulator rejected console command");
        }
    }

    fn command(&mut self, command: &str) -> Result<String> {
        ensure!(
            !command.contains(['\r', '\n', '\0']),
            "invalid console command"
        );
        self.0
            .get_mut()
            .write_all(format!("{command}\n").as_bytes())?;
        self.receive()
    }
}

// ADB's smart socket runs on the host. A shell v2 request consumes one
// connection, but avoids spawning adb and its two pipe readers for each poll,
// gesture and screenshot. Keep the SDK client for non-local transports.
fn local_adb_port() -> Option<u16> {
    if std::env::var("MOBILE_ANDROID_ADB_DIRECT").as_deref() == Ok("0")
        || std::env::var_os("ANDROID_ADB_SERVER_ADDRESS").is_some()
    {
        return None;
    }
    if let Some(socket) = std::env::var_os("ADB_SERVER_SOCKET") {
        return socket
            .to_str()?
            .strip_prefix("tcp:127.0.0.1:")?
            .parse()
            .ok();
    }
    match std::env::var_os("ANDROID_ADB_SERVER_PORT") {
        Some(port) => port.to_str()?.parse().ok(),
        None => Some(5037),
    }
}

struct AdbSocket {
    socket: TcpStream,
    deadline: Instant,
}

// Only reader startup has a second stream to check during a pending ADB read.
type AdbWatch<'a> = Option<&'a mut dyn FnMut() -> Result<()>>;

impl AdbSocket {
    fn connect(port: u16, timeout: Duration) -> Result<Self> {
        let deadline = Instant::now() + timeout;
        let socket = TcpStream::connect_timeout(
            &([127, 0, 0, 1], port).into(),
            timeout.min(Duration::from_millis(250)),
        )?;
        socket.set_nodelay(true)?;
        Ok(Self { socket, deadline })
    }

    fn remaining(&self) -> Result<Duration> {
        self.deadline
            .checked_duration_since(Instant::now())
            .filter(|d| !d.is_zero())
            .context("ADB command timed out")
    }

    fn receive(&mut self, mut bytes: &mut [u8]) -> Result<()> {
        // A stream of partial frames must not extend the command deadline.
        while !bytes.is_empty() {
            self.socket.set_read_timeout(Some(self.remaining()?))?;
            let n = self.socket.read(bytes).map_err(|error| {
                if matches!(
                    error.kind(),
                    std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut
                ) {
                    std::io::Error::new(
                        std::io::ErrorKind::TimedOut,
                        "ADB command timed out while reading a response",
                    )
                } else {
                    error
                }
            })?;
            ensure!(n != 0, "incomplete ADB response");
            bytes = &mut bytes[n..];
        }
        Ok(())
    }

    fn receive_watched(&mut self, mut bytes: &mut [u8], watch: &mut AdbWatch<'_>) -> Result<()> {
        let Some(check) = watch else {
            return self.receive(bytes);
        };
        // A blocking receive timeout can leave a Windows socket unusable.
        // Probe nonblocking until this frame completes. On error the caller
        // drops the probe and never replays an ambiguous request.
        self.socket.set_nonblocking(true)?;
        let mut delay = Duration::from_millis(1);
        while !bytes.is_empty() {
            self.remaining()
                .context("ADB command timed out while reading a response")?;
            match self.socket.read(bytes) {
                Ok(0) => bail!("incomplete ADB response"),
                Ok(n) => {
                    bytes = &mut bytes[n..];
                    if !bytes.is_empty() {
                        check()?;
                    }
                }
                Err(e) if e.kind() == ErrorKind::WouldBlock => {
                    check()?;
                    thread::sleep(delay.min(self.remaining()?));
                    delay = (delay * 2).min(Duration::from_millis(50));
                }
                Err(e) if e.kind() == ErrorKind::Interrupted => continue,
                Err(e) => return Err(e.into()),
            }
        }
        self.socket.set_nonblocking(false)?;
        Ok(())
    }

    fn message(&mut self, watch: &mut AdbWatch<'_>) -> Result<String> {
        let mut size = [0; 4];
        self.receive_watched(&mut size, watch)
            .context("read ADB message length")?;
        let len = u16::from_str_radix(std::str::from_utf8(&size)?, 16)?;
        let mut bytes = vec![0; usize::from(len)];
        self.receive_watched(&mut bytes, watch)
            .context("read ADB message body")?;
        Ok(String::from_utf8(bytes)?)
    }

    // Keep an explicit rejection separate from an ambiguous transport failure.
    // ADB diagnostics can include the service name, including a private socket.
    fn request_status(&mut self, service: &str, mut watch: AdbWatch<'_>) -> Result<Option<String>> {
        let len = u16::try_from(service.len()).context("ADB request too long")?;
        ensure!(!service.contains('\0'), "invalid ADB request");
        self.socket.set_write_timeout(Some(self.remaining()?))?;
        self.socket
            .write_all(format!("{len:04x}{service}").as_bytes())?;
        let mut status = [0; 4];
        self.receive_watched(&mut status, &mut watch)
            .context("read ADB status")?;
        match &status {
            b"OKAY" => Ok(None),
            b"FAIL" => Ok(Some(self.message(&mut watch)?)),
            _ => bail!("invalid ADB status"),
        }
    }

    fn request(&mut self, service: &str) -> Result<()> {
        if let Some(reason) = self.request_status(service, None)? {
            bail!("ADB rejected request: {reason}");
        }
        Ok(())
    }

    fn get_state(port: u16, serial: &str) -> Result<String> {
        // More complex serials (e.g. IPv6 addresses) are parsed by adb itself.
        ensure!(valid_name(serial), "use SDK serial parser");
        let mut conn = Self::connect(port, Duration::from_secs(2))?;
        conn.request(&format!("host-serial:{serial}:get-state"))?;
        conn.message(&mut None)
    }

    fn transport(port: u16, serial: &str, timeout: Duration) -> Result<Self> {
        let mut conn = Self::connect(port, timeout)?;
        conn.request(&format!("host:transport:{serial}"))?;
        Ok(conn)
    }

    fn shell(mut self, command: &str) -> Result<Vec<u8>> {
        self.request(&format!("shell,v2,raw:{command}"))?;
        let mut stdout = Vec::new();
        let mut stderr = Vec::new();
        loop {
            // AOSP shell_protocol.h: stream ID, little-endian u32 size, data.
            let mut header = [0; 5];
            self.receive(&mut header)?;
            let len = u32::from_le_bytes(header[1..].try_into().unwrap()) as usize;
            let (out, limit) = match header[0] {
                1 => (&mut stdout, crate::proc::LIMIT),
                2 => (&mut stderr, 1024 * 1024),
                3 if len == 1 => {
                    let mut code = [0];
                    self.receive(&mut code)?;
                    if code[0] != 0 {
                        let detail = if stderr.is_empty() { &stdout } else { &stderr };
                        bail!(
                            "ADB shell exited with {}: {}",
                            code[0],
                            String::from_utf8_lossy(&detail[..detail.len().min(2048)]).trim()
                        );
                    }
                    return Ok(stdout);
                }
                _ => bail!("invalid ADB shell frame"),
            };
            let start = out.len();
            ensure!(len <= limit - start, "ADB response exceeds {limit} bytes");
            out.resize(start + len, 0);
            self.receive(&mut out[start..])?;
        }
    }
}

// A read-only instrumentation channel on an owned disposable AVD. Reuse
// the same UiAutomation object while asking for a fresh root on every read.
// A Quick Boot template can carry an exact copy of our tiny, single APK.
// Compare the bytes before reusing it. Package names and version numbers
// alone cannot distinguish builds signed with different ephemeral test keys.
fn same_reader(path: &Path, installed: &[u8]) -> bool {
    !installed.is_empty()
        && installed.len() <= 131_072
        && std::fs::metadata(path).is_ok_and(|m| m.is_file() && m.len() == installed.len() as u64)
        && std::fs::read(path).is_ok_and(|local| local == installed)
}

struct UiReader {
    data: Option<AdbSocket>,
    fast_poll: bool,
    taps: bool,
    extended: bool,
    // Keep 'am instrument -w' alive until after closing its UI socket.
    _instrument: AdbSocket,
}

// `am instrument -w` stays alive for the lifetime of the reader. Detect an
// early exit even if the shell itself reports success. Keep fragmented frames
// between nonblocking polls and never surface command output or socket names.
#[derive(Default)]
struct ReaderStartup {
    bytes: Vec<u8>,
    consumed: usize,
}

impl ReaderStartup {
    fn poll(&mut self, socket: &TcpStream) -> Result<()> {
        const LIMIT: usize = 64 * 1024;
        let closed = match socket
            .take((LIMIT + 1 - self.bytes.len()) as u64)
            .read_to_end(&mut self.bytes)
        {
            Ok(_) => true,
            Err(error) if error.kind() == ErrorKind::WouldBlock => false,
            Err(error) => return Err(error).context("read Android UI instrumentation status"),
        };
        ensure!(
            self.bytes.len() <= LIMIT,
            "excessive UI instrumentation output"
        );
        while self.bytes.len() - self.consumed >= 5 {
            let frame = &self.bytes[self.consumed..];
            let len = u32::from_le_bytes(frame[1..5].try_into().unwrap()) as usize;
            ensure!(
                matches!(frame[0], 1 | 2) && len <= LIMIT || frame[0] == 3 && len == 1,
                "invalid UI instrumentation shell frame"
            );
            if frame.len() < 5 + len {
                break;
            }
            if frame[0] == 3 {
                let (stdout, stderr) = self.output();
                return Err(ReaderExit::parse(frame[5], &[stdout, stderr].join(&b'\n')).into());
            }
            self.consumed += 5 + len;
        }
        ensure!(
            !closed,
            "Android UI instrumentation closed before the reader was ready"
        );
        Ok(())
    }

    /// What the instrumentation printed before its exit frame, as
    /// (stdout, stderr). Only `ReaderExit::parse` reads it.
    fn output(&self) -> (Vec<u8>, Vec<u8>) {
        let (mut stdout, mut stderr) = (Vec::new(), Vec::new());
        let mut at = 0;
        while at + 5 <= self.consumed {
            let len = u32::from_le_bytes(self.bytes[at + 1..at + 5].try_into().unwrap()) as usize;
            let data = &self.bytes[at + 5..at + 5 + len];
            match self.bytes[at] {
                1 => stdout.extend_from_slice(data),
                _ => stderr.extend_from_slice(data),
            }
            at += 5 + len;
        }
        (stdout, stderr)
    }
}

/// How `am instrument` ended before the reader was ready. Its output never
/// leaves this type: only fixed words and the result code do, because the
/// output can carry the socket name.
#[derive(Debug, Default, PartialEq)]
struct ReaderExit {
    status: u8,
    /// `INSTRUMENTATION_CODE`: 1 when the reader failed (`Reader.onStart`).
    code: Option<i32>,
    /// Where the reader stopped, one of `Reader.java`'s stage words.
    stage: Option<&'static str>,
    crashed: bool,
    missing: bool,
}

impl ReaderExit {
    const STAGES: [&'static str; 5] = ["name", "automation", "listen", "peer", "serve"];

    fn parse(status: u8, output: &[u8]) -> Self {
        let mut exit = Self {
            status,
            ..Self::default()
        };
        for line in output.split(|&b| b == b'\n') {
            let line = String::from_utf8_lossy(line);
            let line = line.trim();
            if let Some(code) = line.strip_prefix("INSTRUMENTATION_CODE: ") {
                exit.code = code.parse().ok();
            } else if let Some(stage) = line.strip_prefix("INSTRUMENTATION_RESULT: stage=") {
                exit.stage = Self::STAGES.into_iter().find(|&s| s == stage);
            } else if line.contains("shortMsg=Process crashed") {
                exit.crashed = true;
            } else if line.contains("INSTRUMENTATION_FAILED")
                || line.contains("Unable to find instrumentation")
            {
                exit.missing = true;
            }
        }
        exit
    }

    /// A busy guest can miss UiAutomation's connect timeout (5 s on
    /// Android 10) or kill the reader process. A new launch can then work.
    /// A missing reader, a rejected client or a failed `am` cannot.
    fn transient(&self) -> bool {
        self.status == 0
            && !self.missing
            && (self.crashed
                || self.stage == Some("automation")
                || (self.stage.is_none() && self.code.is_some_and(|code| code != 0)))
    }
}

impl std::fmt::Display for ReaderExit {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "Android UI instrumentation exited before the reader was ready (shell status {}",
            self.status
        )?;
        if self.missing {
            write!(f, ", reader not installed")?;
        } else if self.crashed {
            write!(f, ", reader process crashed")?;
        } else if let Some(stage) = self.stage {
            write!(f, ", reader stopped at {stage}")?;
        }
        if let Some(code) = self.code {
            write!(f, ", result {code}")?;
        }
        write!(f, ")")
    }
}

impl std::error::Error for ReaderExit {}

impl UiReader {
    /// Starts the reader, launching it again (three launches in all, within
    /// one deadline) when it ended on a transient failure, such as a busy
    /// Android 10 guest on one core that misses UiAutomation's connect timeout.
    fn connect(port: u16, serial: &str, timeout: Duration, taps: bool) -> Result<Self> {
        const LAUNCHES: u32 = 3;
        let timeout = timeout.max(Duration::from_secs(20));
        let deadline = Instant::now() + timeout;
        let mut launches = 1;
        loop {
            let error = match Self::launch(port, serial, deadline, timeout, taps) {
                Ok(reader) => return Ok(reader),
                Err(error) => error,
            };
            let pause = Duration::from_millis(500) * launches;
            let left = deadline.saturating_duration_since(Instant::now());
            let again = launches < LAUNCHES
                && left > pause + Duration::from_secs(2)
                && error
                    .downcast_ref::<ReaderExit>()
                    .is_some_and(ReaderExit::transient);
            if !again {
                return Err(if launches > 1 {
                    error.context(format!("Android UI reader launched {launches} times"))
                } else {
                    error
                });
            }
            thread::sleep(pause);
            launches += 1;
        }
    }

    fn launch(
        port: u16,
        serial: &str,
        deadline: Instant,
        timeout: Duration,
        taps: bool,
    ) -> Result<Self> {
        let mut random = [0; 16];
        getrandom::getrandom(&mut random).map_err(|e| anyhow::anyhow!("{e}"))?;
        let name = format!("mr-ui-{:032x}", u128::from_be_bytes(random));
        let protocol = if taps { "2tap" } else { "2" };
        let mut instrument = AdbSocket::transport(
            port,
            serial,
            deadline.saturating_duration_since(Instant::now()),
        )
        .context("select Android device for UI instrumentation")?;
        let rejected = instrument
            .request_status(
                &format!(
                    "shell,v2,raw:am instrument -w -e protocol {protocol} -e socket {name} org.mobilerunner.ui/.Reader"
                ),
                None,
            )
            .context("launch Android UI instrumentation")?;
        ensure!(
            rejected.is_none(),
            "ADB rejected Android UI instrumentation"
        );
        instrument.socket.set_nonblocking(true)?;
        let mut startup = ReaderStartup::default();
        let mut check = || startup.poll(&instrument.socket);
        let mut delay = Duration::from_millis(25);
        let mut attempts = 0;
        let service = format!("localabstract:{name}");
        loop {
            check()?;
            let remaining = instrument.remaining().with_context(|| {
                format!(
                    "Android UI reader socket unavailable after {}s ({attempts} probes)",
                    timeout.as_secs()
                )
            })?;
            attempts += 1;
            let mut data = AdbSocket::connect(port, remaining)
                .context("open ADB connection for Android UI reader")?;
            let rejected = data
                .request_status(&format!("host:transport:{serial}"), Some(&mut check))
                .context("select Android device for UI reader connection")?;
            ensure!(
                rejected.is_none(),
                "ADB rejected Android UI reader transport"
            );
            // Only a rejected connection is safe to retry. Once accepted,
            // the single-use listener may already belong to this client.
            if data
                .request_status(&service, Some(&mut check))
                .with_context(|| format!("connect to Android UI reader socket (probe {attempts})"))?
                .is_none()
            {
                let mut hello = [0; 4];
                data.receive_watched(&mut hello, &mut Some(&mut check))
                    .context("read Android UI reader greeting")?;
                let (fast_poll, extended) = match (&hello, taps) {
                    (b"MUI1", false) => (false, false),
                    (b"MUI2", false) | (b"MUT2", true) => (true, false),
                    (b"MUT3", true) => (true, true),
                    (_, true) => {
                        bail!("instrumented taps require API 35+ and a compatible UI APK")
                    }
                    (_, false) => bail!("unexpected UI reader protocol"),
                };
                return Ok(Self {
                    data: Some(data),
                    fast_poll,
                    taps,
                    extended,
                    _instrument: instrument,
                });
            }
            drop(data);
            check()?;
            let remaining = instrument
                .deadline
                .saturating_duration_since(Instant::now());
            thread::sleep(delay.min(remaining));
            delay = (delay * 2).min(Duration::from_millis(400));
        }
    }

    fn begin(&mut self, timeout: Duration) -> Result<AdbSocket> {
        // Discard the connection on a truncated frame or a timeout. The
        // next read must never consume the answer to an earlier request.
        let mut data = self
            .data
            .take()
            .context("Android UI reader disconnected. Restart the disposable AVD")?;
        data.deadline = Instant::now() + timeout;
        data.socket.set_write_timeout(Some(data.remaining()?))?;
        Ok(data)
    }

    fn tap(&mut self, x: i32, y: i32, timeout: Duration) -> Result<()> {
        ensure!(self.taps, "UI reader is read-only");
        let mut data = self.begin(timeout)?;
        let mut request = [3u8; 9];
        request[1..5].copy_from_slice(&x.to_be_bytes());
        request[5..9].copy_from_slice(&y.to_be_bytes());
        data.socket.write_all(&request)?;
        let mut reply = [0];
        data.receive(&mut reply)
            .context("instrumented tap delivery unknown")?;
        ensure!(reply == [1], "instrumented tap not acknowledged");
        self.data = Some(data);
        Ok(())
    }

    fn swipe(
        &mut self,
        x1: i32,
        y1: i32,
        x2: i32,
        y2: i32,
        ms: u32,
        timeout: Duration,
    ) -> Result<()> {
        ensure!(self.extended, "UI reader does not support instrumented swipe");
        let mut data = self.begin(timeout.max(Duration::from_millis(ms as u64 + 5000)))?;
        let mut request = [4u8; 21];
        request[1..5].copy_from_slice(&x1.to_be_bytes());
        request[5..9].copy_from_slice(&y1.to_be_bytes());
        request[9..13].copy_from_slice(&x2.to_be_bytes());
        request[13..17].copy_from_slice(&y2.to_be_bytes());
        request[17..21].copy_from_slice(&(ms as i32).to_be_bytes());
        data.socket.write_all(&request)?;
        let mut reply = [0];
        data.receive(&mut reply)
            .context("instrumented swipe delivery unknown")?;
        ensure!(reply == [1], "instrumented swipe not acknowledged");
        self.data = Some(data);
        Ok(())
    }

    fn key(&mut self, keycode: i32, timeout: Duration) -> Result<()> {
        ensure!(self.extended, "UI reader does not support instrumented keys");
        let mut data = self.begin(timeout)?;
        let mut request = [5u8; 5];
        request[1..5].copy_from_slice(&keycode.to_be_bytes());
        data.socket.write_all(&request)?;
        let mut reply = [0];
        data.receive(&mut reply)
            .context("instrumented key delivery unknown")?;
        ensure!(reply == [1], "instrumented key not acknowledged");
        self.data = Some(data);
        Ok(())
    }

    fn type_text(&mut self, text: &str, timeout: Duration) -> Result<bool> {
        ensure!(self.extended, "UI reader does not support instrumented text");
        let raw = text.as_bytes();
        if raw.len() > 4096 {
            return Ok(false);
        }
        let mut data = self.begin(timeout)?;
        let mut header = [6u8; 5];
        header[1..5].copy_from_slice(&(raw.len() as i32).to_be_bytes());
        data.socket.write_all(&header)?;
        data.socket.write_all(raw)?;
        let mut reply = [0];
        data.receive(&mut reply)
            .context("instrumented text delivery unknown")?;
        self.data = Some(data);
        Ok(reply == [1])
    }

    fn wait_for_exact(&mut self, label: &str, timeout: Duration) -> Result<Option<String>> {
        ensure!(self.extended, "UI reader does not support event-driven wait");
        let raw = label.as_bytes();
        ensure!(!raw.is_empty() && raw.len() <= 4096, "invalid wait label");
        let ms = timeout.as_millis().min(120_000) as i32;
        let mut data = self.begin(timeout + Duration::from_secs(5))?;
        let mut header = [7u8; 9];
        header[1..5].copy_from_slice(&ms.to_be_bytes());
        header[5..9].copy_from_slice(&(raw.len() as i32).to_be_bytes());
        data.socket.write_all(&header)?;
        data.socket.write_all(raw)?;
        let mut status = [0u8; 1];
        data.receive(&mut status)
            .context("event-driven wait_for response interrupted")?;
        if status == [0] {
            self.data = Some(data);
            return Ok(None);
        }
        ensure!(status == [1], "unexpected event-driven wait_for status");
        let mut len_buf = [0u8; 4];
        data.receive(&mut len_buf)?;
        let size = u32::from_be_bytes(len_buf) as usize;
        ensure!(size <= crate::proc::LIMIT, "UI hierarchy too large");
        let mut bytes = vec![0; size];
        data.receive(&mut bytes)?;
        self.data = Some(data);
        Ok(Some(String::from_utf8(bytes)?))
    }

    fn tap_exact(&mut self, label: &str, timeout: Duration) -> Result<bool> {
        ensure!(self.extended, "UI reader does not support in-guest tap_exact");
        let raw = label.as_bytes();
        ensure!(!raw.is_empty() && raw.len() <= 4096, "invalid tap label");
        let mut data = self.begin(timeout)?;
        let mut header = [8u8; 5];
        header[1..5].copy_from_slice(&(raw.len() as i32).to_be_bytes());
        data.socket.write_all(&header)?;
        data.socket.write_all(raw)?;
        let mut status = [0u8; 1];
        data.receive(&mut status)
            .context("instrumented tap_exact delivery unknown")?;
        ensure!(status != [2], "instrumented tap_exact injection failed");
        ensure!(
            status == [0] || status == [1],
            "unexpected instrumented tap_exact status"
        );
        self.data = Some(data);
        Ok(status == [1])
    }

    fn preview_fast(
        &mut self,
        max_width: Option<u32>,
        previous: Option<&str>,
        timeout: Duration,
    ) -> Result<Option<crate::capture::Frame>> {
        ensure!(self.extended, "UI reader does not support in-guest preview");
        let mut request = [9u8; 14];
        request[1..5].copy_from_slice(&(max_width.unwrap_or(0) as i32).to_be_bytes());
        let prev_hash = previous
            .and_then(|t| t.strip_prefix("and-"))
            .and_then(|s| s.split('-').next())
            .and_then(|h| u64::from_str_radix(h, 16).ok());
        request[5] = u8::from(prev_hash.is_some());
        request[6..14].copy_from_slice(&prev_hash.unwrap_or(0).to_be_bytes());
        let mut data = self.begin(timeout)?;
        data.socket.write_all(&request)?;
        let mut status = [0u8; 1];
        data.receive(&mut status)?;
        match status[0] {
            0 => {
                self.data = Some(data);
                Ok(Some(crate::capture::Frame::Unchanged))
            }
            1 => {
                let mut meta = [0u8; 20];
                data.receive(&mut meta)?;
                let hash = u64::from_be_bytes(meta[0..8].try_into().unwrap());
                let nat_w = u32::from_be_bytes(meta[8..12].try_into().unwrap());
                let nat_h = u32::from_be_bytes(meta[12..16].try_into().unwrap());
                let size = u32::from_be_bytes(meta[16..20].try_into().unwrap()) as usize;
                ensure!(size > 0 && size <= crate::proc::LIMIT, "preview PNG size invalid");
                let mut png = vec![0u8; size];
                data.receive(&mut png)?;
                self.data = Some(data);
                let tag = format!("and-{hash:016x}-{nat_w}x{nat_h}-{}", max_width.unwrap_or(nat_w));
                let native = max_width.filter(|&mw| mw > 0 && mw < nat_w).map(|_| (nat_w, nat_h));
                Ok(Some(crate::capture::Frame::PreviewReady { tag, png, native }))
            }
            2 => {
                self.data = Some(data);
                Ok(None)
            }
            _ => bail!("unexpected in-guest preview status"),
        }
    }

    fn read(&mut self, timeout: Duration, poll: bool) -> Result<Option<String>> {
        let mut data = self.begin(timeout)?;
        // An exact wait can check the fresh tree while an animation is running.
        // Ordinary snapshots and hit tests still request a settled window.
        let command = if self.fast_poll && poll { 2 } else { 1 };
        data.socket.write_all(&[command])?;
        let mut header = [0; 4];
        data.receive(&mut header)?;
        let size = u32::from_be_bytes(header) as usize;
        ensure!(size <= crate::proc::LIMIT, "UI hierarchy too large");
        let mut bytes = vec![0; size];
        data.receive(&mut bytes)?;
        self.data = Some(data);
        if size == 0 {
            return Ok(None);
        }
        Ok(Some(String::from_utf8(bytes)?))
    }
}

// Quick Boot can silently fall back to a cold boot. Only relax the launcher
// check if the guest was already running well before this process started it.
// /proc/uptime uses elapsed time, independent of host and guest wall clocks.
fn restored_guest(uptime: &[u8], elapsed: Duration) -> bool {
    std::str::from_utf8(uptime)
        .ok()
        .and_then(|line| line.split_whitespace().next())
        .and_then(|s| s.parse::<f64>().ok())
        .is_some_and(|secs| secs.is_finite() && secs >= elapsed.as_secs_f64() + 30.0)
}

// A cold guest can publish its UI while a splash window is still on
// top. Use the actual window identity, independent of launcher and locale.
fn foreground_window<'a>(
    dump: &'a str,
    package: Option<&str>,
    allow_wallpaper: bool,
) -> Option<&'a str> {
    let field = |key: &str| dump.lines().find_map(|line| line.trim().strip_prefix(key));
    let focus = field("mCurrentFocus=")?;
    // Pixel Launcher is transparent. A restored home screen can keep the
    // wallpaper as the top opaque window indefinitely. Require the exact
    // focused window to own the wallpaper, with the screen fully awake.
    let visible_home = allow_wallpaper
        && package.is_none()
        && dump.contains("mScreenOnFully=true")
        && field("mWallpaperTarget=") == Some(focus)
        && field("mObscuringWindow=").is_some_and(|top| top.ends_with(".ImageWallpaper}"));
    if !focus.starts_with("Window{")
        || focus.contains("Splash Screen ")
        || (!visible_home && field("mObscuringWindow=").is_some_and(|top| top != focus))
        || dump.contains("mScreenOnFully=false")
    {
        return None;
    }
    let (owner, _) = focus.split_whitespace().last()?.split_once('/')?;
    package.is_none_or(|p| owner == p).then_some(focus)
}

fn needs_input_sync(owned: bool, api: Option<u32>, windows: bool, reader: bool) -> bool {
    // On WHPX the first hierarchy can arrive before the main activity
    // replaces the splash window. The stock reader already waits for idle.
    owned && (api >= Some(37) || (windows && reader && api >= Some(35)))
}

#[derive(Clone, Copy, serde::Deserialize, schemars::JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum Readiness {
    PackageManager,
    Foreground,
}

fn package_manager_ready(output: &str) -> bool {
    let mut lines = output.lines().map(str::trim);
    lines.next() == Some("1")
        && lines
            .next()
            .is_some_and(|line| line.starts_with("package:/") && line.ends_with(".apk"))
}

fn command_timeout(owned: bool, configured: Option<&str>, launching: bool) -> Duration {
    // A cold activity can reach its welcome screen while am start -W still
    // waits for its launch report. Never send a second start to find out.
    let seconds = if owned {
        configured
            .and_then(|s| s.parse::<u64>().ok())
            .unwrap_or(if launching { 45 } else { 15 })
    } else {
        15
    };
    Duration::from_secs(seconds.clamp(15, 120))
}

pub struct Android {
    pub serial: String,
    pub info: DeviceInfo,
    pub paused: bool,
    ui_reader: Option<UiReader>,
    owned: Option<OwnedChild>,
    // Drop the child before removing its private SDK overlays.
    _sdk_tmp: Option<tempfile::TempDir>,
    save_snapshot: bool,
    adb_direct: Option<u16>,
    console: Option<Console>,
    console_touch: bool,
    console_capture: bool,
    last_input: Option<Instant>,
}
impl Android {
    fn sync_input(&self) -> bool {
        needs_input_sync(
            self.owned.is_some(),
            self.info.api,
            cfg!(windows),
            self.ui_reader.is_some(),
        )
    }

    /// Whether this session started the emulator, so that `stop` shuts it
    /// down. An attached device stays running.
    pub fn is_owned(&self) -> bool {
        self.owned.is_some()
    }

    /// Whether this session started the emulator and its process has exited,
    /// as after a crash, an out-of-memory kill or a closed emulator window.
    pub fn emulator_exited(&mut self) -> bool {
        self.owned
            .as_mut()
            .is_some_and(|child| matches!(child.child.try_wait(), Ok(Some(_))))
    }

    /// A device as `attach` or `start` leaves it, without adb. `owned` is the
    /// emulator process of a started device.
    #[cfg(test)]
    pub(crate) fn test(serial: &str, paused: bool, owned: Option<OwnedChild>) -> Self {
        Self {
            serial: serial.into(),
            ui_reader: None,
            info: DeviceInfo::default(),
            paused,
            owned,
            _sdk_tmp: None,
            save_snapshot: false,
            adb_direct: None,
            console: None,
            console_touch: false,
            console_capture: false,
            last_input: None,
        }
    }

    pub fn attach(serial: String) -> Result<Self> {
        ensure!(!serial.is_empty(), "select an adb serial from devices");
        let mut device = Self {
            serial,
            ui_reader: None,
            info: DeviceInfo::default(),
            paused: false,
            owned: None,
            _sdk_tmp: None,
            save_snapshot: false,
            adb_direct: None,
            console: None,
            console_touch: false,
            console_capture: false,
            last_input: None,
        };
        let state = match local_adb_port()
            .and_then(|port| AdbSocket::get_state(port, &device.serial).ok())
        {
            Some(state) => state,
            // The SDK starts the local server if it is not already running.
            None => device.text(&["get-state"])?,
        };
        ensure!(state.trim() == "device", "device unavailable");
        device.probe_info(None);
        Ok(device)
    }
    fn probe_info(&mut self, avd: Option<&str>) {
        let mut info = avd.map(avd_info).unwrap_or_default();
        if info.avd.is_none() && self.serial.starts_with("emulator-") {
            if let Some(name) = running_avd(&self.serial) {
                info = avd_info(&name);
            }
        }
        let port = self
            .serial
            .strip_prefix("emulator-")
            .and_then(|port| port.parse::<u16>().ok());
        // On WHPX, API 37 can return the splash frame from the console
        // after the app has handled input. Prefer Android's own input and
        // capture on those guests unless explicitly overridden.
        let prefer_adb = cfg!(windows) && self.owned.is_some() && info.api >= Some(37);
        let use_console = std::env::var("MOBILE_ANDROID_CONSOLE").map_or(!prefer_adb, |v| v != "0");
        if let Some(port) = port.filter(|_| {
            std::env::var_os("ADB_SERVER_SOCKET").is_none()
                && std::env::var_os("ANDROID_ADB_SERVER_ADDRESS").is_none()
                && use_console
        }) {
            if self.owned.is_some() {
                self.console = Console::connect(port).ok();
            }
            self.console_touch = self
                .emu(&["help", "event", "mouse"])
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
        let probe = [
            "shell",
            "echo M=$(getprop ro.product.model); echo F=$(getprop ro.product.manufacturer); echo R=$(getprop ro.build.version.release); echo S=$(getprop ro.build.version.sdk); echo A=$(getprop ro.product.cpu.abi); wm size",
        ];
        // Only this read-only probe can be retried after sending. It verifies
        // shell v2 support before enabling the direct path for other actions.
        let raw = local_adb_port()
            .and_then(|port| {
                let conn = AdbSocket::transport(port, &self.serial, self.adb_timeout()).ok()?;
                let raw = String::from_utf8(conn.shell(probe[1]).ok()?).ok()?;
                self.adb_direct = Some(port);
                Some(raw)
            })
            .or_else(|| self.text(&probe).ok());
        if let Some(raw) = raw {
            let mut prop_model = String::new();
            let mut prop_mfr = String::new();
            for line in raw.lines().map(str::trim) {
                if let Some(v) = line.strip_prefix("M=") {
                    prop_model = v.trim().to_string();
                } else if let Some(v) = line.strip_prefix("F=") {
                    prop_mfr = v.trim().to_string();
                } else if let Some(v) = line.strip_prefix("R=").filter(|v| !v.is_empty()) {
                    info.android_version = Some(v.trim().to_string());
                } else if let Some(v) = line
                    .strip_prefix("S=")
                    .and_then(|v| v.trim().parse::<u32>().ok())
                {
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
        let reader = if read_only {
            std::env::var_os("MOBILE_ANDROID_UI_APK")
                .filter(|s| !s.is_empty() && s != "0")
                .map(|s| {
                    Path::new(&s)
                        .canonicalize()
                        .context("MOBILE_ANDROID_UI_APK")
                })
                .transpose()?
        } else {
            None
        };
        let gpu = std::env::var("MOBILE_ANDROID_GPU").unwrap_or_else(|_| "auto".into());
        ensure!(
            matches!(
                gpu.as_str(),
                "auto" | "host" | "software" | "lavapipe" | "swiftshader" | "swangle"
            ),
            "unsupported Android GPU mode"
        );
        ensure!(!avd.is_empty() && !avd.starts_with('-'), "invalid AVD name");
        static BOOTS: std::sync::LazyLock<BootGate> = std::sync::LazyLock::new(BootGate::default);
        let _permit = BOOTS.acquire(boot_parallelism()?);
        let listener = TcpListener::bind(("127.0.0.1", 0))?;
        listener.set_nonblocking(true)?;
        let report = format!("tcp:{}", listener.local_addr()?.port());
        let mut cmd = emulator();
        let profile = avd_info(avd);
        let ram_mb = guest_memory(
            profile.api,
            std::env::var("MOBILE_ANDROID_RAM_MB").ok().as_deref(),
        )?;
        // Pass -memory alongside -qemu -m for every API level so the emulator
        // wrapper sizes host GL/ashmem pools to the requested RAM rather than
        // a larger hw.ramSize from config.ini.
        cmd.args(["-memory", &ram_mb]);
        let cores = std::env::var("MOBILE_ANDROID_CORES").unwrap_or_else(|_| "2".to_string());
        cmd.args([
            "-avd",
            avd,
            "-report-console",
            &report,
            "-no-audio",
            "-no-boot-anim",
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
        // The Linux SDK can crash creating a read-only overlay if /tmp is
        // absent. It looks at ANDROID_TMP, not the runner's TMPDIR.
        let sdk_tmp = if cfg!(target_os = "linux")
            && std::env::var_os("ANDROID_TMP").is_none()
            && (read_only || !Path::new("/tmp").is_dir())
        {
            let mut tmp = std::env::temp_dir();
            if !tmp.is_absolute() || !tmp.is_dir() {
                tmp = crate::proc::home().join("tmp");
                std::fs::create_dir_all(&tmp)?;
            }
            let dir = tempfile::Builder::new()
                .prefix("mobile-avd-")
                .tempdir_in(tmp)?;
            cmd.env("ANDROID_TMP", dir.path());
            Some(dir)
        } else {
            None
        };
        let scale = default_display_scale(window, std::env::var("MOBILE_ANDROID_LCD_SCALE").ok());
        configure_display(&mut cmd, scale.as_deref(), profile.screen.as_deref())?;
        configure_vulkan(
            &mut cmd,
            std::env::var("MOBILE_ANDROID_VULKAN").ok().as_deref(),
        )?;
        let timeout = configure_acceleration(
            &mut cmd,
            std::env::var("MOBILE_ANDROID_ACCEL").ok().as_deref(),
            std::env::var("MOBILE_ANDROID_BOOT_TIMEOUT_SECS")
                .ok()
                .as_deref(),
        )?;
        let quickboot = resolve_quickboot(avd, std::env::var("MOBILE_ANDROID_QUICKBOOT").ok().as_deref());
        snapshot_args(&mut cmd, read_only, quickboot);
        if read_only && !quickboot {
            // Disposable cold workers do not need a persistent cache image or
            // its extra host page-cache overhead.
            cmd.arg("-no-cache");
        }
        cmd.args(["-qemu", "-m", &ram_mb]);
        crate::proc::enable_linux_ksm(&mut cmd);
        let started = Instant::now();
        let mut child = OwnedChild::spawn_logged(&mut cmd, std::env::var_os("MOBILE_ANDROID_LOG"))?;
        let until = Instant::now() + timeout;
        let port = loop {
            child.alive()?;
            let remaining = until.saturating_duration_since(Instant::now());
            ensure!(!remaining.is_zero(), "emulator did not report its port");
            match listener.accept() {
                Ok((sock, _)) => {
                    sock.set_read_timeout(Some(remaining.min(Duration::from_secs(3))))?;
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
            thread::sleep(remaining.min(Duration::from_millis(100)));
        };
        drop(listener);
        // A refusal drops `child`, which stops the emulator.
        let serial = reserve_emulator(port)?;
        let mut device = Self {
            serial,
            ui_reader: None,
            info: DeviceInfo::default(),
            paused: false,
            owned: Some(child),
            _sdk_tmp: sdk_tmp,
            save_snapshot: quickboot && !read_only,
            adb_direct: local_adb_port(),
            console: None,
            console_touch: false,
            console_capture: false,
            last_input: None,
        };
        loop {
            device.check()?;
            let remaining = until.saturating_duration_since(Instant::now());
            ensure!(
                !remaining.is_zero(),
                "Android boot timed out after {}s",
                timeout.as_secs()
            );
            let boot_done = if device.adb_direct.is_some() {
                device
                    .execute(
                        &["shell", "getprop sys.boot_completed"],
                        remaining.min(Duration::from_secs(15)),
                    )
                    .is_ok_and(|v| v.trim_ascii() == b"1")
            } else {
                output(
                    device
                        .cmd()
                        .args(["shell", "getprop", "sys.boot_completed"]),
                    remaining.min(Duration::from_secs(15)),
                )
                .is_ok_and(|v| v.trim_ascii() == b"1")
            };
            if boot_done {
                device.probe_info(Some(avd));
                if device.info.api >= Some(37) {
                    let restored = quickboot
                        && read_only
                        && device
                            .execute(
                                &["shell", "cat /proc/uptime"],
                                Duration::from_secs(2)
                                    .min(until.saturating_duration_since(Instant::now())),
                            )
                            .is_ok_and(|uptime| restored_guest(&uptime, started.elapsed()));
                    device.settle_window(
                        None,
                        until.min(Instant::now() + Duration::from_secs(30)),
                        restored,
                    );
                }
                if let Some(path) = reader {
                    let port = device
                        .adb_direct
                        .context("MOBILE_ANDROID_UI_APK needs local ADB shell v2")?;
                    ensure!(
                        device.info.api.is_some_and(|api| api >= 26),
                        "UI reader requires Android API 26+"
                    );
                    let reuse = quickboot && device.execute(
                        &["exec-out", r#"p=$(pm path org.mobilerunner.ui) && test -n "$p" && head -c 131073 "${p#package:}""#],
                        device.adb_timeout().min(Duration::from_secs(30)),
                    ).is_ok_and(|apk| same_reader(&path, &apk));
                    if !reuse {
                        device.install(&path).context("install Android UI reader")?;
                    }
                    let taps = match std::env::var("MOBILE_ANDROID_UI_TAP").ok().as_deref() {
                        Some("0") => false,
                        Some("1") => true,
                        _ => device.info.api.is_some_and(|api| api >= 35),
                    };
                    device.ui_reader = Some(
                        UiReader::connect(port, &device.serial, device.adb_timeout(), taps)
                            .context(
                                "start Android UI reader. Unset MOBILE_ANDROID_UI_APK for uiautomator dump",
                            )?,
                    );
                    device.info.ui_reader = Some("instrumentation");
                    if taps {
                        device.info.tap_backend = Some("instrumentation");
                    }
                }
                return Ok(device);
            }
            thread::sleep(
                until
                    .saturating_duration_since(Instant::now())
                    .min(Duration::from_millis(400)),
            );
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
    fn adb_timeout(&self) -> Duration {
        self.command_timeout(false)
    }
    fn command_timeout(&self, launching: bool) -> Duration {
        command_timeout(
            self.owned.is_some(),
            std::env::var("MOBILE_ANDROID_ADB_TIMEOUT_SECS")
                .ok()
                .as_deref(),
            launching,
        )
    }
    pub fn text(&self, args: &[&str]) -> Result<String> {
        Ok(String::from_utf8(self.execute(args, self.adb_timeout())?)?)
    }
    fn execute(&self, args: &[&str], timeout: Duration) -> Result<Vec<u8>> {
        if let (Some(port), ["shell" | "exec-out", command @ ..]) = (self.adb_direct, args) {
            let start = Instant::now();
            if let Ok(conn) = AdbSocket::transport(port, &self.serial, timeout) {
                // Never replay gestures after an ambiguous error or a lost exit frame.
                return conn.shell(&command.join(" "));
            }
            let remaining = timeout
                .checked_sub(start.elapsed())
                .context("ADB connection timed out")?;
            return output(self.cmd().args(args), remaining);
        }
        output(self.cmd().args(args), timeout)
    }
    fn emu(&mut self, args: &[&str]) -> Result<String> {
        if let Some(console) = &mut self.console {
            let result = console.command(&args.join(" "));
            if result.is_err() {
                // Delivery is ambiguous. Use ADB for subsequent commands but
                // never replay an input event after a lost acknowledgement.
                self.console = None;
            }
            return result;
        }
        self.text(&[&["emu"][..], args].concat())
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
    // Explicit, read-only barrier for resource-constrained paired launches.
    // Keep ordinary start_android and already-warm matrix calls unchanged.
    pub fn wait_ready(&mut self, mode: Readiness, timeout: Duration) -> Result<()> {
        let query = match mode {
            Readiness::PackageManager => "getprop sys.boot_completed && pm path android",
            Readiness::Foreground => {
                "getprop sys.boot_completed && pm path android && dumpsys window displays"
            }
        };
        let until = Instant::now() + timeout;
        let mut last_window = None;
        let mut waiting_for = "boot completion and package manager";
        loop {
            self.check()?;
            let left = until.saturating_duration_since(Instant::now());
            ensure!(
                !left.is_zero(),
                "Android readiness timed out waiting for {waiting_for}"
            );
            // Discard diagnostics and window titles from transient ADB failures.
            let reply = self.execute(&["shell", query], left.min(Duration::from_secs(5)));
            let text = reply.as_deref().ok().map(String::from_utf8_lossy);
            let current = if let Some(output) = text.as_deref().filter(|s| package_manager_ready(s))
            {
                if matches!(mode, Readiness::PackageManager) {
                    return Ok(());
                }
                waiting_for = "a stable foreground window";
                // This check needs a visible window, not a particular app.
                // A transparent launcher can own its wallpaper on any boot.
                foreground_window(output, None, true)
            } else {
                waiting_for = "boot completion and package manager";
                None
            };
            if current.is_some() && last_window.as_deref() == current {
                return Ok(());
            }
            last_window = current.map(str::to_owned);
            thread::sleep(
                until
                    .saturating_duration_since(Instant::now())
                    .min(Duration::from_millis(200)),
            );
        }
    }
    // Best effort: OEM dumps may differ and a permission dialog may own
    // focus. Let the caller inspect those screens after the bounded wait.
    fn settle_window(&self, package: Option<&str>, until: Instant, restored: bool) {
        let mut last = None;
        while let Some(left) = until.checked_duration_since(Instant::now()) {
            let Ok(bytes) = self.execute(
                &["shell", "dumpsys window displays"],
                left.min(Duration::from_secs(4)),
            ) else {
                return;
            };
            let dump = String::from_utf8_lossy(&bytes);
            if !dump.contains("mCurrentFocus=") {
                return;
            }
            let current = foreground_window(&dump, package, restored);
            if current.is_some() && last.as_deref() == current {
                return;
            }
            last = current.map(str::to_owned);
            thread::sleep(
                until
                    .saturating_duration_since(Instant::now())
                    .min(Duration::from_millis(200)),
            );
        }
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
                let started = String::from_utf8(
                    self.execute(
                        &[
                            "shell",
                            "am",
                            "start",
                            // A cold app can expose its UI before receiving input.
                            // Wait for the activity launch report before the first tap.
                            "-W",
                            "-a",
                            "android.intent.action.MAIN",
                            "-c",
                            "android.intent.category.LAUNCHER",
                            "-f",
                            "0x10200000",
                            "-n",
                            &format!("'{component}'"),
                            "2>&1",
                        ],
                        self.command_timeout(true),
                    )
                    .context("wait for Android activity launch (am start -W)")?,
                )?;
                ensure!(
                    started.contains("Starting: Intent")
                        && !started.contains("Error:")
                        && !started.contains("Status: timeout"),
                    "launch failed: {started}"
                );
                if self.sync_input() {
                    self.settle_window(
                        Some(package),
                        Instant::now() + Duration::from_secs(4),
                        false,
                    );
                }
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
    pub fn source(&mut self) -> Result<String> {
        self.source_until(None, false).map(|(xml, _)| xml)
    }

    fn dump_ui(&self, timeout: Duration) -> Result<Option<String>> {
        // Unique device-side path avoids collisions with other test clients.
        static DUMP: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        let counter = DUMP.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let path = format!(
            "/data/local/tmp/mobile-runner-{}-{counter}.xml",
            std::process::id()
        );
        // One ADB round trip per poll. Only process IDs and counters enter
        // this script. The caller parses the XML once for validation or lookup.
        let script =
            format!("trap 'rm -f {path}' EXIT; uiautomator dump {path} >/dev/null && cat {path}");
        match self.execute(&["shell", &script], timeout) {
            Ok(bytes) => Ok(Some(String::from_utf8(bytes)?)),
            Err(error)
                if error
                    .to_string()
                    .contains("null root node returned by UiTestAutomationBridge") =>
            {
                Ok(None)
            }
            Err(error) => Err(error),
        }
    }

    // A missing root interrupts a sequence of stable observations, even if a
    // subsequent read succeeds in this call.
    pub fn source_until(&mut self, until: Option<Instant>, poll: bool) -> Result<(String, bool)> {
        if let Some(reader) = &self.ui_reader {
            if poll && reader.taps {
                // Synchronous instrumentation injection already completed inside the guest;
                // fast polls do not need a blind 55 ms sleep before probing.
                self.last_input = None;
            } else {
                self.settle_input();
            }
        }
        // Starting UIAutomator on a cold guest under software translation can
        // already exhaust the normal 15-second ADB deadline.
        let seconds = if std::env::var("MOBILE_ANDROID_ACCEL").as_deref() == Ok("off") {
            30
        } else {
            15
        };
        let budget = Duration::from_secs(seconds).max(self.adb_timeout());
        // A foreground activity can detach its accessibility root for
        // several polls during onboarding. A plain read retries once.
        // wait_for can keep polling until its deadline. Never replay input.
        let deadline = until.unwrap_or_else(|| Instant::now() + budget);
        let mut timeout = budget;
        let mut pause = Duration::from_millis(100);
        let mut retried = false;
        loop {
            let xml = if let Some(reader) = self.ui_reader.as_mut() {
                reader.read(timeout, poll)?
            } else {
                self.dump_ui(timeout)?
            };
            if let Some(xml) = xml {
                return Ok((xml, retried));
            }
            if (retried && until.is_none())
                || deadline.saturating_duration_since(Instant::now()) <= pause
            {
                bail!("Android UI unavailable: null root node");
            }
            thread::sleep(pause);
            let remaining = deadline.saturating_duration_since(Instant::now());
            if remaining.is_zero() {
                bail!("Android UI unavailable: null root node");
            }
            timeout = remaining.min(budget);
            pause = (pause * 2).min(Duration::from_millis(500));
            retried = true;
        }
    }
    // Input returns before the guest has drawn the result. Wait only
    // for the remaining frames before reading the UI or typing.
    fn settle_input(&mut self) {
        if let Some(tap) = self.last_input.take() {
            let wait_ms = if self.ui_reader.as_ref().is_some_and(|r| r.taps) {
                15
            } else {
                55
            };
            if let Some(delay) = Duration::from_millis(wait_ms).checked_sub(tap.elapsed()) {
                thread::sleep(delay);
            }
        }
    }
    pub fn input_text(&mut self, raw: &str, quoted: &str) -> Result<()> {
        self.settle_input();
        let timeout = self.adb_timeout();
        if let Some(reader) = self.ui_reader.as_mut().filter(|r| r.extended) {
            if reader.type_text(raw, timeout)? {
                self.last_input = Some(Instant::now());
                return Ok(());
            }
        }
        self.text(&["shell", "input", "text", quoted])?;
        self.last_input = Some(Instant::now());
        Ok(())
    }
    fn touch(&mut self, x: i32, y: i32, down: bool) -> Result<()> {
        let state = if down { "1" } else { "0" };
        let reply = self.emu(&["event", "mouse", &x.to_string(), &y.to_string(), "0", state])?;
        ensure!(reply.trim() == "OK", "emulator touch failed: {reply}");
        Ok(())
    }
    pub fn tap(&mut self, x: i32, y: i32) -> Result<()> {
        let timeout = self.adb_timeout();
        if let Some(reader) = self.ui_reader.as_mut().filter(|r| r.taps) {
            // Never replay on another transport after a lost acknowledgement.
            reader.tap(x, y, timeout)?;
            self.last_input = Some(Instant::now());
            return Ok(());
        }
        if self.console_touch {
            self.touch(x, y, true)?;
            // On WHPX the emulator can acknowledge both mouse events in
            // under 1 ms, then miss a tap. Hold through one 60 Hz frame.
            #[cfg(windows)]
            thread::sleep(Duration::from_millis(17));
            self.touch(x, y, false)?;
            self.last_input = Some(Instant::now());
            return Ok(());
        }
        if self.sync_input() {
            // Give the guest a complete press and release even under load.
            // A stationary swipe is one touch sequence, never a retry.
            return self.swipe(x, y, x, y, 55);
        }
        self.text(&["shell", "input", "tap", &x.to_string(), &y.to_string()])?;
        self.last_input = Some(Instant::now());
        Ok(())
    }
    pub fn swipe(&mut self, x: i32, y: i32, x2: i32, y2: i32, ms: u32) -> Result<()> {
        let timeout = self.adb_timeout();
        if let Some(reader) = self.ui_reader.as_mut().filter(|r| r.extended) {
            reader.swipe(x, y, x2, y2, ms, timeout)?;
            self.last_input = Some(Instant::now());
            return Ok(());
        }
        if self.console_touch {
            self.touch(x, y, true)?;
            let mut last = (x, y);
            let moves = crate::proc::swipe_steps(x, y, x2, y2, ms, |px, py| {
                self.touch(px, py, true)?;
                last = (px, py);
                Ok(())
            });
            // Release even if an intermediate event failed. Never replay a partial swipe.
            moves.and(self.touch(last.0, last.1, false))?;
            self.last_input = Some(Instant::now());
            return Ok(());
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
        self.last_input = Some(Instant::now());
        Ok(())
    }
    fn emulator_png(&mut self) -> Result<Vec<u8>> {
        // Emulator generates its own filename. A private empty directory prevents
        // name collisions between simultaneous sessions and stale frames on failure.
        let dir = crate::capture::directory()?;
        let path = dir.path().to_str().context("non-UTF8 capture path")?;
        let reply = self.emu(&["screenrecord", "screenshot", path])?;
        ensure!(reply.trim() == "OK", "emulator screenshot failed");
        let file = dir.path().read_dir()?.next().context("no screenshot")??;
        ensure!(file.file_type()?.is_file(), "invalid screenshot");
        let image = crate::capture::read(&file.path())?;
        crate::android_png::validate(&image)?;
        Ok(image)
    }
    pub fn tap_element(&mut self, label: &str) -> Result<()> {
        let timeout = self.adb_timeout();
        if let Some(reader) = self.ui_reader.as_mut().filter(|r| r.extended) {
            if reader.tap_exact(label, timeout)? {
                self.last_input = Some(Instant::now());
                return Ok(());
            }
            bail!("element not found: {label}");
        }
        let (x, y) = center(&self.source()?, label)?;
        self.tap(x, y)
    }

    pub fn wait_for_fast(&mut self, label: &str, timeout: Duration) -> Result<Option<Option<String>>> {
        if let Some(reader) = self.ui_reader.as_mut().filter(|r| r.extended) {
            return Ok(Some(reader.wait_for_exact(label, timeout)?));
        }
        Ok(None)
    }

    fn raw_screencap_rgb(&mut self, timeout: Duration) -> Result<(u32, u32, Vec<u8>)> {
        let raw = self.execute(&["exec-out", "screencap"], timeout)?;
        decode_raw_screencap_rgb(&raw)
    }

    /// Capture raw RGB pixels when possible so Studio previews can hash and
    /// downsample before PNG encoding (avoiding wasted zlib compression and validation).
    pub fn capture(&mut self) -> Result<crate::capture::Frame> {
        self.settle_input();
        let timeout = self.adb_timeout();
        if let Ok((w, h, rgb)) = self.raw_screencap_rgb(timeout) {
            return Ok(crate::capture::Frame::Rgb { w, h, rgb });
        }
        Ok(crate::capture::Frame::Png(self.screenshot_png_fallback(timeout)?))
    }

    /// Fast Studio preview path: tries in-guest Reader.java `cmd=9` (1-byte unchanged
    /// reply or pre-downscaled PNG), then falls back to raw `Frame::Rgb` or PNG.
    pub fn preview_capture(
        &mut self,
        max_width: Option<u32>,
        previous: Option<&str>,
    ) -> Result<crate::capture::Frame> {
        self.settle_input();
        let timeout = self.adb_timeout();
        if let Some(reader) = self.ui_reader.as_mut().filter(|r| r.extended) {
            if let Ok(Some(frame)) = reader.preview_fast(max_width, previous, timeout) {
                return Ok(frame);
            }
        }
        if let Ok((w, h, rgb)) = self.raw_screencap_rgb(timeout) {
            return Ok(crate::capture::Frame::Rgb { w, h, rgb });
        }
        Ok(crate::capture::Frame::Png(self.screenshot_png_fallback(timeout)?))
    }

    fn screenshot_png_fallback(&mut self, timeout: Duration) -> Result<Vec<u8>> {
        if self.console_capture {
            if let Ok(image) = self.emulator_png() {
                return Ok(image);
            }
            self.console_capture = false;
        }
        let start = Instant::now();
        // A compositor transition can return a well-formed but transparent
        // frame. Retry the read once, never the action that preceded it.
        let args = ["exec-out", "screencap", "-p"];
        let remaining = timeout
            .checked_sub(start.elapsed())
            .context("screenshot timed out")?;
        let image = self.execute(&args, remaining)?;
        let Err(first) = crate::android_png::validate(&image) else {
            return Ok(image);
        };
        drop(image);
        let settle = Duration::from_millis(100);
        if start.elapsed() + settle >= timeout {
            return Err(first);
        }
        thread::sleep(settle);
        let remaining = timeout
            .checked_sub(start.elapsed())
            .context("screenshot timed out")?;
        let image = self.execute(&args, remaining)?;
        crate::android_png::validate(&image).with_context(|| {
            let hint = if self.owned.is_some() {
                " Try a cold boot with MOBILE_ANDROID_GPU=swiftshader and MOBILE_ANDROID_QUICKBOOT=0."
            } else {
                ""
            };
            format!("Android returned an unusable screenshot twice (first: {first}).{hint}")
        })?;
        Ok(image)
    }

    pub fn key(&mut self, key: &str) -> Result<()> {
        let (code, keycode) = match key {
            "home" => ("KEYCODE_HOME", 3),
            "back" => ("KEYCODE_BACK", 4),
            "recents" => ("KEYCODE_APP_SWITCH", 187),
            "power" => ("KEYCODE_POWER", 26),
            "volume_up" => ("KEYCODE_VOLUME_UP", 24),
            "volume_down" => ("KEYCODE_VOLUME_DOWN", 25),
            "enter" => ("KEYCODE_ENTER", 66),
            "backspace" => ("KEYCODE_DEL", 67),
            _ => bail!("unsupported key: {key}"),
        };
        let timeout = self.adb_timeout();
        if let Some(reader) = self.ui_reader.as_mut().filter(|r| r.extended) {
            reader.key(keycode, timeout)?;
            self.last_input = Some(Instant::now());
            return Ok(());
        }
        self.text(&["shell", "input", "keyevent", code])?;
        self.last_input = Some(Instant::now());
        Ok(())
    }

    /// Save an in-process Quick Boot snapshot over the already-authenticated emulator console.
    #[allow(dead_code)]
    pub fn snapshot_save(&mut self, tag: &str) -> Result<()> {
        ensure!(
            self.serial.starts_with("emulator-"),
            "only emulators support snapshots"
        );
        validate_snapshot_tag(tag)?;
        let reply = self.emu(&["avd", "snapshot", "save", tag])?;
        ensure!(reply.trim().ends_with("OK"), "snapshot save failed: {reply}");
        Ok(())
    }

    /// Restore an in-process Quick Boot snapshot in ~200-600 ms without restarting QEMU.
    #[allow(dead_code)]
    pub fn snapshot_load(&mut self, tag: &str) -> Result<()> {
        ensure!(
            self.serial.starts_with("emulator-"),
            "only emulators support snapshots"
        );
        validate_snapshot_tag(tag)?;
        let reply = self.emu(&["avd", "snapshot", "load", tag])?;
        ensure!(reply.trim().ends_with("OK"), "snapshot load failed: {reply}");
        self.paused = false;
        self.last_input = None;
        Ok(())
    }
    pub fn pause(&mut self) -> Result<()> {
        ensure!(
            self.serial.starts_with("emulator-"),
            "only emulators can pause"
        );
        if !self.paused {
            self.emu(&["avd", "stop"])?;
            self.paused = true;
            if let Some(child) = &self.owned {
                child.trim_memory();
            }
        }
        Ok(())
    }
    pub fn resume(&mut self) -> Result<()> {
        if self.paused {
            self.emu(&["avd", "start"])?;
            self.paused = false;
        }
        Ok(())
    }
    pub fn stop(&mut self) -> Result<()> {
        self.ui_reader = None;
        if let Some(c) = &mut self.owned {
            if c.child.try_wait()?.is_some() {
                return Ok(());
            }
        }
        if self.owned.is_some() {
            if self.console.is_some() {
                let _ = self.emu(&["kill"]);
            } else {
                self.text(&["emu", "kill"])?;
            }
            if let Some(c) = &mut self.owned {
                let seconds = if self.save_snapshot { 60 } else { 8 };
                let stopped = c.child.wait_timeout(Duration::from_secs(seconds))?.is_some();
                ensure!(
                    stopped || !self.save_snapshot,
                    "emulator still shutting down with Quick Boot enabled"
                );
            }
        }
        Ok(())
    }
}

/// The adb serial of the emulator whose console listens on `port`, reserved
/// for the target whose start runs on this thread (`fleet::reserve`). adb
/// lists the emulator as a device long before it has booted, so the serial
/// is reserved as soon as the emulator reports its port: another target can
/// then not attach it during the boot.
pub(crate) fn reserve_emulator(port: u16) -> Result<String> {
    let serial = format!("emulator-{port}");
    crate::fleet::reserve(&format!("adb:{serial}"))?;
    Ok(serial)
}

// Waits and taps must agree about which duplicate is first. Never pass a
// readiness check on one node and dispatch the gesture to a different one.
fn first_hit<'a>(doc: &'a roxmltree::Document<'_>, label: &str) -> Option<roxmltree::Node<'a, 'a>> {
    doc.descendants().find(|node| {
        node.is_element()
            && node.attribute("visible") != Some("false")
            && node.attribute("displayed") != Some("false")
            && ["text", "resource-id", "content-desc"]
                .iter()
                .any(|k| node.attribute(*k) == Some(label))
    })
}

/// Decode Android's raw `screencap` (no `-p`) RGBA8888 output (12- or 16-byte header)
/// into tight RGB24 pixels, rejecting fully transparent transition frames.
fn decode_raw_screencap_rgb(raw: &[u8]) -> Result<(u32, u32, Vec<u8>)> {
    ensure!(raw.len() >= 16, "raw screencap header too short");
    let w = u32::from_le_bytes(raw[0..4].try_into().unwrap());
    let h = u32::from_le_bytes(raw[4..8].try_into().unwrap());
    let fmt = u32::from_le_bytes(raw[8..12].try_into().unwrap());
    ensure!(
        w > 0 && h > 0 && w <= 8192 && h <= 8192 && fmt == 1,
        "unsupported raw screencap format {fmt} ({w}x{h})"
    );
    let px_bytes = usize::try_from(u64::from(w) * u64::from(h) * 4)
        .context("raw screencap dimensions overflow")?;
    let header_len = if raw.len() == 16 + px_bytes {
        16
    } else if raw.len() == 12 + px_bytes {
        12
    } else {
        bail!(
            "unexpected raw screencap length {} for {w}x{h} RGBA8888",
            raw.len()
        );
    };
    let rgba = &raw[header_len..];
    let mut rgb = Vec::with_capacity((w as usize) * (h as usize) * 3);
    let mut any_opaque = false;
    for px in rgba.chunks_exact(4) {
        any_opaque |= px[3] != 0;
        rgb.push(px[0]);
        rgb.push(px[1]);
        rgb.push(px[2]);
    }
    ensure!(any_opaque, "raw screencap frame is fully transparent");
    Ok((w, h, rgb))
}

#[cfg(test)]
fn encode_raw_screencap(raw: &[u8]) -> Result<Vec<u8>> {
    let (w, h, rgb) = decode_raw_screencap_rgb(raw)?;
    crate::capture::encode(w, h, &rgb)
}

pub fn center(xml: &str, label: &str) -> Result<(i32, i32)> {
    let doc = roxmltree::Document::parse(xml)?;
    let node = first_hit(&doc, label).with_context(|| format!("element not found: {label}"))?;
    let bounds = node.attribute("bounds").context("element has no bounds")?;
    let (x, y) = crate::snapshot::android_center(bounds).context("invalid element bounds")?;
    Ok((x.into(), y.into()))
}

#[derive(PartialEq)]
struct Target {
    identity: [String; 3],
    bounds: [u16; 4],
}

impl Target {
    fn find(
        doc: &roxmltree::Document<'_>,
        label: &str,
        actionable: bool,
        focused: bool,
    ) -> Option<Self> {
        let node = first_hit(doc, label)?;
        if focused
            && (node.attribute("focused") != Some("true")
                || node.attribute("enabled") != Some("true"))
        {
            return None;
        }
        let bounds = crate::snapshot::android_bounds(node.attribute("bounds")?)?;
        if actionable {
            let [x, y, r, b] = bounds;
            let (cx, cy) = (x + (r - x) / 2, y + (b - y) / 2);
            // Text inside a button may delegate the click to its parent.
            let button = node
                .ancestors()
                .find(|ancestor| ancestor.attribute("clickable") == Some("true"))?;
            let [l, t, right, bottom] =
                crate::snapshot::android_bounds(button.attribute("bounds")?)?;
            if !(l..right).contains(&cx) || !(t..bottom).contains(&cy) {
                return None;
            }
            for ancestor in node.ancestors() {
                if ancestor.attribute("enabled") != Some("true")
                    || ancestor.attribute("visible") == Some("false")
                    || ancestor.attribute("displayed") == Some("false")
                {
                    return None;
                }
                if ancestor == button {
                    break;
                }
            }
        }
        let identity = ["package", "resource-id", "class"]
            .map(|key| node.attribute(key).unwrap_or_default().to_owned());
        Some(Self { identity, bounds })
    }
}

/// Keep only the target's identity for the duration of a single wait.
#[derive(Default)]
pub(crate) struct Stability(Option<(Target, Instant)>);

impl Stability {
    pub fn observe(
        &mut self,
        doc: &roxmltree::Document<'_>,
        label: &str,
        actionable: bool,
        focused: bool,
        interrupted: bool,
        now: Instant,
    ) -> Option<Duration> {
        let Some(target) = Target::find(doc, label, actionable, focused) else {
            self.0 = None;
            return None;
        };
        if let Some((last, since)) = &self.0 {
            if !interrupted && last == &target {
                return Some(now.duration_since(*since));
            }
        }
        self.0 = Some((target, now));
        Some(Duration::ZERO)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ready_target_and_tap_agree_on_visibility_and_bounds() {
        let xml = r#"<hierarchy>
            <node text="Save" visible="false" bounds="[1,1][3,3]"/>
            <node text="Save" displayed="false" bounds="[2,2][4,4]"/>
            <node enabled="true" clickable="true" bounds="[20,30][90,80]">
                <node content-desc="Save" enabled="true" bounds="[30,35][71,76]"/>
            </node>
        </hierarchy>"#;
        let ready = |xml: &str| {
            Target::find(
                &roxmltree::Document::parse(xml).unwrap(),
                "Save",
                true,
                false,
            )
            .is_some()
        };
        assert!(ready(xml));
        assert_eq!(center(xml, "Save").unwrap(), (50, 55));
        assert!(!ready(&xml.replace("[20,30][90,80]", "[20,30][50,80]")));
        assert!(!ready(
            &xml.replace("clickable=\"true\"", "clickable=\"false\"")
        ));
        assert!(!ready(&xml.replacen(
            "enabled=\"true\"",
            "enabled=\"false\"",
            1
        )));
        for bad in ["[2,2][2,3]", "[-2,2][10,5]", "0,0,9,9", "[0,0][65536,1]"] {
            let bad_xml = xml.replace("[30,35][71,76]", bad);
            assert!(!ready(&bad_xml));
            assert!(center(&bad_xml, "Save").is_err());
        }
    }

    #[test]
    fn stability_tracks_target_geometry_instead_of_the_entire_page() {
        let mut state = Stability::default();
        let start = Instant::now();
        let mut sample = |millis, id: &str, bounds: &str| {
            let xml = format!(
                r#"<hierarchy><node text="{millis}"/><node resource-id="{id}" text="Done" bounds="{bounds}"/></hierarchy>"#
            );
            let doc = roxmltree::Document::parse(&xml).unwrap();
            state.observe(
                &doc,
                "Done",
                false,
                false,
                false,
                start + Duration::from_millis(millis),
            )
        };
        assert_eq!(sample(0, "a", "[0,0][10,10]"), Some(Duration::ZERO));
        assert_eq!(
            sample(50, "a", "[0,0][10,10]"),
            Some(Duration::from_millis(50))
        );
        // Same center, different bounds.
        assert_eq!(sample(100, "a", "[1,1][9,9]"), Some(Duration::ZERO));
        assert_eq!(sample(150, "b", "[1,1][9,9]"), Some(Duration::ZERO));
        assert_eq!(sample(200, "b", ""), None);
        assert_eq!(sample(250, "b", "[1,1][9,9]"), Some(Duration::ZERO));
    }

    #[test]
    fn extra_input_synchronization_is_limited_to_owned_emulators() {
        for api in [Some(35), Some(36)] {
            assert!(needs_input_sync(true, api, true, true));
            assert!(!needs_input_sync(false, api, true, true));
            assert!(!needs_input_sync(true, api, false, true));
            assert!(!needs_input_sync(true, api, true, false));
        }
        assert!(needs_input_sync(true, Some(37), false, false));
        assert!(!needs_input_sync(false, Some(37), true, true));
        assert!(!needs_input_sync(true, Some(34), true, true));
        assert!(!needs_input_sync(true, None, true, true));
    }

    #[test]
    fn package_readiness_requires_boot_and_a_real_package_path() {
        assert!(package_manager_ready(
            "1\r\npackage:/system/framework/framework-res.apk\r\n"
        ));
        for reply in [
            "0\npackage:/system/framework/framework-res.apk",
            "1\n",
            "1\nError: package service unavailable",
            "1\npackage:broken.apk",
            "1\npackage:/",
            "1\nunavailable\npackage:/wrong.apk",
        ] {
            assert!(!package_manager_ready(reply), "{reply:?}");
        }
    }

    #[test]
    fn cold_launch_budget_applies_only_to_managed_activity_starts() {
        let secs = |owned, setting, launch| command_timeout(owned, setting, launch).as_secs();
        assert_eq!(secs(true, None, true), 45);
        assert_eq!(secs(true, None, false), 15);
        assert_eq!(secs(true, Some("30"), true), 30);
        assert_eq!(secs(true, Some("30"), false), 30);
        assert_eq!(secs(true, Some("2"), true), 15);
        assert_eq!(secs(true, Some("500"), true), 120);
        assert_eq!(secs(false, Some("120"), true), 15);
        assert_eq!(secs(false, None, false), 15);
    }

    #[test]
    fn foreground_window_excludes_transitions_and_other_apps() {
        fn ordinary<'a>(dump: &'a str, package: Option<&str>) -> Option<&'a str> {
            foreground_window(dump, package, false)
        }
        let window = "Window{123 u0 org.demo/.Main}";
        let dump = format!(
            "  mCurrentFocus={window}\r\n  mObscuringWindow={window}\n  mScreenOnFully=true"
        );
        assert_eq!(ordinary(&dump, None), Some(window));
        assert_eq!(ordinary(&dump, Some("org.demo")), Some(window));
        assert_eq!(ordinary(&dump, Some("demo")), None);
        assert_eq!(ordinary(&dump.replace("true", "false"), None), None);
        assert_eq!(
            ordinary(&dump.replace("u0 ", "u0 Splash Screen "), None),
            None
        );
        assert_eq!(ordinary(&dump.replacen("123", "124", 1), None), None);
        assert_eq!(
            ordinary(
                &format!("mCurrentFocus={window}\r\nmObscuringWindow=null\r\n"),
                Some("org.demo")
            ),
            None
        );
        assert_eq!(ordinary("mCurrentFocus=null", None), None);
    }

    #[test]
    fn only_a_restored_focused_home_screen_may_show_its_wallpaper() {
        let age = Duration::from_secs(4);
        assert!(restored_guest(b"118.37 19.70\n", age));
        for sample in ["4.2 1.0", "33.99 0", "NaN", "inf", "", "denied"] {
            assert!(!restored_guest(sample.as_bytes(), age));
        }
        let focus = "Window{123 u0 org.launcher/.Home}";
        let dump = format!("mCurrentFocus={focus}\nmObscuringWindow=Window{{abc u0 com.android.systemui.wallpapers.ImageWallpaper}}\nmWallpaperTarget={focus}\nmScreenOnFully=true");
        assert_eq!(foreground_window(&dump, None, true), Some(focus));
        assert_eq!(foreground_window(&dump, None, false), None);
        assert_eq!(foreground_window(&dump, Some("org.launcher"), true), None);
        for bad in [
            dump.replacen("123", "999", 1),
            dump.replace("true", "false"),
            dump.replace(".ImageWallpaper", ".Overlay"),
            dump.replace("u0 ", "u0 Splash Screen "),
        ] {
            assert_eq!(foreground_window(&bad, None, true), None);
        }
    }

    #[test]
    fn new_android_17_target_repairs_only_the_sdk_placeholder() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("Created.ini");
        std::fs::write(&path, "path=android-0.avd\r\ntarget=android-0\r\n")?;
        fix_new_target(&path, "37.0")?;
        fix_new_target(&path, "37.0")?;
        assert_eq!(
            std::fs::read_to_string(&path)?,
            "path=android-0.avd\ntarget=android-37.0\n"
        );
        assert!(fix_new_target(&path, "36.1").is_err());
        assert!(std::fs::read_to_string(path)?.contains("target=android-37.0"));
        Ok(())
    }

    #[test]
    fn preview_label_uses_the_installed_image_but_keeps_reported_properties() {
        let mut info = DeviceInfo {
            model: "Pixel".into(),
            image_version: Some("38.0-beta1".into()),
            api: Some(37),
            android_version: Some("17".into()),
            ..Default::default()
        };
        assert_eq!(info.image_label().unwrap(), "Android 18 Beta 1");
        assert_eq!(
            info.summary(),
            "Pixel · Android 18 Beta 1 (image 38.0-beta1, device API 37)"
        );
        let raw = serde_json::json!(&info);
        assert_eq!(raw["api"], 37);
        assert_eq!(raw["android_version"], "17");
        info.image_version = Some("37.2".into());
        assert_eq!(info.image_label().unwrap(), "Android 17 QPR2");
        info.image_version = None;
        assert_eq!(info.summary(), "Pixel · Android 17 (API 37)");
    }

    #[test]
    fn android_17_and_minor_sdk_versions_are_distinct() -> Result<()> {
        assert_eq!(image_api("android-37.0"), Some((37, 0)));
        assert_eq!(image_api("android-36.1"), Some((36, 1)));
        assert_eq!(image_api("android-36-ext19"), Some((36, 0)));
        assert_eq!(image_api("android-35"), Some((35, 0)));
        assert_eq!(image_api("android-37.bad"), None);
        assert_eq!(image_version(37, 0, None)?, "37.0");
        assert_eq!(image_version(36, 0, None)?, "36");
        assert_eq!(image_version(37, 2, None)?, "37.2");
        assert_eq!(image_version(38, 0, Some("beta1"))?, "38.0-beta1");
        assert!(image_version(38, 0, None).is_err());
        assert!(image_version(37, 2, Some("beta1")).is_err());
        assert!(image_version(38, 0, Some("../other")).is_err());
        assert_eq!(image_variants(37, 2)[0], "google_apis_ps16k");
        assert!(!image_variants(37, 1).contains(&"google_apis"));
        assert_eq!(image_api("android-38.0-beta1"), Some((38, 0)));
        let images = [
            serde_json::json!({"package":"system-images;android-37.0;google_apis;x86_64","abi":"x86_64","variant":"google_apis"}),
            serde_json::json!({"package":"system-images;android-36.1;default;x86_64","abi":"x86_64","variant":"default"}),
            serde_json::json!({"package":"system-images;android-36;default;arm64-v8a","abi":"arm64-v8a","variant":"default"}),
        ];
        let catalog = available_apis(&images, "x86_64");
        assert_eq!(catalog[0]["preview"], "beta1");
        assert_eq!(catalog[1]["label"], "Android 17 QPR2 (API 37.2)");
        assert_eq!(catalog[1]["variants"][0], "google_apis_ps16k");
        assert!(catalog[1]["installed_variants"]
            .as_array()
            .unwrap()
            .is_empty());
        let catalog = &catalog[3..];
        assert_eq!(catalog[0]["label"], "Android 17 (API 37.0)");
        assert_eq!(catalog[0]["installed_variants"][0], "google_apis");
        assert_eq!(catalog[1]["label"], "Android 16 (API 36.1)");
        assert_eq!(catalog[1]["installed_variants"][0], "default");
        assert_eq!(catalog[2]["installed_variants"], serde_json::json!([]));
        assert_eq!(guest_memory(Some(37), None)?, "4096");
        assert_eq!(guest_memory(Some(37), Some("2048"))?, "4096");
        assert_eq!(guest_memory(Some(37), Some("6144"))?, "6144");
        assert_eq!(guest_memory(Some(35), Some("2048"))?, "2048");
        let old = "hw.ramSize = 1536M\ndisk.dataPartition.size=800M\nhw.device.name=pixel\n";
        assert_eq!(
            new_profile(old, 37),
            "hw.device.name=pixel\ndisk.dataPartition.size=6442450944\nhw.ramSize=4096M\n"
        );
        assert!(new_profile(old, 35).contains("hw.ramSize = 1536M"));
        Ok(())
    }

    #[test]
    fn software_translation_requires_explicit_opt_in() -> Result<()> {
        for (accel, secs) in [
            (None, 180),
            (Some("auto"), 180),
            (Some("on"), 180),
            (Some("off"), 480),
        ] {
            let mut cmd = Command::new("emulator");
            assert_eq!(
                configure_acceleration(&mut cmd, accel, None)?.as_secs(),
                secs
            );
            assert!(cmd
                .get_args()
                .eq(accel.into_iter().flat_map(|mode| ["-accel", mode])));
            let tcg = cmd.get_envs().any(|(key, value)| {
                key == "ANDROID_I_WANT_MY_TCG" && value.is_some_and(|s| s == "yes")
            });
            assert_eq!(tcg, accel == Some("off"));
        }
        let mut cmd = Command::new("emulator");
        assert_eq!(
            configure_acceleration(&mut cmd, None, Some("900"))?.as_secs(),
            900
        );
        assert!(configure_acceleration(&mut cmd, Some("unknown"), None).is_err());
        for invalid in ["", "0", "1801", "abc"] {
            assert!(configure_acceleration(&mut cmd, None, Some(invalid)).is_err());
        }
        Ok(())
    }

    #[test]
    fn vulkan_override_is_opt_in() -> Result<()> {
        let mut cmd = Command::new("emulator");
        configure_vulkan(&mut cmd, None)?;
        configure_vulkan(&mut cmd, Some("auto"))?;
        assert!(configure_vulkan(&mut cmd, Some("unexpected")).is_err());
        assert_eq!(cmd.get_args().count(), 0);
        configure_vulkan(&mut cmd, Some("0"))?;
        assert!(cmd.get_args().eq(["-feature", "-Vulkan"]));
        Ok(())
    }

    #[test]
    fn display_scaling_is_opt_in() -> Result<()> {
        let mut cmd = Command::new("emulator");
        configure_display(&mut cmd, None, Some("360×640"))?;
        assert_eq!(cmd.get_args().len(), 0);
        for invalid in ["NaN", "inf", "0", "-1", "2"] {
            assert!(configure_display(&mut cmd, Some(invalid), None).is_err());
        }
        configure_display(&mut cmd, Some("0.5"), Some("1080×1920"))?;
        assert_eq!(
            cmd.get_args().collect::<Vec<_>>(),
            ["-lcd-scaling-factor", "0.5", "-skin", "540x960"]
        );
        Ok(())
    }

    #[test]
    fn snapshot_policy_separates_templates_from_workers() {
        for (read_only, quickboot, expected) in [
            (false, false, vec!["-no-snapshot"]),
            (false, true, vec![]),
            (true, false, vec!["-read-only", "-no-snapshot"]),
            (true, true, vec!["-read-only", "-no-snapshot-save"]),
        ] {
            let mut cmd = Command::new("emulator");
            snapshot_args(&mut cmd, read_only, quickboot);
            assert!(cmd.get_args().eq(expected));
        }
    }

    fn sockets() -> Result<(TcpStream, TcpStream)> {
        let listener = TcpListener::bind(("127.0.0.1", 0))?;
        let client = TcpStream::connect(listener.local_addr()?)?;
        Ok((client, listener.accept()?.0))
    }

    #[test]
    fn adb_read_deadline_has_a_portable_error() -> Result<()> {
        let (socket, _silent_peer) = sockets()?;
        let deadline = Instant::now() + Duration::from_millis(30);
        let mut adb = AdbSocket { socket, deadline };
        let error = adb.receive(&mut [0]).unwrap_err();
        assert!(
            error.to_string().contains("ADB command timed out"),
            "{error}"
        );
        Ok(())
    }

    #[test]
    fn prepared_reader_requires_the_same_nonempty_apk() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("reader.apk");
        assert!(!same_reader(&path, b"signed"));
        std::fs::write(&path, b"")?;
        assert!(!same_reader(&path, b""));
        std::fs::write(&path, b"signed")?;
        assert!(!same_reader(&path, b"edited"));
        assert!(!same_reader(&path, b"sign"));
        assert!(same_reader(&path, b"signed"));
        let oversized = vec![0; 131_073];
        std::fs::write(&path, &oversized)?;
        assert!(!same_reader(&path, &oversized));
        Ok(())
    }

    #[test]
    fn reader_startup_rejects_malformed_and_oversized_frames() -> Result<()> {
        let (socket, _peer) = sockets()?;
        socket.set_nonblocking(true)?;
        for bytes in [
            [3, 0, 0, 0, 0],
            [3, 2, 0, 0, 0],
            [2, 255, 255, 255, 255],
            [9, 0, 0, 0, 0],
        ] {
            let mut status = ReaderStartup {
                bytes: bytes.to_vec(),
                consumed: 0,
            };
            assert!(status.poll(&socket).is_err());
        }
        Ok(())
    }

    #[test]
    fn reader_startup_understands_split_shell_frames_and_redacts_output() -> Result<()> {
        let (socket, mut peer) = sockets()?;
        socket.set_nonblocking(true)?;
        let mut status = ReaderStartup::default();
        status.poll(&socket)?;
        peer.write_all(b"\x01\x03\0\0\0abc\x02\x06\0\0\0sec")?;
        status.poll(&socket)?;
        peer.write_all(b"ret\x03\x01\0\0\0")?;
        status.poll(&socket)?;
        peer.write_all(&[0])?;
        peer.shutdown(std::net::Shutdown::Write)?;
        let until = Instant::now() + Duration::from_secs(2);
        let error = loop {
            if let Err(error) = status.poll(&socket) {
                break format!("{error:#}");
            }
            ensure!(Instant::now() < until, "missed instrumentation exit");
            thread::yield_now();
        };
        assert!(error.contains("shell status 0"), "{error}");
        assert!(!error.contains("abc") && !error.contains("secret"));
        Ok(())
    }

    fn reader_service(listener: &TcpListener) -> Result<(TcpStream, String)> {
        let until = Instant::now() + Duration::from_secs(4);
        let socket = loop {
            match listener.accept() {
                Ok((socket, _)) => break socket,
                Err(e) if e.kind() == ErrorKind::WouldBlock && Instant::now() < until => {
                    thread::sleep(Duration::from_millis(1));
                }
                Err(e) => return Err(e.into()),
            }
        };
        socket.set_nonblocking(false)?;
        let mut adb = AdbSocket {
            socket,
            deadline: until,
        };
        assert_eq!(adb.message(&mut None)?, "host:transport:emulator-5554");
        adb.socket.write_all(b"OKAY")?;
        let service = adb.message(&mut None)?;
        Ok((adb.socket, service))
    }

    #[test]
    fn reader_startup_only_retries_rejected_socket_connections() -> Result<()> {
        let listener = TcpListener::bind("127.0.0.1:0")?;
        listener.set_nonblocking(true)?;
        let port = listener.local_addr()?.port();
        let server = thread::spawn(move || -> Result<()> {
            let (mut shell, service) = reader_service(&listener)?;
            let name = service
                .strip_prefix("shell,v2,raw:am instrument -w -e protocol 2 -e socket ")
                .and_then(|s| s.strip_suffix(" org.mobilerunner.ui/.Reader"))
                .context("missing instrumentation command")?;
            assert!(name.starts_with("mr-ui-"));
            shell.write_all(b"OKAY\x01\x02\0\0\0ok")?;
            let (mut first, service) = reader_service(&listener)?;
            assert_eq!(service, format!("localabstract:{name}"));
            first.write_all(b"FAIL0006closed")?;
            let (mut second, service) = reader_service(&listener)?;
            assert_eq!(service, format!("localabstract:{name}"));
            second.write_all(b"OK")?;
            thread::sleep(Duration::from_millis(120));
            second.write_all(b"AYMU")?;
            thread::sleep(Duration::from_millis(120));
            second.write_all(b"I1")?;
            second.set_read_timeout(Some(Duration::from_secs(3)))?;
            let mut query = [0];
            second.read_exact(&mut query)?;
            assert_eq!(query, [1]);
            second.write_all(b"\0\0\0\x04<r/>")?;
            Ok(())
        });
        let mut reader = UiReader::connect(port, "emulator-5554", Duration::from_secs(2), false)?;
        assert_eq!(
            reader.read(Duration::from_secs(2), true)?.as_deref(),
            Some("<r/>")
        );
        server.join().unwrap()
    }

    #[test]
    fn reader_startup_detects_shell_exit_during_stalled_socket_handshake() -> Result<()> {
        for reply in [b"".as_slice(), b"FAIL0010private", b"OKAYMU"] {
            let listener = TcpListener::bind("127.0.0.1:0")?;
            listener.set_nonblocking(true)?;
            let port = listener.local_addr()?.port();
            let (done, finished) = std::sync::mpsc::channel();
            let server = thread::spawn(move || -> Result<()> {
                let (mut shell, _) = reader_service(&listener)?;
                shell.write_all(b"OKAY")?;
                let (mut probe, service) = reader_service(&listener)?;
                assert!(service.starts_with("localabstract:mr-ui-"));
                probe.write_all(reply)?;
                thread::sleep(Duration::from_millis(80));
                shell.write_all(b"\x02\x06\0\0\0secret\x03\x01\0\0\0\x07")?;
                // Keep both streams open so only the exit frame can end the wait.
                finished.recv_timeout(Duration::from_secs(6))?;
                assert_eq!(listener.accept().unwrap_err().kind(), ErrorKind::WouldBlock);
                Ok(())
            });
            let start = Instant::now();
            let result = UiReader::connect(port, "emulator-5554", Duration::from_secs(20), false);
            let elapsed = start.elapsed();
            let _ = done.send(());
            server.join().unwrap()?;
            let Err(error) = result else {
                bail!("accepted an incomplete reader handshake");
            };
            let error = format!("{error:#}");
            assert!(elapsed < Duration::from_secs(2), "{reply:?}: {elapsed:?}");
            assert!(error.contains("shell status 7"), "{error}");
            assert!(!error.contains("mr-ui-") && !error.contains("secret"));
            assert!(!error.contains("private") && !error.contains("am instrument"));
        }
        Ok(())
    }

    #[test]
    fn reader_startup_reports_invalid_socket_status_without_replay() -> Result<()> {
        let listener = TcpListener::bind("127.0.0.1:0")?;
        listener.set_nonblocking(true)?;
        let port = listener.local_addr()?.port();
        let server = thread::spawn(move || -> Result<()> {
            let (mut shell, _) = reader_service(&listener)?;
            shell.write_all(b"OKAY")?;
            let (mut probe, _) = reader_service(&listener)?;
            probe.write_all(b"????")?;
            Ok(())
        });
        let Err(error) = UiReader::connect(port, "emulator-5554", Duration::from_secs(2), false)
        else {
            bail!("accepted malformed socket status");
        };
        server.join().unwrap()?;
        let error = format!("{error:#}");
        assert!(error.contains("invalid ADB status"), "{error}");
        assert!(!error.contains("mr-ui-"));
        Ok(())
    }

    #[test]
    fn reader_startup_never_echoes_a_rejected_service() -> Result<()> {
        let listener = TcpListener::bind("127.0.0.1:0")?;
        listener.set_nonblocking(true)?;
        let port = listener.local_addr()?.port();
        let server = thread::spawn(move || -> Result<()> {
            let (mut shell, service) = reader_service(&listener)?;
            shell.write_all(format!("FAIL{:04x}{service}", service.len()).as_bytes())?;
            Ok(())
        });
        let Err(error) = UiReader::connect(port, "emulator-5554", Duration::from_secs(2), false)
        else {
            bail!("accepted rejected instrumentation");
        };
        server.join().unwrap()?;
        let error = format!("{error:#}");
        assert!(
            error.contains("ADB rejected Android UI instrumentation"),
            "{error}"
        );
        assert!(!error.contains("mr-ui-") && !error.contains("am instrument"));
        Ok(())
    }

    #[test]
    fn reader_exit_keeps_fixed_words_and_codes_only() {
        let exit = |status, text: &str| ReaderExit::parse(status, text.as_bytes());
        let slow = exit(
            0,
            "INSTRUMENTATION_RESULT: stage=automation\r\nINSTRUMENTATION_CODE: 1\r\n",
        );
        assert_eq!((slow.stage, slow.code), (Some("automation"), Some(1)));
        assert!(slow.transient());
        assert_eq!(
            slow.to_string(),
            "Android UI instrumentation exited before the reader was ready \
             (shell status 0, reader stopped at automation, result 1)"
        );
        // An older reader prints no stage: a failure is worth one more try.
        assert!(exit(0, "INSTRUMENTATION_CODE: 1").transient());
        let crashed = exit(
            0,
            "INSTRUMENTATION_RESULT: shortMsg=Process crashed.\nINSTRUMENTATION_CODE: 0",
        );
        assert!(crashed.crashed && crashed.transient());
        // A missing reader, a rejected client or a failed `am` stays failed.
        let missing = exit(
            0,
            "INSTRUMENTATION_FAILED: org.mobilerunner.ui/org.mobilerunner.ui.Reader",
        );
        assert!(missing.missing && !missing.transient());
        // As Android 15 prints it, on stderr with exit status 1.
        let missing = exit(
            1,
            "android.util.AndroidException: INSTRUMENTATION_FAILED: \
             org.mobilerunner.ui/org.mobilerunner.ui.Reader\n\tat com.android.commands.am",
        );
        assert!(missing.missing && !missing.transient());
        assert!(missing
            .to_string()
            .ends_with("(shell status 1, reader not installed)"));
        assert!(!exit(
            0,
            "INSTRUMENTATION_RESULT: stage=peer\nINSTRUMENTATION_CODE: 0"
        )
        .transient());
        assert!(!exit(0, "").transient());
        assert!(!exit(7, "INSTRUMENTATION_RESULT: stage=automation").transient());
        // Anything else stays out, a socket name above all.
        let odd = exit(
            0,
            "INSTRUMENTATION_RESULT: stage=mr-ui-0123\nINSTRUMENTATION_CODE: x",
        );
        assert_eq!(
            odd,
            ReaderExit {
                status: 0,
                ..ReaderExit::default()
            }
        );
        assert!(!odd.to_string().contains("mr-ui-"));
    }

    /// Serves `am instrument` launches and reader probes on `listener` until
    /// `launch` says a launch is ready, then greets its probe. Returns the
    /// socket names, and the streams that stay open as `am instrument -w` and
    /// the reader keep theirs.
    fn reader_launches(
        listener: &TcpListener,
        mut launch: impl FnMut(usize, &mut TcpStream) -> Result<bool>,
    ) -> Result<(Vec<String>, Vec<TcpStream>)> {
        let (mut names, mut open) = (Vec::new(), Vec::new());
        let mut ready = false;
        loop {
            let (mut socket, service) = reader_service(listener)?;
            if let Some(rest) =
                service.strip_prefix("shell,v2,raw:am instrument -w -e protocol 2 -e socket ")
            {
                let name = rest
                    .strip_suffix(" org.mobilerunner.ui/.Reader")
                    .context("missing reader component")?;
                names.push(name.to_owned());
                ready = launch(names.len(), &mut socket)?;
                // Keep the shell open, as `am instrument -w` does.
                open.push(socket);
            } else if ready && service == format!("localabstract:{}", names.last().unwrap()) {
                socket.write_all(b"OKAYMUI1")?;
                open.push(socket);
                return Ok((names, open));
            } else {
                socket.write_all(b"FAIL0006closed")?;
            }
        }
    }

    #[test]
    fn reader_startup_launches_again_after_a_slow_ui_automation() -> Result<()> {
        let listener = TcpListener::bind("127.0.0.1:0")?;
        listener.set_nonblocking(true)?;
        let port = listener.local_addr()?.port();
        let server = thread::spawn(move || {
            reader_launches(&listener, |n, shell| {
                if n == 1 {
                    let out =
                        b"INSTRUMENTATION_RESULT: stage=automation\nINSTRUMENTATION_CODE: 1\n";
                    let mut reply = b"OKAY\x01".to_vec();
                    reply.extend((out.len() as u32).to_le_bytes());
                    reply.extend(out);
                    reply.extend(b"\x03\x01\0\0\0\0");
                    shell.write_all(&reply)?;
                    return Ok(false);
                }
                shell.write_all(b"OKAY")?;
                Ok(true)
            })
        });
        let start = Instant::now();
        let reader = UiReader::connect(port, "emulator-5554", Duration::from_secs(20), false)?;
        assert!(reader.data.is_some());
        assert!(
            start.elapsed() < Duration::from_secs(5),
            "{:?}",
            start.elapsed()
        );
        let (names, _open) = server.join().unwrap()?;
        assert_eq!(names.len(), 2);
        assert_ne!(names[0], names[1], "each launch gets its own socket");
        Ok(())
    }

    #[test]
    fn reader_startup_reports_a_missing_reader_without_launching_again() -> Result<()> {
        let listener = TcpListener::bind("127.0.0.1:0")?;
        listener.set_nonblocking(true)?;
        let port = listener.local_addr()?.port();
        let (done, finished) = std::sync::mpsc::channel::<()>();
        let server = thread::spawn(move || -> Result<()> {
            let (mut shell, _) = reader_service(&listener)?;
            let out = b"INSTRUMENTATION_FAILED: org.mobilerunner.ui/org.mobilerunner.ui.Reader\n";
            let mut reply = b"OKAY\x01".to_vec();
            reply.extend((out.len() as u32).to_le_bytes());
            reply.extend(out);
            reply.extend(b"\x03\x01\0\0\0\0");
            shell.write_all(&reply)?;
            let _ = finished.recv_timeout(Duration::from_secs(6));
            assert_eq!(listener.accept().unwrap_err().kind(), ErrorKind::WouldBlock);
            Ok(())
        });
        let result = UiReader::connect(port, "emulator-5554", Duration::from_secs(20), false);
        let _ = done.send(());
        server.join().unwrap()?;
        let Err(error) = result else {
            bail!("accepted a missing reader");
        };
        let error = format!("{error:#}");
        assert!(error.contains("reader not installed"), "{error}");
        assert!(
            !error.contains("launched") && !error.contains("org.mobilerunner"),
            "{error}"
        );
        Ok(())
    }

    fn reader_pair() -> Result<(UiReader, TcpStream)> {
        let (socket, server) = sockets()?;
        let deadline = Instant::now() + Duration::from_secs(2);
        server.set_read_timeout(Some(Duration::from_secs(2)))?;
        Ok((
            UiReader {
                fast_poll: true,
                taps: false,
                extended: false,
                _instrument: AdbSocket {
                    socket: socket.try_clone()?,
                    deadline,
                },
                data: Some(AdbSocket { socket, deadline }),
            },
            server,
        ))
    }

    #[test]
    fn ui_reader_fetches_new_frames_across_window_changes() -> Result<()> {
        let (mut reader, mut server) = reader_pair()?;
        let timeout = Duration::from_secs(2);
        for expected in [Some("<node/>"), None, Some("<node text=\"Screen · 📱\"/>")] {
            let xml = expected.unwrap_or_default().as_bytes();
            server.write_all(&(xml.len() as u32).to_be_bytes())?;
            server.write_all(xml)?;
            assert_eq!(reader.read(timeout, false)?.as_deref(), expected);
            let mut request = [0];
            server.read_exact(&mut request)?;
            assert_eq!(request, [1]);
        }
        Ok(())
    }

    #[test]
    fn instrumented_taps_require_opt_in_and_never_resend_after_lost_ack() -> Result<()> {
        let (mut reader, mut server) = reader_pair()?;
        let timeout = Duration::from_secs(2);
        assert!(reader.tap(1, 2, timeout).is_err());
        reader.taps = true;
        server.write_all(&[1])?;
        reader.tap(216, 384, timeout)?;
        let mut request = [0; 9];
        server.read_exact(&mut request)?;
        assert_eq!(request, [3, 0, 0, 0, 216, 0, 0, 1, 128]);
        server.shutdown(std::net::Shutdown::Write)?;
        assert!(reader.tap(1, 2, timeout).is_err());
        assert!(reader.tap(1, 2, timeout).is_err());
        server.read_exact(&mut request)?;
        assert_eq!(request, [3, 0, 0, 0, 1, 0, 0, 0, 2]);
        drop(reader);
        assert_eq!(server.read(&mut request)?, 0);
        Ok(())
    }

    #[test]
    fn only_immediate_polls_use_the_negotiated_reader_command() -> Result<()> {
        let (mut reader, mut server) = reader_pair()?;
        for (fast, poll, expected) in [(true, true, 2), (true, false, 1), (false, true, 1)] {
            reader.fast_poll = fast;
            server.write_all(b"\0\0\0\x04<r/>")?;
            assert_eq!(
                reader.read(Duration::from_secs(2), poll)?.as_deref(),
                Some("<r/>")
            );
            let mut request = [0];
            server.read_exact(&mut request)?;
            assert_eq!(request, [expected]);
        }
        Ok(())
    }

    #[test]
    fn ui_reader_rejects_bad_frames_without_reusing_the_stream() -> Result<()> {
        for bad in [b"\0\0".as_slice(), b"\0\0\0\x06abc", b"\xff\xff\xff\xff"] {
            let (mut reader, mut server) = reader_pair()?;
            server.write_all(bad)?;
            server.shutdown(std::net::Shutdown::Write)?;
            let timeout = Duration::from_secs(2);
            assert!(reader.read(timeout, true).is_err());
            assert!(reader
                .read(timeout, false)
                .unwrap_err()
                .to_string()
                .contains("disconnected"));
        }
        Ok(())
    }

    #[test]
    fn unexpected_greetings_do_not_request_authentication() -> Result<()> {
        for greeting in [
            "unrelated service\r\nOK\r\n",
            "Android Console: incomplete",
            &"x".repeat(17000),
        ] {
            let (client, mut server) = sockets()?;
            server.write_all(greeting.as_bytes())?;
            server.shutdown(std::net::Shutdown::Write)?;
            assert!(Console::handshake(client, || panic!("unexpected token read")).is_err());
        }
        Ok(())
    }

    #[test]
    fn rejected_authentication_never_echoes_credentials() -> Result<()> {
        let (client, mut server) = sockets()?;
        server.write_all(
            b"Android Console: Authentication required\r\nOK\r\nKO: bad-auth-value\r\n",
        )?;
        let Err(error) = Console::handshake(client, || Ok("bad-auth-value".into())) else {
            bail!("accepted rejected handshake")
        };
        assert!(!format!("{error:#}").contains("bad-auth-value"));
        Ok(())
    }

    #[test]
    fn lost_ack_is_not_replayed() -> Result<()> {
        let (client, mut server) = sockets()?;
        server.write_all(b"Android Console: type 'help' for a list of commands\r\nOK\r\n")?;
        server.shutdown(std::net::Shutdown::Write)?;
        let console = Console::handshake(client, || panic!("unexpected token read"))?;
        let mut device = Android {
            serial: "mock".into(),
            ui_reader: None,
            info: DeviceInfo::default(),
            paused: false,
            owned: None,
            _sdk_tmp: None,
            save_snapshot: false,
            adb_direct: None,
            console: Some(console),
            console_touch: true,
            console_capture: true,
            last_input: None,
        };
        let error = device.tap(10, 20).unwrap_err();
        assert_eq!(error.to_string(), "incomplete console response");
        assert!(device.console.is_none());
        let mut commands = String::new();
        server.read_to_string(&mut commands)?;
        assert_eq!(commands, "event mouse 10 20 0 1\n");
        Ok(())
    }

    #[test]
    fn headless_display_scale_defaults_to_half_and_allows_native() {
        assert_eq!(default_display_scale(false, None).as_deref(), Some("0.5"));
        assert_eq!(default_display_scale(true, None), None);
        assert_eq!(default_display_scale(false, Some("1".into())), None);
        assert_eq!(default_display_scale(false, Some("native".into())), None);
        assert_eq!(
            default_display_scale(false, Some("0.75".into())).as_deref(),
            Some("0.75")
        );
    }

    #[test]
    fn snapshot_tag_validation_and_mut3_roundtrips() -> Result<()> {
        assert!(validate_snapshot_tag("ready_1-test").is_ok());
        for bad in ["", "a b", "../x", "a;b", &"a".repeat(65)] {
            assert!(validate_snapshot_tag(bad).is_err(), "{bad:?}");
        }
        let (mut reader, mut server) = reader_pair()?;
        reader.taps = true;
        reader.extended = true;
        let timeout = Duration::from_secs(2);

        server.write_all(&[1, 1, 1])?;
        reader.swipe(10, 20, 30, 40, 200, timeout)?;
        reader.key(66, timeout)?;
        assert!(reader.type_text("hi", timeout)?);

        let mut swipe_req = [0u8; 21];
        server.read_exact(&mut swipe_req)?;
        assert_eq!(swipe_req[0], 4);
        assert_eq!(i32::from_be_bytes(swipe_req[1..5].try_into().unwrap()), 10);
        assert_eq!(
            i32::from_be_bytes(swipe_req[17..21].try_into().unwrap()),
            200
        );

        let mut key_req = [0u8; 5];
        server.read_exact(&mut key_req)?;
        assert_eq!(key_req[0], 5);
        assert_eq!(i32::from_be_bytes(key_req[1..5].try_into().unwrap()), 66);

        let mut text_req = [0u8; 7];
        server.read_exact(&mut text_req)?;
        assert_eq!(text_req[0], 6);
        assert_eq!(i32::from_be_bytes(text_req[1..5].try_into().unwrap()), 2);
        assert_eq!(&text_req[5..7], b"hi");

        // Wave 2: event-driven wait_for (cmd=7) and in-guest tap_exact (cmd=8).
        let xml = b"<hierarchy><node text=\"Go\"/></hierarchy>";
        server.write_all(&[1])?;
        server.write_all(&(xml.len() as u32).to_be_bytes())?;
        server.write_all(xml)?;
        server.write_all(&[1])?;
        assert_eq!(
            reader.wait_for_exact("Go", Duration::from_secs(1))?,
            Some(String::from_utf8_lossy(xml).into_owned())
        );
        assert!(reader.tap_exact("Go", timeout)?);
        let mut wait_req = [0u8; 11];
        server.read_exact(&mut wait_req)?;
        assert_eq!(wait_req[0], 7);
        assert_eq!(&wait_req[9..11], b"Go");
        let mut tap_exact_req = [0u8; 7];
        server.read_exact(&mut tap_exact_req)?;
        assert_eq!(tap_exact_req[0], 8);
        assert_eq!(&tap_exact_req[5..7], b"Go");
        Ok(())
    }

    #[test]
    fn raw_screencap_encodes_valid_png_and_rejects_transparent() -> Result<()> {
        for hdr in [12usize, 16] {
            let mut raw = Vec::new();
            raw.extend_from_slice(&2u32.to_le_bytes());
            raw.extend_from_slice(&1u32.to_le_bytes());
            raw.extend_from_slice(&1u32.to_le_bytes());
            if hdr == 16 {
                raw.extend_from_slice(&0u32.to_le_bytes());
            }
            raw.extend_from_slice(&[255, 0, 0, 255, 0, 255, 0, 255]);
            let png = encode_raw_screencap(&raw)?;
            crate::android_png::validate(&png)?;
        }
        // Fully transparent frame must be rejected (matches android_png::validate).
        let mut empty = Vec::new();
        empty.extend_from_slice(&2u32.to_le_bytes());
        empty.extend_from_slice(&1u32.to_le_bytes());
        empty.extend_from_slice(&1u32.to_le_bytes());
        empty.extend_from_slice(&0u32.to_le_bytes());
        empty.extend_from_slice(&[0u8; 8]);
        assert!(encode_raw_screencap(&empty).is_err());
        Ok(())
    }
}
