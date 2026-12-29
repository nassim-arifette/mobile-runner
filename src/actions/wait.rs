//! Wait policies. Drivers with native waits own their polling loop.
use super::{
    done,
    tools::{Ready, Wait},
    Device, Reply, Runner,
};
use crate::{android, poll::PollInterval, x86sim::WaitScreen};
use anyhow::{bail, ensure, Context, Result};
use std::{
    thread,
    time::{Duration, Instant},
};

/// Owned by one matrix step. A standalone wait drops this observation.
pub(super) enum WaitObservation {
    Xml(String),
    X86Sim(WaitScreen),
}

struct Conditions {
    stable: Duration,
    actionable: bool,
    focused: bool,
}

impl Conditions {
    fn from_wait(a: &Wait) -> Self {
        Self {
            stable: Duration::from_millis(a.stable_ms.unwrap_or_default().into()),
            actionable: a.actionable.unwrap_or_default(),
            focused: a.focused.unwrap_or_default(),
        }
    }

    fn requires_android(&self) -> bool {
        self.actionable || self.focused || !self.stable.is_zero()
    }

    fn timed_out(&self, label: &str) -> anyhow::Error {
        let mut conditions = Vec::new();
        if self.actionable {
            conditions.push("clickable".to_owned());
        }
        if self.focused {
            conditions.push("focused".to_owned());
        }
        if !self.stable.is_zero() {
            conditions.push(format!("stable for {} ms", self.stable.as_millis()));
        }
        let mut reason = format!("timed out waiting for {label:?}");
        if !conditions.is_empty() {
            reason.push_str(" to be ");
            reason.push_str(&conditions.join(" and "));
        }
        anyhow::anyhow!(reason)
    }
}

fn visible_label(doc: &roxmltree::Document<'_>, label: &str) -> bool {
    const ATTRIBUTES: &[&str] = &[
        "text",
        "content-desc",
        "resource-id",
        "label",
        "name",
        "value",
    ];
    doc.descendants().any(|node| {
        node.attribute("visible") != Some("false")
            && node.attribute("displayed") != Some("false")
            && ATTRIBUTES
                .iter()
                .any(|key| node.attribute(*key) == Some(label))
    })
}

impl Runner {
    pub(super) fn wait_ready(&mut self, a: Ready) -> Result<Reply> {
        let timeout = Duration::from_millis(a.timeout_ms.unwrap_or(180_000).min(5_400_000).into());
        match (self.current()?, a.android) {
            (Device::Vphone(d), _) => d.wait_ready(timeout)?,
            (Device::Android(d), Some(mode)) => d.wait_ready(mode, timeout)?,
            _ => {}
        }
        Ok(done())
    }

    pub(super) fn wait_for(&mut self, a: Wait) -> Result<Reply> {
        a.validate()?;
        self.resume_if_paused()?;
        if let Some(expect) = &a.expect {
            let mut result = self.wait_expectation(expect, a.timeout_ms, a.poll_ms, None)?;
            let mut reply = serde_json::json!({"ok":true,"matched":true});
            reply["observation"] = result["observation"].take();
            return Ok(reply.into());
        }
        self.await_label(&a)?;
        Ok(done())
    }

    pub(super) fn await_label(&mut self, a: &Wait) -> Result<Option<WaitObservation>> {
        let label = a.label.as_deref().context("missing label")?;
        let timeout = Duration::from_millis(a.timeout_ms.unwrap_or(10000).min(120000).into());
        let conditions = Conditions::from_wait(a);
        let device = self.current()?;
        if conditions.requires_android() {
            ensure!(
                matches!(device, Device::Android(_)),
                "stable_ms, actionable and focused require an Android target"
            );
            ensure!(
                conditions.stable.is_zero() || conditions.stable < timeout,
                "stable_ms must be less than the wait timeout"
            );
        }
        match device {
            Device::Isim(d) => d.wait_for(label, timeout, a.poll_ms)?,
            Device::X86Sim(d) => {
                return Ok(Some(WaitObservation::X86Sim(
                    d.wait_for(label, timeout, a.poll_ms)?,
                )));
            }
            Device::Vphone(d) => {
                ensure!(
                    a.poll_ms.is_none(),
                    "vphoned controls the poll interval. Omit poll_ms"
                );
                d.wait_for(label, timeout)?;
            }
            Device::Remote(_) | Device::Android(_) => {
                if !conditions.requires_android() {
                    if let Device::Android(d) = device {
                        if let Some(found) = d.wait_for_fast(label, timeout)? {
                            return match found {
                                Some(xml) => Ok(Some(WaitObservation::Xml(xml))),
                                None => bail!("timed out waiting for {label:?}"),
                            };
                        }
                    }
                }
                return self.poll_label(label, a.poll_ms, timeout, conditions);
            }
        }
        Ok(None)
    }

    fn poll_label(
        &mut self,
        label: &str,
        poll_ms: Option<u32>,
        timeout: Duration,
        conditions: Conditions,
    ) -> Result<Option<WaitObservation>> {
        let until = Instant::now() + timeout;
        let mut poll = PollInterval::new(poll_ms);
        let mut stability = android::Stability::default();

        loop {
            // Appium can answer directly. Fall back to the XML tree only
            // when the driver cannot answer, never on a definite miss.
            let found = match self.current()? {
                Device::Remote(d) => d.visible_label(label)?,
                _ => None,
            };
            if found == Some(true) {
                return Ok(None);
            }
            let mut stable_in = Duration::MAX;
            if found.is_none() {
                let (xml, interrupted) = match self.current()? {
                    Device::Android(d) => d.source_until(Some(until), true)?,
                    _ => (self.xml()?, false),
                };
                let doc = roxmltree::Document::parse(&xml)?;
                if conditions.requires_android() {
                    let now = Instant::now();
                    if let Some(elapsed) = stability.observe(
                        &doc,
                        label,
                        conditions.actionable,
                        conditions.focused,
                        interrupted,
                        now,
                    ) {
                        if elapsed >= conditions.stable && (timeout.is_zero() || now <= until) {
                            return Ok(Some(WaitObservation::Xml(xml)));
                        }
                        if poll_ms.is_none() {
                            stable_in = conditions.stable.saturating_sub(elapsed);
                        }
                    }
                } else if visible_label(&doc, label) {
                    return Ok(Some(WaitObservation::Xml(xml)));
                }
            }
            let delay = poll.next_delay().min(stable_in);
            let remaining = until
                .checked_duration_since(Instant::now())
                .ok_or_else(|| conditions.timed_out(label))?;
            thread::sleep(remaining.min(delay));
            if Instant::now() >= until {
                return Err(conditions.timed_out(label));
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn xml_fallback_checks_exact_visible_attributes() {
        let doc = roxmltree::Document::parse(
            r#"<app>
                <node content-desc="Café"/>
                <node resource-id="id/send"/>
                <node name="Not Saved"/>
                <node visible="false" text="Saved"/>
                <node displayed="false" value="Saved"/>
            </app>"#,
        )
        .unwrap();
        assert!(visible_label(&doc, "Café"));
        assert!(visible_label(&doc, "id/send"));
        assert!(!visible_label(&doc, "Saved"));
    }
}
