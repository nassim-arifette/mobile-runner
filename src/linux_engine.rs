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

#[derive(Clone, Default, Serialize, Deserialize)]
pub struct Installation {
    pub bin: String,
    pub distro: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    optimized: Option<bool>,
}

fn launcher_switch(name: &str) -> Result<Option<bool>> {
    match env::var(name).as_deref() {
        Ok("1") => Ok(Some(true)),
        Ok("0") => Ok(Some(false)),
        Err(env::VarError::NotPresent) => Ok(None),
        _ => anyhow::bail!("{name} must be 0 or 1"),
    }
}

pub(crate) fn x86sim_density() -> Result<bool> {
    Ok(launcher_switch("MOBILE_X86SIM_DENSITY")?.unwrap_or(false))
}

impl Installation {
    /// Keep the optimization profile specific to the selected x86Sim launcher.
    /// WSL does not inherit arbitrary Windows environment variables.
    pub fn x86sim_command(&self) -> Result<Command> {
        self.x86sim_profile(None)
    }

    /// Only a new device session gets memory hints. Discovery, setup, profiling
    /// and the native CLI must not inherit another session's boot settings.
    pub fn x86sim_session_command(&self, low_ram: bool) -> Result<Command> {
        self.x86sim_profile(Some(low_ram))
    }

    fn x86sim_profile(&self, session: Option<bool>) -> Result<Command> {
        let profile = launcher_switch("X86SIM_MOBILE_RUNNER")?.or(self.optimized);
        let mut vars = Vec::new();
        if let Some(enabled) = profile {
            vars.push(("X86SIM_MOBILE_RUNNER", if enabled { "1" } else { "0" }));
        }
        if session.is_some() {
            // In the experimental launcher, daemon substitution can stall
            // SpringBoard before first use or leave FrontBoard unresponsive.
            // Keep the installed iOS services unless the caller opts in.
            let stub = launcher_switch("X86SIM_SIMSTUBD")?.unwrap_or(false);
            vars.push(("X86SIM_SIMSTUBD", if stub { "1" } else { "0" }));
        }
        if session == Some(true) {
            let dense = x86sim_density()?;
            vars.push(("MOBILE_X86SIM_DENSITY", if dense { "1" } else { "0" }));
            // Charge early readahead to the same scope as the phone so the
            // launcher's post-boot reclaim also covers the prefetched files.
            // MemoryHigh is a soft target. Keep the existing hard limit.
            for (key, value) in [
                ("A64_PREFETCH_EARLY_CAPPED", "1"),
                ("X86SIM_MEM_HIGH", "3072M"),
            ] {
                // Inherit explicit launcher tuning on native Linux hosts.
                if cfg!(windows) || env::var_os(key).is_none() {
                    vars.push((key, value));
                }
            }
        }
        // Honor an explicit opt-out even when the launcher is inside WSL.
        #[cfg(windows)]
        if session == Some(true) && env::var("X86SIM_KSM").as_deref() == Ok("0") {
            vars.push(("X86SIM_KSM", "0"));
        }
        self.command_with_env(&vars, session == Some(true))
    }

    fn command_with_env(&self, vars: &[(&str, &str)], low_ram: bool) -> Result<Command> {
        if vars.is_empty() {
            return command(self.distro.as_deref(), &self.bin);
        }
        let program = if low_ram { "/bin/sh" } else { &self.bin };
        #[cfg(windows)]
        let mut cmd = {
            let mut cmd = command(self.distro.as_deref(), "/usr/bin/env")?;
            for (key, value) in vars {
                cmd.arg(format!("{key}={value}"));
            }
            cmd.arg(program);
            cmd
        };
        #[cfg(not(windows))]
        let mut cmd = {
            let mut cmd = Command::new(program);
            cmd.envs(vars.iter().copied());
            cmd
        };
        if low_ram {
            cmd.args([
                "-c",
                include_str!("linux_engine/low_ram.sh"),
                "mobile-runner",
                &self.bin,
            ]);
        }
        Ok(cmd)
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
mod prepared_tests;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn memory_hints_are_private_to_the_requested_boot() -> Result<()> {
        let install = Installation {
            bin: "/home/mobile/My Launcher".into(),
            distro: Some("MobileRunner".into()),
            optimized: Some(true),
        };
        let low = install.x86sim_session_command(true)?;
        let regular = install.x86sim_command()?;
        let settings = |cmd: &Command| {
            #[cfg(windows)]
            let values = cmd.get_args().map(|arg| arg.to_string_lossy().into_owned());
            #[cfg(not(windows))]
            let values = cmd.get_envs().filter_map(|(k, v)| {
                Some(format!("{}={}", k.to_string_lossy(), v?.to_string_lossy()))
            });
            values
                .filter(|s| s.starts_with("X86SIM_MEM_") || s.starts_with("A64_PREFETCH"))
                .collect::<Vec<_>>()
        };
        let expected = ["A64_PREFETCH_EARLY_CAPPED=1", "X86SIM_MEM_HIGH=3072M"]
            .into_iter()
            .filter(|s| cfg!(windows) || env::var_os(s.split_once('=').unwrap().0).is_none())
            .collect::<Vec<_>>();
        assert_eq!(settings(&low), expected);
        assert!(settings(&regular).is_empty());
        let switch = |cmd: &Command, name: &str| {
            #[cfg(windows)]
            let value = cmd.get_args().find_map(|s| {
                let (key, value) = s.to_str()?.split_once('=')?;
                (key == name).then_some(value)
            });
            #[cfg(not(windows))]
            let value = cmd
                .get_envs()
                .find_map(|(k, v)| if k == name { v?.to_str() } else { None });
            value.map(str::to_owned)
        };
        let expected = Some(env::var("X86SIM_SIMSTUBD").unwrap_or_else(|_| "0".into()));
        let standard = install.x86sim_session_command(false)?;
        assert_eq!(switch(&low, "X86SIM_SIMSTUBD"), expected);
        assert_eq!(switch(&standard, "X86SIM_SIMSTUBD"), expected);
        assert_eq!(switch(&regular, "X86SIM_SIMSTUBD"), None);
        let density = "MOBILE_X86SIM_DENSITY";
        assert_eq!(
            switch(&low, density),
            Some(env::var(density).unwrap_or_else(|_| "0".into()))
        );
        assert_eq!(switch(&standard, density), None);
        assert_eq!(switch(&regular, density), None);
        #[cfg(windows)]
        {
            let args: Vec<_> = low.get_args().collect();
            assert_eq!(args[1], "MobileRunner");
            assert_eq!(args[3], "/usr/bin/env");
            assert_eq!(args.last().unwrap().to_str(), Some(install.bin.as_str()));
        }
        #[cfg(not(windows))]
        {
            assert_eq!(low.get_program(), "/bin/sh");
            assert_eq!(low.get_args().last(), Some(install.bin.as_ref()));
            assert_eq!(regular.get_program(), install.bin.as_str());
        }
        assert!(!regular.get_args().any(|arg| arg == "-c"));
        assert!(!install
            .x86sim_session_command(false)?
            .get_args()
            .any(|arg| arg == "-c"));
        Ok(())
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn low_ram_preserves_argv_and_respects_allocator_overrides() -> Result<()> {
        let install = Installation {
            bin: "/bin/sh".into(),
            ..Default::default()
        };
        let sample = |low, env: &[(&str, &str)]| -> Result<String> {
            let result = install
                .x86sim_session_command(low)?
                .env_clear()
                .env("X86SIM_KSM", "0")
                .envs(env.iter().copied())
                .args([
                    "-c",
                    r#"printf '%s|%s' "${MALLOC_MMAP_THRESHOLD_-unset}" "$1""#,
                    "test",
                    "QA λ $(echo literal)",
                ])
                .output()?;
            assert!(result.status.success());
            Ok(String::from_utf8(result.stdout)?)
        };
        let arg = "|QA λ $(echo literal)";
        assert_eq!(sample(false, &[])?, format!("unset{arg}"));
        assert_eq!(sample(true, &[])?, format!("262144{arg}"));
        for value in ["", "131072"] {
            assert_eq!(
                sample(true, &[("MALLOC_MMAP_THRESHOLD_", value)])?,
                format!("{value}{arg}")
            );
        }
        let override_glibc = [("GLIBC_TUNABLES", "glibc.malloc.mmap_threshold=524288")];
        assert_eq!(sample(true, &override_glibc)?, format!("unset{arg}"));
        Ok(())
    }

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
