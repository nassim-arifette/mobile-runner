//! x86Sim 0.13.2, over a single local MCP stdio connection per session.
//! See tools/launcher/core/src/bin/mcp_parts/mod.rs and docs/JSON.md upstream.

mod boot;
mod build;
mod host;
mod mcp;
mod screen;

pub use build::inspect_build;
pub use host::{check_host, list_phones};

use anyhow::{bail, ensure, Context, Result};
use mcp::Mcp;
use serde_json::{json, Value};
use std::{fs::File, path::Path, time::Duration};

const RPC_TIMEOUT: Duration = Duration::from_secs(20);

pub struct X86Sim {
    pub phone: String,
    client: Mcp,
    // Only the session that issued sim_start owns shutdown.
    started: bool,
    last_launch: Option<String>,
    _lock: File,
}

impl X86Sim {
    fn call(&mut self, name: &str, mut args: Value, timeout: Duration) -> Result<Value> {
        args["phone"] = json!(self.phone);
        let reply = self.client.call(name, args, timeout)?;
        if let Some(target) = reply["structuredContent"].get("phone") {
            ensure!(
                *target == self.phone,
                "x86Sim returned a different phone for {name}"
            );
        }
        Ok(reply)
    }

    fn action(&mut self, name: &str, mut args: Value) -> Result<()> {
        // Skip the default full accessibility dump after each input.
        args["after"] = json!("none");
        self.call(name, args, RPC_TIMEOUT)?;
        Ok(())
    }

    pub fn install(&mut self, path: &Path) -> Result<()> {
        self.call(
            "app_install",
            json!({"path":self.client.app_path(path)?}),
            Duration::from_secs(180),
        )?;
        Ok(())
    }

    pub fn launch(&mut self, id: &str) -> Result<()> {
        ensure!(!id.trim().is_empty(), "bundle id required");
        // A crash during startup is reported as an app_launch failure. Keep
        // that bundle available for diagnostics without launching it again.
        self.last_launch = Some(id.to_owned());
        // x86Sim's simctl bridge can wait 50s for a launch, 120s for a
        // restarted SpringBoard and another 50s for its reply, then check
        // the PID and watch for crashes. A short RPC timeout kills the MCP
        // session, losing access to the result and logs. Send only once.
        self.call(
            "app_launch",
            json!({"bundle_id":id, "after":"none"}),
            Duration::from_secs(300),
        )?;
        Ok(())
    }

    pub fn logs(&mut self, lines: u16) -> Result<String> {
        let id = self
            .last_launch
            .as_deref()
            .context("no x86Sim launch request in this session to identify the app for logs")?;
        let lines = lines.clamp(1, 1000);
        let args =
            json!({"bundle_id":id,"lines":lines,"translator":lines.min(20),"relaunch":false});
        let reply = self.call("app_logs", args, RPC_TIMEOUT)?;
        let log = reply["structuredContent"]["log"]
            .as_str()
            .context("missing x86Sim app log")?;
        // recent_logs bounds the combined translator, crash and app output.
        Ok(log.to_owned())
    }

    pub fn tap(&mut self, x: i32, y: i32) -> Result<()> {
        self.action("tap", json!({"x":x, "y":y}))
    }

    pub fn swipe(&mut self, x: i32, y: i32, to_x: i32, to_y: i32, ms: u32) -> Result<()> {
        self.action(
            "swipe",
            json!({"x1":x, "y1":y, "x2":to_x, "y2":to_y, "ms":ms}),
        )
    }

    pub fn type_text(&mut self, text: &str) -> Result<()> {
        self.action("type", json!({"text":text}))
    }

    pub fn key(&mut self, key: &str) -> Result<()> {
        let button = match key {
            "home" => "home",
            "power" | "lock" => "lock",
            "volume_up" => "volup",
            "volume_down" => "voldown",
            "back" => return self.action("swipe", json!({"direction":"back"})),
            "recents" => {
                self.call("sim_system", json!({"action":"app_switcher"}), RPC_TIMEOUT)?;
                return Ok(());
            }
            "enter" | "backspace" => return self.action("key", json!({"key":key})),
            _ => bail!("unsupported x86Sim key: {key}"),
        };
        self.action("press", json!({"button":button}))
    }
}
