//! Studio preference storage, request validation and cross-process locking.

use super::TEXT;
use crate::proc::read_limited;
use anyhow::{Context, Result};
use serde_json::{json, Map, Value};
use std::{
    io::{ErrorKind, Read, Write},
    path::{Path, PathBuf},
    sync::{
        atomic::{AtomicU8, AtomicUsize, Ordering},
        mpsc, Arc, Mutex, MutexGuard, PoisonError,
    },
    thread,
    time::{Duration, Instant},
};
use tiny_http::Method;

/// Largest preferences document accepted by `PUT /prefs`.
pub(super) const PREFS_MAX: usize = 64 * 1024;
/// Serializes access to the preferences file within this process, also where
/// the file system cannot lock files. Writers cannot interleave, and on
/// Windows a reader never holds the file open while it is being replaced.
/// Held only to read, merge and replace, never while a request waits for
/// another process.
static PREFS_LOCK: Mutex<()> = Mutex::new(());
/// How long a `/prefs` request waits for `<store>.lock`, which other Studio
/// processes, and the other requests of this one, hold to read, merge and
/// replace a small file. A longer wait means a stalled process (suspended,
/// or a slow disk), and the request must not hold one of the `HTTP_WORKERS`
/// for it.
const PREFS_WAIT: Duration = Duration::from_secs(2);
/// The `503` reply of a `PUT` or `PATCH` that waited `PREFS_WAIT`.
const PREFS_BUSY: &str = "preferences are busy, retry";
/// Most lock waits that gave up and still hang. Such a wait keeps its
/// thread until the other process releases the lock, so a process that
/// never does could otherwise pile up threads, one per request. Past this,
/// requests are busy at once. Waits of this process's own requests, at most
/// one per HTTP worker, are not counted until they give up.
const PREFS_STALLED_MAX: usize = 8;
/// Lock waits that gave up and still hang, see `lock_within`.
static PREFS_STALLED: AtomicUsize = AtomicUsize::new(0);

/// Handles `/prefs`, where Studio keeps device display names and UI settings.
/// GET returns the stored object, or `{}` when it is missing or unusable.
/// PUT (or POST) replaces it with one JSON object of at most 64 KiB.
/// PATCH merges one JSON object into it, see `merge_prefs`.
///
/// Every size limit applies to the compact serialization that GET returns,
/// so a stored document never reads back larger than 64 KiB. A request body
/// must also be at most 64 KiB as sent.
///
/// An update that holds the session `token` in a key or a string value, so
/// also one that holds the Studio URL, is refused: the store never holds it.
pub(super) fn prefs_response(
    method: &Method,
    body: impl Read,
    path: &Path,
    token: &str,
) -> (u16, &'static str, Vec<u8>) {
    match method {
        Method::Get => (
            200,
            "application/json",
            serde_json::to_vec(&load_prefs(path)).unwrap(),
        ),
        Method::Put | Method::Post => {
            match read_prefs(body, token).and_then(|prefs| compact(&prefs)) {
                Err(e) => (400, TEXT, format!("{e:#}").into_bytes()),
                Ok(bytes) => store_prefs(path, &bytes),
            }
        }
        Method::Patch => match read_prefs(body, token) {
            Err(e) => (400, TEXT, format!("{e:#}").into_bytes()),
            Ok(update) => patch_prefs(path, update),
        },
        _ => (405, TEXT, b"Use GET, PUT or PATCH for /prefs".to_vec()),
    }
}

/// A run this long of the token is as good as the token: a Studio URL cut to
/// a 60-character device name still holds 36 of its 48 characters.
const TOKEN_PIECE: usize = 16;

/// Whether a key or a string anywhere in `value` contains `token`, or any
/// `TOKEN_PIECE` characters of it, in any letter case.
fn holds_token(value: &Value, token: &str) -> bool {
    let token = token.to_ascii_lowercase();
    let pieces: Vec<&str> = if token.is_ascii() && token.len() > TOKEN_PIECE {
        (0..=token.len() - TOKEN_PIECE)
            .map(|i| &token[i..i + TOKEN_PIECE])
            .collect()
    } else {
        vec![token.as_str()]
    };
    let has = |text: &str| {
        let text = text.to_ascii_lowercase();
        !token.is_empty() && pieces.iter().any(|piece| text.contains(piece))
    };
    let mut pending = vec![value];
    while let Some(value) = pending.pop() {
        match value {
            Value::String(text) if has(text) => return true,
            Value::Array(items) => pending.extend(items),
            Value::Object(fields) => {
                for (key, value) in fields {
                    if has(key) {
                        return true;
                    }
                    pending.push(value);
                }
            }
            _ => {}
        }
    }
    false
}

/// Merges a checked update into the store under one hold of the lock, so
/// concurrent tabs never drop each other's keys. Replies with the merged
/// object, which is at most 64 KiB like any stored document.
fn patch_prefs(path: &Path, update: Map<String, Value>) -> (u16, &'static str, Vec<u8>) {
    let Ok(_lock) = lock_store(path, false) else {
        return (503, TEXT, PREFS_BUSY.as_bytes().to_vec());
    };
    // Only a missing or unusable store reads as `{}`. A store that cannot be
    // read now is kept rather than replaced by the update alone.
    let mut prefs = match read_store(path) {
        Ok(prefs) => prefs,
        Err(e) => {
            let e = e.context("could not read the current preferences");
            let message = format!("could not save Studio preferences: {e:#}");
            return (500, TEXT, message.into_bytes());
        }
    };
    merge_prefs(&mut prefs, update);
    let prefs = Value::Object(prefs);
    let bytes = serde_json::to_vec(&prefs).unwrap();
    if bytes.len() > PREFS_MAX {
        let message = format!("merged preferences exceed {} KiB", PREFS_MAX / 1024);
        return (400, TEXT, message.into_bytes());
    }
    match write_store(path, &bytes) {
        Ok(()) => {
            let reply = json!({"ok": true, "prefs": prefs});
            (200, "application/json", serde_json::to_vec(&reply).unwrap())
        }
        Err(e) => (
            500,
            TEXT,
            format!("could not save Studio preferences: {e:#}").into_bytes(),
        ),
    }
}

/// Merges `update` into `prefs`. A null deletes the key. An object merges
/// into the object stored under its key, or into `{}` when that value is not
/// an object, and a null inside it deletes that nested key. Every other value,
/// and anything nested deeper, replaces the stored value as a whole.
fn merge_prefs(prefs: &mut Map<String, Value>, update: Map<String, Value>) {
    for (key, value) in update {
        match value {
            Value::Null => {
                prefs.remove(&key);
            }
            Value::Object(fields) => {
                let slot = prefs.entry(key).or_insert(Value::Null);
                if !slot.is_object() {
                    *slot = Value::Object(Map::new());
                }
                let nested = slot.as_object_mut().unwrap();
                for (name, value) in fields {
                    if value.is_null() {
                        nested.remove(&name);
                    } else {
                        nested.insert(name, value);
                    }
                }
            }
            value => {
                prefs.insert(key, value);
            }
        }
    }
}

/// Parse and validate the update once, before acquiring the store lock.
fn read_prefs(body: impl Read, token: &str) -> Result<Map<String, Value>> {
    let bytes = read_limited(body, PREFS_MAX).map_err(|e| {
        if e.is::<std::io::Error>() {
            e.context("could not read preferences")
        } else {
            anyhow::anyhow!("preferences exceed {} KiB", PREFS_MAX / 1024)
        }
    })?;
    let value: Value = serde_json::from_slice(&bytes).context("preferences must be valid JSON")?;
    match value {
        Value::Object(_) if holds_token(&value, token) => {
            anyhow::bail!("preferences must not contain the session token")
        }
        Value::Object(update) => Ok(update),
        _ => anyhow::bail!("preferences must be a JSON object"),
    }
}

/// The checked document as GET returns it: compact, keys sorted, numbers as
/// serde_json writes them. `1e15` is written `1000000000000000.0`, so this
/// can be larger than the request.
fn compact(prefs: &Map<String, Value>) -> Result<Vec<u8>> {
    let bytes = serde_json::to_vec(prefs)?;
    anyhow::ensure!(
        bytes.len() <= PREFS_MAX,
        "preferences exceed {} KiB",
        PREFS_MAX / 1024
    );
    Ok(bytes)
}

/// `<store>.lock`, next to the store. Never deleted, so every process locks
/// the same file.
fn lock_path(path: &Path) -> PathBuf {
    let mut name = path.file_name().unwrap_or_default().to_owned();
    name.push(".lock");
    path.with_file_name(name)
}

/// The store was locked for longer than `PREFS_WAIT`.
#[derive(Debug)]
struct Busy;

/// The locks of one access to the store, released when it is dropped.
struct StoreLock {
    /// `<store>.lock`, locked. `None` where the file system cannot lock
    /// files: then only `PREFS_LOCK` applies, as before Studio locked it.
    _file: Option<std::fs::File>,
    _process: MutexGuard<'static, ()>,
}

/// Locks the store for every Studio process that shares the home, through
/// `<store>.lock`, then for this process: shared to read, exclusive to read,
/// merge and replace, so concurrent processes never drop each other's keys.
/// Waits at most `PREFS_WAIT` for the file. The file comes first: each
/// request of this process opens it on its own, so the file lock orders
/// them as well, in the order the system grants it, and `PREFS_LOCK` is
/// never held while a stalled process is waited for.
fn lock_store(path: &Path, shared: bool) -> Result<StoreLock, Busy> {
    let file = match open_lock(path) {
        Some(file) => lock_within(Instant::now() + PREFS_WAIT, &PREFS_STALLED, move || {
            let locked = if shared {
                file.lock_shared()
            } else {
                file.lock()
            };
            locked.map(|()| file)
        })?,
        None => None,
    };
    Ok(StoreLock {
        _file: file,
        _process: PREFS_LOCK.lock().unwrap_or_else(PoisonError::into_inner),
    })
}

/// Opens `<store>.lock`, and its directory, creating them. `None` when that
/// fails: the write that follows reports the actual problem.
fn open_lock(path: &Path) -> Option<std::fs::File> {
    std::fs::create_dir_all(path.parent()?).ok()?;
    std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(lock_path(path))
        .ok()
}

/// Runs `lock`, which waits until it holds a file lock, on its own thread,
/// and waits for it until `deadline`. Returns what `lock` returns once it
/// holds the lock, or `Busy` past the deadline: the thread then drops the
/// file, which releases the lock, as soon as it gets it. A failure means
/// that the file system cannot lock files, as with `ENOLCK` on NFS without
/// a lock daemon, or a network or virtual file system that rejects `flock`
/// or `LockFileEx`: `Ok(None)`, and the process lock alone applies, as
/// before Studio locked the file. `stalled` counts the waits that gave up
/// and whose thread still hangs; with `PREFS_STALLED_MAX` of them, the
/// answer is `Busy` at once and no thread is started.
fn lock_within<T: Send + 'static>(
    deadline: Instant,
    stalled: &'static AtomicUsize,
    lock: impl FnOnce() -> std::io::Result<T> + Send + 'static,
) -> Result<Option<T>, Busy> {
    // Whoever comes second, the thread that ends or the request that gives
    // up, sees the other's mark, so a wait is counted exactly while it hangs
    // after its request gave up.
    const WAITING: u8 = 0;
    const GAVE_UP: u8 = 1;
    const ENDED: u8 = 2;
    if stalled.load(Ordering::SeqCst) >= PREFS_STALLED_MAX {
        return Err(Busy);
    }
    let state = Arc::new(AtomicU8::new(WAITING));
    let (sender, locked) = mpsc::channel();
    let spawned = thread::Builder::new().name("prefs-lock".into()).spawn({
        let state = Arc::clone(&state);
        move || {
            // A lock that came too late is released here, with the channel.
            drop(sender.send(lock()));
            if state.swap(ENDED, Ordering::SeqCst) == GAVE_UP {
                stalled.fetch_sub(1, Ordering::SeqCst);
            }
        }
    });
    if spawned.is_err() {
        return Ok(None);
    }
    let wait = deadline.saturating_duration_since(Instant::now());
    match locked.recv_timeout(wait) {
        Ok(Ok(held)) => Ok(Some(held)),
        Ok(Err(_)) => Ok(None),
        Err(_) => {
            stalled.fetch_add(1, Ordering::SeqCst);
            if state.swap(GAVE_UP, Ordering::SeqCst) == ENDED {
                stalled.fetch_sub(1, Ordering::SeqCst);
            }
            Err(Busy)
        }
    }
}

/// Returns the stored object, or `{}` when the file is missing, unreadable,
/// over the limit, not JSON or not an object. Reads under a shared lock, so
/// no other process replaces the store meanwhile. A store locked for longer
/// than `PREFS_WAIT` is read anyway, under this process's lock: it is
/// replaced by a rename, so a read sees the whole old or the whole new
/// document.
fn load_prefs(path: &Path) -> Value {
    let _lock = lock_store(path, true).unwrap_or_else(|Busy| StoreLock {
        _file: None,
        _process: PREFS_LOCK.lock().unwrap_or_else(PoisonError::into_inner),
    });
    Value::Object(read_store(path).unwrap_or_default())
}

/// Reads the store while the caller holds the lock. A missing file, or one
/// that is over the limit as stored or once compacted, not JSON or not an
/// object, reads as `{}`. Any other I/O error is returned.
fn read_store(path: &Path) -> Result<Map<String, Value>> {
    let file = match std::fs::File::open(path) {
        Ok(file) => file,
        Err(e) if e.kind() == ErrorKind::NotFound => return Ok(Map::new()),
        Err(e) => return Err(e.into()),
    };
    let bytes = match read_limited(file, PREFS_MAX) {
        Ok(bytes) => bytes,
        Err(e) if e.is::<std::io::Error>() => return Err(e),
        Err(_) => return Ok(Map::new()),
    };
    match serde_json::from_slice(&bytes) {
        // A store written by an older binary kept the request bytes as sent.
        Ok(Value::Object(prefs))
            if serde_json::to_vec(&prefs).is_ok_and(|bytes| bytes.len() <= PREFS_MAX) =>
        {
            Ok(prefs)
        }
        _ => Ok(Map::new()),
    }
}

/// Replaces the store with `bytes` under the lock, for `PUT`, and replies.
/// See `write_store`.
fn store_prefs(path: &Path, bytes: &[u8]) -> (u16, &'static str, Vec<u8>) {
    let Ok(_lock) = lock_store(path, false) else {
        return (503, TEXT, PREFS_BUSY.as_bytes().to_vec());
    };
    match write_store(path, bytes) {
        Ok(()) => (200, "application/json", br#"{"ok":true}"#.to_vec()),
        Err(e) => (
            500,
            TEXT,
            format!("could not save Studio preferences: {e:#}").into_bytes(),
        ),
    }
}

/// Writes a sibling temporary file and renames it over the store, so a crash
/// or another Studio process sees either the old or the new document. The
/// caller holds the lock (`lock_store`).
fn write_store(path: &Path, bytes: &[u8]) -> Result<()> {
    let dir = path.parent().context("preferences path has no directory")?;
    std::fs::create_dir_all(dir)?;
    let mut tmp = tempfile::Builder::new()
        .prefix(".studio-prefs-")
        .suffix(".tmp")
        .tempfile_in(dir)?;
    tmp.write_all(bytes)?;
    tmp.as_file().sync_all()?;
    // Dropping the error drops the temporary file, which deletes it.
    tmp.persist(path).map_err(|e| e.error)?;
    Ok(())
}

#[cfg(test)]
mod tests;
