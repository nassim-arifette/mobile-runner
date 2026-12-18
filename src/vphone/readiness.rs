//! Read-only probes for the guest app service and first-boot migration.

use super::Vphone;
use anyhow::{bail, ensure, Context, Result};
use serde_json::json;
use std::{
    thread,
    time::{Duration, Instant},
};

// An attached Linux guest may also have VM metadata via its CID. Only the
// session that booted a VM checks installation progress or prepares its screen.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Startup {
    Attached,
    Started,
    Installing,
    Clearing(Instant),
    Checked,
}

impl Startup {
    pub(super) fn needs_display(self) -> bool {
        !matches!(self, Self::Attached | Self::Checked)
    }

    pub(super) fn observe(&mut self, installing: bool, now: Instant) {
        if !self.needs_display() {
            return;
        }
        if installing {
            *self = Self::Installing;
        } else if *self == Self::Installing {
            *self = Self::Clearing(now);
        }
    }
}

fn unsupported_settle(err: &anyhow::Error) -> bool {
    let message = err.to_string().to_ascii_lowercase();
    message.starts_with("vphoned setup.settle failed:")
        && [
            "unknown method",
            "method not found",
            "unsupported method",
            "unknown_method",
            "-32601",
        ]
        .iter()
        .any(|reason| message.contains(reason))
}

impl Vphone {
    pub fn booting(&self) -> bool {
        // The firmware exposes a placeholder VGA framebuffer until iOS starts its display.
        let elapsed = self.attached_at.elapsed();
        (self.size == (640, 480) && elapsed < Duration::from_secs(600))
            || (self.startup == Startup::Installing && elapsed < Duration::from_secs(3600))
    }

    pub fn wait_ready(&mut self, timeout: Duration) -> Result<()> {
        let deadline = Instant::now() + timeout;
        self.wait_apps(deadline)?;
        if !self.startup.needs_display() {
            return Ok(());
        }

        // On a fresh restore apps.list can already return hundreds of apps.
        // Everything below is read-only. Never replay a launch, unlock or tap.
        // Older daemons lack setup.settle and can still show the progress bar.
        loop {
            self.capture()?;
            let delay = match self.startup {
                Startup::Installing => Duration::from_secs(8),
                Startup::Clearing(since) => {
                    let remaining = Duration::from_secs(3).saturating_sub(since.elapsed());
                    if remaining.is_zero() {
                        self.wait_apps(deadline)?;
                        break;
                    }
                    remaining
                }
                _ => break,
            };
            let left = deadline.saturating_duration_since(Instant::now());
            if left <= delay {
                thread::sleep(left);
                bail!("vphoned app service not ready: iOS installation screen has not cleared");
            }
            thread::sleep(delay);
        }
        self.wait_migration(deadline)?;
        self.startup = Startup::Checked;
        Ok(())
    }

    fn wait_migration(&self, deadline: Instant) -> Result<()> {
        let guest = self.guest()?;
        loop {
            let left = deadline.saturating_duration_since(Instant::now());
            // Two samples at least a second apart, with transport headroom.
            ensure!(
                left >= Duration::from_secs(3),
                "vphoned app service not ready: allow more time to check iOS migration"
            );
            let budget = left.min(Duration::from_secs(35));
            let params = json!({
                "timeout_ms": budget.as_millis() - 1500,
                "poll_ms": 1000, "stable_polls": 2
            });
            let started = Instant::now();
            match guest.rpc("setup.settle", params, budget) {
                Ok(reply) if reply["settled"] == true => return Ok(()),
                Ok(reply) if reply["settled"] == false => {
                    // Bound the poll rate even if a daemon returns immediately.
                    thread::sleep(Duration::from_secs(1).saturating_sub(started.elapsed()));
                }
                Ok(_) => bail!("invalid vphoned setup.settle response"),
                Err(e) if unsupported_settle(&e) => return Ok(()),
                Err(e) => {
                    return Err(e).context("vphoned app service not ready: checking iOS migration")
                }
            }
        }
    }

    fn wait_apps(&self, deadline: Instant) -> Result<()> {
        let guest = self.guest()?;
        let mut interval = Duration::from_millis(250);
        // QMP becomes available well before iOS does. Probe a read-only RPC,
        // never the caller's install, launch or input operation.
        loop {
            let budget = deadline
                .saturating_duration_since(Instant::now())
                .clamp(Duration::from_millis(1), Duration::from_secs(8));
            let error = match guest.rpc("apps.list", json!({}), budget) {
                Ok(_) => return Ok(()),
                Err(e) => e,
            };
            #[cfg(any(windows, target_os = "linux"))]
            guest.ensure_alive()?;
            let remaining = deadline.saturating_duration_since(Instant::now());
            if remaining.is_zero() {
                return Err(error).context("vphoned app service not ready");
            }
            thread::sleep(remaining.min(interval));
            if Instant::now() >= deadline {
                return Err(error).context("vphoned app service not ready");
            }
            interval = (interval * 2).min(Duration::from_secs(2));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn migration_fallback_requires_an_unsupported_method() {
        for error in [
            "unknown method",
            "method not found",
            "unknown_method",
            "-32601",
        ] {
            assert!(unsupported_settle(&anyhow::anyhow!(
                "vphoned setup.settle failed: {error}"
            )));
        }
        for error in [
            "vphoned setup.settle failed: busy",
            "connection dropped",
            "unknown method",
        ] {
            assert!(!unsupported_settle(&anyhow::anyhow!("{error}")));
        }
    }

    #[test]
    fn installation_must_stay_clear_across_repeated_waits() {
        let now = Instant::now();
        let mut startup = Startup::Started;
        startup.observe(false, now);
        assert_eq!(startup, Startup::Started);
        startup.observe(true, now);
        assert_eq!(startup, Startup::Installing);
        startup.observe(false, now);
        let later = now + Duration::from_secs(2);
        startup.observe(false, later);
        assert_eq!(startup, Startup::Clearing(now));
        startup.observe(true, later);
        startup.observe(false, later);
        assert_eq!(startup, Startup::Clearing(later));
        for state in [Startup::Attached, Startup::Checked] {
            let mut unchanged = state;
            unchanged.observe(true, now);
            assert_eq!(unchanged, state);
            assert!(!unchanged.needs_display());
        }
    }
}
