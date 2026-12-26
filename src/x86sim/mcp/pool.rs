//! Share only the fork's device-session transport. Never pool discovery,
//! Studio native calls, download, or a reconnect for verified cleanup.
use super::{Installation, Mcp};
use crate::{local_rpc::WeakRpc, proc};
use anyhow::Result;
use serde_json::Value;
use std::{env, ffi::OsString, process::Command, sync::Mutex};

#[derive(PartialEq, Eq)]
struct Launch {
    program: OsString,
    args: Vec<OsString>,
    vars: Vec<(OsString, Option<OsString>)>,
    low_ram: bool,
}

impl Launch {
    fn new(command: &Command, low_ram: bool) -> Self {
        // The WSL distro, launcher path and flags are command arguments on
        // Windows. On Linux the same tuning is passed in the environment.
        Self {
            program: command.get_program().to_owned(),
            args: command.get_args().map(ToOwned::to_owned).collect(),
            vars: command
                .get_envs()
                .map(|(key, value)| (key.to_owned(), value.map(ToOwned::to_owned)))
                .collect(),
            low_ram,
        }
    }
}

struct Entry {
    launch: Launch,
    rpc: WeakRpc,
    version: Value,
    exact_tap: bool,
    wave2: bool,
}

fn lookup(entries: &mut Vec<Entry>, launch: &Launch, install: &Installation) -> Option<Mcp> {
    entries.retain(|entry| !entry.rpc.expired());
    entries
        .iter()
        .filter(|e| e.launch == *launch)
        .find_map(|e| {
            Some(Mcp {
                rpc: e.rpc.upgrade()?,
                install: install.clone(),
                version: e.version.clone(),
                exact_tap: e.exact_tap,
                wave2: e.wave2,
                single_status: true,
                preview: None,
            })
        })
}

pub(super) fn session(install: Installation, cmd: Command, low_ram: bool) -> Result<Mcp> {
    static POOL: Mutex<Vec<Entry>> = Mutex::new(Vec::new());
    let enabled = env::var("MOBILE_X86SIM_SHARED_MCP").ok();
    if !proc::boot_flag(
        None,
        "MOBILE_X86SIM_SHARED_MCP",
        Some(enabled.as_deref().unwrap_or("1")),
    )? {
        return Mcp::initialize(install, cmd);
    }

    let launch = Launch::new(&cmd, low_ram);
    let pool = || POOL.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(client) = lookup(&mut pool(), &launch, &install) {
        return Ok(client);
    }
    // Never hold the pool lock during startup, shutdown or any RPC.
    let fresh = Mcp::initialize(install, cmd)?;
    if !fresh.single_status {
        return Ok(fresh);
    }
    // Two simultaneous starts may both have initialized a process. Register
    // just one before either sends a command to its own device.
    let mut entries = pool();
    if let Some(client) = lookup(&mut entries, &launch, &fresh.install) {
        return Ok(client);
    }
    if let Some(rpc) = fresh.rpc.downgrade() {
        entries.push(Entry {
            launch,
            rpc,
            version: fresh.version.clone(),
            exact_tap: fresh.exact_tap,
            wave2: fresh.wave2,
        });
    }
    Ok(fresh)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pool_key_separates_settings_distros_and_launchers() {
        let wsl = |distro: &str, bin: &str| {
            let mut cmd = Command::new("wsl.exe");
            cmd.args(["--distribution", distro, "--exec", bin, "mcp"]);
            cmd
        };
        let cmd = wsl("lab", "x86sim");
        let key = Launch::new(&cmd, false);
        assert!(key == Launch::new(&wsl("lab", "x86sim"), false));
        assert!(key != Launch::new(&wsl("other", "x86sim"), false));
        assert!(key != Launch::new(&wsl("lab", "/opt/x86sim"), false));
        assert!(key != Launch::new(&cmd, true));
        let mut linux = Command::new("x86sim");
        let default = Launch::new(&linux, false);
        linux.env("X86SIM_MOBILE_RUNNER", "1");
        assert!(default != Launch::new(&linux, false));
    }
}

#[cfg(all(test, target_os = "linux"))]
mod benchmark;
