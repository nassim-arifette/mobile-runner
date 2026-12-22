//! Use the installed SDK as the source of hardware definitions and images.
use super::{host_abi, image_api, installed_system_images, sdk_command};
use crate::android::{adb, emulator};
use crate::proc::output;
use anyhow::{bail, ensure, Context, Result};
use serde_json::{json, Value};
use std::time::Duration;

#[derive(Clone, Default, serde::Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct BootOptions {
    pub gpu: Option<String>,
    pub cores: Option<u32>,
    pub memory_mb: Option<u32>,
    /// Headless test preset. Smaller display, one Mesa worker and Vulkan off.
    /// Use a prepared Quick Boot snapshot or cold boot with low RAM by default.
    pub compact: Option<bool>,
    /// Cold boot with the SDK's low-RAM flag. Defaults to 40% headless scale
    /// and two Mesa workers. Explicit memory and display settings win.
    pub low_ram: Option<bool>,
    pub scale: Option<f32>,
    pub quick_boot: Option<bool>,
    pub audio: Option<bool>,
    pub camera: Option<String>,
    pub vulkan: Option<String>,
}
impl BootOptions {
    pub(crate) fn apply_compact(&mut self, profile: &super::DeviceInfo) {
        if self.compact != Some(true) {
            return;
        }
        let quick = *self.quick_boot.get_or_insert(false);
        self.low_ram.get_or_insert(!quick);
        self.memory_mb.get_or_insert_with(|| profile.compact_mib());
        self.scale.get_or_insert(0.30);
        self.cores.get_or_insert(2);
        self.vulkan.get_or_insert_with(|| "0".into());
        self.gpu.get_or_insert_with(|| "software".into());
    }

    /// Validate the complete launch configuration, including the inherited GPU
    /// setting, and return the selected renderer.
    pub(crate) fn validate(&self) -> Result<String> {
        let gpu = self
            .gpu
            .clone()
            .or_else(|| std::env::var("MOBILE_ANDROID_GPU").ok())
            .unwrap_or_else(|| "auto".into());
        ensure!(
            matches!(
                gpu.as_str(),
                "auto" | "host" | "software" | "lavapipe" | "swiftshader" | "swangle"
            ),
            "unsupported Android GPU mode"
        );
        ensure!(
            self.low_ram != Some(true) || self.quick_boot != Some(true),
            "Android low_ram requires a cold boot. Set quick_boot to false or disable low_ram."
        );
        ensure!(
            self.cores.is_none_or(|n| (1..=32).contains(&n)),
            "cores must be 1..32"
        );
        ensure!(
            self.memory_mb.is_none_or(|n| (512..=32768).contains(&n)),
            "memory_mb must be 512..32768"
        );
        ensure!(
            self.scale.is_none_or(|n| (0.1..=1.).contains(&n)),
            "scale must be 0.1..1"
        );
        ensure!(
            matches!(
                self.camera.as_deref(),
                None | Some("none" | "emulated" | "virtualscene")
            ),
            "choose none, emulated or virtualscene"
        );
        ensure!(
            matches!(self.vulkan.as_deref(), None | Some("auto" | "0")),
            "choose auto or 0 for Vulkan"
        );
        Ok(gpu)
    }
}

pub(super) fn family(id: &str, tag: &str) -> &'static str {
    let lower = id.to_ascii_lowercase();
    match tag {
        "android-tv" => "TV",
        "android-wear" => "Wear OS",
        "android-desktop" => "Desktop",
        "android-xr" => "Android XR",
        "ai-glasses" => "AI Glasses",
        t if t.starts_with("android-automotive") => "Automotive",
        _ if lower.contains("tablet")
            || matches!(
                lower.as_str(),
                "pixel_c" | "nexus 7" | "nexus 7 2013" | "nexus 9" | "nexus 10"
            ) =>
        {
            "Tablet"
        }
        _ if lower.contains("fold") || lower.contains("rollable") => "Foldable",
        _ if lower.contains("resizable") || lower.contains("freeform") => "Resizable",
        _ if !tag.is_empty() => "Other",
        _ => "Phone",
    }
}

pub(super) fn image_family(tag: &str) -> &'static str {
    if tag.starts_with("android-tv") || tag.starts_with("google-tv") {
        "TV"
    } else if tag.starts_with("android-wear") {
        "Wear OS"
    } else if tag.starts_with("android-xr") || tag.starts_with("google-xr") {
        "Android XR"
    } else if tag.contains("tablet") {
        "Tablet"
    } else if tag.starts_with("android-automotive") {
        "Automotive"
    } else if tag.starts_with("android-desktop") {
        "Desktop"
    } else if tag.starts_with("ai-glasses") {
        "AI Glasses"
    } else if tag.starts_with("google_apis") || matches!(tag, "default" | "aosp_atd" | "google_atd")
    {
        "Phone"
    } else {
        "Other"
    }
}

// sdkmanager.bat is a batch file on Windows. Do not pass a path, extra
// package, flag or shell metacharacter through the online catalog.
pub(super) fn valid_package(package: &str) -> bool {
    let mut parts = package.split(';');
    if parts.next() != Some("system-images") {
        return false;
    }
    let Some(platform) = parts.next().and_then(|s| s.strip_prefix("android-")) else {
        return false;
    };
    let Some(tag) = parts.next() else {
        return false;
    };
    let Some(abi) = parts.next() else {
        return false;
    };
    parts.next().is_none()
        && [platform, tag, abi].iter().all(|s| {
            s.len() <= 96
                && s.starts_with(|c: char| c.is_ascii_alphanumeric())
                && s.bytes()
                    .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'.' | b'-' | b'_'))
        })
}

fn parse_images(stdout: &str, installed: &[Value]) -> Vec<Value> {
    let mut images = std::collections::BTreeMap::new();
    for row in installed {
        if let Some(pkg) = row["package"].as_str() {
            let mut item = row.clone();
            item["installed"] = Value::Bool(true);
            images.insert(pkg.to_owned(), item);
        }
    }
    for line in stdout.split(['\n', '\r']) {
        let mut fields = line.split('|').map(str::trim);
        let Some(pkg) = fields.next().filter(|s| valid_package(s)) else {
            continue;
        };
        let Some(_revision) = fields.next() else {
            continue;
        };
        let Some(description) = fields.next() else {
            continue;
        };
        let mut parts = pkg.split(';').skip(1);
        let (platform, tag, abi) = (
            parts.next().unwrap(),
            parts.next().unwrap(),
            parts.next().unwrap(),
        );
        let (api, minor) = image_api(platform).unwrap_or_default();
        let entry=images.entry(pkg.to_owned()).or_insert_with(||json!({
            "package":pkg,"variant":tag,"abi":abi,"family":image_family(tag),"api":api,"api_minor":minor,"installed":false
        }));
        if entry.get("description").is_none() {
            entry["description"] = json!(description);
        }
    }
    images.into_values().collect()
}

pub(super) fn download(package: &str) -> Result<()> {
    ensure!(valid_package(package), "invalid SDK system image package");
    static LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());
    let _guard = LOCK
        .try_lock()
        .map_err(|_| anyhow::anyhow!("An Android image download is already running"))?;
    if installed_system_images()
        .iter()
        .any(|img| img["package"] == package)
    {
        return Ok(());
    }
    // No answer is piped to a license prompt. A missing license needs review.
    output(
        sdk_command("sdkmanager").args(["--install", package, "--channel=3"]),
        Duration::from_secs(1800),
    )
    .with_context(|| {
        format!(
            "failed to download {package}. Check SDK licenses using mobile-runner setup android"
        )
    })?;
    ensure!(
        installed_system_images()
            .iter()
            .any(|img| img["package"] == package),
        "image {package} was skipped. Run sdkmanager interactively to review the required license"
    );
    Ok(())
}

pub fn images(install: Option<&str>) -> Result<Value> {
    if let Some(pkg) = install {
        download(pkg)?;
        return Ok(json!({"package":pkg,"installed":true}));
    }
    let bytes = output(
        sdk_command("sdkmanager").args(["--list", "--channel=3", "--include_obsolete"]),
        Duration::from_secs(120),
    )?;
    let installed = installed_system_images();
    let rows = parse_images(&String::from_utf8_lossy(&bytes), &installed);
    ensure!(rows.len()>installed.len(), "SDK Manager only returned local images. Check your connection and the SDK repository settings.");
    Ok(json!({"abi":host_abi(),"images":rows}))
}

/// Local terminal only. Keep the native SDK streams, prompts and exit status.
pub fn run_native(mut args: impl Iterator<Item = String>) -> Result<()> {
    let mut command=match args.next().as_deref(){
        Some("adb")=>adb(),Some("emulator")=>emulator(),
        Some(name @ ("avdmanager"|"sdkmanager"))=>sdk_command(name),
        _=>bail!("use mobile-runner android adb, emulator, avdmanager or sdkmanager followed by SDK arguments"),
    };
    command.args(args);
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        Err(command.exec()).context("starting the Android SDK tool")
    }
    #[cfg(not(unix))]
    std::process::exit(
        command
            .status()
            .context("starting the Android SDK tool")?
            .code()
            .unwrap_or(1),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn sdk_packages_preserve_exact_versions_and_deduplicate() {
        let pkg = "system-images;android-37.2-beta1;android-wear-signed;x86_64";
        let text=format!(" {pkg} | 1 | Wear OS λ | dir\r\n {pkg} | 2 | Wear OS λ\n system-images;android-34-ext9;android-automotive;arm64-v8a | 1 | Car\nsystem-images;android-36;google-tv;x86_64 | 3 | Google TV\nother;thing | 1 | ignored");
        let images = parse_images(&text, &[json!({"package":pkg,"family":"Wear OS"})]);
        assert_eq!(images.len(), 3);
        assert_eq!(images[0]["family"], "Automotive");
        assert_eq!(images[1]["family"], "TV");
        assert_eq!(images[2]["installed"], true);
        assert_eq!(images[2]["description"], "Wear OS λ");
        assert_eq!(family("pixel_10_pro_fold", ""), "Foldable");
        assert_eq!(family("xr_headset_device", "android-xr"), "Android XR");
        assert_eq!(image_family("android-xr-v3-playstore"), "Android XR");
        assert_eq!(
            family("wearos_rect", "android-wear"),
            image_family("android-wear-signed")
        );
    }
    #[test]
    fn rejects_invalid_package_or_boot_options() {
        for p in [
            "--licenses",
            "system-images;android-35;../bad;x86_64",
            "system-images;android-35;test;x86_64;extra",
            "system-images;android-35;test;x86&dir",
            "system-images;android-35;%var%;x86_64",
        ] {
            assert!(!valid_package(p));
        }
        for v in [
            json!({"cores":0}),
            json!({"memory_mb":1}),
            json!({"camera":"webcam0"}),
            json!({"scale":10.0}),
        ] {
            assert!(serde_json::from_value::<BootOptions>(v)
                .unwrap()
                .validate()
                .is_err());
        }
    }
}
