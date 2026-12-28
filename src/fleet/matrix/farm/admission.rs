//! Only one farm boot at a time. A running test can overlap another boot.
//! Count reservations until shutdown, including a guest still starting up.
use super::group::Group;
use std::sync::{Condvar, Mutex};

#[derive(Default)]
struct State {
    active: usize,
    peak: usize,
    group: Group,
    reserved: u64,
    booting: bool,
    shutdown_failed: bool,
    refused_at_mib: Option<u64>,
    pressure_holds: u64,
    pressure_waited_ms: u64,
    load_waited_ms: u64,
}

pub(super) struct Admission {
    state: Mutex<State>,
    changed: Condvar,
    reserve_mib: u64,
    initial: Option<u64>,
    commit_limit: Option<u64>,
    pressure_wait_ms: u64,
}

pub(super) struct Permit<'a> {
    gate: &'a Admission,
    estimate: u64,
    held: bool,
    booting: bool,
}

impl Admission {
    pub(super) fn new(reserve_mib: u64, initial: Option<u64>) -> Self {
        Self {
            state: Mutex::default(),
            changed: Condvar::new(),
            reserve_mib,
            initial,
            commit_limit: None,
            pressure_wait_ms: 0,
        }
    }

    pub(super) fn with_commit_limit(mut self, mib: Option<u64>) -> Self {
        self.commit_limit = mib;
        self
    }

    pub(super) fn with_pressure_wait(mut self, ms: u64) -> Self {
        self.pressure_wait_ms = ms;
        self
    }

    pub(super) fn pressure(&self) -> (u64, u64, u64) {
        let state = self.state.lock().unwrap();
        (
            state.pressure_holds,
            state.pressure_waited_ms,
            state.load_waited_ms,
        )
    }

    pub(super) fn peak(&self) -> usize {
        self.state.lock().unwrap().peak
    }

    pub(super) fn kept(&self) -> usize {
        self.state.lock().unwrap().group.count
    }

    pub(super) fn kept_low_ram_profile(&self) -> bool {
        self.state.lock().unwrap().group.low_ram_profile
    }

    pub(super) fn enter(
        &self,
        estimate: u64,
        read: impl Fn() -> Option<u64>,
    ) -> Result<Permit<'_>, (&'static str, String)> {
        self.enter_shared(estimate, 0, read)
    }

    /// The allowance is for existing copies during this admission only.
    /// Keep the full startup charge, live RAM check and host reserve.
    pub(super) fn enter_shared(
        &self,
        estimate: u64,
        allowance_mib: u64,
        read: impl FnMut() -> Option<u64>,
    ) -> Result<Permit<'_>, (&'static str, String)> {
        self.enter_with(estimate, allowance_mib, read, std::thread::sleep)
    }

    fn enter_with(
        &self,
        estimate: u64,
        allowance_mib: u64,
        mut read: impl FnMut() -> Option<u64>,
        mut wait: impl FnMut(std::time::Duration),
    ) -> Result<Permit<'_>, (&'static str, String)> {
        let mut delay_ms = 250;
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
            // Commit is charged on keep. A failed boot leaves the full
            // allowance available for the next job, whatever its platform.
            if !state.group.fits_commit(estimate, self.commit_limit) {
                return Err((
                    "FARM_LOW_MEMORY",
                    "The live group has reached its Windows commit budget. No device started."
                        .into(),
                ));
            }
            let resident = state.group.resident_mib.saturating_sub(allowance_mib);
            let available = read();
            if self.commit_limit.is_some() && available.is_none() {
                return Err((
                    "FARM_MEMORY_UNKNOWN",
                    "The live group needs both Windows RAM and commit readings. No device started."
                        .into(),
                ));
            }
            // An idle emulator can be paged out while later guests start.
            // Leave room for that emulator to become active again. Compare
            // independent bounds: never subtract a guest from live free RAM.
            if let (Some(initial), Some(free)) = (self.initial, available) {
                let budget = initial.max(free);
                if state.group.count > 0 && resident + needed > budget {
                    return Err(("FARM_LOW_MEMORY", format!(
                        "The group needs {} MiB for existing devices, {estimate} MiB for startup and {} MiB in reserve. Group budget is {budget} MiB. No device started.",
                        resident, self.reserve_mib
                    )));
                }
            }
            let fits = match (self.initial, available) {
                (_, Some(free)) if state.active == 0 => free >= needed,
                (Some(initial), Some(free)) => {
                    free.min(initial.saturating_sub(state.reserved)) >= needed
                }
                // Without a reading, do not stack live guests indefinitely.
                _ => state.active == 0 && state.group.count == 0,
            };
            if fits {
                state.booting = true;
                state.active += 1;
                state.reserved += estimate;
                state.peak = state.peak.max(state.active + state.group.count);
                return Ok(Permit {
                    gate: self,
                    estimate,
                    held: delay_ms != 250,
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
                // A just-started emulator can briefly consume its full boot
                // allowance. Only wait if the original budget fits the group.
                // All remaining targets share one finite delay budget.
                let remaining = self.pressure_wait_ms - state.pressure_waited_ms;
                if state.group.count > 0
                    && remaining > 0
                    && self
                        .initial
                        .is_some_and(|budget| state.group.resident_mib + needed <= budget)
                {
                    if delay_ms == 250 {
                        state.pressure_holds += 1;
                    }
                    let ms = remaining.min(delay_ms);
                    state.pressure_waited_ms += ms;
                    drop(state);
                    wait(std::time::Duration::from_millis(ms));
                    state = self.state.lock().unwrap();
                    delay_ms = (delay_ms * 2).min(1000);
                    continue;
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
    /// A busy x86Sim host may need time between live boots. Use only the
    /// group's remaining pressure allowance and release the lock over I/O.
    pub(super) fn wait_for_load(
        &mut self,
        timeout: std::time::Duration,
        wait: impl FnOnce(std::time::Duration),
        read: impl FnOnce() -> Option<u64>,
    ) -> Result<bool, (&'static str, String)> {
        let needed = self.estimate + self.gate.reserve_mib;
        let mut state = self.gate.state.lock().unwrap();
        let remaining = self.gate.pressure_wait_ms - state.pressure_waited_ms;
        let pause = timeout.min(std::time::Duration::from_millis(remaining.min(2000)));
        let ms = pause.as_millis() as u64;
        if ms == 0
            || state.group.count == 0
            || self
                .gate
                .initial
                .is_none_or(|budget| state.group.resident_mib + needed > budget)
        {
            return Ok(false);
        }
        if !self.held {
            state.pressure_holds += 1;
            self.held = true;
        }
        state.pressure_waited_ms += ms;
        state.load_waited_ms += ms;
        drop(state);
        wait(std::time::Duration::from_millis(ms));
        // A load delay must never turn a stale RAM sample into admission.
        match read() {
            Some(free) if free >= needed => Ok(true),
            Some(free) => Err(("FARM_LOW_MEMORY", format!(
                "After waiting for x86Sim host load, {needed} MiB required including reserve, {free} MiB available. No device started."
            ))),
            None => Err(("FARM_MEMORY_UNKNOWN", "Memory reading lost while waiting for x86Sim host load. No device started.".into())),
        }
    }

    /// A successful boot may use more RAM than estimated. Give short startup
    /// allocations time to drain before deciding whether to publish a guest.
    /// The permit still serializes boots. No admission lock is held over I/O.
    pub(super) fn check_live(
        &self,
        mut read: impl FnMut() -> Option<u64>,
        mut wait: impl FnMut(std::time::Duration),
    ) -> Result<(), String> {
        let reserve = self.gate.reserve_mib;
        if reserve == 0 && self.gate.commit_limit.is_none() {
            return Ok(());
        }
        let Some(mut free) = read() else {
            if self.gate.commit_limit.is_some() {
                return Err(
                    "Lost the Windows RAM or commit reading after boot. Releasing this new device."
                        .into(),
                );
            }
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

    pub(super) fn startup_mib(&self) -> u64 {
        self.estimate
    }

    pub(super) fn keep(self, retained_mib: u64, low_ram_profile: bool) {
        let mut state = self.gate.state.lock().unwrap();
        state
            .group
            .keep(self.estimate, retained_mib, low_ram_profile);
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
    fn mixed_commit_is_charged_at_startup_cost_only_for_successful_jobs() {
        let gate = Admission::new(768, Some(8192)).with_commit_limit(Some(1152 + 1792 + 384));
        drop(gate.enter(1792, || Some(8192)).unwrap());
        gate.enter(1152, || Some(8192)).unwrap().keep(320, false);
        gate.enter(1792, || Some(8192)).unwrap().keep(1792, true);
        let (code, message) = gate.enter(1152, || Some(8192)).err().unwrap();
        assert_eq!(code, "FARM_LOW_MEMORY");
        assert!(message.contains("commit"));
        gate.enter(384, || Some(8192)).unwrap().keep(384, true);
        assert!(gate.enter(384, || Some(8192)).is_err());
        assert_eq!(gate.kept(), 3);
    }

    #[test]
    fn trim_groups_require_both_counters_even_on_the_first_start_and_after_boot() {
        for reserve in [0, 768] {
            let gate = Admission::new(reserve, Some(8192)).with_commit_limit(Some(4096));
            assert_eq!(
                gate.enter(1152, || None).err().unwrap().0,
                "FARM_MEMORY_UNKNOWN"
            );
            let permit = gate.enter(1152, || Some(8192)).unwrap();
            assert!(permit.check_live(|| None, |_| unreachable!()).is_err());
            drop(permit);
            assert_eq!(gate.kept(), 0);
        }
    }

    #[test]
    fn memory_and_load_waits_share_time_and_count_one_target_once() {
        let gate = Admission::new(768, Some(4200)).with_pressure_wait(3000);
        let mut first = gate.enter(1500, || Some(4200)).unwrap();
        let prevent = |_| panic!("Unexpected hold");
        let timeout = Duration::from_secs(10);
        assert!(!first.wait_for_load(timeout, prevent, || None).unwrap());
        first.keep(1500, true);
        let mut memory = [900, 1180].into_iter();
        let mut next = gate.enter_with(400, 0, || memory.next(), |_| {}).unwrap();
        let mut pauses = Vec::new();
        for stay in [true, true, false] {
            assert_eq!(
                next.wait_for_load(
                    timeout,
                    |d| {
                        assert_eq!(gate.kept(), 1);
                        pauses.push(d.as_millis());
                    },
                    || Some(1168)
                )
                .unwrap(),
                stay
            );
        }
        assert_eq!(pauses, [2000, 750]);
        assert_eq!(gate.pressure(), (1, 3000, 2750));
    }

    #[test]
    fn load_wait_respects_the_boot_deadline_and_requires_fresh_headroom() {
        let gate = Admission::new(768, Some(4200)).with_pressure_wait(2000);
        gate.enter(1500, || Some(4200)).unwrap().keep(1500, true);
        for (free, code) in [
            (None, "FARM_MEMORY_UNKNOWN"),
            (Some(1167), "FARM_LOW_MEMORY"),
        ] {
            let mut next = gate.enter(400, || Some(3000)).unwrap();
            let timeout = Duration::from_millis(321);
            let failure = next.wait_for_load(timeout, |d| assert_eq!(d, timeout), || free);
            assert_eq!(failure.unwrap_err().0, code);
        }
        assert_eq!(gate.pressure(), (2, 642, 642));
    }

    #[test]
    fn a_live_group_can_wait_for_ram_without_restarting_a_device_or_holding_the_gate() {
        let gate = Admission::new(768, Some(4800)).with_pressure_wait(1200);
        gate.enter(1280, || Some(4800)).unwrap().keep(768, false);
        let mut free = [1840, 2047, 2048].into_iter();
        let mut delays = Vec::new();
        let permit = gate
            .enter_with(
                1280,
                0,
                || free.next(),
                |d| {
                    assert_eq!(gate.kept(), 1);
                    delays.push(d.as_millis());
                },
            )
            .unwrap();
        permit.keep(768, false);
        assert_eq!(delays, [250, 500]);
        assert_eq!(gate.pressure(), (1, 750, 0));

        // The next two devices can use only the last 450 ms between them.
        for _ in 0..2 {
            let error = gate
                .enter_with(1280, 0, || Some(2047), |d| delays.push(d.as_millis()))
                .err()
                .unwrap();
            assert_eq!(error.0, "FARM_LOW_MEMORY");
        }
        assert_eq!(delays, [250, 500, 250, 200]);
        assert_eq!(gate.pressure(), (2, 1200, 0));
        assert_eq!(gate.kept(), 2);
    }

    #[test]
    fn sharing_changes_only_one_group_estimate_and_never_relaxes_free_ram() {
        let gate = Admission::new(768, Some(3540)).with_pressure_wait(500);
        for _ in 0..2 {
            gate.enter(1280, || Some(3100)).unwrap().keep(768, false);
        }
        // 2 × 768 + 1280 + 768 exceeds the budget by 44 MiB.
        let denied = |free, shared| gate.enter_shared(1280, shared, || free).err().unwrap().0;
        assert_eq!(denied(Some(3000), 0), "FARM_LOW_MEMORY");
        assert_eq!(denied(Some(3000), 43), "FARM_LOW_MEMORY");
        assert_eq!(denied(Some(2047), 44), "FARM_LOW_MEMORY");
        assert_eq!(denied(None, 44), "FARM_MEMORY_UNKNOWN");
        // Never keep a shared-page estimate through a pressure wait.
        assert_eq!(gate.pressure(), (0, 0, 0));
        let p = gate.enter_shared(1280, 44, || Some(2048)).unwrap();
        assert_eq!(p.startup_mib(), 1280);
        drop(p);
        assert_eq!(denied(Some(3000), 0), "FARM_LOW_MEMORY");
        assert_eq!(gate.kept(), 2);
    }

    #[test]
    fn never_wait_for_missing_counters_or_an_underfunded_group() {
        let gate = Admission::new(768, Some(3600)).with_pressure_wait(60_000);
        let denied = |cost, free| {
            gate.enter_with(cost, 0, || free, |_| panic!("unexpected wait"))
                .err()
                .unwrap()
                .0
        };
        assert_eq!(denied(1280, Some(0)), "FARM_LOW_MEMORY");
        gate.enter(1280, || Some(3600)).unwrap().keep(768, false);
        assert_eq!(denied(1280, None), "FARM_MEMORY_UNKNOWN");
        assert_eq!(denied(2304, Some(3000)), "FARM_LOW_MEMORY");
        assert_eq!(gate.pressure(), (0, 0, 0));
    }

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
        permit.keep(768, false);
        assert_eq!(gate.kept(), 1);
    }

    #[test]
    fn sustained_pressure_only_refuses_this_and_larger_live_boots() {
        let gate = Admission::new(768, Some(7100));
        gate.enter(1280, || Some(7100)).unwrap().keep(768, false);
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
