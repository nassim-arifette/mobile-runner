//! Share only device-session transports. Never pool discovery, Studio
//! native calls, downloads, or a reconnect for verified cleanup.
use super::{inventory, Features, Installation, Mcp};
use crate::{local_rpc::WeakRpc, proc};
use anyhow::Result;
use serde_json::Value;
use std::{
    env,
    ffi::OsString,
    process::Command,
    sync::{Arc, Mutex},
};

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
    features: Features,
    inventory: Option<Arc<inventory::Reads>>,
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
                features: e.features,
                inventory: e.inventory.clone(),
                preview: None,
            })
        })
}

static POOL: Mutex<Vec<Entry>> = Mutex::new(Vec::new());

pub(in crate::x86sim) fn sharing_enabled() -> Result<bool> {
    let enabled = env::var("MOBILE_X86SIM_SHARED_MCP").ok();
    proc::boot_flag(
        None,
        "MOBILE_X86SIM_SHARED_MCP",
        Some(enabled.as_deref().unwrap_or("1")),
    )
}

// A live group can budget for another profile only when its launcher
// still matches a pooled session. Checking the pool never spawns a worker.
pub(in crate::x86sim) fn low_ram_session() -> Option<Mcp> {
    if !sharing_enabled().ok()? {
        return None;
    }
    let install = super::LinuxEngine::X86Sim.resolve().ok()?;
    let mut command = install.x86sim_session_command(true).ok()?;
    let launch = Launch::new(command.arg("mcp"), true);
    let mut entries = POOL.lock().unwrap_or_else(|e| e.into_inner());
    lookup(&mut entries, &launch, &install)
}

pub(super) fn session(install: Installation, cmd: Command, low_ram: bool) -> Result<Mcp> {
    if !sharing_enabled()? {
        return Mcp::initialize(install, cmd);
    }

    let launch = Launch::new(&cmd, low_ram);
    let pool = || POOL.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(client) = lookup(&mut pool(), &launch, &install) {
        return Ok(client);
    }
    // Never hold the pool lock during startup, shutdown or any RPC.
    let mut fresh = Mcp::initialize(install, cmd)?;
    if !fresh.features.shareable() {
        return Ok(fresh);
    }
    // Two simultaneous starts may both have initialized a process. Register
    // just one before either sends a command to its own device.
    let mut entries = pool();
    if let Some(client) = lookup(&mut entries, &launch, &fresh.install) {
        return Ok(client);
    }
    if let Some(rpc) = fresh.rpc.downgrade() {
        if fresh.features.reviewed_stock {
            fresh.inventory = Some(Arc::default());
        }
        entries.push(Entry {
            launch,
            rpc,
            version: fresh.version.clone(),
            features: fresh.features,
            inventory: fresh.inventory.clone(),
        });
    }
    Ok(fresh)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stock_sharing_is_limited_to_reviewed_servers_and_grants_no_fork_tools() {
        use serde_json::json;
        let hello = json!({
            "serverInfo":{"name":"x86sim","version":"0.21.0"},
            "protocolVersion":"2025-06-18",
            "capabilities":{"tools":{}, "prompts":{}, "resources":{}},
        });
        for version in ["0.21.0", "0.22.0", "0.22.1", "0.23.0"] {
            let mut release = hello.clone();
            release["serverInfo"]["version"] = json!(version);
            let official = Features::from_hello(&release);
            assert!(official.reviewed_stock && official.shareable(), "{version}");
            assert!(!official.exact_tap && !official.wave2 && !official.single_status);
            assert!(!official.light_status);
            // The launcher patch adds one read option to the release it is built from.
            release["capabilities"]["experimental"] = json!({"mobileRunnerLightStatus":{}});
            let patched = Features::from_hello(&release);
            assert!(patched.reviewed_stock && patched.light_status, "{version}");
            assert!(!patched.exact_tap && !patched.wave2 && !patched.single_status);
            release["capabilities"]["experimental"]["other"] = json!({});
            assert!(!Features::from_hello(&release).shareable(), "{version}");
        }
        for (field, value) in [
            ("/serverInfo/name", json!("other")),
            ("/serverInfo/version", json!("0.21.1")),
            ("/serverInfo/version", json!("0.22.2")),
            ("/serverInfo/version", json!("0.23.0-pre1")),
            ("/serverInfo/version", json!("0.23.1")),
            ("/serverInfo/version", json!("0.18.0")),
            ("/protocolVersion", Value::Null),
            ("/capabilities/resources", Value::Null),
        ] {
            let mut other = hello.clone();
            *other.pointer_mut(field).unwrap() = value;
            assert!(!Features::from_hello(&other).shareable());
        }
        let mut fork = hello;
        fork["capabilities"]["experimental"] = json!({"mobileRunnerWave2":true});
        assert!(!Features::from_hello(&fork).shareable());
        fork["capabilities"]["experimental"]["mobileRunnerM2"] = json!(true);
        let extended = Features::from_hello(&fork);
        assert!(extended.shareable() && extended.single_status && extended.wave2);
        assert!(extended.light_status && !extended.reviewed_stock);
    }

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
