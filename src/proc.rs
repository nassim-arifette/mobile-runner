use anyhow::{bail, Context, Result};
use std::{
    env,
    io::{Read, Write},
    path::{Path, PathBuf},
    process::{Child, Command, Stdio},
    sync::{mpsc, Arc, Mutex},
    thread,
    time::{Duration, Instant},
};
use wait_timeout::ChildExt;

pub const LIMIT: usize = 32 * 1024 * 1024;

/// A per-launch switch takes precedence over the runner's environment.
pub fn boot_flag(explicit: Option<bool>, name: &str, value: Option<&str>) -> Result<bool> {
    match (explicit, value) {
        (Some(value), _) => Ok(value),
        (None, None | Some("0")) => Ok(false),
        (None, Some("1")) => Ok(true),
        _ => bail!("{name} must be 0 or 1"),
    }
}

// Use absolute deadlines so transport latency doesn't accumulate between moves.
pub fn swipe_steps(
    x: i32,
    y: i32,
    tx: i32,
    ty: i32,
    ms: u32,
    mut send: impl FnMut(i32, i32) -> Result<()>,
) -> Result<()> {
    let start = std::time::Instant::now();
    let steps = (ms / 20).clamp(1, 60) as i32;
    for i in 1..=steps {
        let due = Duration::from_millis(u64::from(ms)) * i as u32 / steps as u32;
        if let Some(delay) = due.checked_sub(start.elapsed()) {
            thread::sleep(delay);
        } else if i < steps {
            continue;
        }
        send(x + (tx - x) * i / steps, y + (ty - y) * i / steps)?;
    }
    Ok(())
}

pub fn read_limited(reader: impl Read, limit: usize) -> Result<Vec<u8>> {
    let mut bytes = Vec::new();
    reader.take(limit as u64 + 1).read_to_end(&mut bytes)?;
    anyhow::ensure!(bytes.len() <= limit, "response exceeds {limit} bytes");
    Ok(bytes)
}

/// Start a command. macOS cannot create a pipe that is private from the start:
/// a process that another thread starts at that moment inherits it, and keeps
/// it open for as long as it runs. Let one command start at a time there.
pub(crate) fn start(cmd: &mut Command) -> std::io::Result<Child> {
    #[cfg(target_os = "macos")]
    let _alone = {
        static STARTING: Mutex<()> = Mutex::new(());
        STARTING.lock().unwrap_or_else(|e| e.into_inner())
    };
    cmd.spawn()
}

/// What a command prints, read while it runs.
struct Printed {
    bytes: Arc<Mutex<Vec<u8>>>,
    end: mpsc::Receiver<Result<()>>,
}

impl Printed {
    fn read(mut pipe: impl Read + Send + 'static, limit: usize) -> Self {
        let bytes = Arc::new(Mutex::new(Vec::new()));
        let (done, end) = mpsc::channel();
        let printed = bytes.clone();
        thread::spawn(move || {
            let mut chunk = vec![0; 16 * 1024];
            let result = loop {
                match pipe.read(&mut chunk) {
                    Ok(0) => break Ok(()),
                    Ok(n) => {
                        let mut bytes = printed.lock().unwrap();
                        bytes.extend_from_slice(&chunk[..n]);
                        if bytes.len() > limit {
                            break Err(anyhow::anyhow!("response exceeds {limit} bytes"));
                        }
                    }
                    Err(e) if e.kind() == std::io::ErrorKind::Interrupted => {}
                    Err(e) => break Err(e.into()),
                }
            };
            let _ = done.send(result);
        });
        Self { bytes, end }
    }

    /// The pipe closes with the command, unless a process that it left behind
    /// holds it open. What the command itself printed has arrived by then.
    fn take(self, until: Instant) -> Result<Vec<u8>> {
        let wait = until.saturating_duration_since(Instant::now());
        match self.end.recv_timeout(wait) {
            Ok(result) => result?,
            Err(mpsc::RecvTimeoutError::Timeout) => {}
            Err(mpsc::RecvTimeoutError::Disconnected) => bail!("reading the output failed"),
        }
        Ok(std::mem::take(&mut *self.bytes.lock().unwrap()))
    }
}

/// Run a command to its end. The timeout also bounds the wait for its output.
pub fn output(cmd: &mut Command, timeout: Duration) -> Result<Vec<u8>> {
    output_with_input(cmd, timeout, &[])
}

// Feed bounded input to SDK tools and the optional WSL profiler. Drain
// progress logs concurrently so a full pipe cannot stall a download.
pub fn output_with_input(cmd: &mut Command, timeout: Duration, input: &[u8]) -> Result<Vec<u8>> {
    anyhow::ensure!(input.len() <= 32 * 1024, "Command input too long");
    let name = cmd.get_program().to_string_lossy().into_owned();
    cmd.stdin(if input.is_empty() {
        Stdio::null()
    } else {
        Stdio::piped()
    })
    .stdout(Stdio::piped())
    .stderr(Stdio::piped());
    let mut child = start(cmd).with_context(|| format!("starting {name}"))?;
    let deadline = Instant::now() + timeout;
    let out = Printed::read(child.stdout.take().unwrap(), LIMIT);
    let err = Printed::read(child.stderr.take().unwrap(), 1024 * 1024);
    if let Some(mut stdin) = child.stdin.take() {
        // Do not block the deadline if a command never reads a long input.
        // Closing the child releases its pipe, even on timeout.
        let bytes = input.to_vec();
        thread::spawn(move || {
            let _ = stdin.write_all(&bytes);
        });
    }
    let Some(status) = child.wait_timeout(timeout)? else {
        let _ = child.kill();
        let _ = child.wait();
        bail!("{name} timed out after {}s", timeout.as_secs());
    };
    // Even at the deadline, leave the last output a moment to arrive.
    let until = deadline.max(Instant::now() + Duration::from_secs(1));
    let data = out.take(until)?;
    let error = err.take(until)?;
    if !status.success() {
        let details = if error.is_empty() { &data } else { &error };
        bail!(
            "{name} exited with {status}: {}",
            String::from_utf8_lossy(&details[..details.len().min(2048)]).trim()
        );
    }
    Ok(data)
}

pub struct OwnedChild {
    pub child: Child,
    #[cfg(windows)]
    job: Option<std::sync::Arc<std::os::windows::io::OwnedHandle>>,
}

impl OwnedChild {
    pub fn from_child(child: Child) -> Self {
        Self {
            child,
            #[cfg(windows)]
            job: None,
        }
    }

    pub fn spawn_logged(cmd: &mut Command, log: Option<std::ffi::OsString>) -> Result<Self> {
        let (stdout, stderr) = match log {
            Some(path) => {
                let file = std::fs::OpenOptions::new()
                    .create(true)
                    .append(true)
                    .open(path)
                    .context("open runtime log")?;
                (Stdio::from(file.try_clone()?), Stdio::from(file))
            }
            None => (Stdio::null(), Stdio::inherit()),
        };
        let child = start(cmd.stdin(Stdio::null()).stdout(stdout).stderr(stderr))
            .with_context(|| format!("starting {:?}", cmd.get_program()))?;
        #[cfg(windows)]
        let job = attach_windows_job(&child).map(std::sync::Arc::new);
        Ok(Self {
            child,
            #[cfg(windows)]
            job,
        })
    }

    pub fn alive(&mut self) -> Result<()> {
        if let Some(s) = self.child.try_wait()? {
            bail!("runtime exited with {s}; check its stderr");
        }
        Ok(())
    }

    // A profile may outlive its device. Never keep a kill-on-close job
    // open for the lifetime of a cached sample or Studio connection.
    #[cfg(windows)]
    pub(crate) fn windows_job(&self) -> Option<std::sync::Weak<std::os::windows::io::OwnedHandle>> {
        self.job.as_ref().map(std::sync::Arc::downgrade)
    }

    /// A live trim needs a private Windows job. It must not walk unowned
    /// PIDs or trigger Linux page-out on an active guest.
    pub(crate) fn supports_live_trim(&self) -> bool {
        #[cfg(windows)]
        {
            self.job.is_some()
        }
        #[cfg(not(windows))]
        {
            false
        }
    }

    /// Keep the exact handles used to identify the RAM image owner through
    /// the trim. Reopening the job could count only a small launcher process.
    #[cfg(windows)]
    pub(crate) fn trim_mapped_job(
        &self,
        identify: impl FnOnce(&[std::os::windows::io::OwnedHandle]) -> Option<usize>,
    ) -> bool {
        use windows_sys::Win32::System::Threading::{
            PROCESS_SET_QUOTA, PROCESS_SYNCHRONIZE, PROCESS_VM_READ,
        };
        let Some(job) = self.job.as_deref() else {
            return false;
        };
        let Some(processes) = job_processes(
            job,
            PROCESS_SET_QUOTA | PROCESS_SYNCHRONIZE | PROCESS_VM_READ,
        ) else {
            return false;
        };
        let Some(owner) = identify(&processes) else {
            return false;
        };
        trim_members(&processes, Some(owner), trim_process)
    }

    pub(crate) fn trim_live_working_set(&self) -> bool {
        #[cfg(windows)]
        {
            self.job.as_deref().is_some_and(trim_windows_job)
        }
        #[cfg(not(windows))]
        {
            false
        }
    }

    /// Best-effort hint for the host OS to move cold pages of a paused child
    /// process tree (including spawned QEMU children) out of active working sets
    /// (Windows Job Object) or into zram/swap via `process_madvise(MADV_PAGEOUT)`
    /// (Linux `/proc/<pid>/task/*/children`), freeing physical RAM for sibling devices.
    pub fn trim_memory(&self) {
        #[cfg(windows)]
        {
            if self.trim_live_working_set() {
                return;
            }
            use std::os::windows::io::AsRawHandle;
            use windows_sys::Win32::System::ProcessStatus::K32EmptyWorkingSet;
            // SAFETY: self.child owns a valid process handle for the lifetime of this borrow.
            unsafe {
                K32EmptyWorkingSet(self.child.as_raw_handle());
            }
        }
        #[cfg(target_os = "linux")]
        {
            for pid in collect_process_tree_pids(self.child.id()) {
                pageout_anon_regions(pid);
            }
        }
    }
}

#[cfg(windows)]
fn attach_windows_job(child: &Child) -> Option<std::os::windows::io::OwnedHandle> {
    use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
    use windows_sys::Win32::System::JobObjects::{
        AssignProcessToJobObject, CreateJobObjectW, JobObjectExtendedLimitInformation,
        SetInformationJobObject, JOBOBJECT_EXTENDED_LIMIT_INFORMATION,
        JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
    };
    // SAFETY: Win32 job object creation, configuration, and assignment to a valid child handle.
    unsafe {
        let raw = CreateJobObjectW(std::ptr::null(), std::ptr::null());
        if raw.is_null() {
            return None;
        }
        let job = OwnedHandle::from_raw_handle(raw);
        let mut info: JOBOBJECT_EXTENDED_LIMIT_INFORMATION = std::mem::zeroed();
        info.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
        if SetInformationJobObject(
            job.as_raw_handle(),
            JobObjectExtendedLimitInformation,
            std::ptr::from_ref(&info).cast(),
            std::mem::size_of_val(&info) as u32,
        ) == 0
        {
            return None;
        }
        if AssignProcessToJobObject(job.as_raw_handle(), child.as_raw_handle()) == 0 {
            return None;
        }
        Some(job)
    }
}

#[cfg(windows)]
pub(crate) fn trim_windows_job(job: &std::os::windows::io::OwnedHandle) -> bool {
    use windows_sys::Win32::System::Threading::PROCESS_SET_QUOTA;
    let Some(processes) = job_processes(job, PROCESS_SET_QUOTA) else {
        return false;
    };
    trim_members(&processes, None, trim_process)
}

#[cfg(windows)]
fn trim_process(process: &std::os::windows::io::OwnedHandle) -> bool {
    use std::os::windows::io::AsRawHandle;
    use windows_sys::Win32::System::ProcessStatus::K32EmptyWorkingSet;
    // SAFETY: both callers keep an owned job member handle with SET_QUOTA.
    unsafe { K32EmptyWorkingSet(process.as_raw_handle()) != 0 }
}

#[cfg(any(windows, test))]
fn trim_members<T>(
    members: &[T],
    required: Option<usize>,
    mut trim: impl FnMut(&T) -> bool,
) -> bool {
    if required.is_some_and(|index| index >= members.len()) {
        return false;
    }
    let mut trimmed = false;
    for (index, process) in members.iter().enumerate() {
        let success = trim(process);
        if required.is_none_or(|owner| owner == index) {
            trimmed |= success;
        }
    }
    trimmed
}

#[test]
fn a_launcher_trim_cannot_confirm_a_guest_trim() {
    let members = [true, false, true];
    let mut visited = Vec::new();
    assert!(!trim_members(&members, Some(1), |p| {
        visited.push(*p);
        *p
    }));
    assert_eq!(visited, members);
    assert!(trim_members(&members, Some(2), |p| *p));
    assert!(trim_members(&members, None, |p| *p));
    assert!(!trim_members(&members, Some(3), |_| panic!(
        "Invalid owner"
    )));
    assert!(!trim_members::<bool>(&[], None, |_| true));
}

#[cfg(windows)]
pub(crate) fn job_processes(
    job: &std::os::windows::io::OwnedHandle,
    access: u32,
) -> Option<Vec<std::os::windows::io::OwnedHandle>> {
    use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
    use windows_sys::Win32::System::{
        JobObjects::{IsProcessInJob, JobObjectBasicProcessIdList, QueryInformationJobObject},
        Threading::{OpenProcess, PROCESS_QUERY_INFORMATION},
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
    // SAFETY: PidList matches JOBOBJECT_BASIC_PROCESS_ID_LIST followed by contiguous ULONG_PTRs.
    let ok = unsafe {
        QueryInformationJobObject(
            job.as_raw_handle(),
            JobObjectBasicProcessIdList,
            std::ptr::from_mut(&mut list).cast(),
            std::mem::size_of_val(&list) as u32,
            std::ptr::null_mut(),
        )
    };
    if ok == 0 || list.in_list != list.assigned {
        return None;
    }
    let members = list.pids.get(..list.in_list as usize)?;
    let mut live = Vec::with_capacity(members.len());
    for &pid in members {
        let pid = u32::try_from(pid).ok()?;
        // SAFETY: request a new owned process handle. The PID can be reused
        // since enumeration, so check job membership on that exact handle.
        unsafe {
            let raw = OpenProcess(access | PROCESS_QUERY_INFORMATION, 0, pid);
            if raw.is_null() {
                continue;
            }
            let process = OwnedHandle::from_raw_handle(raw);
            let mut member = 0;
            if IsProcessInJob(process.as_raw_handle(), job.as_raw_handle(), &mut member) != 0
                && member != 0
            {
                live.push(process);
            }
        }
    }
    Some(live)
}

/// Opt a child process into Linux Kernel Samepage Merging (`PR_SET_MEMORY_MERGE`,
/// Linux 6.4+), inherited across `execve` so QEMU/emulator guest RAM merges
/// identical zero and OS pages without altering QEMU machine flags.
pub fn enable_linux_ksm(cmd: &mut Command) {
    #[cfg(target_os = "linux")]
    {
        use std::os::unix::process::CommandExt;
        // PR_SET_MEMORY_MERGE = 67 (best-effort; ignored on kernels < 6.4).
        // SAFETY: prctl is async-signal-safe and takes only scalar arguments.
        unsafe {
            cmd.pre_exec(|| {
                let _ = libc::prctl(67, 1, 0, 0, 0);
                Ok(())
            });
        }
    }
    #[cfg(not(target_os = "linux"))]
    let _ = cmd;
}

#[cfg(target_os = "linux")]
fn collect_process_tree_pids(root_pid: u32) -> Vec<u32> {
    let mut visited = Vec::with_capacity(8);
    let mut queue = std::collections::VecDeque::from([root_pid]);
    while let Some(pid) = queue.pop_front() {
        if visited.contains(&pid) || visited.len() >= 64 {
            continue;
        }
        visited.push(pid);
        let Ok(tasks) = std::fs::read_dir(format!("/proc/{pid}/task")) else {
            continue;
        };
        for entry in tasks.flatten() {
            let Ok(children) = std::fs::read_to_string(entry.path().join("children")) else {
                continue;
            };
            for token in children.split_whitespace() {
                if let Ok(child_pid) = token.parse::<u32>() {
                    if !visited.contains(&child_pid) {
                        queue.push_back(child_pid);
                    }
                }
            }
        }
    }
    visited
}

#[cfg(target_os = "linux")]
fn is_trimmable_vma_path(path: &str) -> bool {
    path.is_empty()
        || path == "[heap]"
        || path.starts_with("[anon:")
        || path.starts_with("/memfd:")
        || path.ends_with("/ram.img")
}

#[cfg(target_os = "linux")]
fn pageout_anon_regions(pid: u32) {
    use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
    // Pin the process identity before inspecting its mappings. An exit
    // while reading /proc must never redirect pageout to a recycled PID.
    // SAFETY: pidfd_open takes two integers and transfers a new fd on success.
    let fd = unsafe { libc::syscall(libc::SYS_pidfd_open, pid as libc::pid_t, 0 as libc::c_uint) };
    if fd < 0 {
        return;
    }
    // SAFETY: pidfd_open returned a valid fd owned by this function.
    let pidfd = unsafe { OwnedFd::from_raw_fd(fd as libc::c_int) };
    let Ok(maps) = std::fs::read_to_string(format!("/proc/{pid}/maps")) else {
        return;
    };
    let mut iovs: Vec<libc::iovec> = Vec::new();
    for line in maps.lines() {
        let mut fields = line.split_whitespace();
        let Some(range) = fields.next() else { continue };
        let Some(perms) = fields.next() else { continue };
        if perms != "rw-p" {
            continue;
        }
        let _off = fields.next();
        let _dev = fields.next();
        let _inode = fields.next();
        let path = fields.next().unwrap_or("");
        if !is_trimmable_vma_path(path) {
            continue;
        }
        let Some((lo, hi)) = range.split_once('-') else {
            continue;
        };
        let (Ok(start), Ok(end)) = (usize::from_str_radix(lo, 16), usize::from_str_radix(hi, 16))
        else {
            continue;
        };
        let len = end.saturating_sub(start);
        if len >= 1024 * 1024 {
            iovs.push(libc::iovec {
                iov_base: start as *mut libc::c_void,
                iov_len: len,
            });
        }
    }
    for chunk in iovs.chunks(64) {
        // SAFETY: the iovec array and pidfd outlive this syscall. The kernel
        // interprets the addresses in the remote process only.
        unsafe {
            let _ = libc::syscall(
                libc::SYS_process_madvise,
                pidfd.as_raw_fd(),
                chunk.as_ptr(),
                chunk.len(),
                libc::MADV_PAGEOUT,
                0 as libc::c_uint,
            );
        }
    }
}
impl Drop for OwnedChild {
    fn drop(&mut self) {
        if matches!(self.child.try_wait(), Ok(None)) {
            let _ = self.child.kill();
            let _ = self.child.wait();
        }
    }
}

pub fn home() -> PathBuf {
    env::var_os("MOBILE_RUNNER_HOME")
        .map(PathBuf::from)
        .unwrap_or_else(|| {
            env::var_os(if cfg!(windows) {
                "LOCALAPPDATA"
            } else {
                "HOME"
            })
            .map(PathBuf::from)
            .unwrap_or_else(env::temp_dir)
            .join(if cfg!(windows) {
                "mobile-runner"
            } else {
                ".local/share/mobile-runner"
            })
        })
}
pub fn executable(name: &str) -> String {
    format!("{name}{}", env::consts::EXE_SUFFIX)
}
pub fn sdk_roots() -> Vec<PathBuf> {
    let mut bases: Vec<PathBuf> = [env::var_os("ANDROID_HOME"), env::var_os("ANDROID_SDK_ROOT")]
        .into_iter()
        .flatten()
        .filter(|s| !s.is_empty())
        .map(PathBuf::from)
        .collect();
    bases.push(home().join("sdk"));
    #[cfg(windows)]
    if let Some(local) = env::var_os("LOCALAPPDATA") {
        bases.push(PathBuf::from(local).join("Android/Sdk"));
    }
    if let Some(h) = env::var_os(if cfg!(windows) { "USERPROFILE" } else { "HOME" }) {
        let h = PathBuf::from(h);
        bases.push(h.join("Library/Android/sdk"));
        bases.push(h.join("Android/Sdk"));
        bases.push(h.join("AppData/Local/Android/Sdk"));
        bases.push(h.join(".cache/mobile-qa/sdk"));
    }
    bases
}
pub fn sdk_tool(dir: &str, name: &str) -> PathBuf {
    let bin = executable(name);
    for base in sdk_roots() {
        let path = base.join(dir).join(&bin);
        if path.is_file() {
            return path;
        }
    }
    PathBuf::from(bin)
}

pub fn setup_script(runtime: &str, args: &[String]) -> Result<()> {
    anyhow::ensure!(
        matches!(runtime, "android" | "ios"),
        "choose android, ios, isim or x86sim"
    );
    match args {
        [] => {}
        [flag, dir] if runtime == "ios" && flag == "--use" && !dir.is_empty() => {
            anyhow::ensure!(
                cfg!(target_os = "linux"),
                "setup ios --use is for Linux hosts"
            );
        }
        _ => bail!("use setup android, setup ios or setup ios --use LINUX_ENGINE_DIR"),
    }
    let script = if cfg!(windows) {
        include_str!("../setup/windows.ps1")
    } else {
        include_str!("../setup/linux.sh")
    };
    let mut cmd = if cfg!(windows) {
        let mut c = Command::new("powershell.exe");
        // -File keeps the terminal available for SDK licence prompts.
        c.args(["-NoProfile", "-ExecutionPolicy", "RemoteSigned", "-File"]);
        c
    } else {
        Command::new("bash")
    };
    std::fs::create_dir_all(home())?;
    let path = home().join(if cfg!(windows) {
        "setup.ps1"
    } else {
        "setup.sh"
    });
    let mut f = std::fs::File::create(&path)?;
    f.write_all(script.as_bytes())?;
    drop(f);
    let result = cmd
        .arg(Path::new(&path))
        .arg(runtime)
        .args(args)
        .env("MOBILE_RUNNER_HOME", home())
        .status()?;
    anyhow::ensure!(result.success(), "setup exited with {result}");
    Ok(())
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;

    #[test]
    fn drains_sdk_progress_while_answering_prompts() -> Result<()> {
        let output = output_with_input(
            Command::new("sh").args([
                "-c",
                "read answer; head -c 262144 /dev/zero >&2; printf '%s' \"$answer\"",
            ]),
            Duration::from_secs(5),
            b"no\n",
        )?;
        assert_eq!(output, b"no");
        Ok(())
    }

    #[test]
    fn a_process_left_behind_does_not_hold_up_the_output() -> Result<()> {
        let start = Instant::now();
        let out = output(
            Command::new("sh").args(["-c", "sleep 20 & printf ready"]),
            Duration::from_secs(1),
        )?;
        assert_eq!(out, b"ready");
        assert!(start.elapsed() < Duration::from_secs(10));
        Ok(())
    }

    #[test]
    fn output_over_the_limit_is_refused() {
        for (limit, bytes) in [(4, None), (5, Some(b"ready"))] {
            let printed = Printed::read(&b"ready"[..], limit);
            let result = printed.take(Instant::now() + Duration::from_secs(5));
            assert_eq!(result.ok().as_deref(), bytes.map(|b| &b[..]));
        }
    }

    #[test]
    fn oversized_command_input_is_refused_before_spawn() {
        let err = output_with_input(
            &mut Command::new("not-a-real-executable"),
            Duration::from_secs(1),
            &vec![0; 32 * 1024 + 1],
        )
        .unwrap_err();
        assert_eq!(err.to_string(), "Command input too long");
    }

    #[test]
    fn large_selection_does_not_block_pipe_output() -> Result<()> {
        let bytes = vec![b'a'; 32 * 1024];
        let out = output_with_input(&mut Command::new("cat"), Duration::from_secs(3), &bytes)?;
        assert_eq!(out, bytes);
        Ok(())
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn process_tree_collection_includes_children_and_ram_vmas() -> Result<()> {
        let mut child = Command::new("sleep").arg("2").spawn()?;
        let pids = collect_process_tree_pids(std::process::id());
        let child_pid = child.id();
        let _ = child.kill();
        let _ = child.wait();
        assert!(pids.contains(&std::process::id()));
        assert!(pids.contains(&child_pid));
        assert!(is_trimmable_vma_path(""));
        assert!(is_trimmable_vma_path("[heap]"));
        assert!(is_trimmable_vma_path("/memfd:qemu-ram"));
        assert!(is_trimmable_vma_path(
            "/home/u/.android/avd/default_boot/ram.img"
        ));
        assert!(!is_trimmable_vma_path(
            "/usr/lib/x86_64-linux-gnu/libc.so.6"
        ));
        Ok(())
    }
}
