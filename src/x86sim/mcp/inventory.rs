//! Stock 0.21 holds one monitor lock across a one-second CPU sample for
//! phones_list. Combine simultaneous boot reads before issuing that RPC.
//! A read arriving after dispatch must observe a new sample. In particular
//! sim_start, sim_resume and cleanup must never rely on a pre-action result.
use anyhow::{ensure, Result};
use serde_json::Value;
use std::{
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc, Condvar, Mutex, OnceLock, Weak,
    },
    time::{Duration, Instant},
};

const GATHER: Duration = Duration::from_millis(5);

/// The device list and one admission decision for exactly this sample.
/// Stock 0.21.0 can only reuse a compatible GPU helper after the first
/// phone has opened its socket. Separate launchers never share a sample.
#[derive(Debug)]
pub(in crate::x86sim) struct Snapshot {
    pub(in crate::x86sim) list: Value,
    started: AtomicBool,
}

impl Snapshot {
    pub(super) fn new(list: Value) -> Arc<Self> {
        Arc::new(Self {
            list,
            started: AtomicBool::new(false),
        })
    }

    pub(in crate::x86sim) fn defer_for_gpu(&self, device: &Value) -> bool {
        // Only a second simulator starting from the same observation needs
        // another poll. The flag elects one starter without publishing data.
        if device["kind"] != "simulator" || !self.started.swap(true, Ordering::Relaxed) {
            return false;
        }
        !self.list["phones"].as_array().is_some_and(|phones| {
            phones.iter().any(|p| {
                p["kind"] == "simulator"
                    && matches!(p["state"].as_str(), Some("starting" | "running"))
                    && p["gpu_shared_by"].as_u64().is_some_and(|n| n > 0)
            })
        })
    }
}

struct Batch {
    dispatch: Instant,
    reply: OnceLock<Result<Arc<Snapshot>, String>>,
}

#[derive(Default)]
struct State {
    active: bool,
    // Only waiting readers keep a batch alive. If the last one times out,
    // the next caller must open its own gathering window.
    pending: Weak<Batch>,
}

#[derive(Default)]
pub(super) struct Reads {
    state: Mutex<State>,
    ready: Condvar,
}

impl Reads {
    pub(super) fn read(
        &self,
        timeout: Duration,
        send: impl FnOnce(Duration) -> Result<Value>,
    ) -> Result<Arc<Snapshot>> {
        let start = Instant::now();
        let deadline = start + timeout;
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        let batch = state.pending.upgrade().unwrap_or_else(|| {
            let new = Arc::new(Batch {
                dispatch: start + GATHER.min(timeout / 4),
                reply: OnceLock::new(),
            });
            state.pending = Arc::downgrade(&new);
            new
        });
        loop {
            let now = Instant::now();
            ensure!(now < deadline, "x86Sim status deadline exceeded");
            if let Some(reply) = batch.reply.get() {
                return reply.clone().map_err(anyhow::Error::msg);
            }
            if !state.active && now >= batch.dispatch {
                // Seal this batch before releasing the lock. The RPC runs
                // without the lock, so the next group can form while we wait.
                state.pending = Weak::new();
                state.active = true;
                drop(state);
                let result = send(deadline - now).map(Snapshot::new);
                let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
                state.active = false;
                let _ = batch.reply.set(
                    result
                        .as_ref()
                        .map(Arc::clone)
                        .map_err(|e| format!("{e:#}")),
                );
                self.ready.notify_all();
                return result;
            }
            let wake = if state.active {
                deadline
            } else {
                deadline.min(batch.dispatch)
            };
            (state, _) = self
                .ready
                .wait_timeout(state, wake - now)
                .unwrap_or_else(|e| e.into_inner());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::{
        sync::atomic::{AtomicUsize, Ordering},
        thread,
    };

    const LIMIT: Duration = Duration::from_secs(5);

    #[test]
    fn one_cold_launch_per_sample_even_when_eight_starts_race() {
        let simulator = json!({"kind":"simulator","state":"off","gpu_shared_by":1});
        let retail = json!({"kind":"retail","state":"running","gpu_shared_by":1});
        let cold = Snapshot::new(json!({"phones":[simulator,retail]}));
        assert!(!cold.defer_for_gpu(&retail));
        assert!(!cold.defer_for_gpu(&json!({})));
        thread::scope(|scope| {
            let starts = (0..8)
                .map(|_| scope.spawn(|| !cold.defer_for_gpu(&simulator)))
                .collect::<Vec<_>>();
            let permitted = starts
                .into_iter()
                .map(|t| t.join().unwrap())
                .filter(|&v| v)
                .count();
            assert_eq!(permitted, 1);
        });
        let later = Snapshot::new(cold.list.clone());
        assert!(!later.defer_for_gpu(&simulator));
        assert!(cold.defer_for_gpu(&simulator));
    }

    #[test]
    fn a_visible_simulator_helper_allows_immediate_concurrent_starts() {
        let simulator = json!({"kind":"simulator","state":"off"});
        for state in ["starting", "running"] {
            let warm = Snapshot::new(json!({"phones":[
                {"kind":"simulator","state":state,"gpu_shared_by":1}
            ]}));
            for _ in 0..8 {
                assert!(!warm.defer_for_gpu(&simulator));
            }
        }
    }

    #[test]
    fn readers_arriving_during_a_request_share_only_the_next_sample() {
        let reads = Reads::default();
        let calls = AtomicUsize::new(0);
        thread::scope(|scope| {
            let mut next = Vec::new();
            let first = reads
                .read(LIMIT, |_| {
                    for _ in 0..4 {
                        next.push(scope.spawn(|| {
                            reads.read(LIMIT, |_| {
                                calls.fetch_add(1, Ordering::Relaxed);
                                Ok(json!("running"))
                            })
                        }));
                    }
                    // Hold the first RPC open until all four have joined the
                    // pending batch, independent of host scheduling speed.
                    let start = Instant::now();
                    loop {
                        let joined =
                            reads.state.lock().unwrap().pending.strong_count() == next.len();
                        if joined {
                            break;
                        }
                        assert!(start.elapsed() < LIMIT);
                        thread::yield_now();
                    }
                    // A shorter deadline must not detach the four live readers.
                    let batch = reads.state.lock().unwrap().pending.clone();
                    let impatient = reads.read(Duration::from_millis(1), |_| unreachable!());
                    assert!(impatient.unwrap_err().to_string().contains("deadline"));
                    assert!(batch.ptr_eq(&reads.state.lock().unwrap().pending));
                    Ok(json!("off"))
                })
                .unwrap();
            assert_eq!(first.list, "off");
            let replies = next
                .into_iter()
                .map(|t| t.join().unwrap().unwrap())
                .collect::<Vec<_>>();
            assert_eq!(replies[0].list, "running");
            assert!(replies.iter().all(|r| Arc::ptr_eq(r, &replies[0])));
        });
        assert_eq!(calls.load(Ordering::Relaxed), 1);
        assert!(reads.state.lock().unwrap().pending.upgrade().is_none());
    }

    #[test]
    fn expired_waiters_send_nothing_and_a_failed_read_is_not_cached() {
        let reads = Reads::default();
        let failure = reads.read(LIMIT, |_| {
            let waiting = reads.read(Duration::from_millis(1), |_| unreachable!());
            assert!(waiting.unwrap_err().to_string().contains("deadline"));
            assert!(reads.state.lock().unwrap().pending.upgrade().is_none());
            anyhow::bail!("inventory refused")
        });
        assert!(failure
            .unwrap_err()
            .to_string()
            .contains("inventory refused"));
        let fresh = reads
            .read(LIMIT, |left| {
                assert!(left > Duration::ZERO && left <= LIMIT - GATHER);
                Ok(json!("fresh"))
            })
            .unwrap();
        assert_eq!(fresh.list, "fresh");
    }
}
