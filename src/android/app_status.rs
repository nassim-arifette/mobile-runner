//! On-demand package checks for live Android sessions. Never launch an app
//! to measure it. Keep the guest's PSS separate from host emulator memory.
use super::Android;
use anyhow::{Context, Result};
use serde_json::{json, Value};
use std::time::Duration;

const SEPARATOR: &str = "==MR_END_LIST==";

impl Android {
    pub fn app_status(&self, id: &str) -> Result<Value> {
        // Both commands accept filters. Require one literal package name,
        // with no shell syntax, option prefixes, numeric PID or empty filters.
        if !valid_package(id) {
            return Err(crate::tool_error::invalid(
                "expected an Android package name",
            ));
        }
        if self.paused {
            return Ok(json!({"id":id, "paused":true}));
        }
        // --local asks the system for memory without calling into the app.
        let cmd = format!("cmd package list packages --user current {id} && echo {SEPARATOR} && dumpsys meminfo -s --local {id}");
        let bytes = self.execute(
            &["shell", &cmd],
            self.adb_timeout().min(Duration::from_secs(12)),
        )?;
        status(std::str::from_utf8(&bytes)?, id)
    }
}

fn valid_package(id: &str) -> bool {
    id.len() <= 255
        && id.split('.').all(|part| {
            part.starts_with(|c: char| c.is_ascii_alphabetic())
                && part.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_')
        })
}

fn status(text: &str, id: &str) -> Result<Value> {
    let (packages, info) = text
        .split_once(SEPARATOR)
        .context("Android package list unavailable")?;
    let mut installed = false;
    for line in packages.lines().map(str::trim).filter(|s| !s.is_empty()) {
        let name = line
            .strip_prefix("package:")
            .filter(|p| !p.contains(char::is_whitespace))
            .context("unexpected Android package list")?;
        installed |= name == id;
    }
    let mut out = json!({"id":id, "paused":false, "installed":installed});
    let info = info.trim();
    if info
        .strip_prefix("No process found for:")
        .is_some_and(|p| p.trim() == id)
    {
        out["running"] = json!(false);
        return Ok(out);
    }
    let mut headings = info
        .lines()
        .filter_map(|s| s.trim().strip_prefix("** MEMINFO in pid "));
    let exact = headings
        .next()
        .and_then(|s| s.split_once(' '))
        .is_some_and(|(pid, name)| {
            pid.parse::<u32>().is_ok_and(|n| n > 0) && name == format!("[{id}] **")
        });
    // Preserve the installation result if the system omits the main
    // process or reports several entries. Never attribute a partial total.
    if !installed || !exact || headings.next().is_some() {
        return Ok(out);
    }
    out["running"] = json!(true);
    if let Some(pss) = mib(info, "TOTAL PSS:") {
        out["memory_kind"] = json!("guest_pss");
        out["memory_mib"] = json!(pss);
        if let Some(swap) = mib(info, "TOTAL SWAP PSS:") {
            out["swap_pss_mib"] = json!(swap);
        }
    }
    Ok(out)
}

fn mib(info: &str, field: &str) -> Option<f64> {
    let mut matches = info.match_indices(field);
    let offset = matches.next()?.0 + field.len();
    if matches.next().is_some() {
        return None;
    }
    let kib = info[offset..]
        .split_ascii_whitespace()
        .next()?
        .parse::<u64>()
        .ok()?;
    Some(kib as f64 / 1024.)
}

#[cfg(test)]
mod tests {
    use super::*;
    const ID: &str = "org.example.demo";
    const LIST: &str =
        "package:org.example.demo\r\npackage:org.example.demo2\r\n==MR_END_LIST==\r\n";
    const MEMORY: &str = "** MEMINFO in pid 2105 [org.example.demo] **\r\n   TOTAL PSS: 17280  TOTAL RSS: 28832  TOTAL SWAP PSS: 0\r\n";

    #[test]
    fn exact_package_and_main_process_only() {
        let text = format!("{LIST}{MEMORY}");
        assert_eq!(
            status(&text, ID).unwrap(),
            json!({"id":ID,"paused":false,"installed":true,
            "running":true,"memory_mib":16.875,"memory_kind":"guest_pss","swap_pss_mib":0.0})
        );
        for raw in [
            text.replace("[org.example.demo]", "[org.example.demo:service]"),
            format!("{text}{MEMORY}"),
            LIST.to_owned(),
        ] {
            assert_eq!(
                status(&raw, ID).unwrap(),
                json!({"id":ID,"paused":false,"installed":true})
            );
        }
        assert!(status(&format!("{text}TOTAL PSS: 1"), ID)
            .unwrap()
            .get("memory_mib")
            .is_none());
    }

    #[test]
    fn installation_without_launch_is_distinct_from_a_missing_app_or_a_failed_probe() {
        let stopped = format!("{LIST}No process found for: {ID}\n");
        assert_eq!(
            status(&stopped, ID).unwrap(),
            json!({"id":ID,"paused":false,"installed":true,"running":false})
        );
        let absent = stopped.replace("package:org.example.demo\r\n", "");
        assert_eq!(status(&absent, ID).unwrap()["installed"], false);
        assert!(status("Error: package service unavailable", ID).is_err());
        assert!(status("Error\n==MR_END_LIST==", ID).is_err());
    }

    #[test]
    fn only_a_literal_app_filter_can_reach_adb() {
        assert!(valid_package("com.Example_2.a"));
        for invalid in [
            "",
            "-a",
            "123",
            "org..a",
            "org.example;id",
            "org.app\nid",
            "Équipe.λ",
            &"a".repeat(256),
        ] {
            assert!(!valid_package(invalid), "{invalid}");
        }
    }
}
