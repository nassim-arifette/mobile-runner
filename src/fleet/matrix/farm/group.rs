//! Account for the jobs we actually keep. A verified Android trim can
//! reduce resident RAM, never the Windows commit charged at startup.
use super::{Density, Prepared};
use serde_json::{json, Value};

#[derive(Default)]
pub(super) struct Group {
    pub count: usize,
    pub resident_mib: u64,
    pub low_ram_profile: bool,
    commit_mib: u64,
}

impl Group {
    pub fn keep(&mut self, startup_mib: u64, retained_mib: u64, low_ram_profile: bool) {
        self.count += 1;
        self.resident_mib += retained_mib;
        self.commit_mib += startup_mib;
        self.low_ram_profile |= low_ram_profile;
    }

    pub fn fits_commit(&self, estimate: u64, limit: Option<u64>) -> bool {
        limit.is_none_or(|mib| estimate <= mib.saturating_sub(self.commit_mib))
    }
}

/// A capacity preview charges only the rows it would admit, in request order.
/// The live launcher will verify each restore and recheck both host counters.
pub(super) fn preview(
    names: &[String],
    jobs: &[Prepared<'_>],
    free: Option<u64>,
    reserve: u64,
    keep_running: bool,
    density: Option<Density>,
) -> Vec<Value> {
    let mut group = Group::default();
    let limit = density.map(|d| d.commit_budget_mib);
    names
        .iter()
        .zip(jobs)
        .map(|(name, job)| {
            let cost = job.estimate(keep_running && group.low_ram_profile);
            let retained = job.retained_mib(cost, density);
            let fits_group = free.map(|available| {
                if group.resident_mib + cost + reserve > available
                    || !group.fits_commit(cost, limit)
                {
                    return false;
                }
                group.keep(cost, retained, job.low_ram_profile());
                true
            });
            json!({
                "target": name, "ok": true, "engine": job.engine(),
                "estimated_mib": cost, "fits_now": free.map(|n| n >= reserve + cost),
                "fits_live_group": fits_group, "retained_mib": retained
            })
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{android::BootOptions, x86sim::limits::Budget};

    fn phone(name: &str) -> Prepared<'_> {
        Prepared::X86Sim {
            phone: name,
            low_ram: true,
            budget: Budget {
                first: 1792,
                next: 384,
            },
        }
    }

    fn copy() -> Prepared<'static> {
        Prepared::Android {
            avd: "ATD λ",
            options: BootOptions::default(),
            estimate: 1152,
            trim_candidate: true,
        }
    }

    fn plan(jobs: &[Prepared<'_>], ram: u64, commit: u64) -> Vec<Value> {
        let names = (0..jobs.len())
            .map(|i| format!("test-{i}"))
            .collect::<Vec<_>>();
        let density = Density::budget(512, 1152, commit + 768, 768);
        preview(&names, jobs, Some(ram + 768), 768, true, Some(density))
    }

    #[test]
    fn mixed_plans_charge_each_launch_in_full_and_trim_only_android() {
        let jobs = [phone("東京"), copy(), phone("Two"), copy()];
        let full = 1792 + 1152 + 384 + 1152;
        let ram = 1792 + 320 + 384 + 1152;
        let rows = plan(&jobs, ram, full);
        assert!(rows.iter().all(|r| r["fits_live_group"] == true));
        for (row, (cost, retained)) in
            rows.iter()
                .zip([(1792, 1792), (1152, 320), (384, 384), (1152, 320)])
        {
            assert_eq!(row["estimated_mib"], cost);
            assert_eq!(row["retained_mib"], retained);
        }
        for rows in [plan(&jobs, ram, full - 1), plan(&jobs, ram - 1, full)] {
            assert_eq!(rows[3]["fits_live_group"], false);
            assert_eq!(rows[3]["fits_now"], true);
        }
    }

    #[test]
    fn a_rejected_job_neither_spends_commit_nor_unlocks_a_shared_launcher() {
        let rows = plan(&[phone("One"), copy(), phone("Two"), copy()], 1600, 2304);
        assert_eq!(rows[0]["fits_live_group"], false);
        assert_eq!(rows[1]["fits_live_group"], true);
        assert_eq!(rows[2]["estimated_mib"], 1792);
        assert_eq!(rows[2]["fits_live_group"], false);
        assert_eq!(rows[3]["fits_live_group"], true);
    }
}
