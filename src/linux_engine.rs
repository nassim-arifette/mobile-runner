//! User installations of the local Linux engines. Discovery must never start WSL.
use crate::{local_rpc, proc};
use anyhow::{ensure, Context, Result};
use serde::{Deserialize, Serialize};
use std::{env, fs, path::Path, process::Command, time::Duration};

#[derive(Clone, Copy)]
pub enum Engine {
    Isim,
    X86Sim,
}

#[derive(Default, Serialize, Deserialize)]
pub struct Installation {
    pub bin: String,
    pub distro: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    optimized: Option<bool>,
}

impl Installation {
    /// Keep the optimization profile specific to the selected x86Sim launcher.
    /// WSL does not inherit arbitrary Windows environment variables.
    pub fn x86sim_command(&self) -> Result<Command> {
        let profile = match env::var("X86SIM_MOBILE_RUNNER").as_deref() {
            Ok("1") => Some(true),
            Ok("0") => Some(false),
            Err(env::VarError::NotPresent) => self.optimized,
            _ => anyhow::bail!("X86SIM_MOBILE_RUNNER must be 0 or 1"),
        };
        let Some(enabled) = profile else {
            return command(self.distro.as_deref(), &self.bin);
        };
        let value = if enabled { "1" } else { "0" };
        #[cfg(windows)]
        {
            let mut cmd = command(self.distro.as_deref(), "/usr/bin/env")?;
            cmd.arg(format!("X86SIM_MOBILE_RUNNER={value}"))
                .arg(&self.bin);
            Ok(cmd)
        }
        #[cfg(not(windows))]
        {
            let mut cmd = Command::new(&self.bin);
            cmd.env("X86SIM_MOBILE_RUNNER", value);
            Ok(cmd)
        }
    }
}

impl Engine {
    pub fn name(self) -> &'static str {
        match self {
            Self::Isim => "isim",
            Self::X86Sim => "x86sim",
        }
    }

    fn variable(self, suffix: &str) -> String {
        format!("MOBILE_{}_{suffix}", self.name().to_ascii_uppercase())
    }

    fn settings(self) -> std::path::PathBuf {
        proc::home().join(format!("{}.json", self.name()))
    }

    fn installation(self) -> Installation {
        let mut saved: Installation = fs::read(self.settings())
            .ok()
            .and_then(|bytes| serde_json::from_slice(&bytes).ok())
            .unwrap_or_default();
        if let Ok(distro) = env::var(self.variable("DISTRO")) {
            if saved.distro.as_ref() != Some(&distro) {
                saved.optimized = None;
            }
            saved.distro = Some(distro);
        }
        if let Ok(bin) = env::var(self.variable("BIN")) {
            if saved.bin != bin {
                saved.optimized = None;
            }
            saved.bin = bin;
        }
        saved
    }

    pub fn configured(self) -> bool {
        cfg!(any(windows, target_os = "linux"))
            && (!self.installation().bin.is_empty()
                || (cfg!(target_os = "linux")
                    && env::var_os("PATH").is_some_and(|paths| {
                        env::split_paths(&paths).any(|p| p.join(self.name()).is_file())
                    })))
    }

    pub fn resolve(self) -> Result<Installation> {
        let mut install = self.installation();
        let name = self.name();
        ensure!(
            cfg!(any(windows, target_os = "linux")),
            "{name} requires Linux or WSL2"
        );
        if install.bin.is_empty() && !cfg!(windows) {
            install.bin = name.into();
        }
        ensure!(
            !install.bin.contains(char::is_control)
                && (!cfg!(windows) || install.bin.starts_with('/')),
            "run mobile-runner setup {name} or set {} to the absolute Linux executable path",
            self.variable("BIN")
        );
        Ok(install)
    }

    /// Only the setup CLI installs tools. Keep the Linux path and distro
    /// together so later launches and wslpath refer to the same filesystem.
    pub fn setup(self, args: &[String]) -> Result<()> {
        let name = self.name();
        ensure!(
            cfg!(any(windows, target_os = "linux")),
            "{name} requires Linux or WSL2"
        );
        let optimized = matches!(self, Self::X86Sim)
            && matches!(args, [flag, _, profile] if flag == "--use" && profile == "--optimized");
        let args = if optimized { &args[..2] } else { args };
        let (archive, existing) = match args {
            [] => (None, None),
            [flag, bin] if flag == "--use" => (None, Some(bin)),
            [path] if !path.starts_with('-') => {
                let path = Path::new(path);
                ensure!(path.is_file(), "expected a local {name} release archive");
                (Some(path), None)
            }
            _ => anyhow::bail!("use setup {name} [ARCHIVE | --use /path/to/{name}]"),
        };
        #[cfg(windows)]
        let distro = {
            let mut query = local_rpc::wsl(env::var(self.variable("DISTRO")).ok().as_deref())?;
            let bytes = proc::output(
                query.args(["printenv", "WSL_DISTRO_NAME"]),
                Duration::from_secs(30),
            )
            .context("check your WSL2 distribution with wsl --list --verbose")?;
            Some(String::from_utf8(bytes)?.trim_end().to_owned())
        };
        #[cfg(not(windows))]
        let distro = None::<String>;
        let bin = if let Some(bin) = existing {
            ensure!(valid_bin(bin), "supply an absolute Linux executable path");
            let mut check = command(distro.as_deref(), "bash")?;
            proc::output(
                check.args(["-c", r#"[[ -f "$1" && -x "$1" ]]"#, "mobile-runner", bin]),
                Duration::from_secs(30),
            )
            .with_context(|| format!("no executable {name} at {bin}"))?;
            bin.clone()
        } else {
            let script = match self {
                Self::Isim => include_str!("../setup/isim.sh"),
                Self::X86Sim => include_str!("../setup/x86sim.sh"),
            }
            .replace("\r\n", "\n");
            let mut cmd = command(distro.as_deref(), "env")?;
            cmd.args([
                &format!("{}=1", self.variable("PRINT_PATH")),
                "bash",
                "-c",
                &script,
                "mobile-runner",
            ]);
            if let Some(path) = archive {
                cmd.arg(local_rpc::app_path(path, distro.as_deref())?);
            }
            let result = cmd
                .stderr(std::process::Stdio::inherit())
                .output()
                .with_context(|| format!("running {name} setup"))?;
            ensure!(
                result.status.success(),
                "{name} setup exited with {}",
                result.status
            );
            let path = String::from_utf8(result.stdout)?
                .trim_end_matches(['\r', '\n'])
                .to_owned();
            ensure!(valid_bin(&path), "unexpected {name} install path");
            path
        };
        fs::create_dir_all(proc::home())?;
        let install = Installation {
            bin,
            distro,
            optimized: optimized.then_some(true),
        };
        let mut tmp = tempfile::NamedTempFile::new_in(proc::home())?;
        serde_json::to_writer(&mut tmp, &install)?;
        tmp.persist(self.settings())?;
        if optimized {
            println!("Enabled the x86Sim fork's Mobile Runner profile. Reconfigure without --optimized to disable it.");
        }
        println!(
            "Configured {name} at {}. Restart Studio to use it.",
            install.bin
        );
        Ok(())
    }
}

fn valid_bin(bin: &str) -> bool {
    bin.starts_with('/') && !bin.contains(char::is_control) && !bin.ends_with('/')
}

pub fn command(_distro: Option<&str>, bin: &str) -> Result<Command> {
    #[cfg(windows)]
    {
        let mut cmd = local_rpc::wsl(_distro)?;
        cmd.arg(bin);
        Ok(cmd)
    }
    #[cfg(not(windows))]
    Ok(Command::new(bin))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_single_absolute_linux_path_is_saved() {
        assert!(valid_bin("/home/some user/apps/AppRun"));
        for bad in [
            "",
            "/",
            "../other",
            "x86sim",
            "C:\\tool",
            "/temp/\n/bin/sh",
            "/bin/test\0",
        ] {
            assert!(!valid_bin(bad));
        }
    }
}
