//! Let x86Sim draw on the GPU that Windows shares with WSL 2. Without a
//! Vulkan driver for it, phones draw on the CPU. See setup/x86sim/gpu.sh.
use super::{valid_bin, Engine, Installation};
use anyhow::{bail, ensure, Result};
use serde::{Deserialize, Serialize};
use std::{env, path::Path};

/// The path only exists in the distribution that built the driver.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub(super) struct GpuDriver {
    manifest: String,
    distro: Option<String>,
}

pub(crate) fn in_wsl() -> bool {
    cfg!(windows) || Path::new("/dev/dxg").exists()
}

impl Installation {
    pub(super) fn gpu_driver(&self) -> Option<&GpuDriver> {
        self.gpu
            .as_ref()
            .filter(|driver| driver.distro == self.distro)
    }

    /// x86Sim needs these variables to list GPUs and to start a phone, so
    /// every command gets them.
    pub(super) fn gpu_vars(&self) -> Vec<(&'static str, String)> {
        let Some(driver) = self.gpu_driver() else {
            return Vec::new();
        };
        // WSL does not inherit Windows variables. On Linux, add to what the
        // user exports: another driver there can be too old for x86Sim.
        let own = |key| env::var(key).ok().filter(|_| cfg!(not(windows)));
        let files = "VK_ADD_DRIVER_FILES";
        let libraries = "LD_LIBRARY_PATH";
        let bytes = "dzn_enable_8bit_loads_stores";
        vec![
            (files, extend(own(files), &driver.manifest)),
            (libraries, extend(own(libraries), "/usr/lib/wsl/lib")),
            (bytes, own(bytes).unwrap_or_else(|| "true".into())),
        ]
    }

    /// What to do when phones draw on the CPU. x86Sim can only report it.
    pub(crate) fn gpu_advice(&self) -> &'static str {
        if self.gpu_driver().is_some() {
            "The driver from mobile-runner setup x86sim --gpu finds no usable GPU now. Run that command again to see why."
        } else if in_wsl() {
            "Run mobile-runner setup x86sim --gpu to use the GPU that Windows shares with WSL 2, including one built into the processor."
        } else {
            "Run mobile-runner setup x86sim --gpu to see what your GPU needs, including one built into the processor."
        }
    }
}

impl Engine {
    /// Builds the driver if this computer needs one. The script only names a
    /// driver that x86Sim drew with.
    pub(super) fn enable_gpu(self) -> Result<()> {
        let install = self.resolve()?;
        let script = include_str!("../../setup/x86sim/gpu.sh");
        let manifest = match self.run_script(install.distro.as_deref(), script, Some(&install.bin)) {
            // The driver of the earlier setup can be the one that just failed.
            Err(error) if install.gpu_driver().is_some() => bail!(
                "{error:#}. The driver from the earlier setup stays selected. To draw on the CPU instead, run mobile-runner setup x86sim --no-gpu"
            ),
            result => result?,
        };
        if manifest.is_empty() {
            // The driver that Linux already has does the job.
            return self.save_gpu(None);
        }
        ensure!(
            valid_bin(&manifest) && !manifest.contains(':'),
            "unexpected x86Sim GPU driver path"
        );
        self.save_gpu(Some(GpuDriver {
            manifest,
            distro: install.distro,
        }))?;
        println!("To draw on this GPU, stop all phones, restart Studio, then start the phones again. To go back to the CPU, run mobile-runner setup x86sim --no-gpu.");
        Ok(())
    }

    pub(super) fn disable_gpu(self) -> Result<()> {
        self.save_gpu(None)?;
        println!(
            "Mobile Runner no longer adds a GPU driver to x86Sim. Stop all phones, restart Studio, then start the phones again."
        );
        Ok(())
    }

    fn save_gpu(self, gpu: Option<GpuDriver>) -> Result<()> {
        let mut saved = self.saved();
        if saved.gpu != gpu {
            saved.gpu = gpu;
            self.save(&saved)?;
        }
        Ok(())
    }
}

/// Adds `path` to a list separated by colons. Entries of the user stay first.
fn extend(list: Option<String>, path: &str) -> String {
    match list.filter(|list| !list.is_empty()) {
        Some(list) if list.split(':').any(|entry| entry == path) => list,
        Some(list) => format!("{list}:{path}"),
        None => path.to_owned(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::process::Command;

    fn installation(distro: Option<&str>) -> Installation {
        Installation {
            bin: "/home/mobile/x86sim".into(),
            distro: distro.map(str::to_owned),
            optimized: None,
            gpu: Some(GpuDriver {
                manifest: "/home/mobile/dozen λ/dzn_icd.x86_64.json".into(),
                distro: Some("MobileRunner".into()),
            }),
        }
    }

    #[test]
    fn a_driver_of_the_user_stays_first_in_the_list() {
        for (list, expected) in [
            (None, "/new"),
            (Some(""), "/new"),
            (Some("/own"), "/own:/new"),
            (Some("/new"), "/new"),
            (Some("/own:/new:/other"), "/own:/new:/other"),
            (Some("/newer"), "/newer:/new"),
        ] {
            assert_eq!(extend(list.map(str::to_owned), "/new"), expected);
        }
    }

    fn passes(cmd: &Command, key: &str, value: &str) -> bool {
        cmd.get_args()
            .any(|arg| arg == format!("{key}={value}").as_str())
            || cmd
                .get_envs()
                .any(|(k, v)| k == key && v == Some(value.as_ref()))
    }

    #[test]
    fn every_command_of_that_distribution_gets_the_driver() -> Result<()> {
        let same = installation(Some("MobileRunner"));
        let vars = same.gpu_vars();
        assert_eq!(vars.len(), 3);
        assert!(vars[0]
            .1
            .ends_with("/home/mobile/dozen λ/dzn_icd.x86_64.json"));
        for cmd in [
            same.x86sim_command()?,
            same.x86sim_session_command(false)?,
            same.x86sim_session_command(true)?,
        ] {
            for (key, value) in &vars {
                assert!(passes(&cmd, key, value), "{key}");
            }
        }
        for other in [None, Some("Ubuntu")] {
            let cmd = installation(other).x86sim_session_command(true)?;
            for (key, value) in &vars {
                assert!(!passes(&cmd, key, value), "{key}");
            }
        }
        Ok(())
    }

    #[test]
    fn settings_from_before_the_driver_still_load() -> Result<()> {
        let old: Installation = serde_json::from_str(
            r#"{"bin":"/opt/x86sim","distro":"MobileRunner","optimized":true}"#,
        )?;
        assert_eq!(old.gpu, None);
        assert!(old.gpu_vars().is_empty());
        let saved = serde_json::to_string(&installation(Some("MobileRunner")))?;
        let loaded: Installation = serde_json::from_str(&saved)?;
        assert_eq!(loaded.gpu, installation(None).gpu);
        Ok(())
    }

    #[test]
    fn advice_names_the_command_that_checks_the_gpu() {
        let saved = installation(Some("MobileRunner")).gpu_advice();
        let other = installation(Some("Ubuntu")).gpu_advice();
        assert_ne!(saved, other);
        for advice in [saved, other] {
            assert!(advice.contains("mobile-runner setup x86sim --gpu"));
        }
    }
}
