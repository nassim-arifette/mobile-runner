//! Bound capture and image encoding separately from HTTP input and boot work.
//! Each Studio owns its pool. A new session cannot reuse the previous device's frame.

use super::{
    read_limited, send, CallSlot, Fleet, Header, Preview, Request, Response, Router, StatusCode,
    TEXT,
};
use anyhow::Result;
use std::{
    collections::BTreeMap,
    io::Cursor,
    sync::{mpsc, Arc, Mutex, OnceLock, PoisonError},
    thread,
    time::{Duration, Instant},
};

const WORKERS: usize = 4;
const QUEUE: usize = 16;
const CACHE_TTL: Duration = Duration::from_millis(120);
const CACHE_BYTES: usize = 16 * 1024 * 1024;

#[derive(Default)]
pub(in crate::studio) struct PreviewPool(OnceLock<mpsc::SyncSender<Job>>);

struct Job {
    req: Request,
    fleet: Fleet,
    preview: Preview,
    _slot: CallSlot,
}

struct Frame {
    captured: Instant,
    tag: String,
    png: Vec<u8>,
    native: Option<(u32, u32)>,
}

// Session numbers are unique within this Studio, including across target reuse.
type Key = (u64, Option<u32>);
type Cache = Mutex<BTreeMap<Key, Arc<Frame>>>;

impl PreviewPool {
    pub(super) fn submit(&self, mut req: Request, router: &Router<'_>) {
        let preview = match parse(&mut req) {
            Ok(preview) => preview,
            Err(e) => return send(req, 400, TEXT, format!("{e:#}").into_bytes()),
        };
        let Some(slot) = CallSlot::take(router.desk) else {
            return send(req, 503, TEXT, b"Studio is busy, retry later".to_vec());
        };
        let job = Job {
            req,
            fleet: router.fleet.clone(),
            preview,
            _slot: slot,
        };
        if let Err(mpsc::TrySendError::Full(job) | mpsc::TrySendError::Disconnected(job)) =
            self.0.get_or_init(workers).try_send(job)
        {
            send(
                job.req,
                503,
                TEXT,
                b"Preview queue busy, retry later".to_vec(),
            );
        }
    }
}

fn parse(req: &mut Request) -> Result<Preview> {
    let preview: Preview = serde_json::from_slice(&read_limited(req.as_reader(), 2048)?)?;
    anyhow::ensure!(
        preview.max_width.is_none_or(|w| (1..=8192).contains(&w)),
        "max_width must be between 1 and 8192"
    );
    Ok(preview)
}

fn workers() -> mpsc::SyncSender<Job> {
    let (tx, rx) = mpsc::sync_channel::<Job>(QUEUE);
    let rx = Arc::new(Mutex::new(rx));
    let cache = Arc::new(Cache::default());
    for i in 0..WORKERS {
        let (rx, cache) = (rx.clone(), cache.clone());
        let _ = thread::Builder::new()
            .name(format!("studio-preview-{i}"))
            .spawn(move || loop {
                // Release the receiver before capturing or writing a response.
                let next = rx.lock().unwrap_or_else(PoisonError::into_inner).recv();
                let Ok(job) = next else { break };
                let result = capture(&job.fleet, &job.preview, &cache);
                match result {
                    Ok(Some(frame)) => frame.respond(job.req),
                    Ok(None) => send(job.req, 204, "text/plain", vec![]),
                    Err(e) => send(job.req, 400, TEXT, format!("{e:#}").into_bytes()),
                }
            });
    }
    tx
}

fn capture(fleet: &Fleet, p: &Preview, cache: &Cache) -> Result<Option<Arc<Frame>>> {
    let Some(session) = fleet.session_id(&p.target) else {
        return Ok(None);
    };
    let key = (session, p.max_width);
    let previous = p.previous.as_deref();
    if !p.live {
        let cached = cache
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .get(&key)
            .filter(|frame| frame.captured.elapsed() < CACHE_TTL)
            .cloned();
        if let Some(frame) = cached {
            return Ok((previous != Some(frame.tag.as_str())).then_some(frame));
        }
    }
    let Some(raw) = fleet.preview_since(&p.target, p.live, p.max_width, previous)? else {
        return Ok(None);
    };
    let captured = Instant::now();
    let Some((tag, png, native)) = raw.preview(p.max_width, previous)? else {
        return Ok(None);
    };
    // A restart might have completed during encoding, outside the device lock.
    if fleet.session_id(&p.target) != Some(session) {
        return Ok(None);
    }
    let frame = Arc::new(Frame {
        captured,
        tag,
        png,
        native,
    });
    let mut entries = cache.lock().unwrap_or_else(PoisonError::into_inner);
    entries.retain(|k, f| *k != key && f.captured.elapsed() < CACHE_TTL);
    let used = entries.values().map(|f| f.png.capacity()).sum::<usize>();
    if entries.len() < 64 && frame.png.capacity() <= CACHE_BYTES.saturating_sub(used) {
        entries.insert(key, frame.clone());
    }
    Ok(Some(frame))
}

impl Frame {
    fn respond(&self, req: Request) {
        // tiny_http writes the slice synchronously. The cache and all pending
        // readers can share one PNG allocation without holding the cache lock.
        let mut res = Response::new(
            StatusCode(200),
            vec![],
            Cursor::new(self.png.as_slice()),
            Some(self.png.len()),
            None,
        );
        res.add_header(Header::from_bytes("Content-Type", "image/png").unwrap());
        res.add_header(Header::from_bytes("Cache-Control", "no-store").unwrap());
        res.add_header(Header::from_bytes("X-Content-Type-Options", "nosniff").unwrap());
        res.add_header(Header::from_bytes("X-Mobile-Frame", self.tag.as_str()).unwrap());
        if let Some((w, h)) = self.native {
            res.add_header(Header::from_bytes("X-Mobile-Width", w.to_string()).unwrap());
            res.add_header(Header::from_bytes("X-Mobile-Height", h.to_string()).unwrap());
        }
        let _ = req.respond(res);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn preview_cache_is_scoped_to_session_and_width_and_bypassed_for_live_input() {
        let fleet = Fleet::default();
        let cache = Cache::default();
        let mut p = Preview {
            target: "test".into(),
            previous: None,
            max_width: Some(256),
            live: false,
        };
        let first = fleet.test_runner(&p.target, Fleet::test_android("a", false, false));
        let _busy = first.lock().unwrap();
        let id = fleet.session_id(&p.target).unwrap();
        let frame = Arc::new(Frame {
            captured: Instant::now(),
            tag: "first".into(),
            png: vec![1, 2, 3],
            native: None,
        });
        cache
            .lock()
            .unwrap()
            .insert((id, p.max_width), frame.clone());
        assert!(Arc::ptr_eq(
            &capture(&fleet, &p, &cache).unwrap().unwrap(),
            &frame
        ));
        p.previous = Some(frame.tag.clone());
        assert!(capture(&fleet, &p, &cache).unwrap().is_none());
        p.previous = None;
        p.live = true;
        assert!(capture(&fleet, &p, &cache).unwrap().is_none());
        p.live = false;
        p.max_width = None;
        assert!(capture(&fleet, &p, &cache).unwrap().is_none());
        p.max_width = Some(256);
        let next = fleet.test_runner(&p.target, Fleet::test_android("b", false, false));
        let _busy = next.lock().unwrap();
        assert!(capture(&fleet, &p, &cache).unwrap().is_none());
    }
}
