//! Windows vphone replicas have their own auxiliary storage and a transient
//! QEMU overlay. A Job Object owns the launcher and its entire process tree.
use anyhow::{bail, ensure, Context, Result};
use std::fs::{self, File};
use std::io::{self, Write};
use std::os::windows::fs::{MetadataExt, OpenOptionsExt};
use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
use std::path::{Component, Path, Prefix};
use std::process::Child;
use std::time::{Duration, Instant};
use tempfile::TempDir;
use wait_timeout::ChildExt;
use windows_sys::Win32::Foundation::CloseHandle;
use windows_sys::Win32::System::JobObjects::{
    AssignProcessToJobObject, CreateJobObjectW, JobObjectBasicAccountingInformation,
    JobObjectBasicProcessIdList, JobObjectExtendedLimitInformation, QueryInformationJobObject,
    SetInformationJobObject, TerminateJobObject, JOBOBJECT_BASIC_ACCOUNTING_INFORMATION,
    JOBOBJECT_BASIC_PROCESS_ID_LIST, JOBOBJECT_EXTENDED_LIMIT_INFORMATION,
    JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
};
use windows_sys::Win32::System::ProcessStatus::K32EmptyWorkingSet;
use windows_sys::Win32::System::Threading::{
    OpenProcess, PROCESS_QUERY_INFORMATION, PROCESS_SET_QUOTA,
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
        // Some templates omit SEPStorage. When present it is a writable raw
        // drive, so QEMU needs its own nonempty file in every private folder.
        let sep = match base.join("SEPStorage").symlink_metadata() {
            Ok(_) => Some("SEPStorage"),
            Err(e) if e.kind() == io::ErrorKind::NotFound => None,
            Err(e) => return Err(e).context("inspect SEPStorage"),
        };
        for file in ["nvram.bin", "ecid"]
            .into_iter()
            .chain(sep)
            .chain(roms.iter().map(String::as_str))
        {
            ensure!(
                !file.eq_ignore_ascii_case("Disk.img") && !file.eq_ignore_ascii_case("Disk.qcow2"),
                "invalid ROM filename"
            );
            let src = base.join(file);
            let meta = regular(&src)?;
            ensure!(
                meta.is_file() && meta.len() > 0,
                "expected a nonempty file for {file}"
            );
            copy_state(&src, &data.path().join(file), 0)?;
        }
        for file in [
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

    /// Best-effort working-set trim for every process owned by this paused
    /// disposable vphone job (QEMU and its helpers) so Windows moves cold
    /// pages to standby for sibling devices.
    pub fn trim_memory(&self) {
        let Some(job) = self.job.as_ref() else {
            return;
        };
        #[repr(C)]
        struct PidList {
            assigned: u32,
            in_list: u32,
            pids: [usize; 64],
        }
        let mut list = PidList {
            assigned: 0,
            in_list: 0,
            pids: [0; 64],
        };
        // SAFETY: PidList starts with the exact layout of JOBOBJECT_BASIC_PROCESS_ID_LIST
        // followed by a contiguous array of ULONG_PTR process IDs.
        let _ = core::mem::size_of::<JOBOBJECT_BASIC_PROCESS_ID_LIST>();
        let ok = unsafe {
            QueryInformationJobObject(
                job.as_raw_handle(),
                JobObjectBasicProcessIdList,
                std::ptr::from_mut(&mut list).cast(),
                std::mem::size_of_val(&list) as u32,
                std::ptr::null_mut(),
            )
        };
        if ok == 0 {
            return;
        }
        let count = (list.in_list as usize).min(list.pids.len());
        for &pid in &list.pids[..count] {
            if let Ok(pid) = u32::try_from(pid) {
                // SAFETY: handle is closed immediately after K32EmptyWorkingSet.
                unsafe {
                    let proc = OpenProcess(PROCESS_SET_QUOTA | PROCESS_QUERY_INFORMATION, 0, pid);
                    if !proc.is_null() {
                        K32EmptyWorkingSet(proc);
                        CloseHandle(proc);
                    }
                }
            }
        }
    }

    pub fn wait(&mut self) -> Result<()> {
        if let Some(child) = self.launcher.as_mut() {
            if child.wait_timeout(Duration::from_secs(8))?.is_none() {
                bail!("vphone did not exit after quit; closing the disposable process group");
            }
        }
        self.finish()
    }

    fn finish(&mut self) -> Result<()> {
        let Some(job) = self.job.take() else {
            return Ok(());
        };
        // PowerShell can exit before QEMU and its helpers. Keep both the job
        // and the base read lease until the entire process tree has exited.
        let stopped = stop_job(&job);
        drop(job); // KILL_ON_JOB_CLOSE remains the fallback if the API failed.

        // A forcibly stopped QEMU cannot unlink its vl.* overlay. File handles
        // can take a little longer to close even after the job reports zero.
        let mut retries = [20, 50, 100, 200, 400, 800].into_iter();
        loop {
            match fs::remove_dir_all(self.path()) {
                Ok(()) => break,
                Err(e) if e.kind() == io::ErrorKind::NotFound && !self.path().try_exists()? => {
                    break
                }
                Err(e) => match retries.next() {
                    Some(ms) => std::thread::sleep(Duration::from_millis(ms)),
                    None => {
                        return Err(e).with_context(|| {
                            format!(
                                "could not remove disposable vphone data at {}",
                                self.path().display()
                            )
                        })
                    }
                },
            }
        }
        self.data.disable_cleanup(true);
        stopped.context("could not confirm termination of the disposable vphone process group")
    }
}

fn job_empty(job: &OwnedHandle) -> io::Result<bool> {
    let mut info = JOBOBJECT_BASIC_ACCOUNTING_INFORMATION::default();
    // SAFETY: job is live, info is writable and sized for this information class.
    if unsafe {
        QueryInformationJobObject(
            job.as_raw_handle(),
            JobObjectBasicAccountingInformation,
            std::ptr::from_mut(&mut info).cast(),
            std::mem::size_of_val(&info) as u32,
            std::ptr::null_mut(),
        )
    } == 0
    {
        return Err(io::Error::last_os_error());
    }
    Ok(info.ActiveProcesses == 0)
}

fn stop_job(job: &OwnedHandle) -> io::Result<()> {
    if job_empty(job)? {
        return Ok(());
    }
    // SAFETY: this unnamed job owns only the worker's launcher and descendants.
    if unsafe { TerminateJobObject(job.as_raw_handle(), 1) } == 0 {
        return Err(io::Error::last_os_error());
    }
    let deadline = Instant::now() + Duration::from_secs(3);
    while !job_empty(job)? {
        if Instant::now() >= deadline {
            return Err(io::ErrorKind::TimedOut.into());
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    Ok(())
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
        if let Err(e) = self.finish() {
            let _ = writeln!(io::stderr(), "vphone cleanup failed: {e:#}");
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
        fs::write(root.join("SEPStorage"), "initial")?;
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
        fs::write(a.path().join("SEPStorage"), "changed")?;
        for path in [root, b.path()] {
            assert_eq!(fs::read(path.join("nvram.bin"))?, b"nvram.bin");
            assert_eq!(fs::read(path.join("SEPStorage"))?, b"initial");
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
    fn optional_sep_storage_must_be_a_nonempty_file() -> Result<()> {
        let (source, launcher) = template()?;
        let sep = source.path().join("SEPStorage");
        fs::write(&sep, [])?;
        assert!(Worker::prepare(source.path(), &launcher).is_err());
        fs::remove_file(&sep)?;
        let worker = Worker::prepare(source.path(), &launcher)?;
        assert!(!worker.path().join("SEPStorage").exists());
        fs::create_dir(&sep)?;
        assert!(Worker::prepare(source.path(), &launcher).is_err());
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
