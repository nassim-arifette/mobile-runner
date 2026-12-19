use anyhow::{bail, Context, Result};
use std::{
    env,
    io::{Read, Write},
    path::{Path, PathBuf},
    process::{Child, Command, Stdio},
    thread,
    time::Duration,
};
use wait_timeout::ChildExt;

pub const LIMIT: usize = 32 * 1024 * 1024;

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

pub fn output(cmd: &mut Command, timeout: Duration) -> Result<Vec<u8>> {
    output_with_input(cmd, timeout, &[])
}

// SDK tools prompt for a handful of short answers. Drain their progress logs
// while they run, otherwise a full pipe can stall an entire image download.
pub fn output_with_input(cmd: &mut Command, timeout: Duration, input: &[u8]) -> Result<Vec<u8>> {
    anyhow::ensure!(input.len() <= 512, "SDK answers too long");
    let name = cmd.get_program().to_string_lossy().into_owned();
    let mut child = cmd
        .stdin(if input.is_empty() {
            Stdio::null()
        } else {
            Stdio::piped()
        })
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .with_context(|| format!("starting {name}"))?;
    let stdout = child.stdout.take().unwrap();
    let stderr = child.stderr.take().unwrap();
    let out = thread::spawn(move || read_limited(stdout, LIMIT));
    let err = thread::spawn(move || read_limited(stderr, 1024 * 1024));
    if let Some(mut stdin) = child.stdin.take() {
        // A tool that needs no answers may have closed stdin already.
        let _ = stdin.write_all(input);
    }
    let Some(status) = child.wait_timeout(timeout)? else {
        let _ = child.kill();
        let _ = child.wait();
        bail!("{name} timed out after {}s", timeout.as_secs());
    };
    let data = out.join().unwrap()?;
    let error = err.join().unwrap()?;
    if !status.success() {
        let details = if error.is_empty() { &data } else { &error };
        bail!(
            "{name} exited with {status}: {}",
            String::from_utf8_lossy(&details[..details.len().min(2048)]).trim()
        );
    }
    Ok(data)
}

pub struct OwnedChild(pub Child);
impl OwnedChild {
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
        Ok(Self(
            cmd.stdin(Stdio::null())
                .stdout(stdout)
                .stderr(stderr)
                .spawn()
                .with_context(|| format!("starting {:?}", cmd.get_program()))?,
        ))
    }
    pub fn alive(&mut self) -> Result<()> {
        if let Some(s) = self.0.try_wait()? {
            bail!("runtime exited with {s}; check its stderr");
        }
        Ok(())
    }

    /// Best-effort hint for the host OS to move cold pages of a paused child
    /// process out of its active working set (Windows) or into zram/swap via
    /// `process_madvise(MADV_PAGEOUT)` (Linux), freeing physical RAM for sibling
    /// devices without evicting active pages permanently.
    pub fn trim_memory(&self) {
        #[cfg(windows)]
        {
            use std::os::windows::io::AsRawHandle;
            use windows_sys::Win32::System::ProcessStatus::K32EmptyWorkingSet;
            // SAFETY: self.0 owns a valid process handle for the lifetime of this borrow.
            unsafe {
                K32EmptyWorkingSet(self.0.as_raw_handle());
            }
        }
        #[cfg(target_os = "linux")]
        {
            pageout_anon_regions(self.0.id());
        }
    }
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
fn pageout_anon_regions(pid: u32) {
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
        if !path.is_empty() && path != "[heap]" && !path.starts_with("[anon:") {
            continue;
        }
        let Some((lo, hi)) = range.split_once('-') else { continue };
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
    if iovs.is_empty() {
        return;
    }
    // SAFETY: pidfd_open and process_madvise take validated PID/iovec pointers and fail cleanly if unsupported.
    unsafe {
        let pidfd = libc::syscall(libc::SYS_pidfd_open, pid as libc::pid_t, 0 as libc::c_uint);
        if pidfd < 0 {
            return;
        }
        for chunk in iovs.chunks(64) {
            let _ = libc::syscall(
                libc::SYS_process_madvise,
                pidfd as libc::c_int,
                chunk.as_ptr(),
                chunk.len(),
                libc::MADV_PAGEOUT,
                0 as libc::c_uint,
            );
        }
        libc::close(pidfd as libc::c_int);
    }
}
impl Drop for OwnedChild {
    fn drop(&mut self) {
        if matches!(self.0.try_wait(), Ok(None)) {
            let _ = self.0.kill();
            let _ = self.0.wait();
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
}
