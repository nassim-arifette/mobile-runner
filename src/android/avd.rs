//! Device metadata, installed system images and virtual device templates.

mod library;
mod registration;
mod sdk;
mod snapshot;

pub use library::{images, run_native, BootOptions};

use super::valid_name;
use crate::proc::{output, output_with_input, sdk_roots};
use anyhow::{ensure, Context, Result};
use registration::profile_dir;
use sdk::{has_tool, list_device_profiles, sdk_command};
use snapshot::QuickBoot;
use std::{path::Path, time::Duration};

/// Aggregate timings for the last successful reader launch. No shell text
/// or guest identifiers are part of these counters.
#[derive(Clone, Copy, Debug, Default, serde::Serialize)]
pub(crate) struct ReaderStartupInfo {
    pub elapsed_ms: u64,
    pub socket_probes: u32,
    pub status_wake: bool,
}

#[derive(Clone, Debug, Default, serde::Serialize)]
pub struct DeviceInfo {
    pub model: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub family: Option<&'static str>,
    pub android_version: Option<String>,
    pub api: Option<u32>,
    // The SDK image name can differ from the runtime SDK_INT on previews.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub image_version: Option<String>,
    pub screen: Option<String>,
    pub abi: Option<String>,
    pub avd: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub image_tag: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub ui_reader: Option<&'static str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) ui_reader_startup: Option<ReaderStartupInfo>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tap_backend: Option<&'static str>,
}

impl DeviceInfo {
    pub(crate) fn is_atd(&self) -> bool {
        matches!(self.image_tag.as_deref(), Some("aosp_atd" | "google_atd"))
    }

    pub(crate) fn compact_mib(&self) -> u32 {
        match (self.image_tag.as_deref(), self.api) {
            (Some("aosp_atd"), Some(30)) => 512,
            (Some("aosp_atd"), Some(35)) => 640,
            _ if self.is_atd() => 768,
            _ => 1024,
        }
    }

    // Runtime properties override image metadata, except for an explicit profile name.
    pub(super) fn apply_probe(&mut self, raw: &str) {
        let mut prop_model = String::new();
        let mut prop_mfr = String::new();
        for line in raw.lines().map(str::trim) {
            if let Some(v) = line.strip_prefix("M=") {
                prop_model = v.trim().to_string();
            } else if let Some(v) = line.strip_prefix("F=") {
                prop_mfr = v.trim().to_string();
            } else if let Some(v) = line.strip_prefix("R=").filter(|v| !v.is_empty()) {
                self.android_version = Some(v.trim().to_string());
            } else if let Some(v) = line
                .strip_prefix("S=")
                .and_then(|v| v.trim().parse::<u32>().ok())
            {
                self.api = Some(v);
            } else if let Some(v) = line.strip_prefix("A=").filter(|v| !v.is_empty()) {
                self.abi = Some(v.trim().to_string());
            } else if let Some(v) = line.strip_prefix("Physical size:") {
                self.screen = Some(v.trim().replace('x', "×"));
            }
        }
        if self.model.is_empty() && !prop_model.is_empty() {
            self.model = pretty_device_name(&prop_mfr, &prop_model);
        }
    }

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

// Automatic restoration and Windows trim admission keep requiring a
// RAM image. Serialized states are available via explicit Quick Boot.
pub(super) fn snapshot_image(avd: &str) -> Option<std::path::PathBuf> {
    QuickBoot::find(avd)?.image()
}

pub(crate) fn snapshot_ram_mib(avd: &str) -> Option<u32> {
    QuickBoot::find(avd).filter(|s| s.file_backed)?.ram_mib()
}

pub fn avd_info(avd: &str) -> DeviceInfo {
    let dir = avd_home_dir().and_then(|home| profile_dir(&home, avd));
    read_info(avd, dir.as_deref())
}

fn read_info(avd: &str, dir: Option<&Path>) -> DeviceInfo {
    let mut info = DeviceInfo {
        avd: Some(avd.to_string()),
        ..Default::default()
    };
    let Some(dir) = dir else {
        return info;
    };
    let Ok(text) = registration::read_ini(&dir.join("config.ini")) else {
        return info;
    };
    let mut mfr = String::new();
    let mut dev = String::new();
    let mut tag = String::new();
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
            "tag.id" => tag = v.to_string(),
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
        let family = library::image_family(&tag);
        info.family = Some(if matches!(family, "Phone" | "Other") {
            library::family(&dev, "")
        } else {
            family
        });
    }
    if !tag.is_empty() {
        info.image_tag = Some(tag);
    }
    if let (Some(w), Some(h)) = (w, h) {
        info.screen = Some(format!("{w}×{h}"));
    }
    info
}

pub(super) fn running_avd(serial: &str) -> Option<String> {
    let name = output(
        super::adb().args(["-s", serial, "emu", "avd", "name"]),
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
    let home = avd_home_dir();
    discover_in(names, home.as_deref())
}

fn discover_in(names: &str, home: Option<&Path>) -> Vec<serde_json::Value> {
    names
        .lines()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(|name| {
            let dir = home.and_then(|home| profile_dir(home, name));
            let info = read_info(name, dir.as_deref());
            let snapshot = dir.as_deref().and_then(QuickBoot::in_profile);
            serde_json::json!({
                "name": name,
                "model": info.model,
                "family": info.family,
                "android_version": info.android_version,
                "api": info.api,
                "image_version": info.image_version,
                "image_label": info.image_label(),
                "image_tag": info.image_tag,
                "quick_boot": snapshot.is_some(),
                "quick_boot_file_backed": snapshot.as_ref().map(|s| s.file_backed),
                "quick_boot_memory_mb": snapshot.as_ref().and_then(QuickBoot::ram_mib),
                "screen": info.screen,
                "abi": info.abi,
                "summary": info.summary(),
            })
        })
        .collect()
}

pub fn host_abi() -> &'static str {
    if cfg!(target_arch = "aarch64") {
        "arm64-v8a"
    } else {
        "x86_64"
    }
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
            let (api, minor) = image_api(&api_name).unwrap_or_default();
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
                    if library::valid_package(&pkg) && seen.insert(pkg.clone()) {
                        out.push(serde_json::json!({
                            "package": pkg,
                            "api": api,
                            "api_minor": minor,
                            "android_version": api_to_android(api).unwrap_or(""),
                            "variant": variant,
                            "family": library::image_family(&variant),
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
        "has_avdmanager": has_tool("avdmanager"),
        "has_sdkmanager": has_tool("sdkmanager"),
        "profiles": list_device_profiles(),
        "installed_images": installed,
        "available_apis": available_apis
    })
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
        library::download(&pkg)?;
    }
    create_template(name, device, &pkg)
}

pub fn create_template(name: &str, device: &str, pkg: &str) -> Result<DeviceInfo> {
    ensure!(
        valid_name(name) && !matches!(name, "." | ".."),
        "invalid AVD name"
    );
    ensure!(
        library::valid_package(pkg),
        "select a system image from android_images"
    );
    ensure!(
        installed_system_images()
            .iter()
            .any(|img| img["package"] == pkg),
        "install this image with android_images first"
    );
    ensure!(
        list_device_profiles().iter().any(|p| p["id"] == device),
        "select an SDK profile from device_catalog"
    );
    let platform = pkg.split(';').nth(1).unwrap();
    let version = platform.trim_start_matches("android-");
    let api = image_api(platform).unwrap_or_default().0;
    let mut avd = sdk_command("avdmanager");
    avd.args(["create", "avd", "-n", name, "-k", pkg, "-d", device]);
    output_with_input(&mut avd, Duration::from_secs(60), b"no\n")
        .with_context(|| format!("failed to create AVD {name}"))?;
    if api >= 35 {
        // Only edit a newly created template, before the first boot. The
        // SDK's 800 MiB Pixel default can fill up during Android 17 setup.
        let home = avd_home_dir().context("missing AVD home")?;
        if version.contains('.') {
            fix_new_target(&home.join(format!("{name}.ini")), version)?;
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn relocated_avd_uses_one_directory_for_the_display_and_snapshot() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let home = dir.path();
        let data = home.join("External Ω").join("New name.avd");
        let snapshot = data.join("snapshots/default_boot");
        std::fs::create_dir_all(&snapshot)?;
        std::fs::write(
            data.join("config.ini"),
            "hw.lcd.width=1080\nhw.lcd.height=1920\ntag.id=aosp_atd\nimage.sysdir.1=system-images/android-35/aosp_atd/x86_64/\n",
        )?;
        std::fs::write(snapshot.join("snapshot.pb"), "metadata")?;
        std::fs::write(snapshot.join("ram.bin"), [7; 8192])?;
        std::fs::write(snapshot.join("hardware.ini"), "hw.ramSize=640M")?;
        let registration = format!(
            "avd.ini.encoding=UTF-8\r\npath={}\r\ntarget=android-35\r\n",
            data.display()
        );
        std::fs::write(home.join("Farm.ini"), registration)?;
        let stale = home.join("Farm.avd");
        std::fs::create_dir(&stale)?;
        std::fs::write(
            stale.join("config.ini"),
            "hw.lcd.width=200\nhw.lcd.height=400\n",
        )?;
        let results = discover_in("Farm\n", Some(home));
        let info = &results[0];
        assert_eq!(info["screen"], "1080×1920");
        assert_eq!(info["api"], 35);
        assert_eq!(info["quick_boot_file_backed"], false);
        assert_eq!(info["quick_boot_memory_mb"], 640);
        assert!(!info.to_string().contains("External"));
        Ok(())
    }

    #[test]
    fn compact_sizes_are_specific_to_the_test_image() {
        let mut info = DeviceInfo::default();
        assert_eq!(info.compact_mib(), 1024);
        info.image_tag = Some("aosp_atd".into());
        info.api = Some(30);
        assert_eq!(info.compact_mib(), 512);
        info.api = Some(35);
        assert_eq!(info.compact_mib(), 640);
        info.image_tag = Some("google_atd".into());
        assert_eq!(info.compact_mib(), 768);
        info.image_tag = Some("google_apis".into());
        assert_eq!(info.compact_mib(), 1024);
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
        let old = "hw.ramSize = 1536M\ndisk.dataPartition.size=800M\nhw.device.name=pixel\n";
        assert_eq!(
            new_profile(old, 37),
            "hw.device.name=pixel\ndisk.dataPartition.size=6442450944\nhw.ramSize=4096M\n"
        );
        assert!(new_profile(old, 35).contains("hw.ramSize = 1536M"));
        Ok(())
    }

    #[test]
    fn probe_updates_the_runtime_but_keeps_the_profile_label() {
        let mut info = DeviceInfo::default();
        info.apply_probe(
            "M=phone_étoile\nF=Example\nR=16\nS=36\nA=x86_64\nPhysical size: 800x1600",
        );
        assert_eq!(info.model, "Example Phone Étoile");
        assert_eq!(info.screen.as_deref(), Some("800×1600"));
        assert_eq!(info.abi.as_deref(), Some("x86_64"));
        info.apply_probe("M=other\nR=17\nS=37");
        assert_eq!(info.model, "Example Phone Étoile");
        assert_eq!(info.android_version.as_deref(), Some("17"));
        assert_eq!(info.api, Some(37));
    }
}
