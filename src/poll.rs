//! Timing policy for local and simulator UI observations.
use std::time::Duration;

/// An explicit interval stays fixed. Otherwise back off to two reads per second.
pub(crate) struct PollInterval {
    delay: Duration,
    fixed: bool,
}

impl PollInterval {
    pub(crate) fn new(poll_ms: Option<u32>) -> Self {
        Self {
            delay: Duration::from_millis(poll_ms.unwrap_or(100).clamp(50, 5000).into()),
            fixed: poll_ms.is_some(),
        }
    }

    pub(crate) fn next_delay(&mut self) -> Duration {
        let delay = self.delay;
        if !self.fixed {
            self.delay = (delay * 2).min(Duration::from_millis(500));
        }
        delay
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn backoff_caps_only_the_default_interval() {
        let mut default = PollInterval::new(None);
        for ms in [100, 200, 400, 500, 500] {
            assert_eq!(default.next_delay(), Duration::from_millis(ms));
        }
        for (requested, expected) in [(0, 50), (100, 100), (6000, 5000)] {
            let mut fixed = PollInterval::new(Some(requested));
            for _ in 0..3 {
                assert_eq!(fixed.next_delay(), Duration::from_millis(expected));
            }
        }
    }
}
