//! One persistent, bounded stdio transport for local Linux and WSL2 backends.
use crate::proc::{self, OwnedChild};
use anyhow::{bail, ensure, Context, Result};
use serde_json::{json, Value};
use std::{
    io::{BufRead, BufReader, Read, Write},
    path::Path,
    process::{Command, Stdio},
    sync::mpsc::{self, Receiver, SyncSender},
    thread,
    time::Duration,
};
use wait_timeout::ChildExt;

const MAX_REQUEST: usize = 128 * 1024;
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
fn translate_drive_path(root: &str, path: &str) -> Option<String> {
    let bytes = path.as_bytes();
    if bytes.len() < 2 || bytes[1] != b':' || !bytes[0].is_ascii_alphabetic() {
        return None;
    }
    let drive = (bytes[0] as char).to_ascii_lowercase();
    let rest = path[2..].replace('\\', "/");
    let rest = rest.trim_start_matches('/');
    let root = root.trim_end_matches('/');
    let out = if rest.is_empty() {
        format!("{root}/{drive}")
    } else {
        format!("{root}/{drive}/{rest}")
    };
    (!out.contains(char::is_control)).then_some(out)
}

#[cfg(windows)]
fn cached_wsl_mount_root(distro: Option<&str>) -> Option<String> {
    use std::collections::HashMap;
    use std::sync::{LazyLock, Mutex};
    static CACHE: LazyLock<Mutex<HashMap<Option<String>, String>>> =
        LazyLock::new(Default::default);
    let key = distro.map(str::to_owned);
    if let Some(root) = CACHE.lock().unwrap_or_else(|e| e.into_inner()).get(&key) {
        return Some(root.clone());
    }
    let mut cmd = wsl(distro).ok()?;
    cmd.args(["wslpath", "-a", "-u", "--", r"C:\"]);
    let raw = String::from_utf8(proc::output(&mut cmd, Duration::from_secs(20)).ok()?).ok()?;
    let trimmed = raw.trim_end_matches(['\r', '\n', '/']);
    let root = trimmed.strip_suffix("/c").or_else(|| trimmed.strip_suffix("/C"))?;
    if !root.starts_with('/') || root.contains(char::is_control) {
        return None;
    }
    let root = root.to_owned();
    CACHE
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .insert(key, root.clone());
    Some(root)
}

pub fn app_path(path: &Path, _distro: Option<&str>) -> Result<String> {
    let path = path.canonicalize()?;
    let path = path.to_str().context("app path must be UTF-8")?;
    #[cfg(windows)]
    {
        let path = path.strip_prefix(r"\\?\").unwrap_or(path);
        ensure!(
            path.as_bytes().get(1) == Some(&b':'),
            "use an app on a local Windows drive"
        );
        if let Some(root) = cached_wsl_mount_root(_distro) {
            if let Some(linux) = translate_drive_path(&root, path) {
                return Ok(linux);
            }
        }
        let mut cmd = wsl(_distro)?;
        cmd.args(["wslpath", "-a", "-u", "--", path]);
        let output = String::from_utf8(proc::output(&mut cmd, Duration::from_secs(20))?)?;
        let linux = output.trim_end_matches(['\r', '\n']);
        ensure!(
            linux.starts_with('/') && !linux.contains(char::is_control),
            "invalid wslpath response"
        );
        Ok(linux.to_owned())
    }
    #[cfg(not(windows))]
    Ok(path.to_owned())
}

// Each worker has at most one outstanding request. Both writing stdin and
// reading stdout can block, so keep both on the same deadline-bound worker.
struct Request {
    bytes: Vec<u8>,
    id: Option<u64>,
}

fn exchange(input: &mut impl Write, output: &mut impl BufRead, req: Request) -> Result<Value> {
    input.write_all(&req.bytes)?;
    input.flush()?;
    let Some(id) = req.id else {
        return Ok(Value::Null);
    };
    let mut bytes = Vec::new();
    for _ in 0..64 {
        bytes.clear();
        output
            .by_ref()
            .take(proc::LIMIT as u64 + 1)
            .read_until(b'\n', &mut bytes)?;
        ensure!(
            bytes.len() <= proc::LIMIT,
            "local simulator response exceeds 32 MiB"
        );
        ensure!(
            bytes.last() == Some(&b'\n'),
            "local simulator disconnected during request {id}"
        );
        let mut frame: Value = serde_json::from_slice(&bytes).context("invalid local RPC frame")?;
        ensure!(
            frame["jsonrpc"] == "2.0",
            "invalid local simulator JSON-RPC version"
        );
        if frame.get("id").is_none()
            && frame["method"]
                .as_str()
                .is_some_and(|s| s.starts_with("notifications/"))
        {
            continue;
        }
        ensure!(frame["id"] == id, "unexpected local simulator response id");
        if let Some(err) = frame.get("error") {
            bail!("local simulator RPC error: {}", diagnostic(&err["message"]));
        }
        ensure!(
            frame["result"].is_object(),
            "invalid local simulator response"
        );
        return Ok(frame["result"].take());
    }
    bail!("excessive local simulator notifications")
}

pub fn diagnostic(text: &Value) -> String {
    text.as_str()
        .unwrap_or("missing error details")
        .chars()
        .take(1024)
        .collect()
}

pub struct Rpc {
    child: OwnedChild,
    send: Option<SyncSender<Request>>,
    receive: Receiver<Result<Value>>,
    sequence: u64,
}

impl Rpc {
    pub fn spawn(mut command: Command) -> Result<Self> {
        let mut child = OwnedChild::from_child(
            command
                .stdin(Stdio::piped())
                .stdout(Stdio::piped())
                .stderr(Stdio::inherit())
                .spawn()
                .context("starting simulator bridge")?,
        );
        let mut input = child.child.stdin.take().context("local simulator stdin")?;
        let mut output = BufReader::new(child.child.stdout.take().context("local simulator stdout")?);
        let (send, requests) = mpsc::sync_channel(1);
        let (replies, receive) = mpsc::sync_channel(1);
        thread::Builder::new()
            .name("simulator-rpc".into())
            .spawn(move || {
                for req in requests {
                    let reply = exchange(&mut input, &mut output, req);
                    let failed = reply.is_err();
                    if replies.send(reply).is_err() || failed {
                        break;
                    }
                }
            })?;
        Ok(Self {
            child,
            send: Some(send),
            receive,
            sequence: 0,
        })
    }
    pub fn request(&mut self, method: &str, params: Value, timeout: Duration) -> Result<Value> {
        let send = self
            .send
            .as_ref()
            .context("local simulator disconnected, start a new session")?;
        let mut frame = json!({"jsonrpc":"2.0","method":method,"params":params});
        let id = if method.starts_with("notifications/") {
            None
        } else {
            self.sequence += 1;
            frame["id"] = json!(self.sequence);
            Some(self.sequence)
        };
        let mut bytes = serde_json::to_vec(&frame)?;
        ensure!(
            bytes.len() < MAX_REQUEST,
            "local simulator request exceeds 128 KiB"
        );
        bytes.push(b'\n');
        send.try_send(Request { bytes, id })
            .map_err(|_| anyhow::anyhow!("local RPC worker disconnected"))?;
        let result = self
            .receive
            .recv_timeout(timeout)
            .context("local RPC deadline exceeded or disconnected")
            .and_then(|r| r);
        if result.is_err() {
            // A gesture or install may already have run. Never re-send it, or
            // let a late response belong to the next command on this session.
            self.send.take();
            let _ = self.child.child.kill();
        }
        result
    }
}
impl Drop for Rpc {
    fn drop(&mut self) {
        // EOF lets the server release its leases. OwnedChild reaps it if stuck.
        self.send.take();
        let _ = self.child.child.wait_timeout(Duration::from_millis(750));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn one_write_per_exchange_even_with_unrelated_or_partial_frames() -> Result<()> {
        let packet = || Request {
            bytes: b"gesture\n".to_vec(),
            id: Some(3),
        };
        let mut output = Vec::new();
        let frames = concat!(
            "{\"jsonrpc\":\"2.0\",\"method\":\"notifications/progress\"}\n",
            "{\"jsonrpc\":\"2.0\",\"id\":3,\"result\":{\"ok\":true}}\r\n",
        );
        assert_eq!(
            exchange(&mut output, &mut frames.as_bytes(), packet())?["ok"],
            true
        );
        assert_eq!(output, b"gesture\n");
        for invalid in [
            "{\"jsonrpc\":\"2.0\",\"id\":2,\"result\":{}}\n",
            "{\"jsonrpc\":\"2.0\",\"id\":3,\"result\":{}}",
            "{\"jsonrpc\":\"2.0\",\"id\":3,\"error\":{\"message\":\"failed\"}}\n",
            "",
        ] {
            output.clear();
            assert!(exchange(&mut output, &mut invalid.as_bytes(), packet()).is_err());
            assert_eq!(output, b"gesture\n");
        }
        Ok(())
    }

    #[cfg(windows)]
    #[test]
    fn translate_windows_drive_path_fast() {
        assert_eq!(
            translate_drive_path("/mnt", r"C:\Users\alice\App.ipa").as_deref(),
            Some("/mnt/c/Users/alice/App.ipa")
        );
        assert_eq!(
            translate_drive_path("/mnt/", r"D:\").as_deref(),
            Some("/mnt/d")
        );
        assert_eq!(translate_drive_path("/mnt", r"\\server\share\a.ipa"), None);
    }
}
