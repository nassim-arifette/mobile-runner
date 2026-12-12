//! Local modern iPhone (vphone) controller: QMP screen/touch + native Rust vphoned guest RPC.

use crate::{capture, proc::home, vphoned};
use anyhow::{bail, ensure, Context, Result};
use serde_json::{json, Value};
use std::{
    env,
    io::{BufRead, BufReader, Read, Write},
    net::{SocketAddr, TcpListener, TcpStream},
    path::{Path, PathBuf},
    process::{Command, Stdio},
    thread,
    time::{Duration, Instant},
};

trait Stream: Read + Write + Send {}
impl<T: Read + Write + Send> Stream for T {}

/// Resolve the vphone launcher script (env var or default install inside MOBILE_RUNNER_HOME/vphone).
pub fn find_launcher() -> Option<PathBuf> {
    if let Some(p) = env::var_os("MOBILE_VPHONE_LAUNCHER") {
        let p = PathBuf::from(p);
        if p.is_file() {
            return Some(p);
        }
    }
    let rel = if cfg!(windows) {
        "vphone/app/vphone.ps1"
    } else {
        "vphone/run-vphone.sh"
    };
    let candidate = home().join(rel);
    candidate.is_file().then_some(candidate)
}

// Discover prepared vphone VM folders (containing Disk.img) in standard locations and MOBILE_VPHONE_VMS.

fn read_vm_meta(canon: &Path) -> Value {
    let name = canon
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("vphone")
        .to_owned();
    let mut ios_version = None::<String>;
    let mut build = None::<String>;
    if let Ok(raw) = std::fs::read_to_string(canon.join("restore-info.json")) {
        if let Ok(v) = serde_json::from_str::<Value>(&raw) {
            ios_version = v["ios"]["version"].as_str().map(str::to_string);
            build = v["ios"]["build"].as_str().map(str::to_string);
        }
    }
    let screen = std::fs::read_to_string(canon.join("gfx-res"))
        .ok()
        .map(|s| s.trim().replace('x', "×"))
        .filter(|s| !s.is_empty());
    let cid = std::fs::read_to_string(canon.join("cid"))
        .ok()
        .and_then(|s| s.trim().parse::<u32>().ok());
    let mut parts = Vec::new();
    if let Some(v) = &ios_version {
        if let Some(b) = &build {
            parts.push(format!("iOS {v} ({b})"));
        } else {
            parts.push(format!("iOS {v}"));
        }
    }
    if let Some(s) = &screen {
        parts.push(s.clone());
    }
    if let Some(c) = cid {
        parts.push(format!("CID {c}"));
    }
    let summary = if parts.is_empty() {
        "vphone VM ready (Disk.img)".to_string()
    } else {
        parts.join(" · ")
    };
    json!({
        "name": name,
        "path": canon,
        "ios_version": ios_version,
        "build": build,
        "screen": screen,
        "cid": cid,
        "summary": summary
    })
}

pub fn iphone_presets() -> Vec<Value> {
    vec![
        json!({"id":"iphone_se","name":"iPhone SE","width":375,"height":667,"label":"iPhone SE · 375×667"}),
        json!({"id":"iphone_16","name":"iPhone 16","width":393,"height":852,"label":"iPhone 16 · 393×852"}),
        json!({"id":"iphone_16_pro","name":"iPhone 16 Pro","width":402,"height":874,"label":"iPhone 16 Pro · 402×874"}),
        json!({"id":"iphone_16_pro_max","name":"iPhone 16 Pro Max","width":430,"height":932,"label":"iPhone 16 Pro Max · 430×932"}),
    ]
}

pub fn clone_vm(
    source: &Path,
    new_name: &str,
    width: Option<u32>,
    height: Option<u32>,
) -> Result<Value> {
    ensure!(
        !new_name.is_empty()
            && new_name.len() <= 64
            && !new_name.starts_with('-')
            && new_name
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | '.')),
        "invalid VM name"
    );
    let src = source
        .canonicalize()
        .context("source VM folder not found")?;
    ensure!(
        src.join("Disk.img").is_file(),
        "source folder does not contain Disk.img"
    );
    let parent = src.parent().context("source VM has no parent directory")?;
    let dest = parent.join(new_name);
    ensure!(!dest.exists(), "a VM named {new_name} already exists");
    #[cfg(unix)]
    {
        let status = Command::new("cp")
            .args(["-a", "--reflink=auto"])
            .arg(&src)
            .arg(&dest)
            .status()
            .context("failed to clone VM with cp --reflink=auto")?;
        ensure!(status.success(), "cp --reflink=auto failed with {status}");
    }
    #[cfg(windows)]
    {
        let status = Command::new("robocopy")
            .arg(&src)
            .arg(&dest)
            .args(["/E", "/NFL", "/NDL", "/NJH", "/NJS"])
            .status()
            .context("failed to clone VM with robocopy")?;
        ensure!(status.code().unwrap_or(16) < 8, "robocopy failed");
    }
    let mut used_cids = std::collections::BTreeSet::new();
    if let Ok(entries) = std::fs::read_dir(parent) {
        for e in entries.flatten() {
            if let Ok(s) = std::fs::read_to_string(e.path().join("cid")) {
                if let Ok(c) = s.trim().parse::<u32>() {
                    used_cids.insert(c);
                }
            }
        }
    }
    let mut next_cid = 10u32;
    while used_cids.contains(&next_cid) {
        next_cid += 1;
    }
    let _ = std::fs::write(
        dest.join("cid"),
        format!(
            "{next_cid}
"
        ),
    );
    if let (Some(w), Some(h)) = (width, height) {
        ensure!(
            (240..=1600).contains(&w) && (320..=3200).contains(&h),
            "invalid screen size"
        );
        let _ = std::fs::write(
            dest.join("gfx-res"),
            format!(
                "{w}x{h}
"
            ),
        );
        let _ = std::fs::write(
            dest.join("gfx-res.3x"),
            format!(
                "{}x{}
",
                w * 3,
                h * 3
            ),
        );
    }
    Ok(read_vm_meta(&dest.canonicalize().unwrap_or(dest)))
}

pub fn discover_vms() -> Vec<Value> {
    let mut roots = vec![home().join("vphone/vms"), home().join("vms")];
    if let Some(user_home) = env::var_os(if cfg!(windows) { "USERPROFILE" } else { "HOME" }) {
        let uh = PathBuf::from(user_home);
        roots.push(uh.join("vphone"));
        roots.push(uh.join("vphone/vms"));
        roots.push(uh.join("vphone-btrfs/vms"));
    }
    if let Some(extra) = env::var_os("MOBILE_VPHONE_VMS") {
        for p in env::split_paths(&extra) {
            roots.push(p);
        }
    }
    let mut seen = std::collections::BTreeSet::new();
    let mut found = Vec::new();
    for root in roots {
        if root.join("Disk.img").is_file() {
            if let Ok(canon) = root.canonicalize() {
                if seen.insert(canon.clone()) {
                    found.push(read_vm_meta(&canon));
                }
            }
            continue;
        }
        let Ok(entries) = std::fs::read_dir(&root) else {
            continue;
        };
        for entry in entries.flatten() {
            let p = entry.path();
            if p.join("Disk.img").is_file() {
                if let Ok(canon) = p.canonicalize() {
                    if seen.insert(canon.clone()) {
                        found.push(read_vm_meta(&canon));
                    }
                }
            }
        }
    }
    found
}

pub struct Vphone {
    pub paused: bool,
    pub vm: Option<Value>,
    socket: BufReader<Box<dyn Stream>>,
    vphoned: Option<vphoned::Client>,
    size: (u32, u32),
    frames: tempfile::TempDir,
    attached_at: Instant,
}

impl Vphone {
    /// Boot a prepared vphone VM folder. Detaching on stop releases QMP and keeps the VM warm.
    pub fn boot(vm: &Path, port: u16) -> Result<Self> {
        let vm = vm.canonicalize().context("vphone VM folder")?;
        ensure!(
            vm.join("Disk.img").is_file(),
            "a prepared vphone VM containing Disk.img is required"
        );
        let launcher = find_launcher()
            .context("vphone launcher not found; run mobile-runner setup ios or set MOBILE_VPHONE_LAUNCHER")?
            .canonicalize()?;
        ensure!(port > 1024 && port < 65535, "invalid QMP port");
        let addr = format!("127.0.0.1:{port}");
        drop(
            TcpListener::bind(&addr)
                .context("QMP port is in use; use attach_vphone to reuse a VM")?,
        );
        #[cfg(windows)]
        let mut cmd = {
            let mut c = Command::new("powershell.exe");
            c.args(["-NoProfile", "-ExecutionPolicy", "Bypass", "-File"])
                .arg(&launcher)
                .arg("-VM")
                .arg(&vm)
                .args(["-Qmp", &port.to_string(), "-Vsock", &(port + 1).to_string()]);
            c
        };
        #[cfg(unix)]
        let mut cmd = {
            let mut c = Command::new("bash");
            c.arg(&launcher)
                .arg(&vm)
                .args(["-qmp", &format!("tcp:{addr},server=on,wait=off")])
                .env("GFX", "1")
                .env("WINDOW", "0")
                .env("CID", port.to_string());
            c
        };
        // Shared Eco & GPU optimizations for both Linux (vphone-linux) and Windows (vphone-windows)
        let mem = env::var("MOBILE_VPHONE_MEM").unwrap_or_else(|_| "4G".to_string());
        let smp = env::var("MOBILE_VPHONE_SMP").unwrap_or_else(|_| "2".to_string());
        let tb = env::var("MOBILE_VPHONE_TB_SIZE").unwrap_or_else(|_| "512".to_string());
        let fps = env::var("MOBILE_VPHONE_FPS").unwrap_or_else(|_| "30".to_string());
        #[cfg(windows)]
        {
            // vphone-windows takes PowerShell parameters and a separate TCG setting.
            cmd.args(["-Smp", &smp, "-Mem", &mem])
                .env("VPHONE_TB_SIZE", &tb);
        }
        cmd.env("MEM", &mem)
            .env("SMP", &smp)
            .env("TB_SIZE", &tb)
            .env("GFX_FPS", &fps)
            .env(
                "GFX_ISOLATION",
                env::var("MOBILE_VPHONE_GFX_ISOLATION").unwrap_or_else(|_| "on".to_string()),
            );
        if let Ok(res) = std::fs::read_to_string(vm.join("gfx-res")) {
            let res = res.trim();
            if let Some((w, h)) = res.split_once('x') {
                if let (Ok(mut w), Ok(h)) = (w.parse::<u32>(), h.parse::<u32>()) {
                    // Align 1x width to multiple of 32 (128-byte rows) to avoid ~10 shadow copies/frame on NVIDIA
                    if w <= 640 && w % 32 != 0 {
                        w = (w + 31) & !31;
                    }
                    let aligned = format!("{w}x{h}");
                    cmd.env("GFX_RES", &aligned);
                    cmd.env("GFX_MODES", format!("{aligned}@{fps}"));
                }
            }
        }
        let mut child = cmd
            .current_dir(launcher.parent().context("launcher directory")?)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::inherit())
            .spawn()?;
        let until = Instant::now() + Duration::from_secs(60);
        let endpoint = format!("tcp:{addr}");
        let control_id = if cfg!(windows) {
            u32::from(port) + 1
        } else {
            u32::from(port)
        };
        loop {
            if let Some(status) = child.try_wait()? {
                ensure!(status.success(), "vphone launcher exited with {status}");
            }
            match Self::attach(&endpoint, Some(control_id.to_string())) {
                Ok(mut d) => {
                    d.vm = Some(read_vm_meta(&vm));
                    thread::spawn(move || {
                        let _ = child.wait();
                    });
                    return Ok(d);
                }
                Err(e) if Instant::now() >= until => {
                    thread::spawn(move || {
                        let _ = child.wait();
                    });
                    return Err(e).with_context(|| {
                        format!("launcher started; QMP unavailable after 60s. Retry attach_vphone at {endpoint}")
                    });
                }
                Err(_) => thread::sleep(Duration::from_millis(500)),
            }
        }
    }

    pub fn attach(endpoint: &str, control: Option<String>) -> Result<Self> {
        let timeout = Duration::from_secs(8);
        let stream: Box<dyn Stream> = if let Some(addr) = endpoint.strip_prefix("tcp:") {
            let addr: SocketAddr = addr.parse()?;
            ensure!(addr.ip().is_loopback(), "QMP must be local");
            let s = TcpStream::connect_timeout(&addr, timeout)?;
            s.set_nodelay(true)?;
            s.set_read_timeout(Some(timeout))?;
            s.set_write_timeout(Some(timeout))?;
            Box::new(s)
        } else {
            #[cfg(unix)]
            {
                let s = std::os::unix::net::UnixStream::connect(
                    endpoint
                        .strip_prefix("unix:")
                        .context("expected unix:/path or tcp:127.0.0.1:port")?,
                )?;
                s.set_read_timeout(Some(timeout))?;
                s.set_write_timeout(Some(timeout))?;
                Box::new(s)
            }
            #[cfg(windows)]
            {
                bail!("use tcp:127.0.0.1:port for a Windows vphone")
            }
        };
        let vphoned = match control {
            Some(spec) if !spec.trim().is_empty() => {
                Some(vphoned::Client::new(vphoned::Endpoint::parse(spec.trim())?))
            }
            _ => None,
        };
        let mut d = Self {
            paused: false,
            vm: None,
            socket: BufReader::new(stream),
            vphoned,
            size: (0, 0),
            frames: capture::directory()?,
            attached_at: Instant::now(),
        };
        ensure!(d.read()?.get("QMP").is_some(), "expected a QMP greeting");
        d.command("qmp_capabilities", json!({}))?;
        d.paused = d.command("query-status", json!({}))?["status"] == "paused";
        d.capture()?;
        Ok(d)
    }

    fn guest(&self) -> Result<&vphoned::Client> {
        self.vphoned.as_ref().context(
            "vphoned control channel not configured; pass control (CID, vsock TCP port, or tcp:/unix: endpoint) when attaching",
        )
    }

    pub fn install(&self, path: &Path) -> Result<()> {
        self.guest()?.install_ipa(path)?;
        Ok(())
    }

    pub fn launch(&self, bundle: &str) -> Result<()> {
        self.guest()?.launch(bundle)?;
        Ok(())
    }

    pub fn list_apps(&self) -> Result<Value> {
        self.guest()?.list_apps()
    }

    pub fn trim_services(&self, enable_trim: bool) -> Result<Value> {
        self.guest()?.trim_services(enable_trim)
    }
    pub fn app_logs(&self, process: &str, subsystem: Option<&str>, seconds: u64) -> Result<Value> {
        self.guest()?.app_logs(process, subsystem, seconds)
    }
    pub fn guest_top(&self, seconds: u64, top: usize) -> Result<Value> {
        self.guest()?.guest_top(seconds, top)
    }
    pub fn unlock(&self) -> Result<Value> {
        self.guest()?.unlock()
    }

    fn read(&mut self) -> Result<Value> {
        let mut line = Vec::new();
        self.socket
            .by_ref()
            .take(1024 * 1024)
            .read_until(b'\n', &mut line)?;
        ensure!(
            line.last() == Some(&b'\n'),
            "QMP disconnected or response too large"
        );
        Ok(serde_json::from_slice(&line)?)
    }

    fn command(&mut self, name: &str, args: Value) -> Result<Value> {
        let w = self.socket.get_mut();
        // A split request can wait for a delayed TCP ACK on every gesture step.
        let mut packet = serde_json::to_vec(&json!({"execute": name, "arguments": args}))?;
        packet.push(b'\n');
        w.write_all(&packet)?;
        w.flush()?;
        loop {
            let r = self.read()?;
            if let Some(v) = r.get("return") {
                return Ok(v.clone());
            }
            if let Some(e) = r.get("error") {
                bail!("QMP {name}: {e}");
            }
        }
    }

    pub fn booting(&self) -> bool {
        // The firmware exposes a placeholder VGA framebuffer until iOS starts its display.
        self.size == (640, 480) && self.attached_at.elapsed() < Duration::from_secs(600)
    }
    pub fn pause(&mut self) -> Result<()> {
        if !self.paused {
            let _ = self.command("stop", json!({}))?;
            self.paused = true;
        }
        Ok(())
    }
    pub fn resume(&mut self) -> Result<()> {
        if self.paused {
            let _ = self.command("cont", json!({}))?;
            self.paused = false;
        }
        Ok(())
    }
    pub fn capture(&mut self) -> Result<capture::Frame> {
        // Move compression off QEMU's main loop. Large screens use the bounded PNG path.
        let (w, h) = self.size;
        if u64::from(w) * u64::from(h) < (crate::proc::LIMIT as u64 - 64) / 3 {
            let path = self.frames.path().join("screen.ppm");
            self.command("screendump", json!({"filename": path, "format": "ppm"}))?;
            if let Ok(bytes) = capture::read(&path) {
                let (w, h, _) = capture::ppm(&bytes)?;
                self.size = (w, h);
                return Ok(capture::Frame::Ppm(bytes));
            }
        }
        let path = self.frames.path().join("screen.png");
        self.command("screendump", json!({"filename": path, "format": "png"}))?;
        let bytes = capture::read(&path)?;
        let r = png::Decoder::new(bytes.as_slice()).read_info()?;
        self.size = (r.info().width, r.info().height);
        Ok(capture::Frame::Png(bytes))
    }

    fn move_to(&mut self, x: i32, y: i32) -> Result<()> {
        let (w, h) = self.size;
        ensure!(
            x >= 0 && y >= 0 && (x as u32) < w && (y as u32) < h,
            "point outside vphone display"
        );
        let pos = |axis, val: i32, max: u32| json!({"type": "abs", "data": {"axis": axis, "value": val as u64 * 32767 / max as u64}});
        self.command(
            "input-send-event",
            json!({"events": [pos("x", x, w), pos("y", y, h)]}),
        )?;
        Ok(())
    }

    fn button(&mut self, down: bool) -> Result<()> {
        self.command(
            "input-send-event",
            json!({"events": [{"type": "btn", "data": {"button": "left", "down": down}}]}),
        )?;
        Ok(())
    }

    pub fn gesture(&mut self, x: i32, y: i32, end: Option<(i32, i32, u32)>) -> Result<()> {
        self.move_to(x, y)?;
        self.button(true)?;
        let result = (|| -> Result<()> {
            if let Some((tx, ty, ms)) = end {
                crate::proc::swipe_steps(x, y, tx, ty, ms, |px, py| self.move_to(px, py))?;
            } else {
                thread::sleep(Duration::from_millis(90));
            }
            Ok(())
        })();
        result.and(self.button(false))
    }

    pub fn key(&mut self, key: &str) -> Result<()> {
        // Home works over QMP even when the guest daemon is still starting.
        if let Some(client) = &self.vphoned {
            let mapped = match key {
                "power" | "lock" => Some("lock"),
                "volume_up" => Some("volume_up"),
                "volume_down" => Some("volume_down"),
                _ => None,
            };
            if let Some(btn) = mapped {
                if client.button(btn).is_ok() {
                    return Ok(());
                }
            }
        }
        if key == "home" {
            self.command(
                "input-send-event",
                json!({"events": [{"type": "btn", "data": {"button": "middle", "down": true}}]}),
            )?;
            thread::sleep(Duration::from_millis(90));
            self.command(
                "input-send-event",
                json!({"events": [{"type": "btn", "data": {"button": "middle", "down": false}}]}),
            )?;
            return Ok(());
        }
        let qcode = match key {
            "enter" => "ret",
            "backspace" => "backspace",
            "power" | "lock" => "power",
            _ => bail!("unsupported vphone key: {key}"),
        };
        self.command(
            "send-key",
            json!({"keys": [{"type": "qcode", "data": qcode}]}),
        )?;
        Ok(())
    }
}
