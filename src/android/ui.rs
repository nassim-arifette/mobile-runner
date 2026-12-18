//! UI observations and the target matcher shared by taps and waits.

use super::Android;
use anyhow::{bail, ensure, Context, Result};
use std::{
    thread,
    time::{Duration, Instant},
};

impl Android {
    pub fn source(&mut self) -> Result<String> {
        self.source_until(None).map(|(xml, _)| xml)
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
    pub fn source_until(&mut self, until: Option<Instant>) -> Result<(String, bool)> {
        if self.ui_reader.is_some() {
            self.settle_input();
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
            let xml = if let Some(reader) = self.ui_reader.as_mut() {
                reader.read(timeout)?
            } else {
                self.dump_ui(timeout)?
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

    pub fn screenshot(&mut self) -> Result<Vec<u8>> {
        self.settle_input();
        if self.console_capture {
            if let Ok(image) = self.emulator_png() {
                return Ok(image);
            }
            self.console_capture = false;
        }
        // A compositor transition can return a well-formed but transparent
        // frame. Retry the read once, never the action that preceded it.
        let args = ["exec-out", "screencap", "-p"];
        let timeout = self.adb_timeout();
        let start = Instant::now();
        let image = self.execute(&args, timeout)?;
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
        let image = self.execute(&args, remaining)?;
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
}
