//! Windows vphone replicas have their own auxiliary storage and a transient
//! QEMU overlay. A Job Object owns the launcher and its entire process tree.
use anyhow::{bail, ensure, Context, Result};
use std::fs::{self, File};
use std::io;
use std::os::windows::fs::{MetadataExt, OpenOptionsExt};
use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
use std::path::{Component, Path, Prefix};
use std::process::Child;
use std::time::Duration;
use tempfile::TempDir;
use wait_timeout::ChildExt;
use windows_sys::Win32::System::JobObjects::{
    AssignProcessToJobObject, CreateJobObjectW, JobObjectExtendedLimitInformation,
    SetInformationJobObject, JOBOBJECT_EXTENDED_LIMIT_INFORMATION,
    JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
};

pub const SIGNATURE: &str = "# mobile-runner: disposable-vphone-v1";

pub struct Worker {
    job: Option<OwnedHandle>,
    launcher: Option<Child>,
    data: TempDir,
    // Deny writes, replacement and deletion from before reading the NVRAM
    // through termination of the last process in this replica.
    _base: File,
}

fn regular(path: &Path) -> Result<fs::Metadata> {
    let m = path
        .symlink_metadata()
        .with_context(|| format!("inspect {}", path.display()))?;
    // FILE_ATTRIBUTE_REPARSE_POINT also rejects junctions and cloud placeholders.
    ensure!(
        m.file_attributes() & 0x400 == 0,
        "linked VM file {}",
        path.display()
    );
    Ok(m)
}

fn copy_state(src: &Path, dst: &Path, depth: usize) -> Result<()> {
    let m = regular(src)?;
    if m.is_file() {
        let mut input = File::options().read(true).share_mode(1).open(src)?;
        let mut output = File::create_new(dst)?;
        io::copy(&mut input, &mut output)?;
    } else {
        ensure!(
            m.is_dir() && depth > 0,
            "invalid state at {}",
            src.display()
        );
        fs::create_dir(dst)?;
        for item in src.read_dir()? {
            let item = item?;
            copy_state(&item.path(), &dst.join(item.file_name()), depth - 1)?;
        }
    }
    Ok(())
}

pub fn validate_path(path: &Path) -> Result<()> {
    ensure!(
        matches!(path.components().next(), Some(Component::Prefix(p))
        if matches!(p.kind(), Prefix::Disk(_) | Prefix::VerbatimDisk(_))),
        "use a local Windows drive for vphone"
    );
    ensure!(
        !path.to_string_lossy().contains(['[', ']']),
        "Windows vphone paths cannot contain [ or ]"
    );
    Ok(())
}

impl Worker {
    pub fn prepare(base: &Path, launcher: &Path) -> Result<Self> {
        validate_path(base)?;
        ensure!(fs::read_to_string(launcher)?.lines().any(|line| line.trim()==SIGNATURE),
            "this launcher does not support disposable vphone instances; run mobile-runner setup ios");
        ensure!(
            !base.join("Disk.qcow2").try_exists()?,
            "choose a stopped raw vphone template without Disk.qcow2"
        );
        let raw = base.join("Disk.img");
        let meta = regular(&raw)?;
        ensure!(
            meta.is_file() && meta.len() > 0,
            "empty or invalid Disk.img"
        );
        let disk = File::options()
            .read(true)
            .share_mode(1)
            .open(&raw)
            .context("stop the writable vphone before using it as a template")?;
        let data = tempfile::Builder::new()
            .prefix("mobile-vphone-")
            .tempdir()?;
        validate_path(data.path())?;
        let config = base.join("config.plist");
        ensure!(
            regular(&config)?.len() <= 1024 * 1024,
            "oversized config.plist"
        );
        let config = fs::read_to_string(config)?;
        let roms = crate::vphone_check::rom_names(&config)
            .map_err(|_| anyhow::anyhow!("invalid config.plist or ROM names"))?;
        fs::write(data.path().join("config.plist"), config)?;
        for file in ["nvram.bin", "ecid"]
            .into_iter()
            .chain(roms.iter().map(String::as_str))
        {
            ensure!(
                !file.eq_ignore_ascii_case("Disk.img") && !file.eq_ignore_ascii_case("Disk.qcow2"),
                "invalid ROM filename"
            );
            let src = base.join(file);
            let meta = regular(&src)?;
            ensure!(meta.is_file() && meta.len() > 0, "missing or empty {file}");
            copy_state(&src, &data.path().join(file), 0)?;
        }
        for file in [
            "SEPStorage",
            "serial",
            "gfx-res",
            "gfx-res.3x",
            "restore-info.json",
            "controls",
        ] {
            let src = base.join(file);
            if src.try_exists()? {
                copy_state(&src, &data.path().join(file), 8)?;
            }
        }
        fs::write(data.path().join(".mobile-runner-disposable"), b"1")?;
        Ok(Self {
            job: Some(new_job()?),
            launcher: None,
            data,
            _base: disk,
        })
    }

    pub fn path(&self) -> &Path {
        self.data.path()
    }

    pub fn arm(&self, child: &mut Child) -> Result<()> {
        // The managed launcher must wait for this gate before it spawns QEMU.
        // SAFETY: both handles are live and owned by this scope.
        if unsafe {
            AssignProcessToJobObject(
                self.job.as_ref().unwrap().as_raw_handle(),
                child.as_raw_handle(),
            )
        } == 0
        {
            let error = io::Error::last_os_error();
            let _ = child.kill();
            let _ = child.wait();
            return Err(error).context("could not isolate disposable vphone process");
        }
        File::create_new(self.path().join(".mobile-runner-armed"))?;
        Ok(())
    }

    pub fn adopt(&mut self, child: Child) {
        self.launcher = Some(child);
    }

    pub fn wait(&mut self) -> Result<()> {
        if let Some(child) = self.launcher.as_mut() {
            if child.wait_timeout(Duration::from_secs(8))?.is_none() {
                bail!("vphone did not exit after quit; closing the disposable process group");
            }
        }
        Ok(())
    }
}

fn new_job() -> Result<OwnedHandle> {
    // SAFETY: unnamed, non-inheritable Job Object with default security.
    let handle = unsafe { CreateJobObjectW(std::ptr::null(), std::ptr::null()) };
    if handle.is_null() {
        return Err(io::Error::last_os_error().into());
    }
    // SAFETY: CreateJobObjectW returned a new handle that must be closed once.
    let job = unsafe { OwnedHandle::from_raw_handle(handle) };
    let mut limits = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
    limits.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
    // SAFETY: size and pointer refer to the same initialized structure.
    if unsafe {
        SetInformationJobObject(
            handle,
            JobObjectExtendedLimitInformation,
            std::ptr::from_ref(&limits).cast(),
            std::mem::size_of_val(&limits) as u32,
        )
    } == 0
    {
        return Err(io::Error::last_os_error().into());
    }
    Ok(job)
}

impl Drop for Worker {
    fn drop(&mut self) {
        // Also covers a lost QMP connection and failures between spawn and attach.
        drop(self.job.take());
        if let Some(child) = self.launcher.as_mut() {
            let _ = child.wait_timeout(Duration::from_secs(3));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::process::Command;

    fn template() -> Result<(TempDir, std::path::PathBuf)> {
        let dir = tempfile::Builder::new().prefix("test base, ").tempdir()?;
        let root = dir.path();
        File::create(root.join("Disk.img"))?.set_len(64 << 20)?;
        fs::write(root.join("config.plist"), "<plist><dict><key>romImages</key><dict><key>avpBooter</key><string>Test.bin</string></dict></dict></plist>")?;
        for file in [
            "Test.bin",
            "AVPSEPBooter.vresearch1.bin",
            "ecid",
            "nvram.bin",
        ] {
            fs::write(root.join(file), file)?;
        }
        fs::create_dir(root.join("SEPStorage"))?;
        fs::write(root.join("SEPStorage/state"), "initial")?;
        fs::write(root.join("serial.log"), "boot logs must not be copied")?;
        let launcher = root.join("launcher.ps1");
        fs::write(&launcher, SIGNATURE)?;
        Ok((dir, launcher))
    }

    #[test]
    fn workers_share_only_the_read_only_disk() -> Result<()> {
        let (source, launcher) = template()?;
        let root = source.path();
        let write_disk = || File::options().write(true).open(root.join("Disk.img"));
        let a = Worker::prepare(root, &launcher)?;
        let b = Worker::prepare(root, &launcher)?;
        assert_ne!(a.path(), b.path());
        assert!(!b.path().join("Disk.img").exists());
        assert!(!b.path().join("serial.log").exists());
        assert!(b.path().join("Test.bin").is_file());
        assert!(write_disk().is_err());
        fs::write(a.path().join("nvram.bin"), "changed")?;
        fs::write(a.path().join("SEPStorage/state"), "changed")?;
        for path in [root, b.path()] {
            assert_eq!(fs::read(path.join("nvram.bin"))?, b"nvram.bin");
            assert_eq!(fs::read(path.join("SEPStorage/state"))?, b"initial");
        }
        let removed = a.path().to_owned();
        drop(a);
        assert!(!removed.exists());
        assert!(write_disk().is_err());
        drop(b);
        let write_guard = write_disk()?;
        assert!(Worker::prepare(root, &launcher).is_err());
        drop(write_guard);
        assert_eq!(root.join("Disk.img").metadata()?.len(), 64 << 20);
        Ok(())
    }

    #[test]
    fn reject_legacy_launchers_overlays_and_invalid_roms() -> Result<()> {
        let (source, launcher) = template()?;
        let root = source.path();
        fs::write(&launcher, "# old launcher")?;
        assert!(Worker::prepare(root, &launcher).is_err());
        fs::write(&launcher, SIGNATURE)?;
        fs::write(root.join("Disk.qcow2"), b"overlay")?;
        assert!(Worker::prepare(root, &launcher).is_err());
        fs::remove_file(root.join("Disk.qcow2"))?;
        let plist = root.join("config.plist");
        let text = fs::read_to_string(&plist)?;
        for name in ["DISK.IMG", "../outside"] {
            fs::write(&plist, text.replace("Test.bin", name))?;
            assert!(Worker::prepare(root, &launcher).is_err());
        }
        assert!(validate_path(Path::new(r"C:\test[abc]")).is_err());
        Ok(())
    }

    #[test]
    fn closing_a_worker_ends_its_owned_launcher() -> Result<()> {
        let (source, launcher) = template()?;
        let worker = Worker::prepare(source.path(), &launcher)?;
        let private = worker.path().to_owned();
        let mut child = Command::new("powershell.exe")
            .args([
                "-NoProfile",
                "-NonInteractive",
                "-Command",
                "Start-Sleep -Seconds 30",
            ])
            .spawn()?;
        worker.arm(&mut child)?;
        assert!(private.join(".mobile-runner-armed").is_file());
        assert!(child.try_wait()?.is_none());
        drop(worker);
        assert!(child.wait_timeout(Duration::from_secs(8))?.is_some());
        // The lifetime of the test child is independent of the test harness.
        assert!(!private.exists());
        Ok(())
    }
}
