//! One device session. Fleet owns cross-session coordination and locking.
//! Tool handlers live with their domain. The catalog defines the wire contract.
mod discovery;
mod guest;
mod interaction;
mod matrix;
mod scroll;
mod selectors;
mod startup;
mod tools;
mod wait;

pub use discovery::doctor;
pub(crate) use matrix::MatrixRun;
pub use tools::{catalog, LocalIos};
pub(crate) use tools::{matrix_names, matrix_step, tool_kind, ToolKind};

use self::tools::Empty;
use crate::{
    android::Android, appium::Appium, capture::Frame, isim::Isim, vphone::Vphone, x86sim::X86Sim,
};
use anyhow::{bail, ensure, Context, Result};
use serde_json::{json, Value};
use std::time::{Duration, Instant};

enum Device {
    Android(Box<Android>),
    Isim(Box<Isim>),
    Remote(Appium),
    Vphone(Box<Vphone>),
    X86Sim(Box<X86Sim>),
}

pub enum Reply {
    Text(String),
    Image(Vec<u8>),
}

impl From<Value> for Reply {
    fn from(v: Value) -> Self {
        Self::Text(v.to_string())
    }
}

/// Longest wait after refused idle pauses, as a power of two idle windows.
const MAX_REFUSAL_SHIFT: u32 = 4;

pub struct Runner {
    device: Option<Device>,
    last_active: Instant,
    /// Idle pauses refused in a row, and when the last one was.
    refused: Option<(Instant, u32)>,
    /// The screen just before the idle monitor paused the device. Only shown
    /// while that pause lasts.
    still: Option<Frame>,
}

impl Default for Runner {
    fn default() -> Self {
        Self {
            device: None,
            last_active: Instant::now(),
            refused: None,
            still: None,
        }
    }
}

impl Runner {
    /// Only a device started here can identify its host process. An ADB
    /// serial, guest PID or remote endpoint is never a host process ID.
    pub(crate) fn profile_source(&self) -> crate::profile::Source {
        use crate::profile::Source;
        match self.device.as_ref() {
            Some(Device::Android(d)) => d.profile_source(),
            Some(Device::Vphone(d)) => Source::process(d.host_pid()),
            Some(Device::X86Sim(d)) => Source::phone(d.phone.clone()),
            _ => Source::Unavailable,
        }
    }

    fn free(&self) -> Result<()> {
        ensure!(self.device.is_none(), "session active; call stop first");
        Ok(())
    }

    fn current(&mut self) -> Result<&mut Device> {
        let d = self
            .device
            .as_mut()
            .context("start or attach a device first")?;
        if let Device::Android(a) = d {
            a.check()?;
        }
        Ok(d)
    }

    pub fn screen_ready(&self) -> Option<bool> {
        match self.device.as_ref()? {
            Device::Isim(d) => Some(d.ready),
            _ => None,
        }
    }

    pub fn engine(&self) -> Option<&'static str> {
        self.device.as_ref().map(|d| match d {
            Device::Android(_) => "Android",
            Device::Vphone(_) => "vphone",
            Device::Remote(_) => "Appium",
            Device::Isim(_) => "isim",
            Device::X86Sim(_) => "x86Sim",
        })
    }

    pub fn detail(&self) -> Option<String> {
        self.device.as_ref().and_then(|d| match d {
            Device::Android(a) => {
                let s = a.info.summary();
                if s.is_empty() {
                    None
                } else {
                    Some(s)
                }
            }
            Device::Vphone(v) => Some(match v.vm.as_ref().and_then(|vm| vm["summary"].as_str()) {
                Some(spec) => format!("iPhone · {spec}"),
                None => "iPhone · iOS (vphone)".to_string(),
            }),
            Device::Remote(_) => Some("iOS · Appium".to_string()),
            Device::Isim(d) => Some(format!("Compatibility · isim · {}", d.preset)),
            Device::X86Sim(d) => Some(d.detail()),
        })
    }

    pub(crate) fn can_trim_memory(&self) -> bool {
        matches!(&self.device, Some(Device::Android(d)) if d.can_trim_memory())
    }

    /// A failed verification keeps the full resident allowance for this copy.
    pub(crate) fn trim_restored_copy(&self, ram_mib: u32) -> bool {
        #[cfg(windows)]
        {
            matches!(&self.device, Some(Device::Android(d)) if d.trim_restored_copy(ram_mib))
        }
        #[cfg(not(windows))]
        {
            let _ = ram_mib;
            false
        }
    }

    pub fn is_disposable_vphone(&self) -> bool {
        matches!(&self.device, Some(Device::Vphone(v)) if v.is_disposable())
    }

    /// An Android device this runner did not start: `stop` disconnects it and
    /// leaves it running.
    pub fn attached_android(&self) -> bool {
        matches!(&self.device, Some(Device::Android(a)) if !a.is_owned())
    }

    /// Whether the device is gone for good: an Android emulator this runner
    /// started whose process has exited. The session can do nothing more.
    pub fn device_gone(&mut self) -> bool {
        match &mut self.device {
            Some(Device::Android(a)) => a.emulator_exited(),
            _ => false,
        }
    }

    /// A runner with an Android device, as a start or attach leaves it. No adb
    /// command runs while it exists or when it is dropped, if the device was
    /// attached or its emulator process has exited.
    #[cfg(test)]
    pub(crate) fn test_android(device: Android) -> Self {
        Self {
            device: Some(Device::Android(Box::new(device))),
            last_active: Instant::now(),
            refused: None,
            still: None,
        }
    }

    pub fn profile_id(&self) -> Option<&str> {
        match self.device.as_ref()? {
            Device::Android(a) => a.info.avd.as_deref(),
            Device::Vphone(v) => v.vm.as_ref()?["path"].as_str(),
            Device::Isim(d) => Some(&d.preset),
            Device::X86Sim(d) => Some(&d.phone),
            Device::Remote(_) => None,
        }
    }

    pub fn is_paused(&self) -> bool {
        match self.device.as_ref() {
            Some(Device::Android(a)) => a.paused,
            Some(Device::Vphone(v)) => v.paused,
            Some(Device::X86Sim(d)) => d.paused,
            _ => false,
        }
    }

    pub fn resume_if_paused(&mut self) -> Result<()> {
        self.still = None;
        match self.device.as_mut() {
            Some(Device::Android(a)) if a.paused => a.resume(),
            Some(Device::Vphone(v)) if v.paused => v.resume(),
            Some(Device::X86Sim(d)) if d.paused => d.pause(false),
            _ => Ok(()),
        }
    }

    /// Runs a read-only tool for an observer, such as an agent watching a
    /// device under manual control. It never resumes a paused device, and it
    /// does not count as activity, so the idle monitor still pauses on time.
    pub fn observe(&mut self, name: &str, args: Value) -> Result<Reply> {
        ensure!(!self.is_paused(), "the device is paused");
        let idle_since = self.last_active;
        let result = self.call(name, args);
        self.last_active = idle_since;
        result
    }

    /// Pauses a device that no call has used for `max_idle`. Returns whether it
    /// did, or why the device refused. `keep_still` keeps its last screen for
    /// Studio. Members of a live group can sleep before any page shows them.
    pub fn pause_if_idle(&mut self, max_idle: Duration, keep_still: bool) -> Result<bool> {
        // Each attempt makes x86Sim read the host's process list. After a
        // refusal wait another idle window, twice as long each time, until a
        // call uses the device.
        let refused = self
            .refused
            .map_or(0, |(at, n)| if at == self.last_active { n } else { 0 });
        let wait = max_idle.saturating_mul(1 << refused.min(MAX_REFUSAL_SHIFT));
        if self.is_paused() || self.last_active.elapsed() < wait {
            return Ok(false);
        }
        let result = match self.device.as_mut() {
            Some(Device::Android(a)) => {
                // Failing to read the screen does not keep the emulator awake.
                let still = (keep_still && a.serial.starts_with("emulator-"))
                    .then(|| a.preview_capture(Some(480), None).ok())
                    .flatten();
                a.pause().map(|()| still)
            }
            Some(Device::Vphone(v)) if !v.booting() => v.pause().map(|()| None),
            Some(Device::X86Sim(d)) => d.sleep(keep_still),
            _ => return Ok(false),
        };
        match result {
            Ok(still) => self.still = still,
            Err(error) => {
                self.touch();
                self.refused = Some((self.last_active, refused + 1));
                return Err(error);
            }
        }
        Ok(true)
    }

    /// Starts a new idle window, for work that does not go through `call`.
    pub(crate) fn touch(&mut self) {
        self.last_active = Instant::now();
    }

    pub fn has_still(&self) -> bool {
        self.still.is_some()
    }

    fn pause_device(&mut self, _: Empty) -> Result<Reply> {
        if !self.is_paused() {
            // Android can resume inside an action and leave an older screen.
            self.still = None;
        }
        match self.current()? {
            Device::Android(a) => a.pause()?,
            Device::Vphone(v) => v.pause()?,
            Device::Remote(_) => bail!("pause_device is not supported on remote Appium"),
            Device::Isim(_) => bail!("pause is unavailable for isim"),
            Device::X86Sim(d) => d.pause(true)?,
        }
        Ok(json!({"paused":true}).into())
    }

    fn resume_device(&mut self, _: Empty) -> Result<Reply> {
        self.last_active = Instant::now();
        match self.current()? {
            Device::Android(a) => a.resume()?,
            Device::Vphone(v) => v.resume()?,
            Device::Remote(_) => bail!("resume_device is not supported on remote Appium"),
            Device::Isim(_) => bail!("resume is unavailable for isim"),
            Device::X86Sim(d) => d.pause(false)?,
        }
        Ok(json!({"resumed":true}).into())
    }

    pub fn serial(&self) -> Option<String> {
        match self.device.as_ref() {
            Some(Device::Android(a)) => Some(a.serial.clone()),
            _ => None,
        }
    }

    pub fn close(&mut self) -> Result<()> {
        self.still = None;
        match self.device.as_mut() {
            Some(Device::Vphone(v)) if v.is_disposable() => {
                let result = v.stop_disposable();
                self.device = None;
                return result;
            }
            Some(Device::Android(d)) => d.stop()?,
            Some(Device::Remote(d)) => d.close()?,
            Some(Device::Isim(d)) => {
                let result = d.stop();
                self.device = None;
                return result;
            }
            Some(Device::X86Sim(d)) => {
                // A failed acknowledgement must not retain the phone lock
                // or replay a shutdown when this runner gets dropped.
                let result = d.stop();
                self.device = None;
                return result;
            }
            _ => {}
        }
        self.device = None;
        Ok(())
    }

    fn stop(&mut self, _: Empty) -> Result<Reply> {
        self.close()?;
        Ok(done())
    }
}

impl Drop for Runner {
    fn drop(&mut self) {
        let _ = self.close();
    }
}

fn done() -> Reply {
    json!({"ok":true}).into()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn observing_never_counts_as_activity() {
        let mut runner = Runner::default();
        let idle = Instant::now()
            .checked_sub(Duration::from_secs(60))
            .unwrap_or_else(Instant::now);
        runner.last_active = idle;
        // No device, so both fail, after the runner records the call or not.
        assert!(runner.observe("screenshot", json!({})).is_err());
        assert_eq!(runner.last_active, idle);
        assert!(runner.call("screenshot", json!({})).is_err());
        assert!(runner.last_active > idle);
    }

    #[test]
    fn refused_idle_pause_waits_for_another_idle_window() {
        // Physical phones refuse a pause before any ADB call.
        let mut runner = Runner::test_android(Android::test("fixture", false, None));
        let idle = Instant::now()
            .checked_sub(Duration::from_secs(60))
            .unwrap_or_else(Instant::now);
        runner.last_active = idle;
        let limit = Duration::from_secs(20);
        let refusal = runner.pause_if_idle(limit, true).unwrap_err();
        assert_eq!(refusal.to_string(), "only emulators can pause");
        let refused = runner.last_active;
        assert!(refused > idle && !runner.has_still());
        // The next pass of the monitor does not try again.
        assert!(!runner.pause_if_idle(limit, true).unwrap());
        assert_eq!(runner.last_active, refused);
        // Each refusal in a row doubles the wait, up to 16 idle windows.
        for windows in [2, 4, 8, 16, 16] {
            let wait = limit * windows;
            for (idle, tries) in [(wait - Duration::from_secs(5), false), (wait, true)] {
                let Some(since) = Instant::now().checked_sub(idle) else {
                    return; // The host started a moment ago.
                };
                let refusals = runner.refused.unwrap().1;
                runner.last_active = since;
                runner.refused = Some((since, refusals));
                assert_eq!(
                    runner.pause_if_idle(limit, true).is_err(),
                    tries,
                    "{windows}"
                );
            }
        }
        // A call starts over.
        runner.last_active = idle;
        assert!(runner.pause_if_idle(limit, true).is_err());
        assert_eq!(runner.refused.unwrap().1, 1);
    }

    #[test]
    fn a_still_is_shown_only_while_its_idle_pause_lasts() {
        let png = |frame: Frame| frame.png().unwrap();
        let mut runner = Runner::test_android(Android::test("emulator-5554", true, None));
        runner.still = Some(Frame::Png(vec![1, 2, 3]));
        assert!(runner.has_still());
        // Reading it neither wakes the device nor counts as activity.
        let idle = runner.last_active;
        for live in [false, true] {
            let frame = runner.preview_since(live, Some(384), None).unwrap();
            assert_eq!(png(frame), [1, 2, 3]);
        }
        assert!(runner.is_paused());
        assert_eq!(runner.last_active, idle);
        // A pause on purpose does not interrupt the one it confirms.
        assert!(runner.call("pause_device", json!({})).is_ok());
        assert!(runner.has_still());
        // The next owner of this name must never see it.
        let mut closed = Runner::default();
        closed.still = Some(Frame::Png(vec![4]));
        closed.close().unwrap();
        assert!(!closed.has_still());
    }

    #[test]
    fn swipe_duration_accepts_inclusive_limits_and_defaults_missing_or_null() {
        let mut args = json!({"x":2, "y":1, "to_x":4, "to_y":6});
        let duration = |args: &Value| tools::decode::<tools::Swipe>(args).unwrap().duration_ms();
        assert_eq!(duration(&args), 300);
        for (ms, expected) in [(Value::Null, 300), (json!(20), 20), (json!(10_000), 10_000)] {
            args["duration_ms"] = ms;
            assert_eq!(duration(&args), expected);
        }
    }

    #[test]
    fn discovery_and_invalid_ui_calls_do_not_resume_a_paused_device() {
        let mut runner = Runner::test_android(Android::test("fixture", true, None));
        let idle = runner.last_active;
        for (name, args) in [
            ("android_action", json!({"action":"list"})),
            ("android_stats", json!({})),
            ("app_status", json!({"id":"org.example.demo"})),
            (
                "app_status",
                json!({"id":"org.example.demo","verify_apk_sha256":"a".repeat(64)}),
            ),
        ] {
            assert!(runner.call(name, args).is_ok());
            assert_eq!(runner.last_active, idle);
        }
        for (name, args) in [
            ("android_action", json!({"action":"trim_memory"})),
            ("type_text", json!({"text":"東京"})),
            ("press_key", json!({"key":"lock"})),
            ("android_action", json!({"action":"invalid"})),
            ("app_status", json!({"id":"com.example; id"})),
            (
                "app_status",
                json!({"id":"org.example.demo","verify_apk_sha256":"x".repeat(64)}),
            ),
            (
                "swipe",
                json!({"x":2,"y":1,"to_x":4,"to_y":6,"duration_ms":19}),
            ),
            (
                "scroll_until",
                json!({"x":2,"y":1,"to_x":4,"to_y":6,"duration_ms":10001,
                                      "selector":{"label":"Café ☕"}}),
            ),
            ("snapshot", json!({"limit":0})),
            ("wait_for", json!({"expect":{"visible":{}}})),
            ("tap_element", json!({"selector":{}})),
            ("tap_and_observe", json!({"x":2,"y":1,"label":"Save"})),
            (
                "scroll_until",
                json!({"x":3,"y":3,"to_x":3,"to_y":3,"selector":{"label":"Café"}}),
            ),
            ("tap", json!({"x":2})),
        ] {
            let Err(error) = runner.call(name, args) else {
                panic!("{name} accepted invalid arguments")
            };
            assert_eq!(
                crate::tool_error::code(&error),
                Some("INVALID_ARGUMENT"),
                "{name}"
            );
            assert!(runner.is_paused(), "{name}");
            assert_eq!(runner.last_active, idle, "{name}");
        }
    }
}
