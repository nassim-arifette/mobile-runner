//! Independent x86Sim sessions can share a compatible launcher process.
use super::{build, RPC_TIMEOUT};
use crate::{
    linux_engine::{Engine as LinuxEngine, Installation},
    local_rpc::{diagnostic, Rpc},
};
use anyhow::{bail, ensure, Context, Result};
use serde_json::{json, Value};
use std::{
    path::Path,
    sync::Arc,
    time::{Duration, Instant},
};

#[derive(Clone, Copy, Default)]
pub(super) struct PreviewSupport {
    pub(super) max_width: bool,
    pub(super) if_none_match: bool,
}

/// A tool explicitly returned isError. Transport failures and missing
/// responses must always stay distinguishable from a remote refusal.
#[derive(Debug)]
pub(super) struct Refusal {
    pub(super) name: String,
    pub(super) reason: String,
}

impl std::fmt::Display for Refusal {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "x86Sim {}: {}", self.name, self.reason)
    }
}

impl std::error::Error for Refusal {}

/// Transport sharing and fork-only tool arguments are separate contracts.
/// Copy these flags per handle so a refused optional read only affects its caller.
#[derive(Clone, Copy)]
pub(super) struct Features {
    pub(super) exact_tap: bool,
    pub(super) wave2: bool,
    /// The fork's phone_status tool.
    phone_status: bool,
    /// phones_list can read one phone, or skip the one-second CPU sample.
    list_options: bool,
    reviewed_stock: bool,
}

impl Features {
    fn from_hello(hello: &Value) -> Self {
        let caps = &hello["capabilities"];
        let ext = &caps["experimental"];
        Self {
            exact_tap: ext["mobileRunnerExactTap"] == true,
            wave2: ext["mobileRunnerWave2"] == true,
            phone_status: ext["mobileRunnerM2"] == true,
            // Only the tool list shows these.
            list_options: false,
            // Reviewed releases dispatch requests by ID in mcp_parts/mod.rs and lock
            // actions by device. Recheck that contract before adding releases.
            reviewed_stock: hello["serverInfo"]["name"] == "x86sim"
                && matches!(
                    hello["serverInfo"]["version"].as_str(),
                    Some("0.21.0" | "0.22.0" | "0.22.1" | "0.23.0")
                )
                && hello["protocolVersion"] == "2025-06-18"
                && caps["prompts"].is_object()
                && caps["resources"].is_object()
                && caps["tools"].is_object()
                && ext.is_null(),
        }
    }

    fn shareable(self) -> bool {
        self.phone_status || self.reviewed_stock
    }

    /// Arguments that list every phone, without the CPU sample if possible.
    fn quick_list(self) -> Value {
        if self.list_options {
            json!({"cpu": false})
        } else if self.wave2 {
            json!({"sample_cpu": false})
        } else {
            json!({})
        }
    }

    /// The call that reads just this phone, if the launcher has one.
    fn one_phone(self, phone: &str) -> Option<(&'static str, Value)> {
        if self.list_options {
            Some(("phones_list", json!({"phone": phone, "cpu": false})))
        } else if self.phone_status {
            Some(("phone_status", json!({"phone": phone, "sample_cpu": false})))
        } else {
            None
        }
    }
}

/// Source builds report versions such as "0.23.0-53-g39bb5474 (checkout)".
fn from_0_23(version: &str) -> bool {
    let mut parts = version.split('.').map_while(|n| n.parse::<u32>().ok());
    parts.next().zip(parts.next()) >= Some((0, 23))
}

pub(super) struct Mcp {
    pub(super) rpc: Rpc,
    install: Installation,
    pub(super) version: Value,
    pub(super) features: Features,
    inventory: Option<Arc<inventory::Reads>>,
    preview: Option<PreviewSupport>,
}

#[derive(Default)]
pub(super) struct ProfileControls {
    pub(super) linked_boots: std::collections::BTreeSet<String>,
    pub(super) can_clone: bool,
}

impl Mcp {
    // Both launchers understand settle=false. Conditional previews and
    // native resizing are separate extensions on the optimized launcher.
    pub(super) fn preview_support(&mut self) -> Option<PreviewSupport> {
        if self.features.reviewed_stock {
            return Some(PreviewSupport::default());
        }
        if !self.features.wave2 {
            return None;
        }
        if self.preview.is_none() {
            self.preview = Some(PreviewSupport::default());
            let _ = self.tools();
        }
        self.preview
    }

    pub(super) fn tools(&mut self) -> Result<Vec<Value>> {
        let mut tools = Vec::new();
        let mut args = json!({});
        for _ in 0..32 {
            let mut page = self.rpc.request("tools/list", args, RPC_TIMEOUT)?;
            let list = page["tools"]
                .as_array_mut()
                .context("missing x86Sim tools")?;
            tools.append(list);
            match page["nextCursor"].as_str().filter(|s| !s.is_empty()) {
                Some(cursor) => args = json!({"cursor":cursor}),
                None => {
                    let accepts = |name: &str, argument: &str| {
                        tools.iter().any(|tool| {
                            tool["name"] == name
                                && tool["inputSchema"]["properties"][argument].is_object()
                        })
                    };
                    self.preview = Some(PreviewSupport {
                        max_width: accepts("screenshot", "max_width"),
                        if_none_match: accepts("screenshot", "if_none_match"),
                    });
                    self.features.list_options =
                        accepts("phones_list", "phone") && accepts("phones_list", "cpu");
                    return Ok(tools);
                }
            }
        }
        bail!("too many x86Sim tool pages")
    }

    pub(super) fn open() -> Result<Self> {
        Self::connect(LinuxEngine::X86Sim.resolve()?, None)
    }

    pub(super) fn open_session(low_ram: bool) -> Result<Self> {
        Self::connect(LinuxEngine::X86Sim.resolve()?, Some(low_ram))
    }

    pub(super) fn cleanup_connection(&self) -> Result<Self> {
        // Never follow a launcher registration change on a cleanup path. Ask
        // only for the handshake, so nothing else can prevent the stop.
        let mut cmd = self.install.x86sim_command()?;
        cmd.arg("mcp");
        Self::initialize(self.install.clone(), cmd)
    }

    fn connect(install: Installation, low_ram: Option<bool>) -> Result<Self> {
        let mut cmd = match low_ram {
            Some(low) => install.x86sim_session_command(low)?,
            None => install.x86sim_command()?,
        };
        cmd.arg("mcp");
        match low_ram {
            Some(low) => pool::session(install, cmd, low),
            None => Self::negotiate(install, cmd),
        }
    }

    /// Connect and learn which phones_list options this launcher has. Its
    /// other sessions copy the answer.
    fn negotiate(install: Installation, cmd: std::process::Command) -> Result<Self> {
        let mut mcp = Self::initialize(install, cmd)?;
        // Only the tool list tells, and only from 0.23.0 on: x86Sim added the
        // options after that release, and our patch adds them to it.
        if mcp.version.as_str().is_some_and(from_0_23) {
            // A failed request closes the connection. Report it here.
            mcp.tools().context("x86Sim tools/list")?;
        }
        Ok(mcp)
    }

    #[cfg(all(test, unix))]
    pub(super) fn test(cmd: std::process::Command) -> Result<Self> {
        Self::initialize(Installation::default(), cmd)
    }

    fn initialize(install: Installation, cmd: std::process::Command) -> Result<Self> {
        let mut client =
            Rpc::spawn(cmd).context("starting x86sim mcp (check MOBILE_X86SIM_BIN)")?;
        let hello = client.request(
            "initialize",
            json!({
                "protocolVersion":"2025-06-18", "capabilities":{},
                "clientInfo":{"name":"mobile-runner","version":env!("CARGO_PKG_VERSION")}
            }),
            Duration::from_secs(45),
        )?;
        ensure!(
            hello["capabilities"]["tools"].is_object(),
            "x86Sim MCP tools unavailable"
        );
        client.request("notifications/initialized", json!({}), RPC_TIMEOUT)?;
        Ok(Self {
            rpc: client,
            install,
            version: hello["serverInfo"]["version"].clone(),
            features: Features::from_hello(&hello),
            inventory: None,
            preview: None,
        })
    }

    pub(super) fn call(&mut self, name: &str, args: Value, timeout: Duration) -> Result<Value> {
        let result = self
            .rpc
            .request("tools/call", json!({"name":name,"arguments":args}), timeout)
            .with_context(|| format!("x86Sim {name}"))?;
        if result["isError"] == true {
            return Err(Refusal {
                name: name.into(),
                reason: diagnostic(&result["content"][0]["text"]),
            }
            .into());
        }
        ensure!(
            result["content"].is_array() || result["structuredContent"].is_object(),
            "empty x86Sim {name} result"
        );
        Ok(result)
    }

    /// On launchers with watch pairing, one start or stop may also control
    /// the companion. Group workers own only the selected profile.
    pub(super) fn profile_controls(&mut self) -> Result<ProfileControls> {
        // The pinned release offers both tools. Query other launchers once
        // per admission and always refresh the actual pairs when supported.
        let (pairs, can_clone) = if self.features.reviewed_stock {
            (true, true)
        } else {
            let tools = self.tools()?;
            (
                tools.iter().any(|t| t["name"] == "sim_pairs"),
                tools.iter().any(|t| {
                    t["name"] == "sim_clone"
                        && t.pointer("/inputSchema/properties")
                            .is_some_and(|p| p.get("phone").is_some() && p.get("name").is_some())
                }),
            )
        };
        let mut linked_boots = std::collections::BTreeSet::new();
        if pairs {
            let response = self.call("sim_pairs", json!({}), RPC_TIMEOUT)?;
            let pairs = response["structuredContent"]["pairs"]
                .as_array()
                .context("x86Sim sim_pairs did not return a pairs array")?;
            for pair in pairs {
                if pair["active"] == true && pair["together"] == true {
                    for side in ["phone", "watch"] {
                        let name = pair[side]["name"]
                            .as_str()
                            .context("missing x86Sim pair member")?;
                        linked_boots.insert(name.to_string());
                    }
                }
            }
        }
        Ok(ProfileControls {
            linked_boots,
            can_clone,
        })
    }

    pub(super) fn supports_firmware(&self) -> bool {
        self.features.reviewed_stock
    }

    pub(super) fn firmware_launcher(&self) -> Result<std::process::Command> {
        ensure!(
            self.supports_firmware(),
            "select the official x86Sim 0.21.0, 0.22.0, 0.22.1 or 0.23.0 launcher for experimental firmware"
        );
        // Use the installation that produced this client's inventory even
        // if a different launcher is registered while the panel is open.
        self.install.x86sim_command()
    }

    pub(super) fn app_path(&self, path: &Path) -> Result<String> {
        build::app_path(path, self.install.distro.as_deref())
    }

    /// Check all aliases on admission. While an owned device is booting,
    /// avoid querying every profile on launchers with per-phone status.
    /// A rejected optional read can fall back once on a healthy channel.
    pub(super) fn boot_phones(
        &mut self,
        phone: &str,
        profile: Option<&str>,
        timeout: Duration,
    ) -> Result<Arc<inventory::Snapshot>> {
        let started = Instant::now();
        let owned = profile.filter(|id| !id.is_empty());
        if let Some((id, (tool, args))) = owned.zip(self.features.one_phone(phone)) {
            match self.call(tool, args, timeout) {
                Ok(mut result) => {
                    let data = result["structuredContent"].take();
                    if let Some([row]) = data["phones"].as_array().map(Vec::as_slice) {
                        if row["name"] == phone && row["id"] == id {
                            return Ok(inventory::Snapshot::new(data));
                        }
                    }
                }
                Err(error) if self.rpc.disconnected() => return Err(error),
                Err(_) => {}
            }
            self.features.phone_status = false;
            self.features.list_options = false;
        }
        let left = timeout.saturating_sub(started.elapsed());
        ensure!(!left.is_zero(), "x86Sim status deadline exceeded");
        match self.inventory.clone() {
            Some(inventory) => inventory.read(left, |left| self.phones(left, false)),
            None => self.phones(left, false).map(inventory::Snapshot::new),
        }
    }

    /// Boot checks return at once instead of taking a second.
    pub(super) fn quick_checks(&self) -> bool {
        self.features.list_options || (self.features.wave2 && !self.features.phone_status)
    }

    pub(super) fn phones(&mut self, timeout: Duration, sample_cpu: bool) -> Result<Value> {
        // Keep CPU sampling for Studio's stats panel.
        let args = if sample_cpu {
            json!({})
        } else {
            self.features.quick_list()
        };
        let started = Instant::now();
        let mut result = match self.call("phones_list", args.clone(), timeout) {
            // Launchers with the list options can refuse one list to report
            // that a phone this process started was stopped or taken over
            // from outside. A list changes nothing, so ask again.
            Err(error) if error.is::<Refusal>() => self.call(
                "phones_list",
                args,
                timeout.saturating_sub(started.elapsed()),
            )?,
            result => result?,
        };
        let data = result["structuredContent"].take();
        ensure!(
            data["phones"].is_array(),
            "x86Sim phones_list did not return a phones array"
        );
        Ok(data)
    }
}

mod idle;
mod inventory;
mod pool;
pub(super) use idle::{query, ReadClient};
pub(super) use pool::{low_ram_session, sharing_enabled};
