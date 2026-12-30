//! Managed launch, port ownership and disposable worker handoff.

use super::{
    catalog::{copy_complete, read_vm_meta},
    find_launcher, lock_file, tcp_endpoints, Startup, Vphone,
};
use crate::proc::home;
use anyhow::{bail, ensure, Context, Result};
use std::{
    env,
    fs::{self, File, TryLockError},
    net::{SocketAddr, TcpListener},
    path::{Path, PathBuf},
    process::{Child, Command, Stdio},
    thread,
    time::{Duration, Instant},
};

fn resolve_paths(vm: &Path, disposable: bool) -> Result<(PathBuf, PathBuf)> {
    ensure!(
        !disposable || cfg!(any(windows, target_os = "linux")),
        "disposable vphone sessions require Windows or Linux"
    );
    #[cfg(target_os = "linux")]
    if disposable {
        ensure!(
            vm.symlink_metadata()?.is_dir(),
            "choose an unlinked VM directory for a temporary Linux vphone"
        );
    }
    let vm = vm.canonicalize().context("vphone VM folder")?;
    #[cfg(windows)]
    crate::vphone_worker::validate_path(&vm)?;
    ensure!(
        vm.join("Disk.img").is_file(),
        "a prepared vphone VM containing Disk.img is required"
    );
    ensure!(copy_complete(&vm), "vphone image copy is incomplete");
    let launcher = find_launcher().context(
        "vphone launcher not found; run mobile-runner setup ios or set MOBILE_VPHONE_LAUNCHER",
    )?;
    #[cfg(target_os = "linux")]
    if disposable {
        ensure!(
            launcher.symlink_metadata()?.is_file(),
            "choose the unlinked managed Linux launcher"
        );
    }
    let launcher = launcher.canonicalize()?;
    Ok((vm, launcher))
}

// A bind probe alone races another MCP process before QEMU starts listening.
// Hold advisory locks across that gap. The OS releases them on an early exit.
fn reserve_ports(dir: &Path, requested: Option<u16>) -> Result<(u16, Vec<File>)> {
    let first = requested.unwrap_or(4455);
    ensure!((1025..65535).contains(&first), "invalid QMP port");
    fs::create_dir_all(dir)?;
    let last = if requested.is_some() {
        first
    } else {
        4455 + 2 * 127
    };
    'candidate: for port in (first..=last).step_by(2) {
        let mut locks = Vec::new();
        // Windows also needs the TCP vsock bridge. Linux uses the QMP port
        // number as the unique guest CID, without binding a second TCP port.
        for p in port..=port + u16::from(cfg!(windows)) {
            let lock = lock_file(&dir.join(format!("vphone-{p}.lock")))?;
            match lock.try_lock() {
                Ok(()) => locks.push(lock),
                Err(TryLockError::WouldBlock) => continue 'candidate,
                Err(TryLockError::Error(e)) => return Err(e.into()),
            }
            if TcpListener::bind(("127.0.0.1", p)).is_err() {
                continue 'candidate;
            }
        }
        return Ok((port, locks));
    }
    bail!("QMP or control port unavailable; choose another port or use attach_vphone")
}

// The Unix launcher forwards extra QEMU arguments. Reserve the port in the
// same namespace as QMP so an explicit QMP port cannot claim the display.
#[cfg(unix)]
fn reserve_vnc_port(dir: &Path) -> Result<(u16, File)> {
    fs::create_dir_all(dir)?;
    for port in 5900u16..=5999 {
        let lock = lock_file(&dir.join(format!("vphone-{port}.lock")))?;
        match lock.try_lock() {
            Ok(()) => {}
            Err(TryLockError::WouldBlock) => continue,
            Err(TryLockError::Error(e)) => return Err(e.into()),
        }
        if TcpListener::bind(("127.0.0.1", port)).is_ok() {
            return Ok((port, lock));
        }
    }
    bail!("no loopback VNC port available in 5900..=5999")
}

fn configure_vnc(cmd: &mut Command, locks: &mut Vec<File>) -> Option<SocketAddr> {
    #[cfg(unix)]
    if matches!(
        env::var("MOBILE_VPHONE_VNC").ok().as_deref().map(str::trim),
        Some("auto" | "1" | "true")
    ) {
        let (port, lock) = reserve_vnc_port(&home().join("locks")).ok()?;
        locks.push(lock);
        cmd.args(["-vnc", &format!("127.0.0.1:{}", port - 5900)]);
        return Some(SocketAddr::from(([127, 0, 0, 1], port)));
    }
    #[cfg(not(unix))]
    let _ = (cmd, locks);
    super::vnc::configured_address()
}

// canonicalize() produces verbatim Windows paths. PowerShell's -File parser
// and the launcher's slash conversion expect ordinary drive-letter paths.
#[cfg(windows)]
fn powershell_path(path: &Path) -> &Path {
    path.to_str()
        .and_then(|s| s.strip_prefix(r"\\?\"))
        .map(Path::new)
        .filter(|p| p.is_absolute())
        .unwrap_or(path)
}

#[cfg(windows)]
fn windows_command(
    launcher: &Path,
    vm: &Path,
    port: u16,
    worker: Option<&crate::vphone_worker::Worker>,
) -> Command {
    let mut c = Command::new("powershell.exe");
    let folder = if let Some(worker) = worker {
        c.env("MOBILE_VPHONE_BASE", powershell_path(vm));
        // QEMU creates snapshot files in GLib's temporary directory.
        // Keep those private even if QEMU exits without removing them.
        for key in ["TMP", "TEMP", "TMPDIR"] {
            c.env(key, powershell_path(worker.path()));
        }
        worker.path()
    } else {
        c.env_remove("MOBILE_VPHONE_BASE");
        vm
    };
    c.args(["-NoProfile", "-ExecutionPolicy", "RemoteSigned", "-File"])
        .arg(powershell_path(launcher))
        .arg("-VM")
        .arg(powershell_path(folder))
        .args(["-Qmp", &port.to_string(), "-Vsock", &(port + 1).to_string()]);
    c
}

fn display_resolution(raw: &str, align32: bool) -> Result<String> {
    let (w, h) = raw
        .trim()
        .split_once('x')
        .context("expected WIDTHxHEIGHT in gfx-res")?;
    let (w, h) = (w.parse::<u32>()?, h.parse::<u32>()?);
    ensure!(w > 0 && h > 0, "empty display in gfx-res");
    // Keep the requested layout by default. Some NVIDIA configurations can
    // avoid extra GPU copies with 128-byte rows, at the cost of a wider UI.
    let w = if align32 && w <= 640 {
        w.next_multiple_of(32)
    } else {
        w
    };
    Ok(format!("{w}x{h}"))
}

fn configure_translation_cache(cmd: &mut Command, size: Option<String>) {
    // Keep host-specific settings or the upstream default. A tiny cache
    // repeatedly discards the whole translated working set on a warm VM.
    if let Some(size) = size.filter(|s| !s.trim().is_empty()) {
        cmd.env(
            if cfg!(windows) {
                "VPHONE_TB_SIZE"
            } else {
                "TB_SIZE"
            },
            size,
        );
    }
}

fn configure_guest(cmd: &mut Command, settings: &Path, launcher: &Path) -> Result<()> {
    let mem = env::var("MOBILE_VPHONE_MEM").unwrap_or_else(|_| "4G".to_string());
    let smp = env::var("MOBILE_VPHONE_SMP").unwrap_or_else(|_| "2".to_string());
    configure_translation_cache(cmd, env::var("MOBILE_VPHONE_TB_SIZE").ok());
    let fps = env::var("MOBILE_VPHONE_FPS").unwrap_or_else(|_| "30".to_string());
    #[cfg(windows)]
    {
        if smp != "auto" {
            cmd.args(["-Smp", &smp]);
        }
        cmd.args(["-Mem", &mem]);
    }
    cmd.env("MOBILE_VPHONE_MANAGED", "1")
        .env("MEM", &mem)
        .env("SMP", &smp)
        .env("GFX_FPS", &fps)
        .env(
            "GFX_ISOLATION",
            env::var("MOBILE_VPHONE_GFX_ISOLATION").unwrap_or_else(|_| "on".to_string()),
        );
    if let Ok(res) = fs::read_to_string(settings.join("gfx-res")) {
        let align = env::var("MOBILE_VPHONE_ALIGN32").as_deref() == Ok("1");
        let screen = display_resolution(&res, align)?;
        cmd.env("GFX_RES", &screen);
        cmd.env("GFX_MODES", format!("{screen}@{fps}"));
    }
    cmd.current_dir(launcher.parent().context("launcher directory")?)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::inherit());
    Ok(())
}

fn reap_in_background(mut child: Child) {
    thread::spawn(move || {
        let _ = child.wait();
    });
}

impl Vphone {
    /// Persistent VMs stay warm on detach. Disposable instances belong to this runner.
    pub fn boot(vm: &Path, port: Option<u16>, disposable: bool) -> Result<(Self, u16)> {
        let (vm, launcher) = resolve_paths(vm, disposable)?;
        let (port, mut locks) = reserve_ports(&home().join("locks"), port)?;
        #[cfg(target_os = "linux")]
        let replica = disposable
            .then(|| crate::vphone_linux_worker::Worker::prepare(&vm, &launcher))
            .transpose()?;
        #[cfg(windows)]
        let worker = disposable
            .then(|| crate::vphone_worker::Worker::prepare(&vm, &launcher))
            .transpose()?;
        #[cfg(windows)]
        let mut cmd = windows_command(&launcher, &vm, port, worker.as_ref());
        #[cfg(unix)]
        let mut cmd = {
            let mut c = Command::new("bash");
            let (folder, qmp) = (vm.as_path(), tcp_endpoints(port).0);
            #[cfg(target_os = "linux")]
            let (folder, qmp) = if let Some(worker) = &replica {
                worker.configure(&mut c, port)?;
                (worker.path(), worker.endpoints(port).0)
            } else {
                c.env_remove("MOBILE_VPHONE_DISPOSABLE");
                (folder, qmp)
            };
            c.arg(&launcher)
                .arg(folder)
                .args(["-qmp", &format!("{qmp},server=on,wait=off")])
                .env("GFX", "1")
                .env("WINDOW", "0")
                .env("CID", port.to_string());
            c
        };
        let settings = vm.as_path();
        #[cfg(target_os = "linux")]
        let settings = replica.as_ref().map_or(settings, |r| r.path());
        configure_guest(&mut cmd, settings, &launcher)?;
        let display = configure_vnc(&mut cmd, &mut locks);

        #[cfg(target_os = "linux")]
        if let Some(replica) = replica {
            return Self::start_replica(replica, cmd, port, &vm, locks, display);
        }
        let mut child = crate::proc::start(&mut cmd)?;
        #[cfg(windows)]
        if let Some(worker) = &worker {
            worker.arm(&mut child)?;
        }
        let until = Instant::now() + Duration::from_secs(60);
        let (endpoint, control) = tcp_endpoints(port);
        loop {
            if let Some(status) = child.try_wait()? {
                ensure!(
                    !disposable && status.success(),
                    "vphone launcher exited with {status}"
                );
            }
            match Self::attach_display(&endpoint, Some(control.clone()), display) {
                Ok(mut phone) => {
                    phone.mark_started(&vm, locks);
                    #[cfg(windows)]
                    if let Some(mut worker) = worker {
                        phone
                            .vphoned
                            .as_mut()
                            .context("missing vphoned bridge")?
                            .bind_worker(&child)?;
                        worker.adopt(child);
                        phone.worker = Some(Box::new(worker));
                        return Ok((phone, port));
                    }
                    reap_in_background(child);
                    return Ok((phone, port));
                }
                Err(e) if Instant::now() >= until => {
                    if disposable {
                        return Err(e).context("disposable vphone did not answer QMP after 60s");
                    }
                    reap_in_background(child);
                    return Err(e).with_context(|| {
                        format!("launcher started; QMP unavailable after 60s. Retry attach_vphone at {endpoint}")
                    });
                }
                Err(_) => thread::sleep(Duration::from_millis(500)),
            }
        }
    }

    #[cfg(target_os = "linux")]
    fn start_replica(
        mut replica: crate::vphone_linux_worker::Worker,
        cmd: Command,
        port: u16,
        vm: &Path,
        locks: Vec<File>,
        display: Option<SocketAddr>,
    ) -> Result<(Self, u16)> {
        // Pin the selected transport. A stale public socket with the same
        // CID must not override a private socket or a kernel connection.
        let (endpoint, control) = replica.endpoints(port);
        replica.spawn(cmd)?;
        let until = Instant::now() + Duration::from_secs(60);
        loop {
            replica.ensure_alive()?;
            match Self::attach_display(&endpoint, Some(control.clone()), display) {
                Ok(mut phone) => {
                    replica.ensure_alive()?;
                    replica
                        .bind_guest(phone.vphoned.as_mut().context("missing vphoned endpoint")?)?;
                    phone.mark_started(vm, locks);
                    phone.worker = Some(Box::new(replica));
                    return Ok((phone, port));
                }
                Err(e) if Instant::now() >= until => {
                    return Err(e).context("temporary Linux vphone did not answer QMP after 60s");
                }
                Err(_) => thread::sleep(Duration::from_millis(250)),
            }
        }
    }

    fn mark_started(&mut self, vm: &Path, locks: Vec<File>) {
        self.vm = Some(read_vm_meta(vm));
        self.startup = Startup::Started;
        self._port_leases = locks;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cache_override_and_platform_defaults() {
        let mut cmd = Command::new("launcher");
        configure_translation_cache(&mut cmd, None);
        assert_eq!(cmd.get_envs().count(), 0);
        let key = if cfg!(windows) {
            "VPHONE_TB_SIZE"
        } else {
            "TB_SIZE"
        };
        cmd.env(key, "2048");
        configure_translation_cache(&mut cmd, Some("".into()));
        assert_eq!(cmd.get_envs().next().unwrap().1.unwrap(), "2048");
        configure_translation_cache(&mut cmd, Some("4096".into()));
        assert!(cmd
            .get_envs()
            .any(|(k, v)| k == key && v == Some("4096".as_ref())));
    }

    #[test]
    fn preserve_test_geometry_unless_alignment_requested() -> Result<()> {
        assert_eq!(display_resolution("393x852\r\n", false)?, "393x852");
        assert_eq!(display_resolution("393x852", true)?, "416x852");
        assert_eq!(display_resolution("1290x2796", true)?, "1290x2796");
        assert!(display_resolution("0x667", false).is_err());
        assert!(display_resolution("375", true).is_err());
        Ok(())
    }

    #[test]
    #[cfg(unix)]
    fn pending_vnc_ports_are_exclusive_with_qmp() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let (first, _lease) = reserve_vnc_port(dir.path())?;
        assert!(reserve_ports(dir.path(), Some(first)).is_err());
        let (second, _lease2) = reserve_vnc_port(dir.path())?;
        assert_ne!(first, second);
        Ok(())
    }

    #[test]
    fn concurrent_boot_reservations_skip_bound_and_pending_ports() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let (first, locks) = reserve_ports(dir.path(), None)?;
        assert!(reserve_ports(dir.path(), Some(first)).is_err());
        let (second, _second_locks) = reserve_ports(dir.path(), None)?;
        assert!(second >= first + 2);
        #[cfg(windows)]
        assert!(reserve_ports(dir.path(), Some(first + 1)).is_err());
        drop(locks);
        let bound = TcpListener::bind(("127.0.0.1", first))?;
        assert!(reserve_ports(dir.path(), Some(first)).is_err());
        drop(bound);
        // A just-closed listener can briefly outlive its handle on macOS.
        // Check lease release independently of when the kernel frees the port.
        lock_file(&dir.path().join(format!("vphone-{first}.lock")))?.try_lock()?;
        for invalid in [0, 1024, 65535] {
            assert!(reserve_ports(dir.path(), Some(invalid)).is_err());
        }
        Ok(())
    }
}
