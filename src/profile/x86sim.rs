//! Share x86Sim's one-second CPU sample across devices and Studio tabs.
//! Read only the counters from its device list. The launcher also reports
//! paths, command arguments and health diagnostics that must stay private.

#[cfg(any(windows, target_os = "linux"))]
mod sharing;

use super::{Reading, Source, MIN_INTERVAL};
use crate::{linux_engine, proc};
use serde::Deserialize;
use std::{
    collections::BTreeMap,
    sync::Mutex,
    time::{Duration, Instant},
};

#[derive(Deserialize)]
struct Report {
    schema: u32,
    phones: Vec<Phone>,
}

#[derive(Deserialize)]
struct Phone {
    name: String,
    state: String,
    processes: usize,
    cpu_pct: Option<f64>,
    memory_mb: Option<f64>,
    gpu_memory_mb: Option<f64>,
    gpu_shared_by: Option<usize>,
    home: Option<bool>,
    #[serde(default)]
    gpu_buffers: serde_json::Value,
    #[cfg(any(windows, target_os = "linux"))]
    path: Option<String>,
}

impl Phone {
    /// Before the first frame, x86Sim can report "Shared" simply because
    /// no buffer has been copied yet. Keep driver messages and paths local.
    fn buffer_mode(&self) -> Option<&'static str> {
        if self.home != Some(true) || self.state != "running" {
            return None;
        }
        let raw = self.gpu_buffers.as_str()?;
        let label = raw.split_once(" (").map_or(raw, |(label, _)| label);
        match label {
            "Shared" if matches!(raw, "Shared" | "Shared (udmabuf)") => Some("shared"),
            "Partly copied" => Some("mixed"),
            "Copied" => Some("copied"),
            _ => None,
        }
    }
}

fn read_report() -> Option<Report> {
    let install = linux_engine::Engine::X86Sim.resolve().ok()?;
    let mut cmd = install.x86sim_command().ok()?;
    let bytes = proc::output(
        cmd.args(["device", "list", "--json"]),
        Duration::from_secs(8),
    )
    .ok()?;
    serde_json::from_slice(&bytes).ok()
}

struct Batch {
    started: Instant,
    at_ms: u64,
    report: Option<Report>,
    readings: BTreeMap<String, Reading>,
}

#[derive(Default)]
pub(super) struct Phones(Mutex<Option<Batch>>);

impl Phones {
    pub(super) fn read(&self, name: &str, since: Instant) -> Reading {
        self.sample(name, since, read_report)
    }

    fn sample(
        &self,
        name: &str,
        since: Instant,
        collect: impl FnOnce() -> Option<Report>,
    ) -> Reading {
        self.with_batch(since, collect, |batch| batch.read(name))
            .unwrap_or_else(|| Reading::empty("busy"))
    }

    pub(super) fn selected(&self, sources: &[&Source], readings: &mut [Reading]) {
        self.selected_with(sources, readings, read_report)
    }

    fn selected_with(
        &self,
        sources: &[&Source],
        readings: &mut [Reading],
        collect: impl FnOnce() -> Option<Report>,
    ) {
        // A slow device list can outlive its own cache window. Check freshness
        // once against the newest session, then keep one report for every row.
        let newest = sources
            .iter()
            .filter_map(|s| match s {
                Source::Phone { since, .. } => Some(*since),
                _ => None,
            })
            .max();
        let Some(since) = newest else { return };
        self.with_batch(since, collect, |batch| {
            for (source, reading) in sources.iter().zip(readings.iter_mut()) {
                if let Source::Phone { name, .. } = source {
                    *reading = batch.read(name);
                }
            }
            #[cfg(any(windows, target_os = "linux"))]
            batch.complete(sources, readings);
        });
    }

    fn with_batch<T>(
        &self,
        since: Instant,
        collect: impl FnOnce() -> Option<Report>,
        read: impl FnOnce(&mut Batch) -> T,
    ) -> Option<T> {
        let mut cache = self.0.try_lock().ok()?;
        // A session opened after collection began cannot inherit a previous
        // phone's sample, even if it reused the same x86Sim profile.
        if cache
            .as_ref()
            .is_none_or(|b| b.started < since || b.started.elapsed() >= 2 * MIN_INTERVAL)
        {
            let started = Instant::now();
            let report = collect().filter(|r| r.schema == 1);
            *cache = Some(Batch {
                started,
                report,
                at_ms: crate::studio::now_ms(),
                readings: BTreeMap::new(),
            });
        }
        cache.as_mut().map(read)
    }
}

impl Batch {
    fn read(&mut self, name: &str) -> Reading {
        // The Linux fallback walks the phone's process tree. Do this once
        // per reported phone even when several tabs show the same device.
        if let Some(reading) = self.readings.get(name) {
            return reading.clone();
        }
        let mut matches = self
            .report
            .iter()
            .flat_map(|r| &r.phones)
            .filter(|p| p.name == name);
        let Some(p) = matches.next() else {
            return Reading::empty("unavailable");
        };
        if matches.next().is_some()
            || p.processes == 0
            || !matches!(p.state.as_str(), "running" | "unresponsive" | "starting")
        {
            return Reading::empty("unavailable");
        }
        // A zero PSS with living processes means the launcher could not
        // read their mappings. A Linux host may still be able to account
        // for its own guests across sibling user namespaces.
        let mut sample = Reading {
            sampled_at_ms: Some(self.at_ms),
            cpu_pct: p.cpu_pct.filter(|v| *v >= 0.),
            memory_mib: p.memory_mb.filter(|v| *v > 0.),
            gpu_helper_mib: p.gpu_memory_mb.filter(|v| *v > 0.),
            gpu_shared_by: p.gpu_shared_by.filter(|n| *n > 0),
            gpu_buffers: p.buffer_mode(),
            processes: Some(p.processes),
            ..Reading::empty("ready")
        };
        sample.memory_kind = sample.memory_mib.map(|_| "pss");
        #[cfg(target_os = "linux")]
        if sample.memory_mib.is_none() {
            if let Some(path) = &p.path {
                super::linux::phone_memory(path, &mut sample);
            }
        }
        self.readings.insert(name.to_owned(), sample.clone());
        sample
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn fixture() -> Report {
        let phone = json!({"name":"qa λ","state":"running","processes":51,"memory_mb":1536.5,
            "cpu_pct":188.0,"gpu_memory_mb":126.3,"gpu_shared_by":2,"path":"/private/path",
            "home":true,"gpu_buffers":"Copied (reason from /private/device)"});
        serde_json::from_value(json!({"schema":1,"phones":[phone]})).unwrap()
    }

    #[cfg(any(windows, target_os = "linux"))]
    #[test]
    fn one_report_covers_new_and_old_sessions_in_any_order() {
        let phones = Phones::default();
        let early = Source::phone("qa λ".into());
        let load = |mb| {
            let mut r = fixture();
            r.phones[0].memory_mb = Some(mb);
            // No host probe needed to exercise device-list caching.
            r.phones[0].path = None;
            let mut second = fixture().phones.remove(0);
            second.name = "東京".into();
            second.path = None;
            r.phones.push(second);
            Some(r)
        };
        let mut rows = vec![Reading::empty("busy"); 3];
        phones.selected_with(&[&early], &mut rows[..1], || load(20.));
        assert_eq!(rows[0].memory_mib, Some(20.));
        let late = Source::Phone {
            name: "東京".into(),
            since: phones.0.lock().unwrap().as_ref().unwrap().started + Duration::from_nanos(1),
        };
        rows[1] = Reading::empty("pending");
        phones.selected_with(&[&early, &Source::Pending, &late], &mut rows, || load(30.));
        assert_eq!(rows[0].memory_mib, Some(30.));
        assert_eq!(rows[1].state, "pending");
        assert_eq!(rows[2].memory_mib, Some(1536.5));
        assert_eq!(rows[0].sampled_at_ms, rows[2].sampled_at_ms);
        let mut busy = vec![Reading::empty("busy"); 2];
        let _held = phones.0.lock().unwrap();
        phones.selected_with(&[&late, &early], &mut busy, || unreachable!());
        assert!(busy.iter().all(|row| row.state == "busy"));
    }
    #[test]
    fn keeps_shared_helper_separate_and_reuses_one_snapshot() {
        let phones = Phones::default();
        let since = Instant::now();
        let result = phones.sample("qa λ", since, || Some(fixture()));
        assert_eq!(result.memory_mib, Some(1536.5));
        assert_eq!(result.cpu_pct, Some(188.0));
        assert_eq!(result.gpu_helper_mib, Some(126.3));
        assert_eq!(result.gpu_shared_by, Some(2));
        assert_eq!(result.gpu_buffers, Some("copied"));
        assert!(!serde_json::to_string(&result).unwrap().contains("/private"));
        let cached = phones.sample("qa λ", since, || unreachable!());
        assert_eq!(cached.sampled_at_ms, result.sampled_at_ms);
        assert_eq!(cached.memory_mib, result.memory_mib);
        assert_eq!(
            phones.sample("qa", since, || unreachable!()).state,
            "unavailable"
        );
    }

    #[test]
    fn report_only_recognized_buffer_modes_after_the_home_screen() {
        for (raw, expected) in [
            (json!("Shared"), Some("shared")),
            (json!("Shared (udmabuf)"), Some("shared")),
            (json!("Partly copied (driver)"), Some("mixed")),
            (json!("Copied (udmabuf unavailable)"), Some("copied")),
            (json!("New driver mode"), None),
            (json!("Shared (unrecognized mode)"), None),
            (json!({"copied": true}), None),
            (json!(null), None),
        ] {
            let mut phone = fixture().phones.remove(0);
            phone.gpu_buffers = raw;
            assert_eq!(phone.buffer_mode(), expected);
            phone.home = Some(false);
            assert_eq!(phone.buffer_mode(), None);
            phone.home = None;
            assert_eq!(phone.buffer_mode(), None);
        }
    }

    #[test]
    fn rejects_offline_ambiguous_unknown_and_inaccessible_measurements() {
        for case in ["off", "duplicate", "schema", "denied"] {
            let mut r = fixture();
            match case {
                "off" => r.phones[0].state = "off".into(),
                "duplicate" => r.phones.extend(fixture().phones),
                "schema" => r.schema += 1,
                _ => r.phones[0].memory_mb = Some(0.),
            }
            let sample = Phones::default().sample("qa λ", Instant::now(), || Some(r));
            assert_eq!(sample.memory_mib, None);
            assert_eq!(
                sample.state,
                if case == "denied" {
                    "ready"
                } else {
                    "unavailable"
                }
            );
        }
    }
}
