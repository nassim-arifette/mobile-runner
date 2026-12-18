//! File-only preflight for prepared vphone bundles. No launcher, firmware,
//! subprocess, file lock or guest connection is needed for this diagnostic.

use crate::{proc, vphone};
use serde_json::{json, Value};
use std::{
    env,
    fs::{self, File},
    path::{Path, PathBuf},
};

const LIMIT: usize = 64;
const SHARED_MEMORY: &str = "Shared memory";
const SETUP: &str =
    "Run mobile-runner setup ios after installing vphone, or set MOBILE_VPHONE_LAUNCHER.";
const IMPORT: &str =
    "Select the existing VM directory containing Disk.img or set MOBILE_VPHONE_VMS.";

fn row(name: &str, level: &str, detail: &str, fix: &str) -> Value {
    let mut item = json!({"name": name, "level": level, "detail": detail});
    if !fix.is_empty() {
        item["fix"] = json!(fix);
    }
    item
}

fn nonempty(path: &Path) -> bool {
    path.metadata()
        .is_ok_and(|info| info.is_file() && info.len() > 0)
}

fn small_file(path: &Path, limit: usize) -> Option<Vec<u8>> {
    if !path.is_file() {
        return None;
    }
    proc::read_limited(File::open(path).ok()?, limit).ok()
}

// The managed PowerShell script references package files at the path embedded
// by setup/windows.ps1. This can differ from LOCALAPPDATA after a custom install.
// Read only the literal assigned by setup, never evaluate PowerShell expressions.
#[cfg(any(windows, test))]
fn package_literal(launcher: &str) -> Option<PathBuf> {
    let line = launcher.lines().find_map(|s| {
        s.trim()
            .strip_prefix("$packagedQemu = Join-Path '")?
            .strip_suffix(r"' 'bin\qemu-system-aarch64.exe'")
    })?;
    let path = line.replace("''", "'");
    let bytes = path.as_bytes();
    if bytes.len() < 3
        || !bytes[0].is_ascii_alphabetic()
        || bytes[1] != b':'
        || !matches!(bytes[2], b'\\' | b'/')
    {
        return None;
    }
    Some(path.into())
}

#[cfg(windows)]
fn runtime(launcher: Option<&Path>) -> Value {
    let base = proc::home().join("vphone/app");
    let package = match launcher {
        Some(file) => small_file(file, 1024 * 1024)
            .and_then(|bytes| String::from_utf8(bytes).ok())
            .and_then(|text| package_literal(&text)),
        None => env::var_os("MOBILE_VPHONE_WINDOWS_DIR")
            .map(PathBuf::from)
            .or_else(|| {
                env::var_os("LOCALAPPDATA")
                    .map(|dir| PathBuf::from(dir).join("Programs/vphone-windows"))
            })
            .filter(|dir| dir.is_dir()),
    };
    let folder = package.as_deref().unwrap_or(&base);
    let mut missing = vec![];
    if !nonempty(&folder.join("bin/qemu-system-aarch64.exe"))
        && (package.is_some()
            || ![
                "out/qemu-release",
                "qemu-vphone/build-opt",
                "qemu-vphone/build",
            ]
            .iter()
            .any(|dir| {
                nonempty(
                    &base
                        .join("../_work")
                        .join(dir)
                        .join("qemu-system-aarch64.exe"),
                )
            }))
    {
        missing.push("qemu-system-aarch64.exe");
    }
    for file in [
        "vphone-ctl.ps1",
        "vphone-devices.ps1",
        "vphone-transfer-ui.ps1",
    ] {
        if !nonempty(&folder.join(file)) {
            missing.push(file);
        }
    }
    if missing.is_empty() {
        row(
            "vphone-windows",
            "ok",
            "QEMU and launcher helpers found.",
            "",
        )
    } else {
        row("vphone-windows", "fail", &format!("Missing or empty: {}", missing.join(", ")),
            "Check the vphone-windows installation and MOBILE_VPHONE_WINDOWS_DIR, then rerun mobile-runner setup ios.")
    }
}

#[cfg(not(windows))]
fn runtime(launcher: Option<&Path>) -> Value {
    use std::os::unix::fs::PermissionsExt;
    let base = launcher
        .and_then(Path::parent)
        .map(Path::to_owned)
        .unwrap_or_else(|| proc::home().join("vphone"));
    let available = |bin: &Path| {
        let executable = |p: &Path| {
            p.metadata()
                .is_ok_and(|m| m.is_file() && m.len() > 0 && m.permissions().mode() & 0o111 != 0)
        };
        if bin.components().count() > 1 {
            executable(&base.join(bin))
        } else {
            env::var_os("PATH").is_some_and(|paths| {
                env::split_paths(&paths).any(|p| executable(&base.join(p).join(bin)))
            })
        }
    };
    let qemu = env::var_os("QEMU")
        .filter(|s| !s.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| {
            #[cfg(target_os = "linux")]
            if let Some(engine) = launcher.and_then(vphone::linux_engine) {
                return engine.join("qemu/build/qemu-system-aarch64");
            }
            "qemu/build/qemu-system-aarch64".into()
        });
    let mut missing = vec![];
    if !available(&qemu) {
        missing.push("qemu-system-aarch64");
    }
    for tool in ["bash", "python3", "flock"] {
        if !available(Path::new(tool)) {
            missing.push(tool);
        }
    }
    if missing.is_empty() {
        row(
            "vphone-linux",
            "ok",
            "QEMU and launcher tools found. Machine support not probed.",
            "",
        )
    } else {
        row(
            "vphone-linux",
            "fail",
            &format!("Missing or not executable: {}", missing.join(", ")),
            "Check vphone-linux setup, QEMU and PATH, then rerun mobile-runner setup ios.",
        )
    }
}

#[cfg(target_os = "linux")]
fn shm_available() -> Option<u64> {
    let mut stats = std::mem::MaybeUninit::<libc::statvfs>::uninit();
    // SAFETY: the path is NUL-terminated, and statvfs initializes the output on success.
    let stats = unsafe {
        if libc::statvfs(c"/dev/shm".as_ptr(), stats.as_mut_ptr()) != 0 {
            return None;
        }
        stats.assume_init()
    };
    // Match stat -f '%a * %S': available to this user, in fragment-size units.
    if stats.f_frsize == 0 {
        return None;
    }
    u64::try_from(u128::from(stats.f_bavail) * u128::from(stats.f_frsize)).ok()
}

#[cfg(any(target_os = "linux", test))]
fn guest_ram_bytes(memory: Option<&str>) -> Option<u64> {
    // The managed launcher's numfmt --from=iec and QEMU agree on these
    // suffixes. A bare integer is ambiguous (-m uses MiB, the backend bytes).
    let memory = memory.filter(|s| !s.is_empty()).unwrap_or("4G");
    let scale: u128 = match memory.as_bytes().last()? {
        b'K' => 1 << 10,
        b'M' => 1 << 20,
        b'G' => 1 << 30,
        b'T' => 1 << 40,
        _ => return None,
    };
    let number = &memory[..memory.len() - 1];
    let (whole, fraction) = number.split_once('.').unwrap_or((number, "0"));
    if !whole
        .bytes()
        .chain(fraction.bytes())
        .all(|b| b.is_ascii_digit())
    {
        return None;
    }
    let denominator = 10_u128.checked_pow(fraction.len().try_into().ok()?)?;
    let partial = u128::from(fraction.parse::<u64>().ok()?) * scale;
    if !partial.is_multiple_of(denominator) {
        return None; // Don't guess how the two tools round fractional bytes.
    }
    let bytes = u128::from(whole.parse::<u64>().ok()?) * scale + partial / denominator;
    u64::try_from(bytes).ok().filter(|n| *n > 0)
}

#[cfg(any(target_os = "linux", test))]
fn shared_memory_check(
    page_size: usize,
    memory: Option<&str>,
    available: impl FnOnce() -> Option<u64>,
) -> Option<Value> {
    const MIB: u64 = 1 << 20;
    // run-vphone.sh uses a sealed memfd on hosts with 16 KiB or larger pages.
    if page_size >= 16 * 1024 {
        return None;
    }
    if page_size == 0 {
        return Some(row(
            SHARED_MEMORY,
            "warn",
            "Could not determine the host page size.",
            "Check whether the Linux launcher uses /dev/shm or memfd.",
        ));
    }
    let required = guest_ram_bytes(memory);
    let free = available();
    let mut check = match (required, free) {
        (None, _) => row(
            SHARED_MEMORY,
            "warn",
            "Cannot estimate /dev/shm usage for MOBILE_VPHONE_MEM.",
            "Use an explicit guest size such as 4G or 4096M.",
        ),
        (_, None) => row(
            SHARED_MEMORY,
            "warn",
            "Could not read available space in /dev/shm.",
            "Check the /dev/shm mount and its available capacity.",
        ),
        (Some(need), Some(have)) if have < need => row(
            SHARED_MEMORY,
            "warn",
            &format!(
                "{} MiB available in /dev/shm, {} MiB required per iPhone.",
                have / MIB,
                need.div_ceil(MIB)
            ),
            &format!(
                "Free at least {} MiB in /dev/shm or increase its capacity.",
                (need - have).div_ceil(MIB)
            ),
        ),
        (Some(_), Some(have)) => row(
            SHARED_MEMORY,
            "ok",
            &format!(
                "/dev/shm has enough space for one iPhone ({} MiB free).",
                have / MIB
            ),
            "",
        ),
    };
    check["available_bytes"] = json!(free);
    check["required_bytes"] = json!(required);
    Some(check)
}

#[cfg(target_os = "linux")]
fn linux_copies(script: &str, image_tool: bool) -> Value {
    use crate::vphone_linux_worker::{AUTO_SIGNATURE, SIGNATURE};
    let name = "Temporary copies";
    if !script.lines().any(|line| line == SIGNATURE) {
        return row(
            name,
            "warn",
            "Launcher lacks protected QCOW2 support.",
            "Update vphone-linux and rerun mobile-runner setup ios.",
        );
    }
    if !image_tool {
        return row(
            name,
            "warn",
            "Missing qemu-img.",
            "Install qemu-utils on Debian or add qemu-img to PATH.",
        );
    }
    let transport = if script.lines().any(|line| line == AUTO_SIGNATURE) {
        "UDS or kernel vhost-vsock-pci"
    } else {
        "UDS only"
    };
    row(name, "ok", &format!("Launcher and qemu-img found. Launcher supports {transport}. Runtime support not probed."), "")
}

fn launcher_checks(launcher: Option<&Path>, custom: bool) -> Vec<Value> {
    let mut checks = vec![];
    if !cfg!(any(windows, target_os = "linux")) && !custom {
        checks.push(row(
            "Host",
            "fail",
            "The bundled vphone launchers target Windows and Linux.",
            "Use the Xcode Simulator on macOS.",
        ));
        return checks;
    }
    let installed = launcher.is_some_and(nonempty);
    if !installed {
        checks.push(row(
            "Launcher",
            "fail",
            "No usable vphone launcher found.",
            SETUP,
        ));
    } else if custom {
        checks.push(row(
            "Launcher",
            "warn",
            "Custom launcher found. Its runtime dependencies cannot be inferred.",
            "Check the custom launcher and its QEMU setup separately.",
        ));
    } else {
        checks.push(row("Launcher", "ok", "vphone launcher found.", ""));
    }
    if !custom || !installed {
        checks.push(runtime(launcher));
    }
    #[cfg(windows)]
    if let Some(script) = launcher {
        let capable = small_file(script, 1024 * 1024).is_some_and(|s| {
            std::str::from_utf8(&s).is_ok_and(|text| {
                text.lines()
                    .any(|line| line.trim() == crate::vphone_worker::SIGNATURE)
            })
        });
        checks.push(if capable {
            row("Temporary copies", "ok", "Snapshot launcher found.", "")
        } else {
            row(
                "Temporary copies",
                "warn",
                "Launcher lacks snapshot support.",
                SETUP,
            )
        });
    }
    #[cfg(target_os = "linux")]
    if !custom {
        // SAFETY: sysconf takes this constant selector and no pointers.
        let page_size = unsafe { libc::sysconf(libc::_SC_PAGESIZE) };
        let memory = env::var("MOBILE_VPHONE_MEM").ok();
        if let Some(check) = shared_memory_check(
            usize::try_from(page_size).unwrap_or_default(),
            memory.as_deref(),
            shm_available,
        ) {
            checks.push(check);
        }
    }
    #[cfg(target_os = "linux")]
    if let Some(script) = launcher {
        use std::os::unix::fs::PermissionsExt;
        let script = small_file(script, 1024 * 1024)
            .and_then(|bytes| String::from_utf8(bytes).ok())
            .unwrap_or_default();
        let image_tool = env::var_os("PATH").is_some_and(|paths| {
            env::split_paths(&paths).any(|p| {
                p.join("qemu-img").metadata().is_ok_and(|m| {
                    m.is_file() && m.len() > 0 && m.permissions().mode() & 0o111 != 0
                })
            })
        });
        checks.push(linux_copies(&script, image_tool));
    }
    checks
}

fn get_key<'a>(
    dict: roxmltree::Node<'a, 'a>,
    key: &str,
) -> Result<Option<roxmltree::Node<'a, 'a>>, ()> {
    if !dict.has_tag_name("dict") {
        return Err(());
    }
    let mut fields = dict.children().filter(|n| n.is_element());
    let mut value = None;
    while let Some(k) = fields.next() {
        if !k.has_tag_name("key") {
            return Err(());
        }
        let v = fields.next().ok_or(())?;
        if k.text() == Some(key) {
            if value.is_some() {
                return Err(());
            }
            value = Some(v);
        }
    }
    Ok(value)
}

// Both launchers use romImages from config.plist, with per-key fallbacks.
// Don't follow an arbitrary pathname specified in an imported property list.
pub(crate) fn rom_names(text: &str) -> Result<[String; 2], ()> {
    if text.contains("<!ENTITY") {
        return Err(());
    }
    // Normal Apple XML plists include a DOCTYPE. roxmltree never loads it.
    let doc = roxmltree::Document::parse_with_options(
        text,
        roxmltree::ParsingOptions {
            allow_dtd: true,
            nodes_limit: 16_384,
        },
    )
    .map_err(|_| ())?;
    let plist = doc.root_element();
    if !plist.has_tag_name("plist") {
        return Err(());
    }
    let images = get_key(plist.first_element_child().ok_or(())?, "romImages")?;
    let rom = |key, fallback: &str| {
        let value = images.map(|dict| get_key(dict, key)).transpose()?.flatten();
        let name = match value {
            None => fallback,
            Some(v) if v.has_tag_name("string") => v.text().ok_or(())?,
            _ => return Err(()),
        };
        if !name
            .as_bytes()
            .first()
            .is_some_and(u8::is_ascii_alphanumeric)
            || name.len() > 255
            || !name
                .bytes()
                .all(|c| c.is_ascii_alphanumeric() || b"._-".contains(&c))
        {
            return Err(());
        }
        Ok(name.to_owned())
    };
    Ok([
        rom("avpBooter", "AVPBooter.vresearch1.bin")?,
        rom("avpSEPBooter", "AVPSEPBooter.vresearch1.bin")?,
    ])
}

fn check_bundle(path: &Path) -> Value {
    // A user-supplied diagnostic path must not initiate an SMB lookup or
    // touch device namespaces. Keep regular and verbatim local drive paths.
    #[cfg(windows)]
    if let Some(std::path::Component::Prefix(prefix)) = path.components().next() {
        use std::path::Prefix;
        if !matches!(prefix.kind(), Prefix::Disk(_) | Prefix::VerbatimDisk(_)) {
            return json!({"name":"VM folder","level":"fail","ready":false,
                "detail":"Only local drive paths can be checked.","fix":IMPORT});
        }
    }
    if !path.is_dir() {
        return json!({"name":"VM folder","level":"fail","ready":false,
            "path":path.to_string_lossy(),"detail":"VM directory not found.","fix":IMPORT});
    }
    let mut issues = Vec::<String>::new();
    #[cfg(windows)]
    if path
        .canonicalize()
        .unwrap_or_else(|_| path.to_owned())
        .to_string_lossy()
        .contains(['[', ']'])
    {
        issues.push("the Windows launcher cannot use a path containing [ or ]".into());
    }
    if !nonempty(&path.join("Disk.img")) {
        issues.push("missing or empty Disk.img".into());
    }
    if path.join(".vphone-copy-started").exists() && !path.join(".vphone-copy-done").is_file() {
        issues.push("unfinished vphone copy".into());
    }
    // Each launcher opens the firmware store starting at offset 16384.
    if !fs::metadata(path.join("nvram.bin")).is_ok_and(|m| m.is_file() && m.len() > 16384) {
        issues.push("missing or truncated nvram.bin".into());
    }
    let ecid = small_file(&path.join("ecid"), 256).and_then(|b| String::from_utf8(b).ok());
    if !ecid.as_deref().is_some_and(|s| {
        let s = s.trim_start_matches('\u{feff}').trim();
        let digits = s
            .strip_prefix("0x")
            .or_else(|| s.strip_prefix("0X"))
            .unwrap_or(s);
        (1..=16).contains(&digits.len()) && digits.bytes().all(|b| b.is_ascii_hexdigit())
    }) {
        issues.push("missing or invalid hexadecimal ecid".into());
    }
    let plist = small_file(&path.join("config.plist"), 1024 * 1024);
    let binary = !cfg!(windows) && plist.as_ref().is_some_and(|s| s.starts_with(b"bplist00"));
    if !binary {
        let roms = plist
            .as_deref()
            .and_then(|s| std::str::from_utf8(s).ok())
            .and_then(|s| rom_names(s).ok());
        match roms {
            Some(names) => {
                for file in names {
                    if !nonempty(&path.join(&file)) {
                        issues.push(format!("missing or empty {file}"));
                    }
                }
            }
            None => {
                issues.push("missing or unreadable XML config.plist or invalid ROM names".into())
            }
        }
    }
    let gfx = path.join("gfx-res");
    if gfx.exists()
        && !small_file(&gfx, 128)
            .and_then(|b| String::from_utf8(b).ok())
            .is_some_and(|s| {
                let valid = |d: &str| {
                    d.bytes().all(|c| c.is_ascii_digit())
                        && d.parse::<u32>().is_ok_and(|x| x > 0)
                        && (!cfg!(windows) || (3..=5).contains(&d.len()))
                };
                s.trim()
                    .split_once('x')
                    .is_some_and(|(w, h)| valid(w) && valid(h))
            })
    {
        issues.push("invalid gfx-res (expected WIDTHxHEIGHT)".into());
    }
    if cfg!(windows) && path.to_string_lossy().contains(['[', ']']) {
        issues.push("brackets in VM path are unsupported on Windows".into());
    }
    let name = path.file_name().unwrap_or_default().to_string_lossy();
    let mut phone = if !issues.is_empty() {
        row(
            &name,
            "fail",
            &issues.join(", "),
            "Check the prepared bundle or finish the pending copy before starting it.",
        )
    } else if binary {
        row(
            &name,
            "warn",
            "Binary config.plist. ROMs could not be verified.",
            "Verify the boot ROM filenames against the binary plist.",
        )
    } else {
        row(&name, "ok", "Required VM files found.", "")
    };
    phone["path"] = json!(path.to_string_lossy());
    phone["ready"] = json!(phone["level"] == "ok");
    phone["raw_template"] =
        json!(phone["ready"] == true && matches!(path.join("Disk.qcow2").try_exists(), Ok(false)));
    phone
}

fn report(mut checks: Vec<Value>, paths: &[PathBuf]) -> Value {
    // A warning can mean either a known shortfall or an unknown capacity.
    let shared_memory_sufficient = checks
        .iter()
        .find(|row| row["name"] == SHARED_MEMORY)
        .and_then(|row| Some(row["available_bytes"].as_u64()? >= row["required_bytes"].as_u64()?));
    let phones: Vec<Value> = paths.iter().take(LIMIT).map(|p| check_bundle(p)).collect();
    let any = phones.iter().any(|phone| phone["ready"] == true);
    if !any {
        let (detail, fix) = if phones.is_empty() {
            (
                "No prepared VM found. An unfinished copy is not listed.",
                IMPORT,
            )
        } else {
            (
                "No VM passed the file checks.",
                "Review the VM details below or check another VM directory.",
            )
        };
        checks.push(row("Prepared VM", "fail", detail, fix));
    }
    json!({
        "schema": 1, "scope":"files_only",
        "shared_memory_sufficient": shared_memory_sufficient,
        "ready": any && !checks.iter().any(|r| r["level"] == "fail"),
        "checks": checks, "phones": phones, "truncated": paths.len() > LIMIT
    })
}

/// Read-only. "ready" covers files only, not GPU support, locks or guest boot.
/// A supplied path also diagnoses incomplete copies that discovery skips.
pub fn check_host(vm: Option<&Path>) -> Value {
    let launcher = vphone::find_launcher();
    let custom = launcher
        .as_ref()
        .is_some_and(|p| env::var_os("MOBILE_VPHONE_LAUNCHER").as_deref() == Some(p.as_os_str()));
    let checks = launcher_checks(launcher.as_deref(), custom);
    let paths = match vm {
        Some(path) => vec![path.to_owned()],
        None => vphone::discover_vms()
            .iter()
            .filter_map(|v| v["path"].as_str().map(PathBuf::from))
            .collect(),
    };
    report(checks, &paths)
}

#[cfg(test)]
mod tests {
    use super::*;
    use anyhow::Result;

    const PLIST: &str = r#"<?xml version="1.0"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0"><dict><key>romImages</key><dict>
<key>avpBooter</key><string>OpenAVB.bin</string></dict></dict></plist>"#;

    fn fixture() -> Result<tempfile::TempDir> {
        let temp = tempfile::tempdir()?;
        let root = temp.path();
        for file in ["Disk.img", "OpenAVB.bin", "AVPSEPBooter.vresearch1.bin"] {
            fs::write(root.join(file), "placeholder")?;
        }
        fs::write(root.join("config.plist"), PLIST)?;
        fs::write(root.join("ecid"), "0x123abcdef\n")?;
        fs::write(root.join("nvram.bin"), [0; 16385])?;
        Ok(temp)
    }

    #[test]
    fn linux_guest_memory_matches_explicit_iec_sizes() {
        let four_gib = Some(4_u64 << 30);
        for size in [None, Some(""), Some("4G"), Some("4096M"), Some("4194304K")] {
            assert_eq!(guest_ram_bytes(size), four_gib, "{size:?}");
        }
        assert_eq!(guest_ram_bytes(Some("3.5G")), Some(3584_u64 << 20));
        for invalid in [
            "0G",
            "4096",
            "4GB",
            "4GiB",
            "-1G",
            "G",
            "1.2.3G",
            "4λ",
            "18446744073709551615G",
            "1.0000000000000000000000000000000000000000000001G",
        ] {
            assert_eq!(guest_ram_bytes(Some(invalid)), None, "{invalid}");
        }
    }

    #[test]
    fn linux_shm_reports_capacity_without_blocking_readiness() -> Result<()> {
        let need = 4_u64 << 30;
        let free = 4_069_576_704; // 3.79 GiB tmpfs on an 8 GiB WSL host.
        let low = shared_memory_check(4096, None, || Some(free)).unwrap();
        assert_eq!(low["level"], "warn");
        assert_eq!(low["required_bytes"], need);
        assert_eq!(low["available_bytes"], free);
        assert!(low["fix"].as_str().unwrap().contains("215 MiB"));
        let valid = fixture()?;
        let result = report(vec![low], &[valid.path().to_owned()]);
        assert_eq!(result["ready"], true);
        assert_eq!(result["shared_memory_sufficient"], false);
        for (bytes, level, sufficient) in [
            (0, "warn", false),
            (need - 1, "warn", false),
            (need, "ok", true),
            (need + 1, "ok", true),
        ] {
            let check = shared_memory_check(4096, Some("4096M"), || Some(bytes)).unwrap();
            assert_eq!(check["level"], level);
            assert_eq!(
                report(vec![check], &[])["shared_memory_sufficient"],
                sufficient
            );
        }
        Ok(())
    }

    #[test]
    fn linux_shm_handles_unknown_inputs_and_skips_memfd_hosts() {
        for check in [
            shared_memory_check(0, None, || panic!("unknown backend")),
            shared_memory_check(4096, Some("bad"), || Some(u64::MAX)),
            shared_memory_check(4096, Some("4096"), || Some(0)),
            shared_memory_check(4096, None, || None),
        ] {
            let item = check.unwrap();
            assert_eq!(item["level"], "warn");
            assert!(item["fix"].is_string());
            assert_eq!(
                report(vec![item], &[]).get("shared_memory_sufficient"),
                Some(&Value::Null)
            );
        }
        assert_eq!(
            report(vec![], &[]).get("shared_memory_sufficient"),
            Some(&Value::Null)
        );
        for size in [16384, 65536] {
            assert!(shared_memory_check(size, None, || panic!("memfd host")).is_none());
        }
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn linux_copy_checks_describe_only_advertised_transports() {
        use crate::vphone_linux_worker::{AUTO_SIGNATURE, SIGNATURE};
        let both = format!("{SIGNATURE}\n{AUTO_SIGNATURE}\n");
        assert_eq!(linux_copies(AUTO_SIGNATURE, true)["level"], "warn");
        assert_eq!(linux_copies(&both, false)["level"], "warn");
        let older = linux_copies(SIGNATURE, true);
        assert_eq!(older["level"], "ok");
        assert!(older["detail"].as_str().unwrap().contains("UDS only"));
        let current = linux_copies(&both, true);
        assert_eq!(current["level"], "ok");
        for kind in ["UDS", "vhost-vsock-pci"] {
            assert!(current["detail"].as_str().unwrap().contains(kind));
        }
    }

    #[test]
    fn vm_reads_only_declared_roms_and_never_takes_a_lease() -> Result<()> {
        let temp = fixture()?;
        let p = temp.path();
        assert_eq!(check_bundle(p)["ready"], true);
        assert!(!p.join(".mobile-runner.lock").exists());
        fs::remove_file(p.join("OpenAVB.bin"))?;
        let bad = check_bundle(p);
        assert_eq!(bad["level"], "fail");
        assert!(bad["detail"].as_str().unwrap().contains("OpenAVB.bin"));
        assert!(rom_names(&PLIST.replace("OpenAVB.bin", "../outside")).is_err());
        assert!(rom_names("<plist><dict><key>romImages</key></dict></plist>").is_err());
        assert_eq!(
            rom_names("<plist><dict/></plist>").unwrap()[0],
            "AVPBooter.vresearch1.bin"
        );
        Ok(())
    }

    #[test]
    fn existing_overlay_is_not_a_raw_template() -> Result<()> {
        let temp = fixture()?;
        let p = temp.path();
        assert_eq!(check_bundle(p)["raw_template"], true);
        fs::write(p.join("Disk.qcow2"), b"overlay")?;
        assert_eq!(check_bundle(p)["raw_template"], false);
        assert_eq!(check_bundle(p)["ready"], true);
        Ok(())
    }

    #[cfg(windows)]
    #[test]
    fn checks_launcher_snapshot_marker_without_executing_it() -> Result<()> {
        let temp = fixture()?;
        let script = temp.path().join("test.ps1");
        for (text, level) in [
            ("# legacy", "warn"),
            (crate::vphone_worker::SIGNATURE, "ok"),
        ] {
            fs::write(&script, text)?;
            let checks = launcher_checks(Some(&script), true);
            assert!(checks
                .iter()
                .any(|r| r["name"] == "Temporary copies" && r["level"] == level));
        }
        Ok(())
    }

    #[test]
    fn rejects_incomplete_and_malformed_images() -> Result<()> {
        let temp = fixture()?;
        let p = temp.path();
        assert_eq!(check_bundle(&p.join("missing"))["ready"], false);
        fs::write(p.join(".vphone-copy-started"), "")?;
        assert_eq!(check_bundle(p)["ready"], false);
        fs::write(p.join(".vphone-copy-done"), "")?;
        assert_eq!(check_bundle(p)["ready"], true);
        for (file, bad) in [
            ("Disk.img", ""),
            ("ecid", "invalid"),
            ("config.plist", "<plist/>"),
            ("nvram.bin", "too short"),
            ("gfx-res", "430x0"),
        ] {
            let item = p.join(file);
            let original = fs::read(&item).ok();
            fs::write(&item, bad)?;
            let info = check_bundle(p);
            assert_eq!(info["ready"], false);
            assert!(info["detail"].as_str().unwrap().contains(file));
            if let Some(bytes) = original {
                fs::write(item, bytes)?;
            }
        }
        Ok(())
    }

    #[test]
    fn distinguishes_no_launcher_no_phones_and_mixed_candidates() -> Result<()> {
        let empty = report(launcher_checks(None, false), &[]);
        assert_eq!(empty["ready"], false);
        assert!(empty["checks"]
            .as_array()
            .unwrap()
            .iter()
            .all(|c| c["level"] != "fail" || c["fix"].is_string()));
        let valid = fixture()?;
        let vm = valid.path();
        let other = vm.join("incomplete");
        fs::create_dir(&other)?;
        fs::write(other.join("Disk.img"), "disk")?;
        let paths = [other, vm.to_owned()];
        let no_launcher = report(launcher_checks(None, false), &paths);
        assert_eq!(no_launcher["ready"], false);
        let launcher = vm.join("custom");
        fs::write(&launcher, "never execute this")?;
        let result = report(launcher_checks(Some(&launcher), true), &paths);
        assert_eq!(result["ready"], true);
        assert!(result["checks"]
            .as_array()
            .unwrap()
            .iter()
            .all(|check| check["name"] != "Shared memory"));
        assert_eq!(result["phones"][0]["ready"], false);
        assert_eq!(result["phones"][1]["ready"], true);
        assert_eq!(result["phones"][1]["path"], json!(vm));
        assert_eq!(result["scope"], "files_only");
        Ok(())
    }

    #[test]
    fn recognizes_managed_installer_path_without_evaluating_it() {
        let script =
            r#"$packagedQemu = Join-Path 'D:\Tim''s phones' 'bin\qemu-system-aarch64.exe'"#;
        assert_eq!(
            package_literal(script).unwrap(),
            PathBuf::from(r"D:\Tim's phones")
        );
        assert!(package_literal(&script.replace("D:", r"\\server")).is_none());
        assert!(package_literal("$packagedQemu = Join-Path $PSScriptRoot 'bin'").is_none());
    }
}
