//! Bound capture and image encoding separately from HTTP input and boot work.
//! Each Studio owns its pool. A new session cannot reuse the previous device's frame.

use super::{body, reply::response, send, CallSlot, Fleet, Request, Router, TEXT};
use anyhow::Result;
use serde::Deserialize;
use std::{
    collections::BTreeMap,
    sync::{mpsc, Arc, Mutex, OnceLock, PoisonError},
    thread,
    time::{Duration, Instant},
};
use tiny_http::Header;

#[derive(Deserialize)]
struct Preview {
    target: String,
    previous: Option<String>,
    max_width: Option<u32>,
    #[serde(default)]
    thumbnail: bool,
    #[serde(default)]
    live: bool,
}

const WORKERS: usize = 4;
const QUEUE: usize = 16;
const CACHE_TTL: Duration = Duration::from_millis(120);
const CACHE_SWEEP: Duration = Duration::from_secs(1);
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
type Key = (u64, Option<u32>, bool);
type Cache = Mutex<BTreeMap<Key, Arc<Frame>>>;

struct Pending {
    jobs: mpsc::Receiver<Job>,
    sweep_at: Instant,
}

impl Pending {
    // The single worker waiting on the queue also releases stale PNGs. Keep
    // the deadline across jobs so a stream of unchanged frames cannot defer it.
    fn receive(&mut self, cache: &Cache) -> Option<Job> {
        loop {
            let now = Instant::now();
            if now >= self.sweep_at {
                self.sweep(cache, now);
            }
            match self.jobs.recv_timeout(self.sweep_at - now) {
                Ok(job) => return Some(job),
                Err(mpsc::RecvTimeoutError::Disconnected) => return None,
                Err(mpsc::RecvTimeoutError::Timeout) => continue,
            }
        }
    }

    fn sweep(&mut self, cache: &Cache, now: Instant) {
        self.sweep_at = now + CACHE_SWEEP;
        cache
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .retain(|_, f| now.saturating_duration_since(f.captured) < CACHE_TTL);
    }
}

impl PreviewPool {
    pub(super) fn submit(&self, mut req: Request, router: &Router<'_>) {
        let preview = match parse(&mut req) {
            Ok(preview) => preview,
            Err(e) => return send(req, 400, TEXT, format!("{e:#}")),
        };
        let Some(slot) = CallSlot::take(router.desk) else {
            return send(req, 503, TEXT, "Studio is busy, retry later");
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
            send(job.req, 503, TEXT, "Preview queue busy, retry later");
        }
    }
}

fn parse(req: &mut Request) -> Result<Preview> {
    let preview: Preview = body::json(req, 2048)?;
    anyhow::ensure!(
        preview.max_width.is_none_or(|w| (1..=8192).contains(&w)),
        "max_width must be between 1 and 8192"
    );
    anyhow::ensure!(
        !preview.thumbnail || matches!(preview.max_width, Some(1..=192)),
        "a thumbnail requires max_width between 1 and 192"
    );
    Ok(preview)
}

fn workers() -> mpsc::SyncSender<Job> {
    let (tx, rx) = mpsc::sync_channel::<Job>(QUEUE);
    let rx = Arc::new(Mutex::new(Pending {
        jobs: rx,
        sweep_at: Instant::now() + CACHE_SWEEP,
    }));
    let cache = Arc::new(Cache::default());
    for i in 0..WORKERS {
        let (rx, cache) = (rx.clone(), cache.clone());
        let _ = thread::Builder::new()
            .name(format!("studio-preview-{i}"))
            .spawn(move || loop {
                // Release the receiver before capturing or writing a response.
                let next = rx
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .receive(&cache);
                let Some(job) = next else { break };
                let result = capture(&job.fleet, &job.preview, &cache);
                match result {
                    Ok(Some(frame)) => frame.respond(job.req),
                    Ok(None) => send(job.req, 204, "text/plain", ""),
                    Err(e) => send(job.req, 400, TEXT, format!("{e:#}")),
                }
            });
    }
    tx
}

fn capture(fleet: &Fleet, p: &Preview, cache: &Cache) -> Result<Option<Arc<Frame>>> {
    let Some(session) = fleet.session_id(&p.target) else {
        return Ok(None);
    };
    let key = (session, p.max_width, p.thumbnail);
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
    let output = match p.max_width {
        Some(width) if p.thumbnail => raw.thumbnail(width, previous)?,
        _ => raw.preview(p.max_width, previous)?,
    };
    let Some((tag, png, native)) = output else {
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
        let mut res = response(200, "image/png", &self.png);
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
    fn sweep_releases_expired_frames_but_preserves_fresh_and_in_flight_data() {
        let captured = Instant::now();
        let make = |captured| {
            Arc::new(Frame {
                captured,
                tag: "frame".into(),
                png: vec![1, 2, 3],
                native: None,
            })
        };
        let stale = make(captured);
        let weak = Arc::downgrade(&stale);
        let sending = make(captured);
        let fresh = make(captured + Duration::from_millis(1));
        let cache = Mutex::new(BTreeMap::from([
            ((1, None, false), stale),
            ((2, None, false), sending.clone()),
            ((2, Some(384), false), fresh.clone()),
        ]));
        let now = captured + CACHE_TTL;
        let mut pending = Pending {
            jobs: mpsc::channel().1,
            sweep_at: now,
        };
        pending.sweep(&cache, now);
        assert!(weak.upgrade().is_none());
        assert_eq!(Arc::strong_count(&sending), 1);
        assert_eq!(sending.png, [1, 2, 3]);
        assert_eq!(pending.sweep_at, now + CACHE_SWEEP);
        let entries = cache.lock().unwrap();
        assert_eq!(entries.len(), 1);
        assert!(Arc::ptr_eq(&entries[&(2, Some(384), false)], &fresh));
    }

    #[test]
    fn overdue_sweep_runs_even_without_another_preview_job() {
        let now = Instant::now();
        let cache = Mutex::new(BTreeMap::from([(
            (1, None, false),
            Arc::new(Frame {
                captured: now - CACHE_TTL,
                tag: "old".into(),
                png: vec![4],
                native: None,
            }),
        )]));
        let mut pending = Pending {
            jobs: mpsc::channel().1,
            sweep_at: now,
        };
        assert!(pending.receive(&cache).is_none());
        assert!(cache.lock().unwrap().is_empty());
    }

    #[test]
    fn shared_png_keeps_studio_policy_and_native_dimensions() {
        let server = tiny_http::Server::http(("127.0.0.1", 0)).unwrap();
        let host = server.server_addr().to_ip().unwrap();
        let worker = thread::spawn(move || {
            let frame = Frame {
                captured: Instant::now(),
                tag: "pixel-frame".into(),
                png: vec![1, 2, 3],
                native: Some((1080, 1920)),
            };
            frame.respond(server.recv().unwrap());
        });
        let reply = ureq::get(&format!("http://{host}/preview"))
            .timeout(Duration::from_secs(5))
            .call()
            .unwrap();
        worker.join().unwrap();
        for (header, expected) in [
            ("Content-Type", "image/png"),
            ("Cache-Control", "no-store"),
            ("X-Content-Type-Options", "nosniff"),
            ("X-Frame-Options", "DENY"),
            ("Referrer-Policy", "no-referrer"),
            ("Content-Security-Policy", super::super::reply::studio_csp()),
            ("X-Mobile-Frame", "pixel-frame"),
            ("X-Mobile-Width", "1080"),
            ("X-Mobile-Height", "1920"),
        ] {
            assert_eq!(reply.header(header), Some(expected), "{header}");
        }
    }

    #[test]
    fn preview_cache_is_scoped_to_session_and_width_and_bypassed_for_live_input() {
        let fleet = Fleet::default();
        let cache = Cache::default();
        let mut p = Preview {
            target: "test".into(),
            previous: None,
            max_width: Some(192),
            thumbnail: false,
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
            .insert((id, p.max_width, false), frame.clone());
        assert!(Arc::ptr_eq(
            &capture(&fleet, &p, &cache).unwrap().unwrap(),
            &frame
        ));
        p.previous = Some(frame.tag.clone());
        assert!(capture(&fleet, &p, &cache).unwrap().is_none());
        p.previous = None;
        p.thumbnail = true;
        assert!(capture(&fleet, &p, &cache).unwrap().is_none());
        p.thumbnail = false;
        p.live = true;
        assert!(capture(&fleet, &p, &cache).unwrap().is_none());
        p.live = false;
        p.max_width = None;
        assert!(capture(&fleet, &p, &cache).unwrap().is_none());
        p.max_width = Some(192);
        let next = fleet.test_runner(&p.target, Fleet::test_android("b", false, false));
        let _busy = next.lock().unwrap();
        assert!(capture(&fleet, &p, &cache).unwrap().is_none());
    }
}
