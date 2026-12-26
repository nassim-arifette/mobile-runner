//! Stock 0.21 holds one monitor lock across a one-second CPU sample for
//! phones_list. Combine simultaneous boot reads before issuing that RPC.
//! A read arriving after dispatch must observe a new sample. In particular
//! sim_start, sim_resume and cleanup must never rely on a pre-action result.
use anyhow::{ensure, Result};
use serde_json::Value;
use std::{
    sync::{Arc, Condvar, Mutex, OnceLock},
    time::{Duration, Instant},
};

const GATHER: Duration = Duration::from_millis(5);

struct Batch {
    dispatch: Instant,
    reply: OnceLock<Result<Arc<Value>, String>>,
}

#[derive(Default)]
struct State {
    active: bool,
    pending: Option<Arc<Batch>>,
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
    ) -> Result<Arc<Value>> {
        let start = Instant::now();
        let deadline = start + timeout;
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        let batch = state
            .pending
            .get_or_insert_with(|| {
                Arc::new(Batch {
                    dispatch: start + GATHER.min(timeout / 4),
                    reply: OnceLock::new(),
                })
            })
            .clone();
        loop {
            let now = Instant::now();
            ensure!(now < deadline, "x86Sim status deadline exceeded");
            if let Some(reply) = batch.reply.get() {
                return reply.clone().map_err(anyhow::Error::msg);
            }
            if !state.active && now >= batch.dispatch {
                // Seal this batch before releasing the lock. The RPC runs
                // without the lock, so the next group can form while we wait.
                state.pending = None;
                state.active = true;
                drop(state);
                let result = send(deadline - now).map(Arc::new);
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
                        let joined = reads
                            .state
                            .lock()
                            .unwrap()
                            .pending
                            .as_ref()
                            .is_some_and(|p| Arc::strong_count(p) == next.len() + 1);
                        if joined {
                            break;
                        }
                        assert!(start.elapsed() < LIMIT);
                        thread::yield_now();
                    }
                    Ok(json!("off"))
                })
                .unwrap();
            assert_eq!(*first, "off");
            let replies = next
                .into_iter()
                .map(|t| t.join().unwrap().unwrap())
                .collect::<Vec<_>>();
            assert_eq!(*replies[0], "running");
            assert!(replies.iter().all(|r| Arc::ptr_eq(r, &replies[0])));
        });
        assert_eq!(calls.load(Ordering::Relaxed), 1);
        assert!(reads.state.lock().unwrap().pending.is_none());
    }

    #[test]
    fn expired_waiters_send_nothing_and_a_failed_read_is_not_cached() {
        let reads = Reads::default();
        let failure = reads.read(LIMIT, |_| {
            let waiting = reads.read(Duration::from_millis(1), |_| unreachable!());
            assert!(waiting.unwrap_err().to_string().contains("deadline"));
            anyhow::bail!("inventory refused")
        });
        assert!(failure
            .unwrap_err()
            .to_string()
            .contains("inventory refused"));
        let fresh = reads
            .read(LIMIT, |left| {
                assert!(left > Duration::ZERO && left < LIMIT);
                Ok(json!("fresh"))
            })
            .unwrap();
        assert_eq!(*fresh, "fresh");
    }
}
