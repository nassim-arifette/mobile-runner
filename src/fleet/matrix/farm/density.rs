//! Opt-in Windows reservations for small, live copies of a prepared ATD.
//! The resident estimate can shrink after a verified trim. Private commit
//! remains charged at the full startup estimate for every retained job.
use super::device::Prepared;
use crate::{android, host};
use anyhow::{ensure, Context, Result};

#[derive(Clone, Copy, Debug)]
pub(super) struct Density {
    pub ram_mib: u32,
    pub commit_available_mib: u64,
    pub commit_per_copy_mib: u64,
    limit: u64,
}

pub(super) fn candidate(profile: &android::DeviceInfo, opts: &android::BootOptions) -> bool {
    profile.image_tag.as_deref() == Some("aosp_atd")
        && matches!(profile.api, Some(30 | 35))
        && opts.memory_mb == Some(profile.compact_mib())
        && opts.compact == Some(true)
        && opts.quick_boot == Some(true)
        && opts.low_ram == Some(false)
        && opts.scale == Some(0.3)
        && opts.cores == Some(2)
        && opts.vulkan.as_deref() == Some("0")
        && opts.gpu.as_deref() == Some("software")
        && opts.audio != Some(true)
        && opts.camera.is_none()
}

fn template<'a>(jobs: &[Prepared<'a>]) -> Result<(&'a str, u32)> {
    let mut group = None;
    for job in jobs {
        let Prepared::Android {
            avd,
            options,
            trim_candidate: true,
            ..
        } = job
        else {
            anyhow::bail!("trim_after_boot requires compact Quick Boot copies of a single Android 11 or 15 AOSP ATD with the preset RAM, display, CPU and software graphics");
        };
        let ram = options.memory_mb.context("Missing Android RAM size")?;
        ensure!(
            group.is_none_or(|first| first == (*avd, ram)),
            "trim_after_boot requires copies of one template"
        );
        group = Some((*avd, ram));
    }
    group.context("trim_after_boot requires an Android template")
}

impl Density {
    pub fn prepare(jobs: &[Prepared<'_>], memory: &host::Memory, reserve: u64) -> Result<Self> {
        let (avd, ram_mib) = template(jobs)?;
        ensure!(
            cfg!(windows),
            "trim_after_boot needs managed Windows emulators"
        );
        ensure!(android::snapshot_ram_mib(avd) == Some(ram_mib),
            "Prepare and stop this template with Compact Quick Boot and {ram_mib} MiB before using trim_after_boot");
        let commit = memory
            .checked_commit_mib()
            .context("trim_after_boot needs both Windows RAM and commit readings")?;
        Ok(Self::budget(
            ram_mib,
            jobs[0].estimate(false),
            commit,
            reserve,
        ))
    }

    fn budget(ram_mib: u32, cost: u64, commit: u64, reserve: u64) -> Self {
        Self {
            ram_mib,
            commit_available_mib: commit,
            commit_per_copy_mib: cost,
            limit: commit.saturating_sub(reserve) / cost,
        }
    }

    pub fn fits(self, kept: usize) -> bool {
        (kept as u64) < self.limit
    }

    /// Keep a working allowance for each idle guest to run the test again.
    /// Never use the near-zero working set observed immediately after a trim.
    pub fn retained_mib(self) -> u64 {
        u64::from(self.ram_mib) / 2 + 64
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::android::{BootOptions, DeviceInfo};

    fn recipe(api: u32) -> (DeviceInfo, BootOptions) {
        let info = DeviceInfo {
            api: Some(api),
            image_tag: Some("aosp_atd".into()),
            ..DeviceInfo::default()
        };
        let mut opts = BootOptions {
            compact: Some(true),
            quick_boot: Some(true),
            ..BootOptions::default()
        };
        opts.apply_compact(&info);
        (info, opts)
    }

    #[test]
    fn only_the_measured_compact_presets_qualify() {
        for api in [30, 35] {
            let (mut info, opts) = recipe(api);
            assert!(candidate(&info, &opts));
            for changed in [
                BootOptions {
                    quick_boot: Some(false),
                    ..opts.clone()
                },
                BootOptions {
                    memory_mb: Some(768),
                    ..opts.clone()
                },
                BootOptions {
                    cores: Some(4),
                    ..opts.clone()
                },
                BootOptions {
                    scale: Some(0.4),
                    ..opts.clone()
                },
                BootOptions {
                    gpu: Some("host".into()),
                    ..opts.clone()
                },
                BootOptions {
                    vulkan: Some("1".into()),
                    ..opts.clone()
                },
                BootOptions {
                    audio: Some(true),
                    ..opts.clone()
                },
            ] {
                assert!(!candidate(&info, &changed));
            }
            info.image_tag = Some("google_atd".into());
            assert!(!candidate(&info, &opts));
        }
        let (info, opts) = recipe(37);
        assert!(!candidate(&info, &opts));
    }

    #[test]
    fn never_mix_templates_or_platforms() {
        let (_, options) = recipe(30);
        let copy = |avd| Prepared::Android {
            avd,
            options: options.clone(),
            estimate: 1152,
            trim_candidate: true,
        };
        assert_eq!(template(&[copy("One"), copy("One")]).unwrap(), ("One", 512));
        assert!(template(&[copy("One"), copy("Two")]).is_err());
        assert!(template(&[
            copy("One"),
            Prepared::X86Sim {
                phone: "Two",
                low_ram: true,
                budget: crate::x86sim::limits::Budget {
                    first: 1792,
                    next: 1792
                },
            }
        ])
        .is_err());
        assert!(template(&[]).is_err());
    }

    #[test]
    fn commit_limits_the_group_even_if_resident_cost_falls() {
        for (ram, cost, resident) in [(512, 1152, 320), (640, 1280, 384)] {
            let reserve = 768;
            let fit = Density::budget(ram, cost, reserve + 3 * cost, reserve);
            assert_eq!(fit.retained_mib(), resident);
            assert!(fit.fits(2));
            assert!(!fit.fits(3));
            assert!(!Density::budget(ram, cost, reserve + 3 * cost - 1, reserve).fits(2));
            assert!(!Density::budget(ram, cost, 0, reserve).fits(0));
        }
    }
}
