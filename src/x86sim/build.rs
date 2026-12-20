//! Validate and inspect the same local build formats accepted by installation.
use crate::{linux_engine::Engine as LinuxEngine, local_rpc::diagnostic, proc};
use anyhow::{ensure, Context, Result};
use serde_json::{json, Value};
use std::{path::Path, time::Duration};

fn extension(path: &Path) -> String {
    path.extension()
        .and_then(|v| v.to_str())
        .unwrap_or_default()
        .to_ascii_lowercase()
}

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
    let ext = extension(path);
    match ext.as_str() {
        "app" | "xcarchive" => path.is_dir(),
        "ipa" | "zip" | "tar" | "tgz" => path.is_file(),
        "gz" => value.to_ascii_lowercase().ends_with(".tar.gz") && path.is_file(),
        _ => false,
    }
}

pub(super) fn app_path(path: &Path, distro: Option<&str>) -> Result<String> {
    ensure!(
        local_build(path),
        "x86Sim expects a local .app or .xcarchive directory, or an .ipa, .zip, .tar, .tar.gz or .tgz file"
    );
    crate::local_rpc::app_path(path, distro)
}

/// Ask the configured engine to parse a trusted local artifact, even on a host
/// with no simulator runtime. No VM, conversion, installation or launch.
pub fn inspect_build(path: &Path) -> Result<Value> {
    let install = LinuxEngine::X86Sim.resolve()?;
    let artifact = app_path(path, install.distro.as_deref())?;
    let mut cmd = install.x86sim_command()?;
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
    // LC_BUILD_VERSION platform IDs (llvm/BinaryFormat/MachO.def).
    let target = match binaries[0]["platform"].as_u64() {
        _ if binaries
            .iter()
            .any(|b| b["platform"] != binaries[0]["platform"]) =>
        {
            "mixed_or_other"
        }
        Some(2) => "ios_device",
        Some(3) => "tvos_device",
        Some(4) => "watchos_device",
        Some(7) => "ios_simulator",
        Some(8) => "tvos_simulator",
        Some(9) => "watchos_simulator",
        Some(11) => "visionos_device",
        Some(12) => "visionos_simulator",
        _ => "mixed_or_other",
    };
    let ext = extension(path);
    let format = if ext == "gz" { "tar.gz" } else { &ext };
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
        if !target.ends_with("_device") && note == "a device build: install converts it for the simulator" {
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

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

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
    fn recognize_the_other_apple_build_platforms() -> Result<()> {
        for (platform, expected) in [
            (3, "tvos_device"),
            (4, "watchos_device"),
            (8, "tvos_simulator"),
            (9, "watchos_simulator"),
            (11, "visionos_device"),
            (12, "visionos_simulator"),
        ] {
            let data = json!({"schema":1,"converted":false,"kind":"app","binaries":[
                {"path":"Demo","changed":false,"platform":platform}
            ]});
            assert_eq!(
                build_report(Path::new("Demo.app"), &data)?["target_platform"],
                expected
            );
        }
        Ok(())
    }
}
