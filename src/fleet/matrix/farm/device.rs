//! Validate all device recipes before touching a simulator. Android workers
//! always use private writable overlays. x86Sim profiles persist after stop.
use super::{Capabilities, Density, MatrixExecution};
use crate::{
    actions::{Reply, Runner},
    android, x86sim,
};
use anyhow::{ensure, Context, Result};
use serde::Deserialize;
use std::collections::{BTreeMap, BTreeSet};

#[derive(Deserialize, schemars::JsonSchema)]
#[serde(untagged, deny_unknown_fields)]
pub(super) enum Device {
    Android {
        /// Installed AVD. Reuse its name for independent read-only copies with
        /// a compact headless guest. API 37+ uses at least 4 GiB.
        avd: String,
        options: Option<android::BootOptions>,
    },
    X86Sim {
        /// Exact simulator profile name. It must be off, independent and unique within this group. Retail firmware is excluded.
        x86sim: String,
        /// Optional Linux cache pressure reduction. May increase WSL swap.
        x86sim_low_ram: Option<bool>,
    },
}

fn android_options(
    profile: &android::DeviceInfo,
    options: &Option<android::BootOptions>,
) -> android::BootOptions {
    let mut opts = options.clone().unwrap_or_default();
    opts.compact.get_or_insert(true);
    opts.apply_compact(profile);
    let quick = *opts.quick_boot.get_or_insert(false);
    opts.low_ram.get_or_insert(!quick);
    opts.memory_mb.get_or_insert(1024);
    opts
}

/// One immutable launch decision per job. The same validated options drive
/// the estimate and the real boot. An AVD may back many independent jobs.
pub(super) enum Prepared<'a> {
    Android {
        avd: &'a str,
        options: android::BootOptions,
        estimate: u64,
        trim_candidate: bool,
    },
    X86Sim {
        phone: &'a str,
        low_ram: bool,
        budget: x86sim::limits::Budget,
    },
}

impl Prepared<'_> {
    pub(super) fn low_ram_profile(&self) -> bool {
        matches!(self, Self::X86Sim { low_ram: true, .. })
    }

    pub(super) fn estimate(&self, pooled: bool) -> u64 {
        match self {
            Self::Android { estimate, .. } => *estimate,
            Self::X86Sim { budget, .. } if pooled => budget.next,
            Self::X86Sim { budget, .. } => budget.first,
        }
    }

    pub(super) fn has_incremental_cost(&self) -> bool {
        self.low_ram_profile() && self.estimate(true) < self.estimate(false)
    }

    pub(super) fn trim_policy(&self, policy: Option<Density>) -> Option<Density> {
        policy.filter(|_| {
            matches!(
                self,
                Self::Android {
                    trim_candidate: true,
                    ..
                }
            )
        })
    }

    /// A device can look artificially small after the OS trims its idle
    /// working set during a long group boot. Only release the transient
    /// part of its estimate until the group is ready to run together.
    pub(super) fn retained_mib(&self, startup: u64, trimmed: Option<Density>) -> u64 {
        if let Some(policy) = self.trim_policy(trimmed) {
            return policy.retained_mib();
        }
        match self {
            // Reserve guest RAM plus at least 128 MiB of renderer overhead.
            Self::Android { estimate, .. } => estimate.saturating_sub(512),
            Self::X86Sim { .. } => startup,
        }
    }

    pub(super) fn boot(
        &self,
        runner: &mut Runner,
        wait_load: impl FnMut(std::time::Duration) -> Result<bool>,
    ) -> Result<Reply> {
        match self {
            Self::Android { avd, options, .. } => runner.farm_android(avd, options.clone()),
            Self::X86Sim { phone, low_ram, .. } => runner.farm_x86sim(phone, *low_ram, wait_load),
        }
    }

    pub(super) fn engine(&self) -> &'static str {
        match self {
            Self::Android { .. } => "Android",
            Self::X86Sim { .. } => "x86Sim",
        }
    }

    fn capabilities(&self) -> Capabilities {
        match self {
            Self::Android { .. } => Capabilities::for_device(self.engine(), true, false),
            Self::X86Sim { .. } => Capabilities::new(self.engine(), None, false),
        }
    }
}

#[derive(Default)]
struct Inventory<'a> {
    avds: BTreeMap<&'a str, android::DeviceInfo>,
    phones: BTreeSet<String>,
}

impl<'a> Inventory<'a> {
    fn prepare(&mut self, device: &'a Device) -> Result<Prepared<'a>> {
        match device {
            Device::Android { avd, options } => {
                ensure!(
                    android::valid_name(avd) && !matches!(avd.as_str(), "." | ".."),
                    "invalid Android AVD name"
                );
                let profile = self
                    .avds
                    .entry(avd)
                    .or_insert_with(|| android::avd_info(avd));
                let options = android_options(profile, options);
                options.validate()?;
                // Include renderer and process overhead. Do not rely on
                // shared pages or a successful Quick Boot snapshot restore.
                let extra = if profile.is_atd() && options.compact == Some(true) {
                    640
                } else {
                    768
                };
                let ram = android::guest_mib(profile.api, options.memory_mb.unwrap_or(1024));
                Ok(Prepared::Android {
                    avd,
                    trim_candidate: super::density::candidate(profile, &options),
                    options,
                    estimate: u64::from(ram) + extra,
                })
            }
            Device::X86Sim {
                x86sim,
                x86sim_low_ram,
            } => {
                ensure!(x86sim::valid_name(x86sim), "invalid x86Sim name");
                ensure!(
                    self.phones.insert(x86sim.to_ascii_lowercase()),
                    "each x86Sim job needs a different profile"
                );
                let low_ram = x86sim::limits::low_ram(*x86sim_low_ram)?;
                Ok(Prepared::X86Sim {
                    phone: x86sim,
                    low_ram,
                    budget: x86sim::limits::budget(low_ram)?,
                })
            }
        }
    }
}

pub(super) fn prepare<'a>(
    devices: &'a BTreeMap<String, Device>,
    run: &MatrixExecution<'_>,
) -> Result<Vec<Prepared<'a>>> {
    ensure!(
        devices.len() == run.matrix.targets.len(),
        "farm.devices must match the targets exactly"
    );
    let mut inventory = Inventory::default();
    let mut jobs = Vec::with_capacity(devices.len());
    for target in &run.matrix.targets {
        let device = devices
            .get(target)
            .with_context(|| format!("missing device for group target {target:?}"))?;
        let job = inventory
            .prepare(device)
            .with_context(|| format!("group target {target:?}"))?;
        run.matrix.validate_device(target, &job.capabilities())?;
        jobs.push(job);
    }
    Ok(jobs)
}
