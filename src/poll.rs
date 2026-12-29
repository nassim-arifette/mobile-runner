//! Timing policy for local and simulator UI observations.
use std::time::{Duration, Instant};

/// Default waits start this short. A read of an x86Sim screen takes about
/// 25 ms, so the first reads of a wait keep a phone busy a third of the time.
const SHORTEST: Duration = Duration::from_millis(40);
const LONGEST: Duration = Duration::from_millis(500);

/// The pause between two reads of a screen. An explicit interval stays fixed.
/// Otherwise the pause is an eighth of the time already waited, so that a
/// label is seen soon after it shows and a long wait reads rarely. It is at
/// least as long as the last read took, which spares a busy host, and at most
/// 100, 200, 400, then 500 ms.
pub(crate) struct PollInterval {
    fixed: Option<Duration>,
    paced: bool,
    most: Duration,
    started: Instant,
    read_at: Instant,
}

impl PollInterval {
    /// For a wait on a condition that the caller stated.
    pub(crate) fn new(poll_ms: Option<u32>) -> Self {
        Self::starting(poll_ms, Instant::now())
    }

    /// For a wait on any change. Always the longest pauses: an early read
    /// could take a screen that the app is still building for the result.
    pub(crate) fn relaxed(poll_ms: Option<u32>) -> Self {
        Self {
            paced: false,
            ..Self::new(poll_ms)
        }
    }

    fn starting(poll_ms: Option<u32>, now: Instant) -> Self {
        Self {
            fixed: poll_ms.map(|ms| Duration::from_millis(ms.clamp(50, 5000).into())),
            paced: true,
            most: Duration::from_millis(100),
            started: now,
            read_at: now,
        }
    }

    /// Call it right after a read. The next read starts when the pause ends.
    pub(crate) fn next_delay(&mut self) -> Duration {
        self.delay_at(Instant::now())
    }

    fn delay_at(&mut self, now: Instant) -> Duration {
        if let Some(fixed) = self.fixed {
            return fixed;
        }
        let read = now.saturating_duration_since(self.read_at);
        let share = now.saturating_duration_since(self.started) / 8;
        let delay = if self.paced {
            share.max(read).max(SHORTEST).min(self.most)
        } else {
            self.most
        };
        self.most = (self.most * 2).min(LONGEST);
        self.read_at = now + delay;
        delay
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The pauses of a wait whose reads each take `read` ms.
    fn pauses(poll: &mut PollInterval, read: u64, count: usize) -> Vec<u64> {
        let mut now = poll.started;
        (0..count)
            .map(|_| {
                now += Duration::from_millis(read);
                let delay = poll.delay_at(now);
                now += delay;
                delay.as_millis() as u64
            })
            .collect()
    }

    fn default() -> PollInterval {
        PollInterval::starting(None, Instant::now())
    }

    #[test]
    fn a_requested_interval_stays_fixed() {
        for (requested, expected) in [(0, 50), (100, 100), (6000, 5000)] {
            let mut fixed = PollInterval::new(Some(requested));
            for _ in 0..3 {
                assert_eq!(fixed.next_delay(), Duration::from_millis(expected));
            }
        }
    }

    #[test]
    fn quick_reads_repeat_soon_and_a_long_wait_reads_rarely() {
        let pauses = pauses(&mut default(), 25, 60);
        assert_eq!(pauses[..5], [40; 5]);
        assert!(pauses.windows(2).all(|p| p[0] <= p[1]), "{pauses:?}");
        assert_eq!(pauses.last(), Some(&500));
        // A label that shows after a second is seen within 130 ms, and the
        // first ten seconds take fewer than 40 reads.
        let mut spent = 0;
        let reads = pauses
            .iter()
            .take_while(|pause| {
                let within = spent < 10_000;
                assert!(spent > 1_000 || **pause <= 130, "{pauses:?}");
                spent += 25 + **pause;
                within
            })
            .count();
        assert!((20..40).contains(&reads), "{reads} reads: {pauses:?}");
    }

    #[test]
    fn slow_reads_never_wait_longer_than_the_former_schedule() {
        // A busy host: each pause lasts as long as the read before it.
        assert_eq!(pauses(&mut default(), 90, 4), [90; 4]);
        // An Android hierarchy dump that takes a second.
        assert_eq!(pauses(&mut default(), 1000, 5), [100, 200, 400, 500, 500]);
    }

    #[test]
    fn a_wait_for_any_change_keeps_the_longer_pauses() {
        assert_eq!(
            pauses(&mut PollInterval::relaxed(None), 25, 5),
            [100, 200, 400, 500, 500]
        );
    }
}
