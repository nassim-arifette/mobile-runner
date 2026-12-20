//! One initialized x86Sim MCP connection per session.
use super::{build, RPC_TIMEOUT};
use crate::{
    linux_engine::Engine as LinuxEngine,
    local_rpc::{diagnostic, Rpc},
};
use anyhow::{bail, ensure, Context, Result};
use serde_json::{json, Value};
use std::{path::Path, time::Duration};

#[derive(Clone, Copy, Default)]
pub(super) struct PreviewSupport {
    pub(super) max_width: bool,
    pub(super) if_none_match: bool,
}

pub(super) struct Mcp {
    pub(super) rpc: Rpc,
    distro: Option<String>,
    pub(super) version: Value,
    pub(super) exact_tap: bool,
    pub(super) wave2: bool,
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
        let install = LinuxEngine::X86Sim.resolve()?;
        let mut cmd = install.x86sim_command()?;
        cmd.arg("mcp");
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
            distro: install.distro,
            version: hello["serverInfo"]["version"].clone(),
            exact_tap: hello["capabilities"]["experimental"]["mobileRunnerExactTap"] == true,
            wave2: hello["capabilities"]["experimental"]["mobileRunnerWave2"] == true,
            preview: None,
        })
    }

    pub(super) fn call(&mut self, name: &str, args: Value, timeout: Duration) -> Result<Value> {
        let result = self
            .rpc
            .request("tools/call", json!({"name":name,"arguments":args}), timeout)
            .with_context(|| format!("x86Sim {name}"))?;
        if result["isError"] == true {
            bail!(
                "x86Sim {name}: {}",
                diagnostic(&result["content"][0]["text"])
            );
        }
        ensure!(
            result["content"].is_array() || result["structuredContent"].is_object(),
            "empty x86Sim {name} result"
        );
        Ok(result)
    }

    pub(super) fn app_path(&self, path: &Path) -> Result<String> {
        build::app_path(path, self.distro.as_deref())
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

/// Share a discovery connection across calls to avoid repeated WSL startup.
/// Only read-only operations may use this helper because it can reconnect
/// and repeat a query once. Sessions and mutations own separate clients.
pub(super) fn query<T>(f: impl Fn(&mut Mcp) -> Result<T>) -> Result<T> {
    use std::sync::{LazyLock, Mutex};
    static SHARED: LazyLock<Mutex<Option<Mcp>>> = LazyLock::new(Default::default);
    let mut slot = SHARED.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(client) = slot.as_mut() {
        if let Ok(val) = f(client) {
            return Ok(val);
        }
        *slot = None;
    }
    let mut fresh = Mcp::open()?;
    let val = f(&mut fresh)?;
    *slot = Some(fresh);
    Ok(val)
}
