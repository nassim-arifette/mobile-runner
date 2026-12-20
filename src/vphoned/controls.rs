//! Screen, input and service operations available on the guest.

use super::{Client, GUEST_UI_TIMEOUT};
use anyhow::{ensure, Context, Result};
use serde_json::{json, Value};
use std::sync::atomic::Ordering;
use std::time::Duration;

impl Client {
    // Recent vphoned builds expose accessibility and Unicode input directly.
    // Issue a single guest RPC per operation. In particular, never turn a
    // missing or ambiguous acknowledgement into a second tap via QMP.
    fn ui(&self, method: &str, params: Value, timeout: Duration) -> Result<Value> {
        self.rpc(method, params, timeout)
            .with_context(|| format!("vphone requires a running vphoned with support for {method}"))
    }

    pub fn ui_tree(&self) -> Result<Value> {
        let tree = self.ui(
            "ui.tree",
            json!({"visible_only": true, "max_elements": 500}),
            GUEST_UI_TIMEOUT,
        )?;
        ensure!(
            tree["elements"].is_array(),
            "vphoned ui.tree returned no elements array"
        );
        Ok(tree)
    }

    pub fn tap_label(&self, label: &str) -> Result<()> {
        ensure!(!label.is_empty(), "label cannot be empty");
        let result = self.ui(
            "ui.tap_element",
            json!({"text": label, "match": "exact"}),
            GUEST_UI_TIMEOUT,
        )?;
        ensure!(
            result["tapped"] == true,
            "vphoned did not confirm ui.tap_element"
        );
        Ok(())
    }

    pub fn wait_for(&self, label: &str, timeout: Duration) -> Result<()> {
        ensure!(!label.is_empty(), "label cannot be empty");
        ensure!(
            timeout <= Duration::from_secs(60),
            "vphoned ui.wait supports timeout_ms up to 60000"
        );
        // The guest polls its own accessibility tree. Allow extra time for the
        // transport and a final AX query even for a zero-duration probe.
        let result = self.ui(
            "ui.wait",
            json!({"text": label, "match": "exact", "timeout_ms": timeout.as_millis() as u64}),
            timeout + Duration::from_secs(5),
        )?;
        ensure!(
            result["found"] == true,
            "vphoned ui.wait did not find {label:?}"
        );
        Ok(())
    }

    pub fn paste(&self, text: &str) -> Result<()> {
        ensure!(
            (1..=65536).contains(&text.len()),
            "vphoned input.paste requires 1–65536 UTF-8 bytes"
        );
        let result = self.ui("input.paste", json!({"text": text}), GUEST_UI_TIMEOUT)?;
        ensure!(
            result["sent"].as_u64().is_some_and(|sent| sent > 0),
            "vphoned did not confirm input.paste"
        );
        Ok(())
    }

    pub fn trim_services(&self, enable_trim: bool) -> Result<Value> {
        let profile = if enable_trim { "trimmed" } else { "none" };
        self.rpc(
            "services.profile.apply",
            json!({
                "profile": profile,
                "allow": ["com.apple.generativeexperiencesd"],
                "force": true
            }),
            Duration::from_secs(180),
        )
    }

    pub fn unlock(&self) -> Result<Value> {
        self.rpc("screen.unlock", json!({}), GUEST_UI_TIMEOUT)
    }

    pub fn button(&self, name: &str) -> Result<Value> {
        if matches!(name, "power" | "lock") {
            self.session.unlocked.store(false, Ordering::Release);
        }
        self.rpc(
            "input.button",
            json!({"name": name}),
            Duration::from_secs(15),
        )
    }
}
