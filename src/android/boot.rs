//! Emulator configuration, boot admission and startup deadlines.

use super::{adb, avd_info, emulator, reserve_emulator, Android};
use crate::proc::{output, OwnedChild};
use anyhow::{bail, ensure, Context, Result};
use std::{
    io::{ErrorKind, Read},
    net::TcpListener,
    path::Path,
    process::Command,
    sync::{Condvar, Mutex},
    thread,
    time::{Duration, Instant},
};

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

fn guest_memory(api: Option<u32>, requested: Option<&str>) -> Result<String> {
    let mb: u32 = requested
        .unwrap_or("1024")
        .parse()
        .context("invalid MOBILE_ANDROID_RAM_MB")?;
    ensure!(mb > 0, "MOBILE_ANDROID_RAM_MB must be positive");
    // Android Emulator 37.1.11+ enforces a 4 GiB floor for API 37 phones.
    Ok(if api >= Some(37) { mb.max(4096) } else { mb }.to_string())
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

// The Linux SDK can crash creating a read-only overlay if /tmp is
// absent. It looks at ANDROID_TMP, not the runner's TMPDIR.
fn sdk_temp_dir(cmd: &mut Command, read_only: bool) -> Result<Option<tempfile::TempDir>> {
    if cfg!(target_os = "linux")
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
        Ok(Some(dir))
    } else {
        Ok(None)
    }
}

struct EmulatorLaunch {
    command: Command,
    sdk_tmp: Option<tempfile::TempDir>,
    quickboot: bool,
    timeout: Duration,
}

fn prepare_emulator(
    avd: &str,
    window: bool,
    read_only: bool,
    gpu: &str,
    report: &str,
) -> Result<EmulatorLaunch> {
    let mut cmd = emulator();
    let profile = avd_info(avd);
    let ram_mb = guest_memory(
        profile.api,
        std::env::var("MOBILE_ANDROID_RAM_MB").ok().as_deref(),
    )?;
    if profile.api >= Some(37) {
        cmd.args(["-memory", &ram_mb]);
    }
    let cores = std::env::var("MOBILE_ANDROID_CORES").unwrap_or_else(|_| "2".to_string());
    cmd.args([
        "-avd",
        avd,
        "-report-console",
        report,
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
        gpu,
    ]);
    if !window {
        cmd.arg("-no-window");
    }
    let sdk_tmp = sdk_temp_dir(&mut cmd, read_only)?;
    let scale = std::env::var("MOBILE_ANDROID_LCD_SCALE").ok();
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
    let quickboot = std::env::var("MOBILE_ANDROID_QUICKBOOT").as_deref() == Ok("1");
    snapshot_args(&mut cmd, read_only, quickboot);
    cmd.args(["-qemu", "-m", &ram_mb]);
    Ok(EmulatorLaunch {
        command: cmd,
        sdk_tmp,
        quickboot,
        timeout,
    })
}

fn reported_port(listener: TcpListener, child: &mut OwnedChild, until: Instant) -> Result<u16> {
    loop {
        child.alive()?;
        let remaining = until.saturating_duration_since(Instant::now());
        ensure!(!remaining.is_zero(), "emulator did not report its port");
        match listener.accept() {
            Ok((sock, _)) => {
                sock.set_read_timeout(Some(remaining.min(Duration::from_secs(3))))?;
                let mut value = String::new();
                sock.take(16).read_to_string(&mut value)?;
                return value
                    .trim()
                    .parse::<u16>()
                    .context("invalid emulator console port");
            }
            Err(e) if e.kind() == ErrorKind::WouldBlock => {}
            Err(e) => return Err(e.into()),
        }
        thread::sleep(remaining.min(Duration::from_millis(100)));
    }
}

impl Android {
    pub fn start(avd: &str, window: bool, read_only: bool) -> Result<Self> {
        let reader = adb::configured_apk(read_only)?;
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
        let EmulatorLaunch {
            mut command,
            sdk_tmp,
            quickboot,
            timeout,
        } = prepare_emulator(avd, window, read_only, &gpu, &report)?;
        let started = Instant::now();
        let mut child =
            OwnedChild::spawn_logged(&mut command, std::env::var_os("MOBILE_ANDROID_LOG"))?;
        let until = Instant::now() + timeout;
        let port = reported_port(listener, &mut child, until)?;
        // A refusal drops `child`, which stops the emulator.
        let serial = reserve_emulator(port)?;
        let mut device = Self {
            owned: Some(child),
            _sdk_tmp: sdk_tmp,
            save_snapshot: quickboot && !read_only,
            ..Self::new(serial)
        };
        device.wait_for_boot(until, timeout)?;
        device.probe_info(Some(avd));
        if device.info.api >= Some(37) {
            let restored = quickboot
                && read_only
                && device
                    .execute(
                        &["shell", "cat /proc/uptime"],
                        Duration::from_secs(2).min(until.saturating_duration_since(Instant::now())),
                    )
                    .is_ok_and(|uptime| restored_guest(&uptime, started.elapsed()));
            device.settle_window(
                None,
                until.min(Instant::now() + Duration::from_secs(30)),
                restored,
            );
        }
        if let Some(path) = reader {
            device.start_reader(&path, quickboot)?;
        }
        Ok(device)
    }

    fn wait_for_boot(&mut self, until: Instant, timeout: Duration) -> Result<()> {
        loop {
            self.check()?;
            let remaining = until.saturating_duration_since(Instant::now());
            ensure!(
                !remaining.is_zero(),
                "Android boot timed out after {}s",
                timeout.as_secs()
            );
            if output(
                self.cmd().args(["shell", "getprop", "sys.boot_completed"]),
                remaining.min(Duration::from_secs(15)),
            )
            .is_ok_and(|v| v.trim_ascii() == b"1")
            {
                return Ok(());
            }
            thread::sleep(
                until
                    .saturating_duration_since(Instant::now())
                    .min(Duration::from_millis(400)),
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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

    #[test]
    fn memory_floor_only_applies_from_api_37() -> Result<()> {
        assert_eq!(guest_memory(Some(37), None)?, "4096");
        assert_eq!(guest_memory(Some(37), Some("2048"))?, "4096");
        assert_eq!(guest_memory(Some(37), Some("6144"))?, "6144");
        assert_eq!(guest_memory(Some(35), Some("2048"))?, "2048");
        Ok(())
    }

    #[test]
    fn restored_guest_requires_uptime_well_above_the_boot_duration() {
        let age = Duration::from_secs(4);
        assert!(restored_guest(b"118.37 19.70\n", age));
        for sample in ["4.2 1.0", "33.99 0", "NaN", "inf", "", "denied"] {
            assert!(!restored_guest(sample.as_bytes(), age));
        }
    }
}
