//! Independent x86Sim sessions can share a compatible M2 transport.
use super::{build, RPC_TIMEOUT};
use crate::{
    linux_engine::{Engine as LinuxEngine, Installation},
    local_rpc::{diagnostic, Rpc},
};
use anyhow::{bail, ensure, Context, Result};
use serde_json::{json, Value};
use std::{
    path::Path,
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

pub(super) struct Mcp {
    pub(super) rpc: Rpc,
    install: Installation,
    pub(super) version: Value,
    pub(super) exact_tap: bool,
    pub(super) wave2: bool,
    single_status: bool,
    preview: Option<PreviewSupport>,
}
impl Mcp {
    // Wave 2 makes exact waits available. Conditional previews and native
    // resizing are separate extensions. Discover them once per connection.
    pub(super) fn preview_support(&mut self) -> PreviewSupport {
        if self.preview.is_none() {
            self.preview = Some(PreviewSupport::default());
            let _ = self.tools();
        }
        self.preview.unwrap_or_default()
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
                    let properties = tools
                        .iter()
                        .find(|tool| tool["name"] == "screenshot")
                        .and_then(|tool| tool.pointer("/inputSchema/properties"));
                    self.preview = Some(PreviewSupport {
                        max_width: properties.and_then(|p| p.get("max_width")).is_some(),
                        if_none_match: properties.and_then(|p| p.get("if_none_match")).is_some(),
                    });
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
        // Never follow a launcher registration change on a cleanup path.
        Self::connect(self.install.clone(), None)
    }

    fn connect(install: Installation, low_ram: Option<bool>) -> Result<Self> {
        let mut cmd = match low_ram {
            Some(low) => install.x86sim_session_command(low)?,
            None => install.x86sim_command()?,
        };
        cmd.arg("mcp");
        match low_ram {
            Some(low) => pool::session(install, cmd, low),
            None => Self::initialize(install, cmd),
        }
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
            exact_tap: hello["capabilities"]["experimental"]["mobileRunnerExactTap"] == true,
            wave2: hello["capabilities"]["experimental"]["mobileRunnerWave2"] == true,
            single_status: hello["capabilities"]["experimental"]["mobileRunnerM2"] == true,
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
    /// the companion. Farm workers own only the selected profile.
    pub(super) fn linked_boots(&mut self) -> Result<std::collections::BTreeSet<String>> {
        let mut linked = std::collections::BTreeSet::new();
        if self.tools()?.iter().any(|t| t["name"] == "sim_pairs") {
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
                        linked.insert(name.to_string());
                    }
                }
            }
        }
        Ok(linked)
    }

    pub(super) fn app_path(&self, path: &Path) -> Result<String> {
        build::app_path(path, self.install.distro.as_deref())
    }

    /// Check all aliases on admission. While an owned device is booting,
    /// avoid surveying the whole farm on launchers with per-phone status.
    /// A rejected optional read can fall back once on a healthy channel.
    pub(super) fn boot_phones(
        &mut self,
        phone: &str,
        profile: Option<&str>,
        timeout: Duration,
    ) -> Result<Value> {
        let Some(id) = profile.filter(|id| self.single_status && !id.is_empty()) else {
            return self.phones(timeout, false);
        };
        let started = Instant::now();
        match self.call(
            "phone_status",
            json!({"phone":phone,"sample_cpu":false}),
            timeout,
        ) {
            Ok(mut result) => {
                let data = result["structuredContent"].take();
                if let Some([row]) = data["phones"].as_array().map(Vec::as_slice) {
                    if row["name"] == phone && row["id"] == id {
                        return Ok(data);
                    }
                }
            }
            Err(error) if self.rpc.disconnected() => return Err(error),
            Err(_) => {}
        }
        self.single_status = false;
        let left = timeout.saturating_sub(started.elapsed());
        ensure!(!left.is_zero(), "x86Sim status deadline exceeded");
        self.phones(left, false)
    }

    pub(super) fn phones(&mut self, timeout: Duration, sample_cpu: bool) -> Result<Value> {
        // Only the extended launcher understands sample_cpu. Stock launchers
        // reject unknown arguments. Keep CPU sampling for Studio's stats panel.
        let args = if self.wave2 && !sample_cpu {
            json!({"sample_cpu": false})
        } else {
            json!({})
        };
        let mut result = self.call("phones_list", args, timeout)?;
        let data = result["structuredContent"].take();
        ensure!(
            data["phones"].is_array(),
            "x86Sim phones_list did not return a phones array"
        );
        Ok(data)
    }
}

mod idle;
mod pool;
pub(super) use idle::{query, ReadClient};
