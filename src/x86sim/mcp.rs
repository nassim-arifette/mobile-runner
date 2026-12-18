//! One initialized x86Sim MCP connection per session.
use super::{build, RPC_TIMEOUT};
use crate::{
    linux_engine::{self, Engine as LinuxEngine},
    local_rpc::{diagnostic, Rpc},
};
use anyhow::{bail, ensure, Context, Result};
use serde_json::{json, Value};
use std::{path::Path, time::Duration};

pub(super) struct Mcp {
    rpc: Rpc,
    distro: Option<String>,
}
impl Mcp {
    pub(super) fn open() -> Result<Self> {
        let install = LinuxEngine::X86Sim.resolve()?;
        let mut cmd = linux_engine::command(install.distro.as_deref(), &install.bin)?;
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

    pub(super) fn phones(&mut self, timeout: Duration) -> Result<Value> {
        let mut result = self.call("phones_list", json!({}), timeout)?;
        let data = result["structuredContent"].take();
        ensure!(
            data["phones"].is_array(),
            "x86Sim phones_list did not return a phones array"
        );
        Ok(data)
    }
}
