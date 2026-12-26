//! Ephemeral observations scoped to a single sequence under the session lock.
use super::{
    tools::{decode, Element, TapAndObserve, Wait},
    wait::WaitObservation,
    Device, Runner,
};
use crate::{
    android,
    snapshot::{self, Snapshot},
};
use anyhow::{bail, Result};
use serde_json::Value;
use std::time::Instant;

/// A label match can feed the next Android tap. A projected page is
/// produced only by the last applicable step under the session lock.
enum Seen {
    Label(String, WaitObservation),
    Page(Value),
}

pub(crate) struct MatrixRun<'a> {
    runner: &'a mut Runner,
    matched: Option<Seen>,
}

impl<'a> MatrixRun<'a> {
    pub(crate) fn new(runner: &'a mut Runner) -> Self {
        Self {
            runner,
            matched: None,
        }
    }

    /// Compare under the same device lock as the install. Clear any label
    /// observation even if no replacement is needed.
    pub(crate) fn apk_matches(&mut self, package: &str, digest: &str) -> Result<bool> {
        self.matched = None;
        self.runner.resume_if_paused()?;
        let Device::Android(device) = self.runner.current()? else {
            bail!("skip_matching_apk requires an Android device");
        };
        let matches = device.compare_apk(package, digest) == Some(true);
        self.runner.last_active = Instant::now();
        Ok(matches)
    }

    pub(crate) fn step(
        &mut self,
        name: &str,
        args: Value,
        final_page: Option<&Snapshot>,
    ) -> Result<()> {
        let last = self.matched.take();
        let r = &mut self.runner;
        if name == "wait_for" {
            let wait: Wait = decode(args)?;
            wait.validate()?;
            r.resume_if_paused()?;
            if let Some(expect) = &wait.expect {
                let mut result =
                    r.wait_expectation(expect, wait.timeout_ms, wait.poll_ms, final_page)?;
                if final_page.is_some() {
                    self.matched = Some(Seen::Page(result["snapshot"].take()));
                }
            } else {
                let observation = r.await_label(&wait)?;
                if matches!(r.device, Some(Device::Android(_) | Device::X86Sim(_))) {
                    self.matched = wait
                        .label
                        .zip(observation)
                        .map(|(label, screen)| Seen::Label(label, screen));
                }
            }
            r.last_active = Instant::now();
            return Ok(());
        }
        if let ("tap_element", Some(Seen::Label(label, WaitObservation::Xml(xml)))) = (name, last) {
            let element: Element = decode(args)?;
            element.validate()?;
            if element.label.as_ref() == Some(&label) {
                let (x, y) = android::center(&xml, &label)?;
                let Device::Android(device) = r.current()? else {
                    bail!("Android session changed during matrix")
                };
                device.tap(x, y)?;
            } else {
                r.tap_element(element)?;
            }
            r.last_active = Instant::now();
            return Ok(());
        }
        if name == "tap_and_observe" {
            let tap: TapAndObserve = decode(args)?;
            // An expectation examines the whole tree. A change-only tap
            // must keep its own page shape for the before/after comparison.
            let reusable = final_page.filter(|output| {
                tap.expect.is_some()
                    || output.same_projection(tap.snapshot.as_ref().unwrap_or(&Snapshot::default()))
            });
            let mut result = r.tap_result(tap, reusable)?;
            if let Some(error) = result["observation_error"].as_str() {
                bail!("tap accepted, do not replay it. Observation failed: {error}");
            }
            if reusable.is_some() {
                self.matched = Some(Seen::Page(result["snapshot"].take()));
            }
            return Ok(());
        }
        r.call(name, args)?;
        Ok(())
    }

    pub(crate) fn finish(self, options: &Snapshot) -> Result<Value> {
        match self.matched {
            Some(Seen::Label(_, WaitObservation::Xml(xml))) => snapshot::xml(&xml, None, options),
            Some(Seen::Label(_, WaitObservation::X86Sim(screen))) => screen.snapshot(options),
            Some(Seen::Page(page)) => Ok(page),
            None => self.runner.inspect(options),
        }
    }
}
