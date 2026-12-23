//! Only one farm boot at a time. A running test can overlap another boot.
//! Count reservations until shutdown, including a guest still starting up.
use std::sync::{Condvar, Mutex};

#[derive(Default)]
struct State {
    active: usize,
    peak: usize,
    kept: usize,
    retained: u64,
    reserved: u64,
    booting: bool,
    shutdown_failed: bool,
    refused_at_mib: Option<u64>,
}

pub(super) struct Admission {
    state: Mutex<State>,
    changed: Condvar,
    reserve_mib: u64,
    initial: Option<u64>,
}

pub(super) struct Permit<'a> {
    gate: &'a Admission,
    estimate: u64,
    booting: bool,
}

impl Admission {
    pub(super) fn new(reserve_mib: u64, initial: Option<u64>) -> Self {
        Self {
            state: Mutex::default(),
            changed: Condvar::new(),
            reserve_mib,
            initial,
        }
    }

    pub(super) fn peak(&self) -> usize {
        self.state.lock().unwrap().peak
    }

    pub(super) fn kept(&self) -> usize {
        self.state.lock().unwrap().kept
    }

    pub(super) fn enter(
        &self,
        estimate: u64,
        read: impl Fn() -> Option<u64>,
    ) -> Result<Permit<'_>, (&'static str, String)> {
        let needed = estimate + self.reserve_mib;
        let mut state = self.state.lock().unwrap();
        loop {
            if state.shutdown_failed {
                return Err(("FARM_STOP_FAILED", "A previous worker did not confirm shutdown. Check the device before starting another job.".into()));
            }
            if state.refused_at_mib.is_some_and(|cost| estimate >= cost) {
                return Err(("FARM_LOW_MEMORY", format!(
                    "An earlier boot of this size or smaller left less than {} MiB in reserve. No device started.",
                    self.reserve_mib
                )));
            }
            if state.booting {
                state = self.changed.wait(state).unwrap();
                continue;
            }
            let available = read();
            // An idle emulator can be paged out while later guests start.
            // Leave room for that emulator to become active again. Compare
            // independent bounds: never subtract a guest from live free RAM.
            if let (Some(initial), Some(free)) = (self.initial, available) {
                let budget = initial.max(free);
                if state.kept > 0 && state.retained + needed > budget {
                    return Err(("FARM_LOW_MEMORY", format!(
                        "The group needs {} MiB for existing devices, {estimate} MiB for startup and {} MiB in reserve. Group budget is {budget} MiB. No device started.",
                        state.retained, self.reserve_mib
                    )));
                }
            }
            let fits = match (self.initial, available) {
                (_, Some(free)) if state.active == 0 => free >= needed,
                (Some(initial), Some(free)) => {
                    free.min(initial.saturating_sub(state.reserved)) >= needed
                }
                // Without a reading, do not stack live guests indefinitely.
                _ => state.active == 0 && state.kept == 0,
            };
            if fits {
                state.booting = true;
                state.active += 1;
                state.reserved += estimate;
                state.peak = state.peak.max(state.active + state.kept);
                return Ok(Permit {
                    gate: self,
                    estimate,
                    booting: true,
                });
            }
            if state.active == 0 {
                if available.is_none() {
                    return Err((
                        "FARM_MEMORY_UNKNOWN",
                        "Cannot start another live device without a host memory reading.".into(),
                    ));
                }
                return Err(("FARM_LOW_MEMORY", format!(
                    "Estimated {estimate} MiB plus {} MiB reserved, only {} MiB available. No device started.",
                    self.reserve_mib, available.unwrap_or_default()
                )));
            }
            state = self.changed.wait(state).unwrap();
        }
    }
}

impl Permit<'_> {
    /// A successful boot may use more RAM than estimated. Give short startup
    /// allocations time to drain before deciding whether to publish a guest.
    /// The permit still serializes boots. No admission lock is held over I/O.
    pub(super) fn check_live(
        &self,
        mut read: impl FnMut() -> Option<u64>,
        mut wait: impl FnMut(std::time::Duration),
    ) -> Result<(), String> {
        let reserve = self.gate.reserve_mib;
        if reserve == 0 {
            return Ok(());
        }
        let Some(mut free) = read() else {
            // On hosts without counters, enter() admits at most one live guest.
            return Ok(());
        };
        if free >= reserve {
            return Ok(());
        }
        for ms in [250, 500, 750, 1000, 1500] {
            wait(std::time::Duration::from_millis(ms));
            if let Some(now) = read() {
                if now >= reserve {
                    return Ok(());
                }
                free = now;
            }
        }
        // Avoid repeated boot-and-stop cycles for identical copies. A less
        // expensive recipe must still pass the ordinary live budget checks.
        self.gate.state.lock().unwrap().refused_at_mib = Some(self.estimate);
        Err(format!(
            "Only {free} MiB available after boot, below the {reserve} MiB reserve. Releasing this new device."
        ))
    }

    pub(super) fn ready(&mut self) {
        self.booting = false;
        self.gate.state.lock().unwrap().booting = false;
        self.gate.changed.notify_all();
    }

    pub(super) fn keep(self, retained_mib: u64) {
        let mut state = self.gate.state.lock().unwrap();
        state.kept += 1;
        state.retained += retained_mib;
    }

    pub(super) fn stop_failed(&self) {
        self.gate.state.lock().unwrap().shutdown_failed = true;
        self.gate.changed.notify_all();
    }
}

impl Drop for Permit<'_> {
    fn drop(&mut self) {
        let mut state = self.gate.state.lock().unwrap();
        if self.booting {
            state.booting = false;
        }
        state.active -= 1;
        state.reserved -= self.estimate;
        self.gate.changed.notify_all();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{sync::mpsc::channel, time::Duration};

    #[test]
    fn transient_boot_pressure_keeps_the_device_and_never_relaxes_the_reserve() {
        let gate = Admission::new(768, Some(3600));
        let permit = gate.enter(1280, || Some(3600)).unwrap();
        let mut readings = [Some(630), None, Some(768)].into_iter();
        let mut delays = Vec::new();
        permit
            .check_live(|| readings.next().unwrap(), |d| delays.push(d.as_millis()))
            .unwrap();
        assert_eq!(delays, [250, 500]);
        permit.keep(768);
        assert_eq!(gate.kept(), 1);
    }

    #[test]
    fn sustained_pressure_only_refuses_this_and_larger_live_boots() {
        let gate = Admission::new(768, Some(7100));
        gate.enter(1280, || Some(7100)).unwrap().keep(768);
        let permit = gate.enter(4352, || Some(6000)).unwrap();
        let mut time = Duration::ZERO;
        let error = permit
            .check_live(|| Some(711), |delay| time += delay)
            .unwrap_err();
        assert_eq!(time, Duration::from_secs(4));
        assert!(error.contains("711 MiB"));
        drop(permit);
        for cost in [4352, 4608] {
            assert_eq!(
                gate.enter(cost, || Some(6000)).err().unwrap().0,
                "FARM_LOW_MEMORY"
            );
        }
        let smaller = gate.enter(1280, || Some(6000)).unwrap();
        smaller
            .check_live(|| Some(3900), |_| unreachable!())
            .unwrap();
        assert_eq!(gate.kept(), 1);
    }

    #[test]
    fn missing_post_boot_samples_do_not_erase_a_low_reading() {
        let gate = Admission::new(512, Some(3000));
        let permit = gate.enter(1280, || Some(3000)).unwrap();
        let mut readings = [511].into_iter();
        assert!(permit.check_live(|| readings.next(), |_| {}).is_err());
    }

    #[test]
    fn refuses_oversized_jobs_and_frees_failed_boot_reservations() {
        let gate = Admission::new(768, Some(3000));
        assert_eq!(
            gate.enter(2000, || Some(2767)).err().unwrap().0,
            "FARM_LOW_MEMORY"
        );
        drop(gate.enter(2000, || Some(2768)).unwrap());
        let mut worker = gate.enter(1500, || Some(3100)).unwrap();
        worker.ready();
        worker.stop_failed();
        drop(worker);
        assert_eq!(
            gate.enter(1, || Some(5000)).err().unwrap().0,
            "FARM_STOP_FAILED"
        );
    }

    #[test]
    fn overlapping_workers_require_both_available_memory_and_an_idle_boot_slot() {
        let gate = Admission::new(512, Some(4608));
        let mut one = gate.enter(2048, || Some(4608)).unwrap();
        let (send, receive) = channel();
        std::thread::scope(|scope| {
            scope.spawn(|| {
                let mut two = gate.enter(2048, || Some(2560)).unwrap();
                two.ready();
                send.send(()).unwrap();
            });
            assert!(receive.try_recv().is_err());
            one.ready();
            receive.recv_timeout(Duration::from_secs(3)).unwrap();
        });
        assert_eq!(gate.peak(), 2);
    }

    #[test]
    fn unknown_counters_or_low_headroom_serialize_until_release() {
        for available in [None, Some(1200), Some(10000)] {
            let gate = Admission::new(512, Some(3000));
            let mut first = gate.enter(2048, || Some(3000)).unwrap();
            first.ready();
            let (send, receive) = channel();
            let (seen, waiting) = channel();
            let active = std::sync::atomic::AtomicBool::new(true);
            std::thread::scope(|scope| {
                let worker = || {
                    let _two = gate
                        .enter(2048, || {
                            if active.load(std::sync::atomic::Ordering::SeqCst) {
                                seen.send(()).unwrap();
                                available
                            } else {
                                Some(3000)
                            }
                        })
                        .unwrap();
                    send.send(()).unwrap();
                };
                scope.spawn(worker);
                waiting.recv_timeout(Duration::from_secs(3)).unwrap();
                assert!(receive.try_recv().is_err());
                active.store(false, std::sync::atomic::Ordering::SeqCst);
                drop(first);
                receive.recv_timeout(Duration::from_secs(3)).unwrap();
            });
            assert_eq!(gate.peak(), 1);
        }
    }
}
