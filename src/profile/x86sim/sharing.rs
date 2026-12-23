//! Add a resident breakdown for explicitly selected phones. The path is an
//! identity marker, never a path for the profiler to open or send to Studio.
use super::{Phones, Reading};
use crate::profile::Source;

impl Phones {
    pub(in crate::profile) fn complete(&self, sources: &[&Source], readings: &mut [Reading]) {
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
        let mut requests = Vec::new();
        for (source, reading) in sources.iter().zip(readings) {
            let Source::Phone { name, since } = source else {
                continue;
            };
            if batch.started < *since
                || reading.sampled_at_ms != Some(batch.at_ms)
                || reading.state != "ready"
                || reading.resident.is_some()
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
        #[cfg(target_os = "linux")]
        for (_, path, reading) in &mut requests {
            let mut detailed = (**reading).clone();
            crate::profile::linux::phone_memory(path, &mut detailed);
            if detailed.resident.is_some() {
                **reading = detailed;
            }
        }
        #[cfg(windows)]
        {
            let paths: Vec<_> = requests.iter().map(|(_, path, _)| *path).collect();
            let Some(rows) = wsl_rollups(&paths) else {
                return;
            };
            for ((_, _, reading), row) in requests.iter_mut().zip(rows) {
                if let Some(row) = row {
                    row.apply(reading);
                }
            }
        }
        for (phone, _, reading) in requests {
            if reading.resident.is_some() {
                batch.readings.insert(phone.name.clone(), reading.clone());
            }
        }
    }
}

#[cfg(windows)]
fn wsl_rollups(paths: &[&str]) -> Option<Vec<Option<Rollup>>> {
    use crate::{linux_engine, proc};
    use std::time::Duration;

    let input = serde_json::to_vec(paths).ok()?;
    let install = linux_engine::Engine::X86Sim.resolve().ok()?;
    let mut command = linux_engine::command(install.distro.as_deref(), "/usr/bin/python3").ok()?;
    // One bounded, optional WSL probe for the entire selection. No shell,
    // temp files or paths interpolated into the command. A missing Python
    // or inaccessible /proc simply leaves the launcher's PSS in place.
    let bytes = proc::output_with_input(
        command.args(["-I", "-S", "-B", "-c", include_str!("rollup.py")]),
        Duration::from_secs(6),
        &input,
    )
    .ok()?;
    let rows: Vec<Option<Rollup>> = serde_json::from_slice(&bytes).ok()?;
    (rows.len() == paths.len()).then_some(rows)
}

#[cfg(any(windows, test))]
#[derive(serde::Deserialize)]
struct Rollup {
    processes: usize,
    private: u64,
    shared: u64,
    pss: u64,
    ksm: Option<u64>,
    swap_pss: Option<u64>,
}

#[cfg(any(windows, test))]
impl Rollup {
    fn apply(self, reading: &mut Reading) {
        if self.processes == 0
            || self.pss == 0
            || self.pss < self.private
            || self.pss > self.private.saturating_add(self.shared)
        {
            return;
        }
        let proportional_mib = self.pss as f64 / 1024.;
        reading.resident = Some(crate::profile::Resident {
            private_mib: self.private as f64 / 1024.,
            shared_mib: self.shared as f64 / 1024.,
            proportional_mib,
        });
        reading.pages = crate::profile::PageMetrics::from_kib(self.ksm, self.swap_pss);
        reading.memory_kind = Some("pss");
        reading.memory_mib = Some(proportional_mib);
        reading.processes = Some(self.processes);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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
                swap_pss: None,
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
            swap_pss: Some(3072),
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
        assert_eq!(json["swap_pss_mib"], 3.0);
    }
}
