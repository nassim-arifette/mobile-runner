//! Session-scoped Android controls. Validate before resuming the device.

mod catalog;
mod input;

use super::{is_emulator_serial, Android};
use anyhow::{ensure, Result};
use catalog::available;
use serde_json::{json, Value};
use std::collections::BTreeMap;

type Arguments = BTreeMap<String, Value>;

fn control_catalog(serial: &str, family: Option<&str>, can_trim: bool) -> Value {
    let emulator = is_emulator_serial(serial);
    let mut actions = available(emulator)
        .map(|c| c.describe())
        .collect::<Vec<_>>();
    if emulator && can_trim {
        actions.push(json!({
            "action":"trim_memory", "title":"Trim Windows working set",
            "section":"Host memory", "emulator":true, "input":"",
            "inputSchema":input::Input::Empty.schema()
        }));
    }
    json!({"emulator":emulator, "family":family, "actions":actions})
}

impl Android {
    pub(crate) fn can_trim_memory(&self) -> bool {
        is_emulator_serial(&self.serial)
            && self
                .owned
                .as_ref()
                .is_some_and(|child| child.supports_live_trim())
    }

    #[cfg(windows)]
    pub(crate) fn trim_restored_copy(&self, ram_mib: u32) -> bool {
        let (Some(child), Some(path)) = (self.owned.as_ref(), self.snapshot_image.as_deref())
        else {
            return false;
        };
        !self.paused
            && self.can_trim_memory()
            && child.trim_mapped_job(|members| crate::profile::mapped_owner(path, ram_mib, members))
    }

    fn trim_live_working_set(&self) -> bool {
        !self.paused
            && self.can_trim_memory()
            && self
                .owned
                .as_ref()
                .is_some_and(|child| child.trim_live_working_set())
    }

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
        // Host operations never send an ADB/console command or resume a
        // paused device. The client cannot supply a process ID or job.
        if matches!(action, "list" | "trim_memory") {
            if arguments.is_some_and(|a| !a.is_empty()) || value.is_some_and(|v| !v.is_empty()) {
                return Err(invalid(format!(
                    "action={action} takes no arguments or value"
                )));
            }
            if action == "list" {
                return Ok(control_catalog(
                    &self.serial,
                    self.info.family,
                    self.can_trim_memory(),
                ));
            }
            if !self.can_trim_memory() {
                return Err(invalid(
                    "Requires an emulator started in a managed Windows job",
                ));
            }
            ensure!(!self.paused, "This emulator is already paused");
            ensure!(
                self.trim_live_working_set(),
                "Windows could not trim the emulator working set"
            );
            return Ok(json!({
                "action":action,"output":"Windows trimmed the working set. Pages may return as the app runs. Private commit can stay high."
            }));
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
