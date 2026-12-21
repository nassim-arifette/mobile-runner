//! Idle expiry for read-only discovery and Studio statistics clients.
use super::*;
use std::{
    sync::{Arc, LazyLock, Mutex},
    thread,
    time::Instant,
};

const IDLE: Duration = Duration::from_secs(30);

// A deadline also means one expiry worker owns the next check. Keep it
// scheduled even when a read fails and discards the connection.
struct Slot<C> {
    client: Option<C>,
    deadline: Option<Instant>,
}

impl<C> Default for Slot<C> {
    fn default() -> Self {
        Self {
            client: None,
            deadline: None,
        }
    }
}

impl<C> Slot<C> {
    fn read<T>(
        &mut self,
        open: impl FnOnce() -> Result<C>,
        read: impl Fn(&mut C) -> Result<T>,
        retry: bool,
    ) -> Result<T> {
        if let Some(mut client) = self.client.take() {
            match read(&mut client) {
                Ok(value) => {
                    self.client = Some(client);
                    return Ok(value);
                }
                Err(error) if !retry => return Err(error),
                Err(_) => {}
            }
        }
        let mut fresh = open()?;
        let value = read(&mut fresh)?;
        self.client = Some(fresh);
        Ok(value)
    }

    fn renew(&mut self, now: Instant, start: impl FnOnce() -> bool) {
        if self.deadline.is_some() || start() {
            self.deadline = Some(now + IDLE);
        } else {
            // Thread creation failed. The read succeeded, but keeping
            // the client would leave a WSL process with no expiry.
            self.client = None;
        }
    }

    fn expire(&mut self, now: Instant) -> Option<Duration> {
        if let Some(deadline) = self.deadline.filter(|&t| t > now) {
            return Some(deadline - now);
        }
        self.client = None;
        self.deadline = None;
        None
    }
}

/// Only for disposable read-only clients. Device sessions and the native
/// Studio bridge hold their own leases and never enter these slots.
#[derive(Default)]
pub(in crate::x86sim) struct ReadClient(Arc<Mutex<Slot<Mcp>>>);

impl ReadClient {
    fn renew(&self, slot: &mut Slot<Mcp>) {
        slot.renew(Instant::now(), || {
            let weak = Arc::downgrade(&self.0);
            thread::Builder::new()
                .name("x86sim-idle".into())
                .spawn(move || {
                    let mut delay = IDLE;
                    loop {
                        thread::sleep(delay);
                        let Some(cache) = weak.upgrade() else { break };
                        // A read holds the lock until its new deadline is
                        // set. Never close a connection during a request.
                        let mut slot = cache.lock().unwrap_or_else(|e| e.into_inner());
                        let Some(next) = slot.expire(Instant::now()) else {
                            break;
                        };
                        delay = next;
                    }
                })
                .is_ok()
        });
    }

    pub(in crate::x86sim) fn sample(&self) -> Result<Value> {
        let mut slot = self
            .0
            .try_lock()
            .map_err(|_| anyhow::anyhow!("A sample is already running"))?;
        let value = slot.read(Mcp::open, |client| client.phones(RPC_TIMEOUT, true), false)?;
        self.renew(&mut slot);
        Ok(value)
    }
}

/// Reconnect once if a previously cached discovery client failed.
pub(in crate::x86sim) fn query<T>(read: impl Fn(&mut Mcp) -> Result<T>) -> Result<T> {
    static SHARED: LazyLock<ReadClient> = LazyLock::new(Default::default);
    let mut slot = SHARED.0.lock().unwrap_or_else(|e| e.into_inner());
    let value = slot.read(Mcp::open, read, true)?;
    SHARED.renew(&mut slot);
    Ok(value)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn renewed_client_survives_old_deadline_and_expires_once() -> Result<()> {
        let mut slot = Slot::default();
        let now = Instant::now();
        slot.read(|| Ok(7), |_| Ok(()), true)?;
        slot.renew(now, || true);
        assert_eq!(slot.read(|| panic!(), |n| Ok(*n), true)?, 7);
        slot.renew(now + IDLE / 2, || panic!("duplicate worker"));
        assert_eq!(slot.expire(now + IDLE), Some(IDLE / 2));
        assert_eq!(slot.client, Some(7));
        assert_eq!(slot.expire(now + IDLE + IDLE / 2), None);
        assert!(slot.client.is_none() && slot.deadline.is_none());
        slot.read(|| Ok(8), |_| Ok(()), true)?;
        slot.renew(now + IDLE * 2, || false);
        assert!(slot.client.is_none() && slot.deadline.is_none());
        Ok(())
    }

    #[test]
    fn only_discovery_retries_a_failed_cached_read() -> Result<()> {
        let mut slot = Slot::default();
        let now = Instant::now();
        slot.read(|| Ok(1), |_| Ok(()), true)?;
        slot.renew(now, || true);
        let read = |client: &mut i32| {
            ensure!(*client == 2, "stale");
            Ok(*client)
        };
        assert_eq!(slot.read(|| Ok(2), read, true)?, 2);
        assert!(slot
            .read::<()>(|| panic!(), |_| bail!("failed"), false)
            .is_err());
        assert!(slot.client.is_none());
        assert!(slot.read(|| Ok(3), read, true).is_err());
        assert!(slot.client.is_none());
        slot.read(|| Ok(2), read, true)?;
        slot.renew(now, || panic!("worker still scheduled"));
        assert_eq!(slot.expire(now + IDLE), None);
        Ok(())
    }
}
