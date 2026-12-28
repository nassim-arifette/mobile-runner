//! Optional Linux admission for live replicas of one compact ATD.
//! A plan cannot assume that a snapshot will restore or remain shared.
use super::{density, Prepared};
use crate::{android, fleet::Fleet};
use anyhow::{ensure, Result};
use std::sync::Arc;

pub(super) struct SharedBudget {
    retained: u64,
    guest: u64,
    available_for_copies: u64,
}

impl SharedBudget {
    pub fn prepare(jobs: &[Prepared<'_>], available: Option<u64>, reserve: u64) -> Result<Self> {
        ensure!(
            cfg!(target_os = "linux"),
            "budget_shared_ram needs a Linux host"
        );
        ensure!(
            jobs.len() >= 3
                && jobs
                    .iter()
                    .all(|job| matches!(job, Prepared::Android { .. })),
            "budget_shared_ram needs at least three Android copies and no other devices"
        );
        let (avd, ram, startup) = density::template(jobs)?;
        ensure!(
            android::snapshot_ram_mib(avd) == Some(ram),
            "budget_shared_ram needs a matching file-backed Quick Boot snapshot"
        );
        Ok(Self {
            retained: jobs[0].retained_mib(startup, None),
            guest: u64::from(ram),
            available_for_copies: available.unwrap_or(0).saturating_sub(reserve + startup),
        })
    }

    /// The live group holds its leases and starts in order. Never measure
    /// through a failed row, a missing session or a changed source.
    pub fn allowance(&self, fleet: &Fleet, previous: &[String], kept: usize) -> Option<u64> {
        if kept < 2
            || kept != previous.len()
            || self.retained * kept as u64 <= self.available_for_copies
        {
            return None;
        }
        let sources = previous
            .iter()
            .map(|name| fleet.profile_source(name))
            .collect::<Option<Vec<_>>>()?;
        let readings = fleet
            .profiler
            .selected(sources.iter().map(|(_, p)| p.as_ref()));
        for (name, (id, source)) in previous.iter().zip(sources) {
            let (now, current) = fleet.profile_source(name)?;
            if id != now || !Arc::ptr_eq(&source, &current) {
                return None;
            }
        }
        let costs = readings
            .iter()
            .map(|r| r.shared_snapshot_cost())
            .collect::<Option<Vec<_>>>()?;
        if costs.len() != kept {
            return None;
        }
        allowance(self.retained, self.guest, &costs)
    }
}

// One copy must pay for each shared page in full. Keep half the potential
// savings for writes. Also keep at least guest RAM and measured group PSS
// plus 64 MiB per device. The host reserve is checked separately.
fn allowance(retained: u64, guest: u64, costs: &[(f64, f64)]) -> Option<u64> {
    let count = costs.len() as u64;
    let &(_, overlap) = costs.first()?;
    if count < 2 || !overlap.is_finite() || !(1.0..=retained as f64).contains(&overlap) {
        return None;
    }
    let mut pss = 0.0;
    for &(memory, common) in costs {
        if memory <= 0.0 || !memory.is_finite() || common != overlap {
            return None;
        }
        pss += memory;
    }
    let spare = (count * retained).saturating_sub((pss.ceil() as u64).saturating_add(count * 64));
    let shared = (overlap.floor() as u64 * (count - 1)) / 2;
    let usable = shared
        .min(count * retained.saturating_sub(guest))
        .min(spare);
    (usable > 0).then_some(usable)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_consistent_group_can_contribute() {
        assert_eq!(allowance(640, 640, &[(450., 160.); 2]), None);
        for costs in [
            &[][..],
            &[(620., 90.)],
            &[(620., 0.); 2],
            &[(620., f64::NAN); 2],
            &[(620., 100.), (620., 101.)],
            &[(f64::INFINITY, 100.); 2],
            &[(0., 80.); 2],
            &[(620., 769.); 2],
            &[(720., 80.); 2],
        ] {
            assert_eq!(allowance(768, 640, costs), None, "{costs:?}");
        }
    }

    #[test]
    fn sharing_is_bounded_by_the_group_size_and_actual_memory() {
        assert_eq!(allowance(768, 640, &[(600., 121.9); 2]), Some(60));
        assert_eq!(allowance(768, 640, &[(600., 121.9); 3]), Some(121));
        assert_eq!(allowance(768, 640, &[(600., 100.); 32]), Some(1550));
        assert_eq!(allowance(768, 640, &[(500., 444.); 32]), Some(4096));
        assert_eq!(allowance(768, 640, &[(680.2, 150.); 3]), Some(71));
    }
}
