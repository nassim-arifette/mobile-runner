//! UI observations and the target matcher shared by taps and waits.

use super::Android;
use anyhow::{bail, ensure, Context, Result};
use std::{
    thread,
    time::{Duration, Instant},
};

fn capture_disconnected(error: &anyhow::Error, serial: &str) -> bool {
    let absent = format!("error: device '{serial}' not found");
    error.chain().any(|e| {
        let message = e.to_string();
        let message = message.trim_end();
        message.ends_with("device offline") || message.ends_with(&absent)
    })
}

/// Only retry a read from an owned emulator while ADB reconnects. A shell
/// command or gesture may already have taken effect when its connection drops.
fn read_screencap(
    owned_serial: Option<&str>,
    timeout: Duration,
    mut read: impl FnMut(Duration) -> Result<Vec<u8>>,
) -> Result<Vec<u8>> {
    let start = Instant::now();
    for delay_ms in [150, 300, 600, 1000, 1000] {
        let remaining = timeout
            .checked_sub(start.elapsed())
            .context("screenshot timed out")?;
        let delay = Duration::from_millis(delay_ms);
        match read(remaining) {
            Err(error)
                if start.elapsed() + delay < timeout
                    && owned_serial.is_some_and(|s| capture_disconnected(&error, s)) =>
            {
                thread::sleep(delay);
            }
            result => return result,
        }
    }
    read(
        timeout
            .checked_sub(start.elapsed())
            .context("screenshot timed out")?,
    )
}

// Only these two passive observations can be repeated after a lost reply.
#[derive(Clone, Copy)]
enum Observation<'a> {
    Snapshot { poll: bool },
    Wait(&'a str),
}

impl Observation<'_> {
    fn read(self, reader: &mut super::UiReader, budget: Duration) -> Result<Option<String>> {
        match self {
            Self::Snapshot { poll } => reader.read(budget, poll),
            Self::Wait(label) => reader.wait_for_exact(label, budget),
        }
    }
}

impl Android {
    fn observe_reader(
        &mut self,
        query: Observation<'_>,
        budget: Duration,
    ) -> Result<Option<Option<String>>> {
        let Some(reader) = self.ui_reader.as_mut() else {
            return Ok(None);
        };
        if matches!(query, Observation::Wait(_)) && !reader.extended {
            return Ok(None);
        }
        let started = Instant::now();
        if !reader.can_reconnect() {
            match query.read(reader, budget) {
                Err(error) if reader.lost_during_read(&error) => {}
                result => return result.map(Some),
            }
        }
        // Keep the original deadline. Do not retry malformed frames, a
        // server timeout, or a second failure on the replacement channel.
        let remaining = budget
            .checked_sub(started.elapsed())
            .context("Android UI observation timed out")?;
        let (reader, time) = self
            .reader_request(remaining)?
            .context("Android UI reader unavailable")?;
        query.read(reader, time).map(Some)
    }

    pub fn source(&mut self) -> Result<String> {
        self.source_until(None, false).map(|(xml, _)| xml)
    }

    fn dump_ui(&self, timeout: Duration) -> Result<Option<String>> {
        // Unique device-side path avoids collisions with other test clients.
        static DUMP: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        let counter = DUMP.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let path = format!(
            "/data/local/tmp/mobile-runner-{}-{counter}.xml",
            std::process::id()
        );
        // One ADB round trip per poll. Only process IDs and counters enter
        // this script. The caller parses the XML once for validation or lookup.
        let script =
            format!("trap 'rm -f {path}' EXIT; uiautomator dump {path} >/dev/null && cat {path}");
        match self.execute(&["shell", &script], timeout) {
            Ok(bytes) => Ok(Some(String::from_utf8(bytes)?)),
            Err(error)
                if error
                    .to_string()
                    .contains("null root node returned by UiTestAutomationBridge") =>
            {
                Ok(None)
            }
            Err(error) => Err(error),
        }
    }

    // A missing root interrupts a sequence of stable observations, even if a
    // subsequent read succeeds in this call.
    pub fn source_until(&mut self, until: Option<Instant>, poll: bool) -> Result<(String, bool)> {
        if let Some(reader) = &self.ui_reader {
            if poll && reader.taps {
                // Synchronous instrumentation injection already completed inside the guest;
                // fast polls do not need a blind 55 ms sleep before probing.
                self.last_input = None;
            } else {
                self.settle_input();
            }
        }
        // Starting UIAutomator on a cold guest under software translation can
        // already exhaust the normal 15-second ADB deadline.
        let seconds = if std::env::var("MOBILE_ANDROID_ACCEL").as_deref() == Ok("off") {
            30
        } else {
            15
        };
        let budget = Duration::from_secs(seconds).max(self.adb_timeout());
        // A foreground activity can detach its accessibility root for
        // several polls during onboarding. A plain read retries once.
        // wait_for can keep polling until its deadline. Never replay input.
        let deadline = until.unwrap_or_else(|| Instant::now() + budget);
        let mut timeout = budget;
        let mut pause = Duration::from_millis(100);
        let mut retried = false;
        loop {
            let xml = match self.observe_reader(Observation::Snapshot { poll }, timeout)? {
                Some(view) => view,
                None => self.dump_ui(timeout)?,
            };
            if let Some(xml) = xml {
                return Ok((xml, retried));
            }
            if (retried && until.is_none())
                || deadline.saturating_duration_since(Instant::now()) <= pause
            {
                bail!("Android UI unavailable: null root node");
            }
            thread::sleep(pause);
            let remaining = deadline.saturating_duration_since(Instant::now());
            if remaining.is_zero() {
                bail!("Android UI unavailable: null root node");
            }
            timeout = remaining.min(budget);
            pause = (pause * 2).min(Duration::from_millis(500));
            retried = true;
        }
    }

    fn emulator_png(&mut self) -> Result<Vec<u8>> {
        // Emulator generates its own filename. A private empty directory prevents
        // name collisions between simultaneous sessions and stale frames on failure.
        let dir = crate::capture::directory()?;
        let path = dir.path().to_str().context("non-UTF8 capture path")?;
        let reply = self.emu(&["screenrecord", "screenshot", path])?;
        ensure!(reply.trim() == "OK", "emulator screenshot failed");
        let file = dir.path().read_dir()?.next().context("no screenshot")??;
        ensure!(file.file_type()?.is_file(), "invalid screenshot");
        let image = crate::capture::read(&file.path())?;
        crate::android_png::validate(&image)?;
        Ok(image)
    }
    pub fn tap_element(&mut self, label: &str) -> Result<()> {
        let timeout = self.adb_timeout();
        if let Some((reader, timeout)) = self.reader_request(timeout)?.filter(|(r, _)| r.extended) {
            if reader.tap_exact(label, timeout)? {
                self.last_input = Some(Instant::now());
                return Ok(());
            }
            bail!("element not found: {label}");
        }
        let (x, y) = center(&self.source()?, label)?;
        self.tap(x, y)
    }

    pub fn wait_for_fast(
        &mut self,
        label: &str,
        timeout: Duration,
    ) -> Result<Option<Option<String>>> {
        if label.is_empty() || label.len() > 4096 {
            return Ok(None);
        }
        self.observe_reader(Observation::Wait(label), timeout)
    }

    fn raw_screencap_rgb(&mut self, timeout: Duration) -> Result<(u32, u32, Vec<u8>)> {
        let raw = self.execute(&["exec-out", "screencap"], timeout)?;
        decode_raw_screencap_rgb(raw)
    }

    /// Capture raw RGB pixels when possible so Studio previews can hash and
    /// downsample before PNG encoding (avoiding wasted zlib compression and validation).
    pub fn capture(&mut self) -> Result<crate::capture::Frame> {
        self.settle_input();
        let timeout = self.adb_timeout();
        if self.adb_direct.is_none() && self.console_capture {
            return Ok(crate::capture::Frame::Png(
                self.screenshot_png_fallback(timeout)?,
            ));
        }
        if let Ok((w, h, rgb)) = self.raw_screencap_rgb(timeout) {
            return Ok(crate::capture::Frame::Rgb { w, h, rgb });
        }
        Ok(crate::capture::Frame::Png(
            self.screenshot_png_fallback(timeout)?,
        ))
    }

    /// Ask the guest for an unchanged marker or a resized PNG before using ADB.
    pub fn preview_capture(
        &mut self,
        max_width: Option<u32>,
        previous: Option<&str>,
    ) -> Result<crate::capture::Frame> {
        self.settle_input();
        let timeout = self.adb_timeout();
        if let Ok(Some((reader, timeout))) = self.reader_request(timeout) {
            match reader.preview_fast(max_width, previous, timeout) {
                Ok(Some(frame)) => return Ok(frame),
                Ok(None) => {}
                // A reset during a frame read can leave a disconnected reader.
                // Recover before the next request, without replaying this one.
                Err(_) if reader.can_reconnect() => {}
                Err(_) => self.disconnect_reader(),
            }
        }
        self.capture()
    }

    fn screenshot_png_fallback(&mut self, timeout: Duration) -> Result<Vec<u8>> {
        if self.console_capture {
            if let Ok(image) = self.emulator_png() {
                return Ok(image);
            }
            self.console_capture = false;
        }
        let start = Instant::now();
        // A compositor transition can return a well-formed but transparent
        // frame. Retry the read once, never the action that preceded it.
        let args = ["exec-out", "screencap", "-p"];
        let serial = self.owned.as_ref().map(|_| self.serial.clone());
        let mut capture = |limit| {
            read_screencap(serial.as_deref(), limit, |left| {
                // A port can be reused after a crash. Never follow it to a new guest.
                if let Some(process) = &mut self.owned {
                    ensure!(
                        process.child.try_wait()?.is_none(),
                        "emulator exited during screenshot"
                    );
                }
                self.execute(&args, left)
            })
        };
        let image = capture(timeout)?;
        let Err(first) = crate::android_png::validate(&image) else {
            return Ok(image);
        };
        drop(image);
        let settle = Duration::from_millis(100);
        if start.elapsed() + settle >= timeout {
            return Err(first);
        }
        thread::sleep(settle);
        let remaining = timeout
            .checked_sub(start.elapsed())
            .context("screenshot timed out")?;
        let image = capture(remaining)?;
        crate::android_png::validate(&image).with_context(|| {
            let hint = if self.owned.is_some() {
                " Try a cold boot with MOBILE_ANDROID_GPU=swiftshader and MOBILE_ANDROID_QUICKBOOT=0."
            } else {
                ""
            };
            format!("Android returned an unusable screenshot twice (first: {first}).{hint}")
        })?;
        Ok(image)
    }
}

/// Decode Android's raw `screencap` (no `-p`) RGBA8888 output (12- or 16-byte header)
/// into tight RGB24 pixels, rejecting fully transparent transition frames.
fn decode_raw_screencap_rgb(mut raw: Vec<u8>) -> Result<(u32, u32, Vec<u8>)> {
    ensure!(raw.len() >= 16, "raw screencap header too short");
    let w = u32::from_le_bytes(raw[0..4].try_into().unwrap());
    let h = u32::from_le_bytes(raw[4..8].try_into().unwrap());
    let fmt = u32::from_le_bytes(raw[8..12].try_into().unwrap());
    ensure!(
        w > 0 && h > 0 && w <= 8192 && h <= 8192 && fmt == 1,
        "unsupported raw screencap format {fmt} ({w}x{h})"
    );
    let px_bytes = usize::try_from(u64::from(w) * u64::from(h) * 4)
        .context("raw screencap dimensions overflow")?;
    let header_len = if raw.len() == 16 + px_bytes {
        16
    } else if raw.len() == 12 + px_bytes {
        12
    } else {
        bail!(
            "unexpected raw screencap length {} for {w}x{h} RGBA8888",
            raw.len()
        );
    };
    // Drop the header and alpha in place. The three-byte write always ends
    // before the next four-byte read, even at the first pixel.
    let mut any_opaque = false;
    for (i, start) in (header_len..raw.len()).step_by(4).enumerate() {
        any_opaque |= raw[start + 3] != 0;
        raw.copy_within(start..start + 3, i * 3);
    }
    ensure!(any_opaque, "raw screencap frame is fully transparent");
    raw.truncate(px_bytes / 4 * 3);
    Ok((w, h, raw))
}

// Waits and taps must agree about which duplicate is first. Never pass a
// readiness check on one node and dispatch the gesture to a different one.
fn first_hit<'a>(doc: &'a roxmltree::Document<'_>, label: &str) -> Option<roxmltree::Node<'a, 'a>> {
    doc.descendants().find(|node| {
        node.is_element()
            && node.attribute("visible") != Some("false")
            && node.attribute("displayed") != Some("false")
            && ["text", "resource-id", "content-desc"]
                .iter()
                .any(|k| node.attribute(*k) == Some(label))
    })
}

pub fn center(xml: &str, label: &str) -> Result<(i32, i32)> {
    let doc = roxmltree::Document::parse(xml)?;
    let node = first_hit(&doc, label).with_context(|| format!("element not found: {label}"))?;
    let bounds = node.attribute("bounds").context("element has no bounds")?;
    let (x, y) = crate::snapshot::android_center(bounds).context("invalid element bounds")?;
    Ok((x.into(), y.into()))
}

#[derive(PartialEq)]
struct Target {
    identity: [String; 3],
    bounds: [u16; 4],
}

impl Target {
    fn find(
        doc: &roxmltree::Document<'_>,
        label: &str,
        actionable: bool,
        focused: bool,
    ) -> Option<Self> {
        let node = first_hit(doc, label)?;
        if focused
            && (node.attribute("focused") != Some("true")
                || node.attribute("enabled") != Some("true"))
        {
            return None;
        }
        let bounds = crate::snapshot::android_bounds(node.attribute("bounds")?)?;
        if actionable {
            let [x, y, r, b] = bounds;
            let (cx, cy) = (x + (r - x) / 2, y + (b - y) / 2);
            // Text inside a button may delegate the click to its parent.
            let button = node
                .ancestors()
                .find(|ancestor| ancestor.attribute("clickable") == Some("true"))?;
            let [l, t, right, bottom] =
                crate::snapshot::android_bounds(button.attribute("bounds")?)?;
            if !(l..right).contains(&cx) || !(t..bottom).contains(&cy) {
                return None;
            }
            for ancestor in node.ancestors() {
                if ancestor.attribute("enabled") != Some("true")
                    || ancestor.attribute("visible") == Some("false")
                    || ancestor.attribute("displayed") == Some("false")
                {
                    return None;
                }
                if ancestor == button {
                    break;
                }
            }
        }
        let identity = ["package", "resource-id", "class"]
            .map(|key| node.attribute(key).unwrap_or_default().to_owned());
        Some(Self { identity, bounds })
    }
}

/// Keep only the target's identity for the duration of a single wait.
#[derive(Default)]
pub(crate) struct Stability(Option<(Target, Instant)>);

impl Stability {
    pub fn observe(
        &mut self,
        doc: &roxmltree::Document<'_>,
        label: &str,
        actionable: bool,
        focused: bool,
        interrupted: bool,
        now: Instant,
    ) -> Option<Duration> {
        let Some(target) = Target::find(doc, label, actionable, focused) else {
            self.0 = None;
            return None;
        };
        if let Some((last, since)) = &self.0 {
            if !interrupted && last == &target {
                return Some(now.duration_since(*since));
            }
        }
        self.0 = Some((target, now));
        Some(Duration::ZERO)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ready_target_and_tap_agree_on_visibility_and_bounds() {
        let xml = r#"<hierarchy>
            <node text="Save" visible="false" bounds="[1,1][3,3]"/>
            <node text="Save" displayed="false" bounds="[2,2][4,4]"/>
            <node enabled="true" clickable="true" bounds="[20,30][90,80]">
                <node content-desc="Save" enabled="true" bounds="[30,35][71,76]"/>
            </node>
        </hierarchy>"#;
        let ready = |xml: &str| {
            Target::find(
                &roxmltree::Document::parse(xml).unwrap(),
                "Save",
                true,
                false,
            )
            .is_some()
        };
        assert!(ready(xml));
        assert_eq!(center(xml, "Save").unwrap(), (50, 55));
        assert!(!ready(&xml.replace("[20,30][90,80]", "[20,30][50,80]")));
        assert!(!ready(
            &xml.replace("clickable=\"true\"", "clickable=\"false\"")
        ));
        assert!(!ready(&xml.replacen(
            "enabled=\"true\"",
            "enabled=\"false\"",
            1
        )));
        for bad in ["[2,2][2,3]", "[-2,2][10,5]", "0,0,9,9", "[0,0][65536,1]"] {
            let bad_xml = xml.replace("[30,35][71,76]", bad);
            assert!(!ready(&bad_xml));
            assert!(center(&bad_xml, "Save").is_err());
        }
    }

    #[test]
    fn stability_tracks_target_geometry_instead_of_the_entire_page() {
        let mut state = Stability::default();
        let start = Instant::now();
        let mut sample = |millis, id: &str, bounds: &str| {
            let xml = format!(
                r#"<hierarchy><node text="{millis}"/><node resource-id="{id}" text="Done" bounds="{bounds}"/></hierarchy>"#
            );
            let doc = roxmltree::Document::parse(&xml).unwrap();
            state.observe(
                &doc,
                "Done",
                false,
                false,
                false,
                start + Duration::from_millis(millis),
            )
        };
        assert_eq!(sample(0, "a", "[0,0][10,10]"), Some(Duration::ZERO));
        assert_eq!(
            sample(50, "a", "[0,0][10,10]"),
            Some(Duration::from_millis(50))
        );
        // Same center, different bounds.
        assert_eq!(sample(100, "a", "[1,1][9,9]"), Some(Duration::ZERO));
        assert_eq!(sample(150, "b", "[1,1][9,9]"), Some(Duration::ZERO));
        assert_eq!(sample(200, "b", ""), None);
        assert_eq!(sample(250, "b", "[1,1][9,9]"), Some(Duration::ZERO));
    }

    #[test]
    fn only_a_transient_offline_emulator_capture_retries() {
        let mut calls = 0;
        let result = read_screencap(Some("emulator-5554"), Duration::from_secs(3), |remaining| {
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
            let failure = read_screencap(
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

    #[test]
    fn raw_screencap_encodes_valid_png_and_rejects_transparent() -> Result<()> {
        for hdr in [12usize, 16] {
            let mut raw = Vec::new();
            raw.extend_from_slice(&2u32.to_le_bytes());
            raw.extend_from_slice(&1u32.to_le_bytes());
            raw.extend_from_slice(&1u32.to_le_bytes());
            if hdr == 16 {
                raw.extend_from_slice(&0u32.to_le_bytes());
            }
            raw.extend_from_slice(&[255, 0, 0, 255, 0, 255, 0, 255]);
            let allocation = raw.as_ptr();
            let (w, h, rgb) = decode_raw_screencap_rgb(raw)?;
            assert_eq!(rgb.as_ptr(), allocation);
            assert_eq!(rgb, [255, 0, 0, 0, 255, 0]);
            let png = crate::capture::encode(w, h, &rgb)?;
            crate::android_png::validate(&png)?;
        }
        // Fully transparent frame must be rejected (matches android_png::validate).
        let mut empty = Vec::new();
        empty.extend_from_slice(&2u32.to_le_bytes());
        empty.extend_from_slice(&1u32.to_le_bytes());
        empty.extend_from_slice(&1u32.to_le_bytes());
        empty.extend_from_slice(&0u32.to_le_bytes());
        empty.extend_from_slice(&[0u8; 8]);
        assert!(decode_raw_screencap_rgb(empty.clone()).is_err());
        empty.pop();
        assert!(decode_raw_screencap_rgb(empty).is_err());
        Ok(())
    }
}
