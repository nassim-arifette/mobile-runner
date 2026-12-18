//! Guest system log and process activity reports.

use super::Client;
use anyhow::Result;
use serde_json::{json, Value};
use std::collections::HashMap;
use std::time::{Duration, Instant};

type ProcessTimes = HashMap<(i64, String), f64>;

impl Client {
    /// Native Rust port of vphone-linux/tools/app-logs.py (logs.syslog)
    pub fn app_logs(&self, process: &str, subsystem: Option<&str>, seconds: u64) -> Result<Value> {
        let secs = seconds.clamp(1, 60);
        let res = self.rpc(
            "logs.syslog",
            json!({"seconds": secs, "process": process, "max_lines": 5000}),
            Duration::from_secs(secs + 60),
        )?;
        let entries = res
            .get("entries")
            .and_then(Value::as_array)
            .map(Vec::as_slice)
            .unwrap_or_default();
        let lines: Vec<Value> = entries
            .iter()
            .filter(|e| {
                subsystem.is_none_or(|sub| e.get("subsystem").and_then(Value::as_str) == Some(sub))
            })
            .map(format_log_entry)
            .collect();
        let mut result = json!({
            "process": process,
            "count": lines.len(),
            "truncated": res.get("truncated").and_then(Value::as_bool).unwrap_or(false)
        });
        result["lines"] = Value::Array(lines);
        Ok(result)
    }

    /// Native Rust port of vphone-linux/tools/guest-top.py (processes.list delta)
    pub fn guest_top(&self, seconds: u64, top: usize) -> Result<Value> {
        let secs = seconds.clamp(1, 30);
        let start = Instant::now();
        let before = self.process_times()?;
        std::thread::sleep(Duration::from_secs(secs));
        let after = self.process_times()?;
        let wall = start.elapsed().as_secs_f64().max(0.001);
        Ok(usage_report(&before, after, wall, top))
    }

    fn process_times(&self) -> Result<ProcessTimes> {
        let res = self.rpc("processes.list", json!({}), Duration::from_secs(30))?;
        let mut map = ProcessTimes::new();
        if let Some(arr) = res.get("processes").and_then(Value::as_array) {
            for p in arr {
                let pid = p.get("pid").and_then(Value::as_i64).unwrap_or(0);
                let name = p
                    .get("name")
                    .and_then(Value::as_str)
                    .unwrap_or("?")
                    .to_string();
                let cpu = p.get("cpu_seconds").and_then(Value::as_f64).unwrap_or(0.0);
                map.insert((pid, name), cpu);
            }
        }
        Ok(map)
    }
}

fn format_log_entry(e: &Value) -> Value {
    let date = e.get("date").and_then(Value::as_str).unwrap_or("");
    let when = date.get(11..19).unwrap_or(date);
    let level = e.get("level").and_then(Value::as_str).unwrap_or("");
    let sub = e.get("subsystem").and_then(Value::as_str).unwrap_or("");
    let cat = e.get("category").and_then(Value::as_str).unwrap_or("");
    let slash = if sub.is_empty() || cat.is_empty() {
        ""
    } else {
        "/"
    };
    let msg = e.get("message").and_then(Value::as_str).unwrap_or("");
    Value::String(format!("{when} {level} {sub}{slash}{cat}: {msg}"))
}

fn usage_report(before: &ProcessTimes, after: ProcessTimes, wall: f64, top: usize) -> Value {
    let process_count = after.len();
    let mut rows: Vec<(f64, i64, String)> = after
        .into_iter()
        .map(|(key, cpu)| {
            let prev = before.get(&key).copied().unwrap_or(0.0);
            ((cpu - prev).max(0.0), key.0, key.1)
        })
        .collect();
    rows.sort_by(|a, b| b.0.partial_cmp(&a.0).unwrap_or(std::cmp::Ordering::Equal));
    let total: f64 = rows.iter().map(|r| r.0).sum();
    let top_rows: Vec<Value> = rows
        .into_iter()
        .take(top.clamp(1, 50))
        .filter(|r| r.0 > 0.0)
        .map(|(d, pid, name)| {
            json!({
                "pid": pid,
                "name": name,
                "cpu_seconds": (d * 100.0).round() / 100.0,
                "cpu_percent": (1000.0 * d / wall).round() / 10.0,
                "share_percent": (1000.0 * d / total.max(1e-9)).round() / 10.0
            })
        })
        .collect();
    json!({
        "window_seconds": (wall * 10.0).round() / 10.0,
        "total_cpu_seconds": (total * 100.0).round() / 100.0,
        "busy_cpus": (100.0 * total / wall).round() / 100.0,
        "process_count": process_count,
        "top": top_rows
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn logs_preserve_unicode_without_an_empty_category_separator() {
        let entry = json!({
            "date": "2026-01-01 11:12:13",
            "level": "info",
            "subsystem": "demo",
            "message": "café 🔔"
        });
        assert_eq!(format_log_entry(&entry), "11:12:13 info demo: café 🔔");
    }

    #[test]
    fn cpu_deltas_distinguish_reused_pids_and_ignore_regressions() {
        let before = ProcessTimes::from([((5, "old".into()), 3.0), ((6, "idle".into()), 2.0)]);
        let after = ProcessTimes::from([((5, "new".into()), 1.5), ((6, "idle".into()), 1.0)]);
        let report = usage_report(&before, after, 2.0, 10);
        assert_eq!(report["process_count"], 2);
        assert_eq!(report["total_cpu_seconds"], 1.5);
        assert_eq!(
            report["top"],
            json!([{
                "pid": 5, "name": "new", "cpu_seconds": 1.5,
                "cpu_percent": 75.0, "share_percent": 100.0
            }])
        );
    }
}
