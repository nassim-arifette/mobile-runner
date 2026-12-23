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
        let mut output = BufReader::new(
            child
                .child
                .stdout
                .take()
                .context("local simulator stdout")?,
        );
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
    /// A failed exchange invalidates this channel. Only separate cleanup
    /// operations may open a replacement. Never replay the original request.
    pub(crate) fn disconnected(&self) -> bool {
        self.send.is_none()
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
        if send.try_send(Request { bytes, id }).is_err() {
            self.send.take();
            bail!("local RPC worker disconnected");
        }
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
            drive_path(r"C:\Users\alice\東京\App.ipa"),
            Some(('c', "/Users/alice/東京/App.ipa".into()))
        );
        assert_eq!(drive_path(r"D:\"), Some(('d', "/".into())));
        assert_eq!(drive_path(r"\\server\share\a.ipa"), None);
        assert_eq!(drive_path(r"D:relative.ipa"), None);
        assert_eq!(drive_path("C:\\bad\nname.ipa"), None);
    }
}
