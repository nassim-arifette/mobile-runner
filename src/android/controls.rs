//! Session-scoped Android controls. Validate before resuming the device.

mod catalog;
mod input;

use super::{is_emulator_serial, Android};
use anyhow::{ensure, Result};
use catalog::available;
use serde_json::{json, Value};
use std::collections::BTreeMap;

type Arguments = BTreeMap<String, Value>;

fn control_catalog(serial: &str, family: Option<&str>) -> Value {
    let emulator = is_emulator_serial(serial);
    let actions = available(emulator)
        .map(|c| c.describe())
        .collect::<Vec<_>>();
    json!({"emulator":emulator, "family":family, "actions":actions})
}

impl Android {
    pub fn control(
        &mut self,
        action: &str,
        value: Option<&str>,
        arguments: Option<&Arguments>,
    ) -> Result<Value> {
        use crate::tool_error::invalid;
        if arguments.is_some() && value.is_some() {
            return Err(invalid("provide either arguments or value, not both"));
        }
        if action == "list" {
            if arguments.is_some_and(|a| !a.is_empty()) || value.is_some_and(|v| !v.is_empty()) {
                return Err(invalid("action=list takes no arguments or value"));
            }
            return Ok(control_catalog(&self.serial, self.info.family));
        }
        let spec = available(is_emulator_serial(&self.serial))
            .find(|c| c.name == action)
            .ok_or_else(|| {
                invalid("unsupported Android control on this device. Use action=list")
            })?;
        let command = match arguments {
            Some(args) => spec.typed(args),
            None => spec.render(value.unwrap_or_default()),
        }
        .map_err(|e| invalid(format!("{action}: {e:#}")))?;
        self.resume()?;
        let result = if spec.emulator() {
            let out = self.emu(&[&command])?;
            ensure!(
                !out.lines().any(|s| s.starts_with("KO")),
                "emulator rejected this control"
            );
            out
        } else {
            self.text(&["shell", &command])?
        };
        if action == "load_snapshot" {
            self.disconnect_reader();
            self.console = None;
            self.paused = false;
            self.last_input = None;
        }
        if action == "key" {
            self.last_input = Some(std::time::Instant::now());
        }
        Ok(json!({"action":action,"output":result}))
    }

    pub fn stats(&self) -> Result<Value> {
        if self.paused {
            return Ok(json!({"paused":true}));
        }
        // A single short shell call keeps samples from blocking the input queue.
        let sample = concat!(
            "head -n 3 /proc/meminfo; echo UPTIME $(cat /proc/uptime); ",
            "echo PROCESSES $(ps -A | wc -l); wm size; ",
            "dumpsys cpuinfo | grep 'TOTAL:' | tail -n 1; dumpsys battery | grep 'level:'"
        );
        let raw = self.text(&["shell", sample])?;
        Ok(stats(&raw))
    }
}

fn stats(raw: &str) -> Value {
    let field = |key: &str| {
        raw.lines()
            .find_map(|s| s.trim().strip_prefix(key))
            .map(str::trim)
    };
    let num = |key: &str| field(key)?.split_whitespace().next()?.parse::<u64>().ok();
    let used = num("MemTotal:")
        .zip(num("MemAvailable:"))
        .map(|(all, free)| all.saturating_sub(free) / 1024);
    let cpu = raw.lines().find_map(|s| {
        s.split_once("% TOTAL:")
            .and_then(|(n, _)| n.split_whitespace().last()?.parse::<f64>().ok())
    });
    let uptime = field("UPTIME")
        .and_then(|v| v.split_whitespace().next()?.parse::<f64>().ok())
        .map(|v| v as u64);
    json!({
        "paused": false,
        "memory_mb": used,
        "total_mb": num("MemTotal:").map(|n| n / 1024),
        "cpu_pct": cpu,
        "uptime": uptime,
        "processes": num("PROCESSES").map(|n| n.saturating_sub(1)),
        "screen": field("Override size:").or_else(|| field("Physical size:")),
        "battery": num("level:")
    })
}

#[cfg(test)]
mod tests;
