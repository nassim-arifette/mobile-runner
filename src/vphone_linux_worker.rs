//! One Linux vphone per private overlay. The managed launcher execs QEMU;
//! the owned child, never a PID read from a file, is the shutdown boundary.
use crate::proc::{output, read_limited, OwnedChild};
use anyhow::{bail, ensure, Context, Result};
use std::fs::{self, File};
use std::io::{self, Read};
use std::os::unix::fs::{symlink, FileExt, MetadataExt, OpenOptionsExt, PermissionsExt};
use std::os::unix::process::CommandExt;
use std::path::Path;
use std::process::Command;
use std::sync::mpsc;
use std::thread::{self, JoinHandle};
use std::time::Duration;
use tempfile::TempDir;
use wait_timeout::ChildExt;

pub const SIGNATURE: &str = "# mobile-runner: disposable-linux-v1";
pub const AUTO_SIGNATURE: &str = "# mobile-runner: vsock-auto-linux-v1";
const MIB: usize = 1024 * 1024;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Transport {
    Unix,
    Vhost,
}

impl Transport {
    fn select(devices: &str) -> Result<Self> {
        // Match whole QEMU device names. Other transports such as vhost-user
        // are not compatible with either vphoned connection method.
        let names = |name| {
            devices
                .lines()
                .any(|line| line.split('"').nth(1) == Some(name))
        };
        if names("virtio-vsock-uds-pci") {
            Ok(Self::Unix)
        } else if names("vhost-vsock-pci") {
            Ok(Self::Vhost)
        } else {
            bail!("vphone QEMU has neither virtio-vsock-uds-pci nor vhost-vsock-pci. Check QEMU and rerun mobile-runner setup ios")
        }
    }

    fn probe(script: &str, launcher: &Path) -> Result<Self> {
        // Older managed launchers only promise UDS. Never run a QEMU probe
        // during discovery, check-vphone, or for a custom UDS-only script.
        if !script.lines().any(|line| line == AUTO_SIGNATURE) {
            return Ok(Self::Unix);
        }
        let base = launcher.parent().context("missing launcher directory")?;
        let qemu = std::env::var_os("QEMU")
            .filter(|s| !s.is_empty())
            .map(std::path::PathBuf::from)
            .unwrap_or_else(|| {
                crate::vphone::linux_engine(launcher)
                    .as_deref()
                    .unwrap_or(base)
                    .join("qemu/build/qemu-system-aarch64")
            });
        let devices = output(
            Command::new(qemu)
                .current_dir(base)
                .args(["-device", "help"]),
            Duration::from_secs(10),
        )
        .context("list vphone QEMU devices before starting the copy")?;
        Self::select(&String::from_utf8_lossy(&devices))
    }
}

pub struct Worker {
    transport: Transport,
    child: Option<OwnedChild>,
    creator: Option<(mpsc::Sender<()>, JoinHandle<()>)>,
    data: TempDir,
    // Cooperate with the managed launcher's flock for the whole session.
    _base: File,
}

fn regular(path: &Path) -> Result<File> {
    let meta = path
        .symlink_metadata()
        .with_context(|| format!("inspect {}", path.display()))?;
    ensure!(
        meta.is_file() && meta.len() > 0,
        "empty, linked or invalid VM file {}",
        path.display()
    );
    let file = File::options()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(path)?;
    let opened = file.metadata()?;
    ensure!(
        (meta.dev(), meta.ino()) == (opened.dev(), opened.ino()),
        "VM file changed during open"
    );
    Ok(file)
}

// A broken symlink is an invalid input, not an absent optional file.
fn present(path: &Path) -> io::Result<bool> {
    match path.symlink_metadata() {
        Ok(_) => Ok(true),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(false),
        Err(e) => Err(e),
    }
}

fn copy_state(base: &Path, dst: &Path, name: &str, disk: &fs::Metadata) -> Result<()> {
    let src = regular(&base.join(name))?;
    let meta = src.metadata()?;
    ensure!(
        (meta.dev(), meta.ino()) != (disk.dev(), disk.ino()),
        "state file aliases Disk.img"
    );
    // Upstream creates a 32 MiB NVRAM plus a 16 KiB header and 512 KiB SEP.
    let len = meta.len();
    ensure!(
        len <= 64 * MIB as u64 && (name != "nvram.bin" || len > 16384),
        "invalid size for {name}"
    );
    let mut out = File::create_new(dst.join(name))?;
    ensure!(
        io::copy(&mut src.take(len + 1), &mut out)? == len,
        "state file changed during copy"
    );
    Ok(())
}

fn copy_config(base: &Path, dst: &Path) -> Result<[String; 2]> {
    let data = read_limited(regular(&base.join("config.plist"))?, MIB)?;
    let path = dst.join("config.plist");
    fs::write(&path, &data)?;
    // Linux templates can have a binary plist. Use the same standard-library
    // parser as the launcher, and apply the runner's ROM allowlist in both cases.
    let xml = if data.starts_with(b"bplist00") {
        output(
            Command::new("python3")
                .args(["-I", "-B", "-c"])
                .arg(concat!(
                    "import plistlib,sys\n",
                    "with open(sys.argv[1],'rb') as f: cfg=plistlib.load(f)\n",
                    "sys.stdout.buffer.write(plistlib.dumps({'romImages':cfg.get('romImages',{})}))"
                ))
                .arg(path),
            Duration::from_secs(10),
        )
        .context("read binary config.plist with python3")?
    } else {
        data
    };
    crate::vphone_check::rom_names(std::str::from_utf8(&xml)?)
        .map_err(|_| anyhow::anyhow!("invalid config.plist or ROM names"))
}

fn copy_settings(base: &Path, dst: &Path) -> Result<()> {
    for name in ["ecid", "serial", "gfx-res", "gfx-res.3x"] {
        let path = base.join(name);
        if name != "ecid" && !present(&path)? {
            continue;
        }
        let data = read_limited(regular(&path)?, 256)?;
        let value = std::str::from_utf8(&data)?
            .trim_start_matches('\u{feff}')
            .trim();
        let valid = match name {
            "ecid" => {
                let digits = value
                    .strip_prefix("0x")
                    .or_else(|| value.strip_prefix("0X"))
                    .unwrap_or(value);
                (1..=16).contains(&digits.len()) && digits.bytes().all(|b| b.is_ascii_hexdigit())
            }
            "serial" => !value.is_empty() && value.bytes().all(|b| b.is_ascii_alphanumeric()),
            _ => value.split_once('x').is_some_and(|(w, h)| {
                [w, h].iter().all(|s| {
                    s.bytes().all(|b| b.is_ascii_digit()) && s.parse::<u32>().is_ok_and(|v| v > 0)
                })
            }),
        };
        ensure!(valid, "invalid {name} in vphone template");
        fs::write(dst.join(name), value)?;
    }
    Ok(())
}

impl Worker {
    pub(crate) fn host_pid(&self) -> Option<u32> {
        self.child.as_ref().map(|child| child.child.id())
    }

    pub fn prepare(base: &Path, launcher: &Path) -> Result<Self> {
        ensure!(
            base.symlink_metadata()?.is_dir() && launcher.symlink_metadata()?.is_file(),
            "choose an unlinked VM directory and managed Linux launcher"
        );
        let base = base.canonicalize()?;
        ensure!(
            !base.as_os_str().as_encoded_bytes().contains(&b',')
                && !launcher.as_os_str().as_encoded_bytes().contains(&b','),
            "Linux vphone paths cannot contain commas"
        );
        let script = read_limited(regular(launcher)?, MIB)?;
        let script = std::str::from_utf8(&script)?;
        ensure!(
            script.lines().any(|s| s == SIGNATURE),
            "this launcher does not support disposable vphone instances; run mobile-runner setup ios"
        );
        let raw = base.join("Disk.img");
        let disk = regular(&raw)?;
        disk.try_lock_shared()
            .context("stop the writable vphone before using it as a template")?;
        ensure!(
            !present(&base.join("Disk.qcow2"))?,
            "choose a stopped raw vphone template without Disk.qcow2"
        );
        let meta = disk.metadata()?;
        let mut magic = [0; 4];
        disk.read_exact_at(&mut magic, 0)?;
        ensure!(
            meta.len().is_multiple_of(512) && &magic != b"QFI\xfb",
            "expected a sector-aligned raw Disk.img"
        );
        let transport = Transport::probe(script, launcher)?;
        // Keep the Unix socket path below Linux's sockaddr_un limit regardless
        // of the size or contents of TMPDIR and the template's name.
        let data = tempfile::Builder::new()
            .prefix("mobile-vphone-")
            .permissions(fs::Permissions::from_mode(0o700))
            .tempdir_in("/tmp")?;
        let dst = data.path();
        let roms = copy_config(&base, dst)?;
        copy_settings(&base, dst)?;
        copy_state(&base, dst, "nvram.bin", &meta)?;
        if present(&base.join("SEPStorage"))? {
            copy_state(&base, dst, "SEPStorage", &meta)?;
        }
        for name in &roms {
            ensure!(
                !matches!(name.as_str(), "Disk.img" | "Disk.qcow2"),
                "invalid ROM filename"
            );
            copy_state(&base, dst, name, &meta)?;
        }
        symlink(&raw, dst.join("Disk.img"))?;
        output(
            Command::new("qemu-img").current_dir(dst).args([
                "create",
                "-f",
                "qcow2",
                "-F",
                "raw",
                "-b",
                "Disk.img",
                "Disk.qcow2",
            ]),
            Duration::from_secs(30),
        )
        .context("create vphone overlay with qemu-img (install qemu-utils or qemu-img on PATH)")?;
        regular(&dst.join("Disk.qcow2"))?.read_exact_at(&mut magic, 0)?;
        ensure!(
            &magic == b"QFI\xfb",
            "qemu-img did not create a QCOW2 overlay"
        );
        Ok(Self {
            transport,
            child: None,
            creator: None,
            data,
            _base: disk,
        })
    }

    pub fn path(&self) -> &Path {
        self.data.path()
    }

    pub fn endpoints(&self, port: u16) -> (String, String) {
        let folder = self.path().display();
        let control = match self.transport {
            Transport::Unix => format!("unix:{folder}/{port}.sock"),
            Transport::Vhost => format!("vsock:{port}"),
        };
        (format!("unix:{folder}/qmp.sock"), control)
    }

    pub fn bind_guest(&self, guest: &mut crate::vphoned::Client) -> Result<()> {
        // A kernel CID can be reused by an unrelated VM after QEMU exits.
        // The Unix endpoint is already scoped to this worker's private folder.
        if self.transport == Transport::Vhost {
            guest.bind_worker(&self.child.as_ref().context("missing QEMU process")?.child)?;
        }
        Ok(())
    }

    pub fn configure(&self, cmd: &mut Command, port: u16) -> Result<()> {
        ensure!(port > 2, "invalid vphone guest CID");
        // The upstream launcher otherwise creates runs/census in its working
        // directory. Keep diagnostics local even on a read-only installation.
        cmd.env("REIMS_VGPU_CENSUS_DIR", self.path().join("census"))
            .env_remove("LOG")
            .env_remove("DFLAGS")
            .env_remove("TRACE")
            .env_remove("GDB")
            .env("MOBILE_VPHONE_DISPOSABLE", "1")
            .env(
                "VSOCK",
                match self.transport {
                    Transport::Unix => "uds",
                    Transport::Vhost => "vhost",
                },
            )
            .env("VSOCK_DIR", self.path())
            .env("CID", port.to_string());
        let parent = std::process::id() as libc::pid_t;
        crate::proc::enable_linux_ksm(cmd);
        // SAFETY: between fork and exec use only prctl/getppid and raw errno.
        // Recheck the parent after setting the signal to cover a concurrent exit.
        unsafe {
            cmd.pre_exec(move || {
                if libc::prctl(libc::PR_SET_PDEATHSIG, libc::SIGKILL, 0, 0, 0) < 0 {
                    return Err(io::Error::last_os_error());
                }
                if libc::getppid() != parent {
                    return Err(io::Error::from_raw_os_error(libc::ESRCH));
                }
                Ok(())
            });
        }
        Ok(())
    }

    pub fn spawn(&mut self, mut cmd: Command) -> Result<()> {
        ensure!(self.child.is_none(), "vphone worker already started");
        // Linux delivers PDEATHSIG when the spawning *thread* exits. A Studio
        // request can end long before its VM, so retain a dedicated creator.
        let (send, receive) = mpsc::sync_channel(0);
        let (release, hold) = mpsc::channel();
        let creator = thread::Builder::new()
            .name("vphone-launch".into())
            .spawn(move || {
                // Own the child even if the caller disappears before the handoff.
                let child = cmd.spawn().map(OwnedChild::from_child);
                drop(cmd);
                if send.send(child).is_ok() {
                    let _ = hold.recv();
                }
            })?;
        self.child = Some(receive.recv()?.context("start disposable Linux vphone")?);
        self.creator = Some((release, creator));
        Ok(())
    }

    pub fn trim_memory(&self) {
        if let Some(child) = &self.child {
            child.trim_memory();
        }
    }

    pub fn ensure_alive(&mut self) -> Result<()> {
        let child = self.child.as_mut().context("missing vphone launcher")?;
        if let Some(status) = child.child.try_wait()? {
            if self.transport == Transport::Vhost {
                bail!("vphone launcher exited with {status} using kernel vsock. Check read/write access to /dev/vhost-vsock and that CID is available");
            }
            bail!("vphone launcher exited with {status}");
        }
        Ok(())
    }

    pub fn wait(&mut self) -> Result<()> {
        let child = self.child.as_mut().context("missing vphone launcher")?;
        let status = child
            .child
            .wait_timeout(Duration::from_secs(8))?
            .context("vphone did not exit after QMP quit")?;
        ensure!(status.success(), "vphone launcher exited with {status}");
        Ok(())
    }
}

impl Drop for Worker {
    fn drop(&mut self) {
        // OwnedChild kills and reaps only this launcher on failed attach,
        // timeout or lost QMP. Release the thread before discarding the files.
        drop(self.child.take());
        if let Some((release, creator)) = self.creator.take() {
            drop(release);
            let _ = creator.join();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    fn template() -> Result<(TempDir, PathBuf)> {
        let dir = tempfile::Builder::new()
            .prefix("test β ")
            .tempdir_in("/tmp")?;
        let root = dir.path();
        File::create(root.join("Disk.img"))?.set_len(64 << 20)?;
        File::create(root.join("nvram.bin"))?.set_len(16385)?;
        fs::write(root.join("ecid"), "0x1234abcd\n")?;
        fs::write(
            root.join("config.plist"),
            "<plist><dict><key>romImages</key><dict><key>avpBooter</key><string>Test.bin</string></dict></dict></plist>",
        )?;
        for name in ["Test.bin", "AVPSEPBooter.vresearch1.bin", "SEPStorage"] {
            fs::write(root.join(name), b"fixture")?;
        }
        let launcher = root.join("managed.sh");
        fs::write(&launcher, format!("#!/bin/bash\n{SIGNATURE}\n"))?;
        Ok((dir, launcher))
    }

    #[test]
    fn refuses_unsafe_or_live_templates_before_running_qemu_img() -> Result<()> {
        let (dir, launcher) = template()?;
        let base = dir.path();
        let disk = File::open(base.join("Disk.img"))?;
        disk.try_lock()?;
        let error = Worker::prepare(base, &launcher)
            .err()
            .context("accepted a writer")?;
        assert!(error.to_string().contains("stop the writable vphone"));
        drop(disk);
        fs::write(&launcher, format!("{SIGNATURE}-unsupported\n"))?;
        assert!(Worker::prepare(base, &launcher).is_err());
        fs::write(&launcher, SIGNATURE)?;
        for name in [
            "Disk.img",
            "nvram.bin",
            "config.plist",
            "Test.bin",
            "SEPStorage",
            "ecid",
        ] {
            let file = base.join(name);
            let held = base.join("held");
            fs::rename(&file, &held)?;
            symlink(&held, &file)?;
            assert!(Worker::prepare(base, &launcher).is_err(), "{name}");
            fs::remove_file(&file)?;
            fs::rename(held, file)?;
        }
        symlink("missing", base.join("Disk.qcow2"))?;
        assert!(Worker::prepare(base, &launcher).is_err());
        Ok(())
    }

    #[test]
    fn overlay_shares_only_the_locked_raw_disk() -> Result<()> {
        let (dir, launcher) = template()?;
        let root = dir.path();
        let first = match Worker::prepare(root, &launcher) {
            Ok(worker) => worker,
            Err(error)
                if error.downcast_ref::<io::Error>().is_some_and(|e| {
                    e.kind() == io::ErrorKind::NotFound && error.to_string().contains("qemu-img")
                }) =>
            {
                eprintln!("qemu-img unavailable, skipping QCOW2 integration");
                return Ok(());
            }
            Err(error) => return Err(error),
        };
        let second = Worker::prepare(root, &launcher)?;
        let disk = File::open(root.join("Disk.img"))?;
        let private = first.path().to_owned();
        assert_ne!(private, second.path());
        assert_eq!(fs::metadata(&private)?.permissions().mode() & 0o777, 0o700);
        assert_eq!(
            fs::read_link(private.join("Disk.img"))?,
            root.join("Disk.img")
        );
        let info: serde_json::Value = serde_json::from_slice(&output(
            Command::new("qemu-img").current_dir(&private).args([
                "info",
                "--output=json",
                "Disk.qcow2",
            ]),
            Duration::from_secs(10),
        )?)?;
        assert_eq!(info["format"], "qcow2");
        assert_eq!(info["backing-filename-format"], "raw");
        assert_eq!(info["backing-filename"], "Disk.img");
        assert_eq!(info["virtual-size"], 64 << 20);
        for name in ["nvram.bin", "SEPStorage", "Test.bin"] {
            fs::write(private.join(name), "changed")?;
            assert_eq!(
                fs::read(second.path().join(name))?,
                fs::read(root.join(name))?
            );
            assert_ne!(fs::read(root.join(name))?, b"changed");
        }
        assert!(disk.try_lock().is_err());
        drop(first);
        assert!(!private.exists());
        assert!(disk.try_lock().is_err());
        drop(second);
        disk.try_lock()?;
        Ok(())
    }

    fn process_fixture() -> Result<Worker> {
        let (data, _) = template()?;
        Ok(Worker {
            transport: Transport::Unix,
            child: None,
            creator: None,
            _base: File::open(data.path().join("Disk.img"))?,
            data,
        })
    }

    #[test]
    fn picks_supported_vsock_without_switching_endpoints() -> Result<()> {
        let kernel = r#"name "vhost-vsock-pci", bus PCI"#;
        let unix = r#"name "virtio-vsock-uds-pci", bus PCI"#;
        assert_eq!(Transport::select(kernel)?, Transport::Vhost);
        assert_eq!(Transport::select(unix)?, Transport::Unix);
        assert_eq!(
            Transport::select(&format!("{kernel}\n{unix}"))?,
            Transport::Unix
        );
        assert!(Transport::select(r#"name "vhost-vsock-pci-transitional", bus PCI"#).is_err());
        assert!(Transport::select(r#"name "vhost-user-vsock-pci", bus PCI"#).is_err());
        let mut worker = process_fixture()?;
        let (qmp, uds) = worker.endpoints(4501);
        assert_eq!(uds, format!("unix:{}/4501.sock", worker.path().display()));
        worker.transport = Transport::Vhost;
        assert_eq!(worker.endpoints(4501), (qmp, "vsock:4501".to_string()));
        let mut cmd = Command::new("true");
        worker.configure(&mut cmd, 4501)?;
        assert!(cmd
            .get_envs()
            .any(|(k, v)| k == "VSOCK" && v == Some("vhost".as_ref())));
        Ok(())
    }

    #[test]
    fn owned_child_outlives_request_thread_but_not_worker() -> Result<()> {
        let mut worker = thread::spawn(|| -> Result<_> {
            let mut worker = process_fixture()?;
            let mut cmd = Command::new("sleep");
            cmd.arg("30");
            worker.configure(&mut cmd, 4501)?;
            let settings: std::collections::BTreeMap<_, _> = cmd
                .get_envs()
                .filter_map(|(k, v)| Some((k.to_string_lossy(), v?.to_string_lossy())))
                .collect();
            assert_eq!(settings["MOBILE_VPHONE_DISPOSABLE"], "1");
            assert_eq!(settings["VSOCK"], "uds");
            assert_eq!(settings["CID"], "4501");
            assert_eq!(settings["VSOCK_DIR"], worker.path().to_string_lossy());
            assert_eq!(
                settings["REIMS_VGPU_CENSUS_DIR"],
                worker.path().join("census").to_string_lossy()
            );
            for name in ["GDB", "LOG", "DFLAGS", "TRACE"] {
                assert!(cmd.get_envs().any(|(k, v)| k == name && v.is_none()));
            }
            worker.spawn(cmd)?;
            Ok(worker)
        })
        .join()
        .unwrap()?;
        worker.ensure_alive()?;
        let pid = worker.child.as_ref().unwrap().child.id();
        let folder = worker.path().to_owned();
        drop(worker);
        assert!(!Path::new(&format!("/proc/{pid}")).exists());
        assert!(!folder.exists());
        Ok(())
    }

    #[test]
    fn reaps_a_clean_exit_and_reports_failed_spawn() -> Result<()> {
        let mut worker = process_fixture()?;
        let mut missing = Command::new(worker.path().join("missing"));
        worker.configure(&mut missing, 4501)?;
        assert!(worker.spawn(missing).is_err());
        let mut cmd = Command::new("true");
        worker.configure(&mut cmd, 4501)?;
        worker.spawn(cmd)?;
        worker.wait()?;
        assert!(worker.ensure_alive().is_err());
        Ok(())
    }
}
