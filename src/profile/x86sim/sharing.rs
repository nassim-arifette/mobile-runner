//! Add a resident breakdown for explicitly selected phones. The path is an
//! identity marker, never a path for the profiler to open or send to Studio.
use super::{Phones, Reading};
use crate::profile::Source;

impl Phones {
    pub(in crate::profile) fn complete(&self, sources: &[&Source], readings: &mut [Reading]) {
        self.complete_with(sources, readings, guest_rollups)
    }

    fn complete_with(
        &self,
        sources: &[&Source],
        readings: &mut [Reading],
        probe: impl FnOnce(&[&str], bool) -> Option<Vec<Option<Rollup>>>,
    ) {
        if !sources
            .iter()
            .any(|source| matches!(source, Source::Phone { .. }))
        {
            return;
        }
        let Ok(mut cache) = self.0.try_lock() else {
            return;
        };
        let Some(batch) = cache.as_mut() else { return };
        let Some(report) = &batch.report else { return };

        // Don't combine details from one device-list sample with another.
        // This cache is independent of the fleet and uses try_lock throughout.
        let group = sources.len() > 1 && sources.iter().all(|s| matches!(s, Source::Phone { .. }));
        let mut requests = Vec::new();
        for (source, reading) in sources.iter().zip(readings) {
            let Source::Phone { name, since } = source else {
                continue;
            };
            if batch.started < *since
                || reading.sampled_at_ms != Some(batch.at_ms)
                || reading.state != "ready"
                || (!group && reading.resident.is_some())
            {
                continue;
            }
            // sample() already rejected ambiguous names.
            let Some(phone) = report.phones.iter().find(|p| p.name == *name) else {
                continue;
            };
            let Some(path) = phone.path.as_deref() else {
                continue;
            };
            if path.starts_with('/')
                && !path.contains(char::is_control)
                && report
                    .phones
                    .iter()
                    .filter(|p| p.path.as_deref() == Some(path))
                    .count()
                    == 1
            {
                requests.push((phone, path, reading));
            }
        }
        if requests.is_empty() {
            return;
        }
        // WSL batches all selected phones in one trip. On Linux, only a
        // complete group needs the extra probe to compare file offsets.
        let group = group
            && requests.len() == sources.len()
            && requests
                .iter()
                .enumerate()
                .all(|(i, (_, path, _))| !requests[..i].iter().any(|(_, other, _)| path == other));
        let mut translated = None;
        if cfg!(windows) || group {
            let paths: Vec<_> = requests.iter().map(|(_, path, _)| *path).collect();
            if let Some(rows) = probe(&paths, group).filter(|rows| rows.len() == paths.len()) {
                if group {
                    translated = common_translation(&rows);
                }
                for ((_, _, reading), row) in requests.iter_mut().zip(rows) {
                    if let Some(row) = row {
                        row.apply(reading);
                    }
                }
            }
        }
        #[cfg(target_os = "linux")]
        for (_, path, reading) in &mut requests {
            if reading.resident.is_none() || reading.gpu_helper_mib.is_none() {
                let mut detailed = (**reading).clone();
                crate::profile::linux::phone_memory(path, &mut detailed);
                if detailed.resident.is_some() {
                    **reading = detailed;
                }
            }
        }
        for (phone, _, reading) in requests {
            if reading.resident.is_some() {
                batch.readings.insert(phone.name.clone(), reading.clone());
                // Never cache a group intersection in a per-phone sample.
                reading.translated_overlap_mib = translated;
            }
        }
    }
}

fn guest_rollups(paths: &[&str], compare: bool) -> Option<Vec<Option<Rollup>>> {
    use crate::{linux_engine, proc};
    use std::time::Duration;

    let input = serde_json::to_vec(paths).ok()?;
    let install = linux_engine::Engine::X86Sim.resolve().ok()?;
    let mut command = linux_engine::command(install.distro.as_deref(), "/usr/bin/python3").ok()?;
    // One bounded, optional Linux probe for the entire selection. No shell,
    // temp files or paths interpolated into the command. A missing Python
    // or inaccessible /proc simply leaves the launcher's PSS in place.
    command.args(["-I", "-S", "-B", "-c", include_str!("rollup.py")]);
    if compare {
        command.arg("--compare");
    }
    let bytes = proc::output_with_input(&mut command, Duration::from_secs(6), &input).ok()?;
    serde_json::from_slice(&bytes).ok()
}

#[derive(serde::Deserialize)]
struct Rollup {
    processes: usize,
    private: u64,
    shared: u64,
    pss: u64,
    ksm: Option<u64>,
    merge_any: Option<usize>,
    swap_pss: Option<u64>,
    translated_overlap_kib: Option<u64>,
}

fn common_translation(rows: &[Option<Rollup>]) -> Option<f64> {
    let value = rows.first()?.as_ref()?.translated_overlap_kib?;
    (rows.len() >= 2
        && rows.iter().all(|row| {
            row.as_ref().is_some_and(|r| {
                r.translated_overlap_kib == Some(value) && r.valid() && value <= r.shared
            })
        }))
    .then_some(value as f64 / 1024.)
}

impl Rollup {
    fn valid(&self) -> bool {
        self.processes > 0
            && self.pss > 0
            && self.pss >= self.private
            && self.pss <= self.private.saturating_add(self.shared)
    }

    fn apply(self, reading: &mut Reading) {
        if !self.valid() {
            return;
        }
        let proportional_mib = self.pss as f64 / 1024.;
        reading.resident = Some(crate::profile::Resident {
            private_mib: self.private as f64 / 1024.,
            shared_mib: self.shared as f64 / 1024.,
            proportional_mib,
        });
        let opted_in = self.merge_any.filter(|&n| n <= self.processes);
        reading.pages = crate::profile::PageMetrics::from_kib(self.ksm, self.swap_pss, opted_in);
        reading.memory_kind = Some("pss");
        reading.memory_mib = Some(proportional_mib);
        reading.processes = Some(self.processes);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_full_selection_gets_a_fresh_intersection() {
        let phones = Phones::default();
        let since = std::time::Instant::now();
        let source = |name: &str| Source::Phone {
            name: name.into(),
            since,
        };
        let (a, b) = (source("Équipe"), source("東京"));
        let load = || {
            serde_json::from_value(serde_json::json!({"schema":1,"phones":[
                {"name":"Équipe","path":"/lab/one","state":"running","processes":2,"memory_mb":12.0,"gpu_memory_mb":5.0},
                {"name":"東京","path":"/lab/two","state":"running","processes":2,"memory_mb":14.0,"gpu_memory_mb":6.0}
            ]})).ok()
        };
        let first = phones.sample("Équipe", since, load);
        let mut pair = [first, phones.sample("東京", since, || unreachable!())];
        let row = |overlap| {
            Some(Rollup {
                processes: 2,
                private: 512,
                shared: 1024,
                pss: 1024,
                ksm: None,
                merge_any: None,
                swap_pss: None,
                translated_overlap_kib: Some(overlap),
            })
        };
        phones.complete_with(&[&a, &b], &mut pair, |paths, compare| {
            assert!(compare);
            assert_eq!(paths, ["/lab/one", "/lab/two"]);
            Some(vec![row(512), row(512)])
        });
        for reading in &pair {
            assert_eq!(reading.translated_overlap_mib, Some(0.5));
            assert_eq!(reading.memory_mib, Some(1.));
        }
        assert_eq!(pair[0].gpu_helper_mib, Some(5.));

        let cached = |name| phones.sample(name, since, || unreachable!());
        let mut one = [cached("Équipe")];
        phones.complete_with(&[&a], &mut one, |_, _| unreachable!());
        assert_eq!(one[0].translated_overlap_mib, None);
        assert!(one[0].resident.is_some());

        let mut again = [cached("東京"), cached("Équipe")];
        phones.complete_with(&[&b, &a], &mut again, |paths, compare| {
            assert!(compare);
            assert_eq!(paths, ["/lab/two", "/lab/one"]);
            Some(vec![row(0), row(0)])
        });
        assert!(again.iter().all(|r| r.translated_overlap_mib == Some(0.)));

        for rows in [None, Some(vec![row(4)]), Some(vec![row(4), None])] {
            let mut partial = [cached("Équipe"), cached("東京")];
            phones.complete_with(&[&a, &b], &mut partial, |_, _| rows);
            assert!(partial.iter().all(|r| r.translated_overlap_mib.is_none()));
            assert!(partial.iter().all(|r| r.memory_mib == Some(1.)));
        }
    }

    #[test]
    fn translation_matches_every_valid_guest_and_is_not_summed() {
        let row = |value| {
            Some(Rollup {
                processes: 2,
                private: 128,
                shared: 2048,
                pss: 768,
                ksm: None,
                merge_any: None,
                swap_pss: None,
                translated_overlap_kib: value,
            })
        };
        assert_eq!(
            common_translation(&[row(Some(512)), row(Some(512))]),
            Some(0.5)
        );
        assert_eq!(common_translation(&[row(Some(512)), None]), None);
        assert_eq!(common_translation(&[row(Some(512)), row(Some(128))]), None);
        assert_eq!(
            common_translation(&[row(Some(4096)), row(Some(4096))]),
            None
        );
    }

    #[test]
    fn only_a_complete_proportional_split_replaces_the_launcher_estimate() {
        let mut reading = Reading::empty("ready");
        reading.memory_mib = Some(50.);
        reading.gpu_helper_mib = Some(7.);
        for (processes, pss) in [(0, 2048), (2, 0), (2, 1023), (2, 3073)] {
            Rollup {
                processes,
                pss,
                private: 1024,
                shared: 2048,
                ksm: None,
                merge_any: None,
                swap_pss: None,
                translated_overlap_kib: None,
            }
            .apply(&mut reading);
            assert!(reading.resident.is_none());
            assert_eq!(reading.memory_mib, Some(50.));
        }
        Rollup {
            processes: 2,
            pss: 2048,
            private: 1024,
            shared: 2048,
            ksm: Some(512),
            merge_any: Some(1),
            swap_pss: Some(3072),
            translated_overlap_kib: None,
        }
        .apply(&mut reading);
        let details = reading.resident.unwrap();
        assert_eq!(details.private_mib, 1.);
        assert_eq!(details.shared_mib, 2.);
        assert_eq!(details.proportional_mib, 2.);
        assert_eq!(reading.memory_mib, Some(2.));
        assert_eq!(reading.gpu_helper_mib, Some(7.));
        let json = serde_json::to_value(&reading).unwrap();
        assert_eq!(json["ksm_mapped_mib"], 0.5);
        assert_eq!(json["ksm_merge_any_processes"], 1);
        assert_eq!(json["swap_pss_mib"], 3.0);
    }
}
