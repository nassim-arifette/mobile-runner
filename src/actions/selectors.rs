//! Validation and UI probes shared by single-device tools and matrix steps.
use super::{
    tools::{Element, Tap, TapAndObserve, Wait},
    Device, Runner,
};
use crate::{
    android,
    poll::PollInterval,
    snapshot::{self, Expectation, Probe, Selector, Snapshot},
    tool_error::{invalid, preflight},
};
use anyhow::{bail, Context, Result};
use serde_json::{json, Value};
use std::{
    thread,
    time::{Duration, Instant},
};

impl Wait {
    pub(super) fn validate(&self) -> Result<()> {
        match (&self.label, &self.expect) {
            (Some(label), None) => {
                if label.is_empty() {
                    return Err(invalid("label cannot be empty"));
                }
                let stable = self.stable_ms.unwrap_or_default();
                if stable > 0 && stable >= self.timeout_ms.unwrap_or(10_000).min(120_000) {
                    return Err(invalid("stable_ms must be less than the wait timeout"));
                }
                Ok(())
            }
            (None, Some(expect)) => {
                if self.stable_ms.is_some() || self.actionable.is_some() || self.focused.is_some() {
                    return Err(invalid(
                        "stable_ms, actionable and focused at the top level require a label wait",
                    ));
                }
                expect.filter().validate()
            }
            _ => Err(invalid("supply either label or expect")),
        }
    }
}

impl Element {
    pub(super) fn validate(&self) -> Result<()> {
        match (&self.label, &self.selector) {
            (Some(label), None) if !label.is_empty() => Ok(()),
            (None, Some(s)) => s.validate(),
            _ => Err(invalid("supply either a non-empty label or selector")),
        }
    }
}

impl TapAndObserve {
    pub(super) fn validate(&self) -> Result<()> {
        if self.timeout_ms.is_some_and(|t| t > 15_000) {
            return Err(invalid("timeout_ms must be 0–15000"));
        }
        if let Some(page) = &self.snapshot {
            page.validate()?;
        }
        let previous = self
            .snapshot
            .as_ref()
            .and_then(|page| page.previous.as_deref());
        for tag in [self.if_tag.as_deref(), previous].into_iter().flatten() {
            if tag.len() != 16
                || !tag
                    .bytes()
                    .all(|c| c.is_ascii_hexdigit() && !c.is_ascii_uppercase())
            {
                return Err(invalid(
                    "use the tag returned by snapshot as if_tag or previous",
                ));
            }
        }
        if let Some(tag) = &self.if_tag {
            if self.selector.is_none() {
                return Err(invalid("if_tag requires a selector on the inspected page"));
            }
            if previous.is_some_and(|p| p != tag) {
                return Err(invalid(
                    "snapshot.previous and if_tag must use the same tag",
                ));
            }
        }
        if let Some(expect) = &self.expect {
            expect.filter().validate()?;
        }
        match (&self.label, &self.selector, self.x, self.y) {
            (Some(label), None, None, None) if !label.trim().is_empty() => Ok(()),
            (None, Some(s), None, None) => s.validate(),
            (None, None, Some(_), Some(_)) => Ok(()),
            _ => Err(invalid(
                "supply a non-empty label, a selector, or both x and y",
            )),
        }
    }
}

fn coordinates(selector: &Selector, observation: &Value) -> Result<Tap> {
    if selector.strict() && observation["truncated"] == true {
        return Err(preflight(
            "INCOMPLETE_SNAPSHOT",
            "cannot establish a unique match from a truncated UI tree",
        ));
    }
    if selector.strict() && observation["matches"].as_u64().unwrap_or_default() > 1 {
        return Err(preflight("AMBIGUOUS_SELECTOR", format!(
            "selector matched {} visible elements. Narrow the selector or specify a zero-based occurrence",
            observation["matches"]
        )));
    }
    let row = &observation["element"];
    if row.is_null() {
        return Err(preflight(
            "ELEMENT_NOT_FOUND",
            format!(
                "requested element not found among {} matches",
                observation["matches"]
            ),
        ));
    }
    if row["disabled"] == true {
        return Err(preflight(
            "ELEMENT_DISABLED",
            "the selected element is disabled",
        ));
    }
    let coord = |key: &str| {
        row[key]
            .as_u64()
            .and_then(|v| u16::try_from(v).ok())
            .ok_or_else(|| {
                preflight(
                    "ELEMENT_NOT_TAPPABLE",
                    "the selected element has no usable coordinates. Try a label tap",
                )
            })
    };
    Ok(Tap {
        x: coord("x")?,
        y: coord("y")?,
    })
}

impl Runner {
    pub(super) fn resolve_selector(
        &mut self,
        selector: Selector,
        page: &mut Snapshot,
        if_tag: Option<&str>,
    ) -> Result<Tap> {
        if matches!(self.current()?, Device::Vphone(_)) {
            return Err(preflight(
                "UNSUPPORTED_OPERATION",
                "vphone selector taps lack pixel coordinates. Use label instead",
            ));
        }
        page.probe = Some(Probe::Tap(selector.clone()));
        let before = self.inspect(page)?;
        page.probe = None;
        if page.previous.is_none() {
            page.previous = Some(before["tag"].as_str().context("missing UI tag")?.to_owned());
        }
        if let Some(expected) = if_tag {
            if before["tag"].as_str() != Some(expected) {
                return Err(preflight(
                    "SNAPSHOT_CHANGED",
                    "the selected page changed. Inspect it again before tapping",
                ));
            }
            if before["observation"]["truncated"] == true {
                return Err(preflight(
                    "INCOMPLETE_SNAPSHOT",
                    "cannot guard a tap on a truncated UI tree",
                ));
            }
        }
        let coords = coordinates(&selector, &before["observation"])?;
        if if_tag.is_some() && before["observation"]["on_page"] != true {
            return Err(preflight(
                "ELEMENT_OUTSIDE_SNAPSHOT",
                "inspect a page containing the selected control before tapping",
            ));
        }
        Ok(coords)
    }

    pub(super) fn tap_result(
        &mut self,
        a: TapAndObserve,
        final_page: Option<&Snapshot>,
    ) -> Result<Value> {
        a.validate()?;
        self.resume_if_paused()?;
        let mut page = a.snapshot.unwrap_or_default();
        if let Some(selector) = a.selector {
            let coords = self.resolve_selector(selector, &mut page, a.if_tag.as_deref())?;
            self.tap(coords)?;
        } else {
            // An Android label hit and the initial page can share one dump.
            let mut coords = a.x.zip(a.y).map(|(x, y)| Tap { x, y });
            if page.previous.is_none() {
                let before = if let (Some(label), Device::Android(d)) = (&a.label, self.current()?)
                {
                    let xml = d.source()?;
                    let (x, y) = android::center(&xml, label)?;
                    coords = Some(Tap {
                        x: x.try_into()?,
                        y: y.try_into()?,
                    });
                    snapshot::xml(&xml, None, &page)?
                } else {
                    self.inspect(&page)?
                };
                page.previous = Some(before["tag"].as_str().context("missing UI tag")?.to_owned());
            }
            if let Some(coords) = coords {
                self.tap(coords)?;
            } else {
                self.tap_element(Element {
                    label: a.label,
                    selector: None,
                })?;
            }
        }
        // The tap is committed. A timeout or read error must never cause it to be repeated.
        let result = poll(
            self,
            page,
            a.expect.as_ref(),
            a.timeout_ms.unwrap_or(3_000),
            None,
            final_page,
        );
        Ok(match result {
            Ok(mut result) => {
                result["tapped"] = json!(true);
                if result["timed_out"] == true {
                    result["observation_error"] =
                        json!("timed out waiting for the expected UI state");
                }
                result
            }
            Err(e) if a.expect.is_some() => {
                json!({"tapped":true,"matched":false,"observation_error":format!("{e:#}")})
            }
            Err(e) => json!({"tapped":true,"observation_error":format!("{e:#}")}),
        })
    }

    pub(super) fn wait_expectation(
        &mut self,
        expect: &Expectation,
        timeout_ms: Option<u32>,
        poll_ms: Option<u32>,
        final_page: Option<&Snapshot>,
    ) -> Result<Value> {
        let result = poll(
            self,
            Snapshot::default(),
            Some(expect),
            timeout_ms.unwrap_or(10_000).min(120_000),
            poll_ms,
            final_page,
        )?;
        if result["timed_out"] == true {
            return Err(preflight(
                "EXPECTATION_TIMEOUT",
                format!(
                    "timed out waiting for the expected UI state. Last observation: {}",
                    result["observation"]
                ),
            ));
        }
        Ok(result)
    }
}

/// A probe is independent of page filtering and unchanged-page suppression.
/// Observe at least once even with timeout_ms=0. Only reads can repeat.
fn poll(
    runner: &mut Runner,
    mut page: Snapshot,
    expect: Option<&Expectation>,
    timeout: u32,
    poll_ms: Option<u32>,
    final_page: Option<&Snapshot>,
) -> Result<Value> {
    // The tap's baseline decides when to stop. The caller's final page
    // decides which elements to return and when to suppress them.
    let baseline = page.previous.clone();
    if let Some(options) = final_page {
        page = options.clone();
    }
    page.probe = expect.cloned().map(Probe::Expect);
    let deadline = Instant::now() + Duration::from_millis(timeout.into());
    let mut interval = match expect {
        Some(_) => PollInterval::new(poll_ms),
        None => PollInterval::relaxed(poll_ms),
    };
    loop {
        let mut result = runner.inspect(&page)?;
        let changed = baseline.as_deref() != result["tag"].as_str();
        let observation = result
            .as_object_mut()
            .and_then(|obj| obj.remove("observation"));
        let matched = match (expect, &observation) {
            (Some(expect), Some(obs)) => expect.satisfied(obs)?,
            (None, None) => changed,
            _ => bail!("incomplete UI observation"),
        };
        let remaining = deadline.saturating_duration_since(Instant::now());
        let delay = interval.next_delay();
        if matched || remaining.is_zero() || (expect.is_none() && remaining < delay) {
            let mut out = json!({"changed":changed});
            out["snapshot"] = result;
            if let Some(obs) = observation {
                out["observation"] = obs;
                out["matched"] = json!(matched);
                out["timed_out"] = json!(!matched);
            }
            return Ok(out);
        }
        // A short timeout or a slow polling interval still gets a last probe.
        thread::sleep(delay.min(remaining));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::actions::tools::{decode, matrix_step};

    #[test]
    fn strict_and_indexed_taps_resolve_against_the_current_tree() -> Result<()> {
        let rows = r#"<app><node text="Delete" bounds="[10,0][40,8]"/><node text="Delete" bounds="[80,12][100,22]"/></app>"#;
        let mut page: Snapshot = decode(json!({"limit":1}))?;
        let strict: Selector = decode(json!({"label":"Delete"}))?;
        page.probe = Some(Probe::Tap(strict.clone()));
        let result = snapshot::xml(rows, None, &page)?;
        assert_eq!(result["observation"]["matches"], 2);
        let Err(e) = coordinates(&strict, &result["observation"]) else {
            panic!("a duplicate selector cannot tap");
        };
        assert_eq!(crate::tool_error::code(&e), Some("AMBIGUOUS_SELECTOR"));
        let indexed: Selector = decode(json!({"label":"Delete","occurrence":1}))?;
        page.probe = Some(Probe::Tap(indexed.clone()));
        let result = snapshot::xml(rows, None, &page)?;
        let tap = coordinates(&indexed, &result["observation"])?;
        assert_eq!((tap.x, tap.y), (90, 17));
        assert!(coordinates(
            &strict,
            &json!({"truncated":true,"matches":1,"element":{"x":4,"y":1}})
        )
        .is_err());
        Ok(())
    }

    #[test]
    fn absence_cannot_be_inferred_from_an_incomplete_tree() -> Result<()> {
        let mut page: Snapshot = decode(json!({"selector":{"role":"button"}}))?;
        let expect: Expectation = decode(json!({"absent":{"id":"stale"}}))?;
        page.probe = Some(Probe::Expect(expect.clone()));
        let tree = json!({"elements":[{"identifier":"new","role":"label"}],"truncated":true});
        let result = snapshot::guest(tree, &page)?;
        assert!(expect.satisfied(&result["observation"]).is_err());
        Ok(())
    }

    #[test]
    fn secure_text_and_clipped_fields_are_never_exact_matches() -> Result<()> {
        let screen = format!(
            r#"<app><node password="true" resource-id="pass" text="東京"/><node text="{}"/></app>"#,
            "a".repeat(220)
        );
        let mut page: Snapshot = decode(json!({"selector":{"label":"東京"}}))?;
        let expect: Expectation = decode(json!({"visible":{"label":"東京"}}))?;
        page.probe = Some(Probe::Expect(expect.clone()));
        let result = snapshot::xml(&screen, None, &page)?;
        assert_eq!(result["elements"], json!([]));
        assert!(!expect.satisfied(&result["observation"])?);
        assert!(!result.to_string().contains("東京"));
        let clipped: Selector = decode(json!({"label":format!("{}…", "a".repeat(192))}))?;
        assert!(clipped.validate().is_err());
        Ok(())
    }

    #[test]
    fn preflight_checks_both_action_and_observation() {
        let tap = matrix_step("tap_and_observe").unwrap();
        let wait = matrix_step("wait_for").unwrap();
        for bad in [
            json!({"selector":{"label":"A","strict":true,"occurrence":0}}),
            json!({"selector":{"label":"A","unknown":true}}),
            json!({"selector":{"label":"A"},"snapshot":{"limit":0}}),
            json!({"selector":{"label":"A"},"expect":{"visible":{}}}),
            json!({"x":3,"y":4,"label":"A"}),
        ] {
            assert!(tap(&bad).is_err(), "{bad}");
        }
        assert!(wait(&json!({"expect":{"enabled":{"label":"Confirm"}}})).is_ok());
        assert!(wait(&json!({"expect":{"visible":{"id":"ok"}},"label":"Confirm"})).is_err());
    }
}
