//! Inputs and screen reads. A combined action sends its gesture exactly once.
use super::{
    done,
    tools::{Element, Empty, Key, Swipe, Tap, TapAndObserve, Text},
    Device, Reply, Runner,
};
use crate::snapshot::{self, Snapshot};
use anyhow::{bail, ensure, Context, Result};
use serde_json::{json, Value};
use std::time::Instant;

fn android_input(text: &str) -> Result<String> {
    super::validate_android_text(text)?;
    Ok(format!(
        "'{}'",
        text.replace('\'', "'\\''").replace(' ', "%s")
    ))
}

impl Runner {
    pub(super) fn type_text(&mut self, a: Text) -> Result<Reply> {
        match self.current()? {
            Device::Android(d) => d.input_text(&a.text, &android_input(&a.text)?)?,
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

    pub fn preview_since(
        &mut self,
        live: bool,
        max_width: Option<u32>,
        previous: Option<&str>,
    ) -> Result<crate::capture::Frame> {
        let frame = match self.current()? {
            Device::Android(d) => d.preview_capture(max_width, previous)?,
            Device::Vphone(d) => {
                let booting = d.booting();
                let frame = d.preview_capture(max_width, previous)?;
                if booting && !d.booting() {
                    self.last_active = Instant::now();
                }
                frame
            }
            Device::X86Sim(d) => d.preview_capture(max_width, previous)?,
            Device::Remote(d) => crate::capture::Frame::Png(d.screenshot()?),
            Device::Isim(d) => crate::capture::Frame::Png(d.screenshot()?),
        };
        // Only explicit live monitoring keeps a visible device awake.
        if live {
            self.last_active = Instant::now();
        }
        Ok(frame)
    }

    pub(crate) fn frame(&mut self) -> Result<crate::capture::Frame> {
        match self.current()? {
            Device::Android(d) => d.capture(),
            Device::Vphone(d) => {
                let booting = d.booting();
                let frame = d.capture()?;
                if booting && !d.booting() {
                    self.last_active = Instant::now();
                }
                Ok(frame)
            }
            Device::Remote(d) => Ok(crate::capture::Frame::Png(d.screenshot()?)),
            Device::Isim(d) => Ok(crate::capture::Frame::Png(d.screenshot()?)),
            Device::X86Sim(d) => Ok(crate::capture::Frame::Png(d.screenshot()?)),
        }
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
        a.validate()?;
        self.resume_if_paused()?;
        if let Some(selector) = a.selector {
            let coords = self.resolve_selector(selector, &mut Snapshot::default())?;
            return self.tap(coords);
        }
        let label = a.label.context("missing label")?;
        match self.current()? {
            Device::Android(d) => d.tap_element(&label)?,
            Device::Remote(d) => d.tap_label(&label)?,
            Device::Vphone(d) => d.tap_label(&label)?,
            Device::Isim(d) => d.tap_label(&label)?,
            Device::X86Sim(d) => d.tap_label(&label)?,
        }
        Ok(done())
    }

    pub(super) fn tap_and_observe(&mut self, a: TapAndObserve) -> Result<Reply> {
        Ok(self.tap_result(a)?.into())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tap_requires_one_complete_target() {
        let validate = |args| super::super::validate_step("tap_and_observe", &args);
        assert!(validate(json!({"label":"Café"})).is_ok());
        assert!(validate(json!({"x":0,"y":0})).is_ok());
        assert!(validate(json!({"label":" "})).is_err());
        assert!(validate(json!({"y":1})).is_err());
        assert!(validate(json!({"label":"Next","x":1,"y":2})).is_err());
    }

    #[test]
    fn android_shell_text_preserves_quotes_and_rejects_ambiguous_escapes() {
        assert_eq!(android_input("I'm here").unwrap(), "'I'\\''m%shere'");
        assert!(android_input("100%safe").is_err());
        assert!(android_input("Café").is_err());
    }
}
