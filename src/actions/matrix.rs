//! Ephemeral observations scoped to a single sequence under the session lock.
use super::{
    tools::{decode, Element, Wait},
    Device, Runner,
};
use crate::{
    android,
    snapshot::{self, Snapshot},
};
use anyhow::{bail, Result};
use serde_json::Value;
use std::time::Instant;

struct AndroidMatch {
    label: String,
    xml: String,
}

/// One target's uninterrupted steps, under its session lock. A successful
/// Android wait can supply the very next hit test or the final snapshot.
/// Never keep coordinates or XML on Runner across agent calls.
pub(crate) struct MatrixRun<'a> {
    runner: &'a mut Runner,
    matched: Option<AndroidMatch>,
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
        if name == "wait_for" && matches!(r.device, Some(Device::Android(_))) {
            let wait: Wait = decode(args)?;
            r.resume_if_paused()?;
            let xml = r.await_label(&wait)?;
            r.last_active = Instant::now();
            self.matched = xml.map(|xml| AndroidMatch {
                label: wait.label,
                xml,
            });
            return Ok(());
        }
        if let ("tap_element", Some(AndroidMatch { label, xml })) = (name, last) {
            let element: Element = decode(args)?;
            if element.label == label {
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
        r.call(name, args)?;
        Ok(())
    }

    pub(crate) fn finish(self, options: &Snapshot) -> Result<Value> {
        match self.matched {
            Some(AndroidMatch { xml, .. }) => snapshot::xml(&xml, None, options),
            None => self.runner.inspect(options),
        }
    }
}
