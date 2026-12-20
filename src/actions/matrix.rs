//! Ephemeral observations scoped to a single sequence under the session lock.
use super::{
    tools::{decode, Element, Wait},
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

/// A final wait can supply the snapshot. Only Android can reuse a match
/// for the next tap. The session lock covers the entire sequence.
pub(crate) struct MatrixRun<'a> {
    runner: &'a mut Runner,
    matched: Option<(String, WaitObservation)>,
}

impl<'a> MatrixRun<'a> {
    pub(crate) fn new(runner: &'a mut Runner) -> Self {
        Self {
            runner,
            matched: None,
        }
    }

    pub(crate) fn step(&mut self, name: &str, args: Value) -> Result<()> {
        let last = self.matched.take();
        let r = &mut self.runner;
        if name == "wait_for" && matches!(r.device, Some(Device::Android(_) | Device::X86Sim(_))) {
            let wait: Wait = decode(args)?;
            wait.validate()?;
            if wait.expect.is_some() {
                r.wait_for(wait)?;
                return Ok(());
            }
            r.resume_if_paused()?;
            let observation = r.await_label(&wait)?;
            r.last_active = Instant::now();
            self.matched = wait.label.zip(observation);
            return Ok(());
        }
        if let ("tap_element", Some((label, WaitObservation::Xml(xml)))) = (name, last) {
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
            let result = r.tap_result(decode(args)?)?;
            if let Some(error) = result["observation_error"].as_str() {
                bail!("tap accepted, do not replay it. Observation failed: {error}");
            }
            return Ok(());
        }
        r.call(name, args)?;
        Ok(())
    }

    pub(crate) fn finish(self, options: &Snapshot) -> Result<Value> {
        match self.matched {
            Some((_, WaitObservation::Xml(xml))) => snapshot::xml(&xml, None, options),
            Some((_, WaitObservation::X86Sim(screen))) => screen.snapshot(options),
            None => self.runner.inspect(options),
        }
    }
}
