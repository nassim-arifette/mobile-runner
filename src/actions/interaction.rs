//! Inputs and screen reads. A combined action sends its gesture exactly once.
use super::{
    done,
    tools::{Element, Empty, Key, Swipe, Tap, TapAndObserve, Text},
    Device, Reply, Runner,
};
use crate::{
    android,
    poll::PollInterval,
    snapshot::{self, Snapshot},
};
use anyhow::{bail, ensure, Context, Result};
use serde_json::{json, Value};
use std::{
    thread,
    time::{Duration, Instant},
};

enum Target {
    Label(Element),
    Coordinates(Tap),
}

impl Target {
    fn parse(label: Option<String>, x: Option<u16>, y: Option<u16>) -> Result<Self> {
        match (label, x, y) {
            (Some(label), None, None) if !label.trim().is_empty() => {
                Ok(Self::Label(Element { label }))
            }
            (None, Some(x), Some(y)) => Ok(Self::Coordinates(Tap { x, y })),
            _ => bail!("supply either a non-empty label or both x and y"),
        }
    }
}

fn android_input(text: &str) -> Result<String> {
    ensure!(
        text.bytes().all(|b| matches!(b, 32..=126)) && !text.contains("%s"),
        "use printable ASCII without literal %s"
    );
    Ok(format!(
        "'{}'",
        text.replace('\'', "'\\''").replace(' ', "%s")
    ))
}

impl Runner {
    pub(super) fn type_text(&mut self, a: Text) -> Result<Reply> {
        match self.current()? {
            Device::Android(d) => d.input_text(&android_input(&a.text)?)?,
            Device::Remote(d) => d.type_text(&a.text)?,
            Device::Vphone(d) => d.paste(&a.text)?,
            Device::Isim(d) => d.type_text(&a.text)?,
            Device::X86Sim(d) => d.type_text(&a.text)?,
        }
        Ok(done())
    }

    pub(super) fn press_key(&mut self, a: Key) -> Result<Reply> {
        match self.current()? {
            Device::Android(d) => d.key(&a.key)?,
            Device::Vphone(d) => d.key(&a.key)?,
            Device::Isim(d) => d.key(&a.key)?,
            Device::X86Sim(d) => d.key(&a.key)?,
            Device::Remote(d) => {
                let name = match a.key.as_str() {
                    "home" => "home",
                    "volume_up" => "volumeUp",
                    "volume_down" => "volumeDown",
                    _ => bail!("unsupported Appium key: {}", a.key),
                };
                d.mobile("pressButton", json!({"name": name}))?;
            }
        }
        Ok(done())
    }

    pub fn preview(&mut self, live: bool) -> Result<crate::capture::Frame> {
        let frame = self.frame()?;
        // Only explicit live monitoring keeps a visible device awake.
        if live {
            self.last_active = Instant::now();
        }
        Ok(frame)
    }

    pub(crate) fn frame(&mut self) -> Result<crate::capture::Frame> {
        Ok(crate::capture::Frame::Png(match self.current()? {
            Device::Android(d) => d.screenshot()?,
            Device::Vphone(d) => {
                let booting = d.booting();
                let frame = d.capture()?;
                if booting && !d.booting() {
                    self.last_active = Instant::now();
                }
                return Ok(frame);
            }
            Device::Remote(d) => d.screenshot()?,
            Device::Isim(d) => d.screenshot()?,
            Device::X86Sim(d) => d.screenshot()?,
        }))
    }

    pub(super) fn screenshot(&mut self, _: Empty) -> Result<Reply> {
        Ok(Reply::Image(self.frame()?.png()?))
    }

    pub(super) fn tap(&mut self, a: Tap) -> Result<Reply> {
        let (x, y) = (a.x.into(), a.y.into());
        match self.current()? {
            Device::Android(d) => d.tap(x, y)?,
            Device::Vphone(d) => d.gesture(x, y, None)?,
            Device::Isim(d) => d.tap(x, y)?,
            Device::X86Sim(d) => d.tap(x, y)?,
            Device::Remote(d) => {
                d.mobile(
                    "tap",
                    json!({"x":f64::from(x)/d.scale,"y":f64::from(y)/d.scale}),
                )?;
            }
        }
        Ok(done())
    }

    pub(super) fn swipe(&mut self, a: Swipe) -> Result<Reply> {
        let ms = a.duration_ms.unwrap_or(300);
        ensure!((20..=10000).contains(&ms), "duration must be 20..10000 ms");
        let (x, y, tx, ty) = (a.x.into(), a.y.into(), a.to_x.into(), a.to_y.into());
        match self.current()? {
            Device::Android(d) => d.swipe(x, y, tx, ty, ms)?,
            Device::Vphone(d) => d.gesture(x, y, Some((tx, ty, ms)))?,
            Device::Isim(d) => d.swipe(x, y, tx, ty, ms)?,
            Device::X86Sim(d) => d.swipe(x, y, tx, ty, ms)?,
            Device::Remote(d) => {
                d.mobile(
                    "dragFromToForDuration",
                    json!({"fromX":f64::from(x)/d.scale,"fromY":f64::from(y)/d.scale,"toX":f64::from(tx)/d.scale,"toY":f64::from(ty)/d.scale,"duration":ms as f64/1000.0}),
                )?;
            }
        }
        Ok(done())
    }

    pub(super) fn xml(&mut self) -> Result<String> {
        match self.current()? {
            Device::Android(d) => d.source(),
            Device::Remote(d) => d.source(),
            Device::Vphone(_) => bail!("use screenshot to inspect vphone"),
            Device::Isim(_) => bail!("use snapshot to inspect isim"),
            Device::X86Sim(_) => bail!("use snapshot to inspect x86Sim"),
        }
    }

    pub(super) fn source(&mut self, _: Empty) -> Result<Reply> {
        let xml = self.xml()?;
        // wait_for and tap_element already parse the Android dump themselves.
        if matches!(self.device, Some(Device::Android(_))) {
            roxmltree::Document::parse(&xml).context("invalid UI hierarchy")?;
        }
        Ok(Reply::Text(xml))
    }

    pub fn inspect(&mut self, a: &Snapshot) -> Result<Value> {
        a.validate()?;
        self.resume_if_paused()?;
        let result = match self.current()? {
            Device::Android(d) => snapshot::xml(&d.source()?, None, a),
            Device::Remote(d) => snapshot::xml(&d.source()?, Some(d.scale), a),
            Device::Vphone(d) => snapshot::guest(d.ui_tree()?, a),
            Device::Isim(d) => d.snapshot(a),
            Device::X86Sim(d) => d.snapshot(a),
        };
        self.last_active = Instant::now();
        result
    }

    pub(super) fn snapshot(&mut self, a: Snapshot) -> Result<Reply> {
        Ok(self.inspect(&a)?.into())
    }

    pub(super) fn tap_element(&mut self, a: Element) -> Result<Reply> {
        ensure!(!a.label.is_empty(), "label cannot be empty");
        match self.current()? {
            Device::Android(d) => {
                let (x, y) = android::center(&d.source()?, &a.label)?;
                d.tap(x, y)?;
            }
            Device::Remote(d) => d.tap_label(&a.label)?,
            Device::Vphone(d) => d.tap_label(&a.label)?,
            Device::Isim(d) => d.tap_label(&a.label)?,
            Device::X86Sim(d) => d.tap_label(&a.label)?,
        }
        Ok(done())
    }

    pub(super) fn tap_and_observe(&mut self, a: TapAndObserve) -> Result<Reply> {
        let timeout = a.timeout_ms.unwrap_or(3000);
        ensure!(timeout <= 15000, "timeout_ms must be 0–15000");
        let mut page = a.snapshot.unwrap_or_default();
        page.validate()?;
        let target = Target::parse(a.label, a.x, a.y)?;
        let target = self.baseline(&mut page, target)?;
        match target {
            Target::Label(element) => self.tap_element(element)?,
            Target::Coordinates(coords) => self.tap(coords)?,
        };
        Ok(self.observe_tap(&page, Duration::from_millis(timeout.into())))
    }

    fn baseline(&mut self, page: &mut Snapshot, mut target: Target) -> Result<Target> {
        if let Some(tag) = &page.previous {
            ensure!(
                tag.len() == 16
                    && tag
                        .bytes()
                        .all(|c| c.is_ascii_hexdigit() && !c.is_ascii_uppercase()),
                "use the tag returned by snapshot as previous"
            );
            return Ok(target);
        }

        // Resolve an Android label on the same XML used for the baseline.
        let before =
            if let (Target::Label(element), Device::Android(d)) = (&target, self.current()?) {
                let xml = d.source()?;
                let (x, y) = android::center(&xml, &element.label)?;
                target = Target::Coordinates(Tap {
                    x: x.try_into()?,
                    y: y.try_into()?,
                });
                snapshot::xml(&xml, None, page)?
            } else {
                self.inspect(page)?
            };
        page.previous = Some(before["tag"].as_str().context("missing UI tag")?.to_owned());
        Ok(target)
    }

    // Only reads may repeat. Report a disconnect as an observation error so
    // the caller knows the gesture was already sent.
    fn observe_tap(&mut self, page: &Snapshot, timeout: Duration) -> Reply {
        let deadline = Instant::now() + timeout;
        let mut poll = PollInterval::new(None);
        loop {
            let result = match self.inspect(page) {
                Ok(result) => result,
                Err(e) => {
                    return json!({"tapped":true,"observation_error":format!("{e:#}")}).into();
                }
            };
            let changed = result["unchanged"] != true;
            let remaining = deadline.saturating_duration_since(Instant::now());
            let interval = poll.next_delay();
            if changed || remaining < interval {
                return json!({"tapped":true,"changed":changed,"snapshot":result}).into();
            }
            thread::sleep(interval);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tap_requires_one_complete_target() {
        assert!(Target::parse(Some("Café".into()), None, None).is_ok());
        assert!(Target::parse(None, Some(0), Some(0)).is_ok());
        assert!(Target::parse(Some(" ".into()), None, None).is_err());
        assert!(Target::parse(None, None, Some(1)).is_err());
        assert!(Target::parse(Some("Next".into()), Some(1), Some(2)).is_err());
    }

    #[test]
    fn android_shell_text_preserves_quotes_and_rejects_ambiguous_escapes() {
        assert_eq!(android_input("I'm here").unwrap(), "'I'\\''m%shere'");
        assert!(android_input("100%safe").is_err());
        assert!(android_input("Café").is_err());
    }
}
