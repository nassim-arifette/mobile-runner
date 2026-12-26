//! Briefly losing a restored emulator can interrupt a screenshot or a
//! package check. Keep recovery separate from Android::execute. An input
//! or install may already have taken effect when its connection drops.

use super::Android;
use anyhow::{Context, Result};
use std::time::{Duration, Instant};

impl Android {
    /// Only for passive observations. Check the original child before each
    /// read, since a new emulator can reuse the same port after a crash.
    pub(in crate::android) fn observe_adb(
        &mut self,
        timeout: Duration,
        read: impl Fn(&Self, Duration) -> Result<Vec<u8>>,
    ) -> Result<Vec<u8>> {
        let serial = self.owned.as_ref().map(|_| self.serial.clone());
        retry_read(serial.as_deref(), timeout, |left| {
            self.check()?;
            read(self, left)
        })
    }
}

fn disconnected(error: &anyhow::Error, serial: &str) -> bool {
    let absent = format!("device '{serial}' not found");
    error.chain().any(|cause| {
        let message = cause.to_string();
        let message = message.trim_end();
        let Some(prefix) = message
            .strip_suffix("device offline")
            .or_else(|| message.strip_suffix(&absent))
        else {
            return false;
        };
        prefix.is_empty()
            || ["error: ", "adb.exe: ", "adb: ", "ADB rejected request: "]
                .iter()
                .any(|p| prefix.ends_with(p))
    })
}

fn retry_read(
    owned_serial: Option<&str>,
    timeout: Duration,
    mut read: impl FnMut(Duration) -> Result<Vec<u8>>,
) -> Result<Vec<u8>> {
    let start = Instant::now();
    let mut delays = [150, 300, 600, 1000, 1000].into_iter();
    loop {
        let remaining = timeout
            .checked_sub(start.elapsed())
            .filter(|t| !t.is_zero())
            .context("ADB observation timed out")?;
        match read(remaining) {
            Err(error) if owned_serial.is_some_and(|s| disconnected(&error, s)) => {
                let Some(delay) = delays.next().map(Duration::from_millis) else {
                    return Err(error);
                };
                if start.elapsed() + delay >= timeout {
                    return Err(error);
                }
                std::thread::sleep(delay);
            }
            result => return result,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use anyhow::{anyhow, bail};

    #[test]
    fn recognize_sdk_and_direct_adb_failures_for_the_exact_serial() {
        for message in [
            "adb.exe: device 'emulator-5554' not found\r\n",
            "adb: device offline",
            "ADB rejected request: device 'emulator-5554' not found",
            "adb exited with exit status: 1: error: device offline",
        ] {
            let error = anyhow!(message).context("package check");
            assert!(disconnected(&error, "emulator-5554"));
        }
        for message in [
            "adb: device 'emulator-5556' not found",
            "adb: device 'emulator-5554' not found in package",
            "adb: device unauthorized",
            "app reported device offline",
            "permission denied",
        ] {
            assert!(!disconnected(&anyhow!(message), "emulator-5554"));
        }
    }

    #[test]
    fn attached_devices_and_expired_budgets_cannot_replay_a_read() {
        let mut attached = Android::test("emulator-5554", false, None);
        let calls = std::cell::Cell::new(0);
        let read = |_: &Android, _: Duration| {
            calls.set(calls.get() + 1);
            bail!("adb.exe: device 'emulator-5554' not found");
        };
        assert!(attached.observe_adb(Duration::ZERO, read).is_err());
        assert_eq!(calls.get(), 0);
        assert!(attached.observe_adb(Duration::from_secs(2), read).is_err());
        assert_eq!(calls.get(), 1);
    }

    #[test]
    fn only_a_transient_offline_emulator_read_retries() {
        let mut calls = 0;
        let result = retry_read(Some("emulator-5554"), Duration::from_secs(3), |remaining| {
            calls += 1;
            if calls == 1 {
                bail!("adb exited with exit status: 255: error: device offline");
            }
            if calls == 2 {
                bail!("adb exited with exit status: 255: error: device 'emulator-5554' not found");
            }
            assert!(remaining < Duration::from_secs(3));
            Ok(vec![42])
        });
        assert_eq!(result.unwrap(), [42]);
        assert_eq!(calls, 3);
        for (owned, timeout, message) in [
            (false, 1000, "device offline"),
            (true, 20, "device offline"),
            (true, 1000, "device unauthorized"),
            (true, 1000, "error: device 'emulator-5556' not found"),
            (false, 1000, "error: device 'emulator-5554' not found"),
            (true, 1000, "error: file not found"),
        ] {
            let mut attempts = 0;
            let failure = retry_read(
                owned.then_some("emulator-5554"),
                Duration::from_millis(timeout),
                |_| {
                    attempts += 1;
                    bail!(message)
                },
            );
            assert!(failure.is_err());
            assert_eq!(attempts, 1);
        }
    }
}
