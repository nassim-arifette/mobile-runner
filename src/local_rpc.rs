//! One persistent, bounded stdio transport for local Linux and WSL2 backends.
use crate::proc::{self, OwnedChild};
use anyhow::{bail, ensure, Context, Result};
use serde_json::{json, Value};
use std::{
    io::BufReader,
    path::Path,
    process::{Command, Stdio},
    sync::{
        atomic::{AtomicU64, Ordering},
        mpsc::{self, SyncSender},
        Arc, Mutex, Weak,
    },
    thread,
    time::{Duration, Instant},
};
use wait_timeout::ChildExt;

mod router;
use router::{Packet, Router, MAX_IN_FLIGHT};

const MAX_REQUEST: usize = 128 * 1024;

/// No answer in time. The request may still take effect.
#[derive(Debug)]
pub(crate) struct Unanswered;

impl std::fmt::Display for Unanswered {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("local RPC deadline exceeded or disconnected")
    }
}

impl std::error::Error for Unanswered {}

/// Ctrl-C in a terminal goes to all processes of its foreground group. Give
/// the simulator server a group of its own. It must outlive that moment to
/// stop the devices, which run apart from it and would stay on.
fn survive_ctrl_c(command: &mut Command) {
    #[cfg(unix)]
    std::os::unix::process::CommandExt::process_group(command, 0);
    #[cfg(windows)]
    std::os::windows::process::CommandExt::creation_flags(
        command,
        windows_sys::Win32::System::Threading::CREATE_NEW_PROCESS_GROUP,
    );
}

#[cfg(windows)]
pub fn wsl(distro: Option<&str>) -> Result<Command> {
    let mut cmd = Command::new("wsl.exe");
    if let Some(distro) = distro {
        ensure!(
            !distro.trim().is_empty()
                && !distro.starts_with('-')
                && !distro.contains(char::is_control),
            "invalid WSL distribution name"
        );
        cmd.arg("--distribution").arg(distro);
    }
    cmd.arg("--exec");
    Ok(cmd)
}

#[cfg(windows)]
fn drive_path(path: &str) -> Option<(char, String)> {
    let &[drive, b':', b'\\' | b'/', ..] = path.as_bytes() else {
        return None;
    };
    if !drive.is_ascii_alphabetic() || path.contains(char::is_control) {
        return None;
    }
    Some((
        char::from(drive.to_ascii_lowercase()),
        path[2..].replace('\\', "/"),
    ))
}

#[cfg(windows)]
fn translate_drive_path(distro: Option<&str>, path: &str) -> Result<String> {
    use std::collections::HashMap;
    use std::sync::{LazyLock, Mutex};
    type Mounts = HashMap<(Option<String>, char), String>;
    static MOUNTS: LazyLock<Mutex<Mounts>> = LazyLock::new(Default::default);
    let (drive, suffix) = drive_path(path).context("use an app on a local Windows drive")?;
    let key = (distro.map(str::to_owned), drive);
    if let Some(root) = MOUNTS.lock().unwrap_or_else(|e| e.into_inner()).get(&key) {
        return Ok(format!("{root}{suffix}"));
    }
    // Resolve the actual path once per drive and distribution. Cache only
    // a verified drive prefix, since WSL can have custom mount locations.
    let mut cmd = wsl(distro)?;
    cmd.args(["wslpath", "-a", "-u", "--", path]);
    let output = String::from_utf8(proc::output(&mut cmd, Duration::from_secs(20))?)?;
    let linux = output.trim_end_matches(['\r', '\n']);
    ensure!(
        linux.starts_with('/') && !linux.contains(char::is_control),
        "invalid wslpath response"
    );
    if let Some(root) = linux.strip_suffix(&suffix).filter(|r| r.starts_with('/')) {
        MOUNTS
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(key, root.to_owned());
    }
    Ok(linux.to_owned())
}

pub fn app_path(path: &Path, _distro: Option<&str>) -> Result<String> {
    let path = path.canonicalize()?;
    let path = path.to_str().context("app path must be UTF-8")?;
    #[cfg(windows)]
    {
        let path = path.strip_prefix(r"\\?\").unwrap_or(path);
        translate_drive_path(_distro, path)
    }
    #[cfg(not(windows))]
    Ok(path.to_owned())
}

pub fn diagnostic(text: &Value) -> String {
    text.as_str()
        .unwrap_or("missing error details")
        .chars()
        .take(1024)
        .collect()
}

/// A session only owns a handle. The last session closes stdin and reaps
/// the process. A weak pool entry cannot keep a WSL process running.
pub struct Rpc {
    connection: Option<Arc<Connection>>,
}

pub(crate) struct WeakRpc(Weak<Connection>);

impl WeakRpc {
    pub fn upgrade(&self) -> Option<Rpc> {
        let connection = self.0.upgrade()?;
        (!connection.router.closed()).then_some(Rpc {
            connection: Some(connection),
        })
    }

    pub fn expired(&self) -> bool {
        self.0.strong_count() == 0
    }
}

struct Connection {
    child: Mutex<OwnedChild>,
    send: Option<SyncSender<Packet>>,
    router: Arc<Router>,
    sequence: AtomicU64,
}

impl Connection {
    fn abort(&self, reason: &str) {
        self.router.close(reason);
        let mut child = self.child.lock().unwrap_or_else(|e| e.into_inner());
        let _ = child.child.kill();
    }

    fn spawn(mut command: Command) -> Result<Arc<Self>> {
        survive_ctrl_c(&mut command);
        let mut child = OwnedChild::from_child(
            command
                .stdin(Stdio::piped())
                .stdout(Stdio::piped())
                .stderr(Stdio::inherit())
                .spawn()
                .context("starting simulator bridge")?,
        );
        let mut input = child.child.stdin.take().context("local simulator stdin")?;
        let mut output = BufReader::new(
            child
                .child
                .stdout
                .take()
                .context("local simulator stdout")?,
        );
        let (send, requests) = mpsc::sync_channel(MAX_IN_FLIGHT);
        let router = Arc::new(Router::default());
        let wire = Arc::new(Self {
            child: Mutex::new(child),
            send: Some(send),
            router: router.clone(),
            sequence: AtomicU64::new(0),
        });
        // Neither worker holds the connection while blocked on a pipe.
        let writer = Arc::downgrade(&wire);
        let writes = router.clone();
        thread::Builder::new()
            .name("simulator-write".into())
            .spawn(move || {
                for packet in requests {
                    if let Err(error) = writes.write(&mut input, packet) {
                        if let Some(conn) = writer.upgrade() {
                            conn.abort(&format!("local simulator write failed: {error:#}"));
                        }
                        return;
                    }
                }
            })?;
        let reader = Arc::downgrade(&wire);
        thread::Builder::new()
            .name("simulator-read".into())
            .spawn(move || {
                let mut buf = Vec::new();
                loop {
                    if let Err(error) = router.read(&mut output, &mut buf) {
                        if let Some(conn) = reader.upgrade() {
                            conn.abort(&format!("{error:#}"));
                        }
                        return;
                    }
                    // Release an exceptional screenshot or tools listing while idle.
                    if buf.capacity() > MAX_REQUEST {
                        buf = Vec::new();
                    }
                }
            })?;
        Ok(wire)
    }

    fn submit(&self, packet: Packet, timeout: Duration) -> Result<Value> {
        let id = packet.id;
        let reply = self.router.register(&packet)?;
        if self
            .send
            .as_ref()
            .expect("active connection")
            .try_send(packet)
            .is_err()
        {
            self.router.abandon(id);
            bail!("local simulator write queue full or disconnected");
        }
        match reply.recv_timeout(timeout) {
            Ok(reply) => reply,
            Err(_) => {
                if !self.router.abandon(id) {
                    self.abort("local simulator pipe stalled or too many unanswered calls");
                }
                Err(Unanswered.into())
            }
        }
    }
}

impl Drop for Connection {
    fn drop(&mut self) {
        // EOF lets the server release its leases. OwnedChild reaps it if stuck.
        self.send.take();
        let child = self.child.get_mut().unwrap_or_else(|e| e.into_inner());
        let _ = child.child.wait_timeout(Duration::from_millis(750));
    }
}

impl Rpc {
    pub fn spawn(command: Command) -> Result<Self> {
        Ok(Self {
            connection: Some(Connection::spawn(command)?),
        })
    }

    /// Another handle to the same server. A failed request invalidates only
    /// the handle it was made with.
    pub(crate) fn second_handle(&self) -> Option<Self> {
        self.downgrade()?.upgrade()
    }

    #[cfg(all(test, target_os = "linux"))]
    pub(crate) fn child_id(&self) -> Result<u32> {
        let wire = self
            .connection
            .as_ref()
            .context("missing local simulator")?;
        Ok(wire
            .child
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .child
            .id())
    }

    pub(crate) fn downgrade(&self) -> Option<WeakRpc> {
        self.connection
            .as_ref()
            .map(|conn| WeakRpc(Arc::downgrade(conn)))
    }

    pub(crate) fn disconnected(&self) -> bool {
        self.connection
            .as_ref()
            .is_none_or(|conn| conn.router.closed())
    }

    /// A failed exchange invalidates this session. A late reply cannot be
    /// delivered to another device. Only explicit cleanup may reconnect.
    pub fn request(&mut self, method: &str, params: Value, timeout: Duration) -> Result<Value> {
        let conn = self
            .connection
            .as_ref()
            .context("local simulator disconnected, start a new session")?;
        let deadline = Instant::now()
            .checked_add(timeout)
            .context("invalid local RPC deadline")?;
        let id = conn
            .sequence
            .try_update(Ordering::Relaxed, Ordering::Relaxed, |n| n.checked_add(1))
            .map_err(|_| anyhow::anyhow!("local RPC sequence exhausted"))?
            + 1;
        let notification = method.starts_with("notifications/");
        let mut frame = json!({"jsonrpc":"2.0","method":method,"params":params});
        if !notification {
            frame["id"] = json!(id);
        }
        let mut bytes = serde_json::to_vec(&frame)?;
        ensure!(
            bytes.len() < MAX_REQUEST,
            "local simulator request exceeds 128 KiB"
        );
        bytes.push(b'\n');
        let packet = Packet {
            id,
            bytes,
            notification,
            deadline,
        };
        let result = conn.submit(packet, deadline.saturating_duration_since(Instant::now()));
        if result.is_err() {
            self.connection.take();
        }
        result
    }
}

#[cfg(all(test, windows))]
mod tests {
    use super::*;
    #[test]
    fn translate_windows_drive_path_fast() {
        assert_eq!(
            drive_path(r"C:\Users\alice\東京\App.ipa"),
            Some(('c', "/Users/alice/東京/App.ipa".into()))
        );
        assert_eq!(drive_path(r"D:\"), Some(('d', "/".into())));
        assert_eq!(drive_path(r"\\server\share\a.ipa"), None);
        assert_eq!(drive_path(r"D:relative.ipa"), None);
        assert_eq!(drive_path("C:\\bad\nname.ipa"), None);
    }
}
