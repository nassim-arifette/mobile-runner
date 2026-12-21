//! One persistent, bounded stdio transport for local Linux and WSL2 backends.
use crate::proc::{self, OwnedChild};
use anyhow::{bail, ensure, Context, Result};
use serde_json::{json, Value};
use std::{
    collections::{HashMap, VecDeque},
    io::{BufRead, BufReader, Read, Write},
    path::Path,
    process::{ChildStdin, Command, Stdio},
    sync::{
        atomic::{AtomicBool, AtomicU64, Ordering},
        mpsc::{self, SyncSender},
        Arc, Mutex, PoisonError,
    },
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

const MAX_TIMED_OUT_IDS: usize = 256;

#[derive(Default)]
struct Pending {
    inflight: HashMap<u64, SyncSender<Result<Value>>>,
    timed_out: VecDeque<u64>,
}

impl Pending {
    fn record_timeout(&mut self, id: u64) {
        self.inflight.remove(&id);
        if self.timed_out.len() >= MAX_TIMED_OUT_IDS {
            self.timed_out.pop_front();
        }
        self.timed_out.push_back(id);
    }

    fn take_timed_out(&mut self, id: u64) -> bool {
        if let Some(pos) = self.timed_out.iter().position(|&x| x == id) {
            self.timed_out.remove(pos);
            true
        } else {
            false
        }
    }
}

fn parse_frame(bytes: &[u8]) -> Result<Value> {
    ensure!(
        bytes.len() <= proc::LIMIT,
        "local simulator response exceeds 32 MiB"
    );
    ensure!(
        bytes.last() == Some(&b'\n'),
        "local simulator disconnected mid-frame"
    );
    let frame: Value = serde_json::from_slice(bytes).context("invalid local RPC frame")?;
    ensure!(
        frame["jsonrpc"] == "2.0",
        "invalid local simulator JSON-RPC version"
    );
    Ok(frame)
}

#[cfg(test)]
struct Request {
    bytes: Vec<u8>,
    id: Option<u64>,
}

#[cfg(test)]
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
        let mut frame = parse_frame(&bytes)?;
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

fn pump_responses(mut output: impl BufRead, pending: &Mutex<Pending>, dead: &AtomicBool) {
    let mut bytes = Vec::new();
    let fail_reason = loop {
        bytes.clear();
        match output
            .by_ref()
            .take(proc::LIMIT as u64 + 1)
            .read_until(b'\n', &mut bytes)
        {
            Ok(0) => break "local simulator disconnected".to_owned(),
            Ok(_) => {}
            Err(e) => break format!("local simulator read error: {e}"),
        }
        let mut frame = match parse_frame(&bytes) {
            Ok(f) => f,
            Err(e) => break format!("{e:#}"),
        };
        if frame.get("id").is_none()
            && frame["method"]
                .as_str()
                .is_some_and(|s| s.starts_with("notifications/"))
        {
            continue;
        }
        let Some(id) = frame["id"].as_u64() else {
            break "unexpected local simulator response id".to_owned();
        };
        let reply = if let Some(err) = frame.get("error") {
            Err(anyhow::anyhow!(
                "local simulator RPC error: {}",
                diagnostic(&err["message"])
            ))
        } else if frame["result"].is_object() {
            Ok(frame["result"].take())
        } else {
            Err(anyhow::anyhow!("invalid local simulator response"))
        };
        let sender = {
            let mut p = pending.lock().unwrap_or_else(PoisonError::into_inner);
            if let Some(tx) = p.inflight.remove(&id) {
                Some(tx)
            } else if p.take_timed_out(id) {
                None
            } else {
                break format!("unexpected local simulator response id {id}");
            }
        };
        if let Some(tx) = sender {
            let _ = tx.send(reply);
        }
    };
    dead.store(true, Ordering::Release);
    let mut p = pending.lock().unwrap_or_else(PoisonError::into_inner);
    for (_, tx) in p.inflight.drain() {
        let _ = tx.send(Err(anyhow::anyhow!("{fail_reason}")));
    }
}

pub fn diagnostic(text: &Value) -> String {
    text.as_str()
        .unwrap_or("missing error details")
        .chars()
        .take(1024)
        .collect()
}

struct RpcInner {
    child: Mutex<OwnedChild>,
    stdin: Mutex<Option<ChildStdin>>,
    pending: Mutex<Pending>,
    dead: AtomicBool,
    sequence: AtomicU64,
}

/// Concurrent, ID-routed JSON-RPC 2.0 client over a single local bridge process.
/// Multiple phones can share one `Rpc` concurrently without serializing calls.
pub struct Rpc {
    inner: Arc<RpcInner>,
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
        let input = child.child.stdin.take().context("local simulator stdin")?;
        let output = BufReader::new(child.child.stdout.take().context("local simulator stdout")?);
        let inner = Arc::new(RpcInner {
            child: Mutex::new(child),
            stdin: Mutex::new(Some(input)),
            pending: Mutex::new(Pending::default()),
            dead: AtomicBool::new(false),
            sequence: AtomicU64::new(0),
        });
        let reader_inner = inner.clone();
        thread::Builder::new()
            .name("simulator-rpc".into())
            .spawn(move || {
                pump_responses(output, &reader_inner.pending, &reader_inner.dead);
                reader_inner
                    .stdin
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .take();
                let _ = reader_inner
                    .child
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .child
                    .kill();
            })?;
        Ok(Self { inner })
    }

    pub fn is_dead(&self) -> bool {
        self.inner.dead.load(Ordering::Acquire)
    }

    fn kill_bridge(&self) {
        self.inner.dead.store(true, Ordering::Release);
        self.inner
            .stdin
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .take();
        let _ = self
            .inner
            .child
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .child
            .kill();
    }

    pub fn request(&self, method: &str, params: Value, timeout: Duration) -> Result<Value> {
        ensure!(
            !self.is_dead(),
            "local simulator disconnected, start a new session"
        );
        let mut frame = json!({"jsonrpc":"2.0","method":method,"params":params});
        let id = if method.starts_with("notifications/") {
            None
        } else {
            let seq = self.inner.sequence.fetch_add(1, Ordering::AcqRel) + 1;
            frame["id"] = json!(seq);
            Some(seq)
        };
        let mut bytes = serde_json::to_vec(&frame)?;
        ensure!(
            bytes.len() < MAX_REQUEST,
            "local simulator request exceeds 128 KiB"
        );
        bytes.push(b'\n');

        let rx = if let Some(seq) = id {
            let (tx, rx) = mpsc::sync_channel(1);
            let mut pending = self
                .inner
                .pending
                .lock()
                .unwrap_or_else(PoisonError::into_inner);
            ensure!(
                !self.is_dead(),
                "local simulator disconnected, start a new session"
            );
            pending.inflight.insert(seq, tx);
            Some(rx)
        } else {
            None
        };

        let write_result = {
            let mut stdin = self
                .inner
                .stdin
                .lock()
                .unwrap_or_else(PoisonError::into_inner);
            match stdin.as_mut() {
                Some(w) => w.write_all(&bytes).and_then(|()| w.flush()),
                None => Err(std::io::Error::new(
                    std::io::ErrorKind::BrokenPipe,
                    "local simulator stdin closed",
                )),
            }
        };
        if let Err(err) = write_result {
            if let Some(seq) = id {
                self.inner
                    .pending
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .inflight
                    .remove(&seq);
            }
            self.kill_bridge();
            return Err(err).context("sending local simulator RPC request");
        }

        let Some(rx) = rx else {
            return Ok(Value::Null);
        };
        match rx.recv_timeout(timeout) {
            Ok(reply) => reply,
            Err(mpsc::RecvTimeoutError::Timeout) => {
                // A gesture or install may already have run. Never re-send it,
                // and track its ID so a late reply is discarded cleanly without
                // disrupting concurrent phones sharing this bridge.
                if let Some(seq) = id {
                    self.inner
                        .pending
                        .lock()
                        .unwrap_or_else(PoisonError::into_inner)
                        .record_timeout(seq);
                }
                bail!("local RPC deadline exceeded")
            }
            Err(mpsc::RecvTimeoutError::Disconnected) => {
                bail!("local RPC worker disconnected")
            }
        }
    }
}

impl Drop for Rpc {
    fn drop(&mut self) {
        // EOF lets the server release its leases. OwnedChild reaps it if stuck.
        self.inner.dead.store(true, Ordering::Release);
        self.inner
            .stdin
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .take();
        let _ = self
            .inner
            .child
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .child
            .wait_timeout(Duration::from_millis(750));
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

    #[test]
    fn pump_routes_out_of_order_replies_and_ignores_late_timeouts() -> Result<()> {
        let pending = Mutex::new(Pending::default());
        let dead = AtomicBool::new(false);
        let (tx1, rx1) = mpsc::sync_channel(1);
        let (tx2, rx2) = mpsc::sync_channel(1);
        let (tx3, rx3) = mpsc::sync_channel(1);
        {
            let mut p = pending.lock().unwrap();
            p.inflight.insert(1, tx1);
            p.inflight.insert(2, tx2);
            p.inflight.insert(3, tx3);
            // Simulate request 2 timing out before its late response arrives.
            p.record_timeout(2);
        }
        let wire = concat!(
            "{\"jsonrpc\":\"2.0\",\"method\":\"notifications/progress\",\"params\":{}}\n",
            "{\"jsonrpc\":\"2.0\",\"id\":3,\"result\":{\"phone\":\"mr-b\"}}\n",
            "{\"jsonrpc\":\"2.0\",\"id\":2,\"result\":{\"late\":true}}\n",
            "{\"jsonrpc\":\"2.0\",\"id\":1,\"result\":{\"phone\":\"mr-a\"}}\n",
        );
        pump_responses(wire.as_bytes(), &pending, &dead);
        assert!(dead.load(Ordering::Acquire));
        assert_eq!(rx3.recv()??["phone"], "mr-b");
        assert_eq!(rx1.recv()??["phone"], "mr-a");
        assert!(rx2.try_recv().is_err());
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
