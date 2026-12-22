//! x86Sim, over a single local MCP stdio connection per session.
//! See tools/launcher/core/src/bin/mcp_parts/mod.rs and docs/JSON.md upstream.

mod boot;
mod build;
mod catalog;
mod host;
mod mcp;
mod screen;
mod studio;

pub use build::inspect_build;
pub(crate) use catalog::valid_name;
pub use catalog::{create, list_phones};
pub use host::check_host;
pub(crate) use screen::WaitScreen;
pub use studio::Bridge;

use crate::linux_engine::Engine as LinuxEngine;

use anyhow::{bail, ensure, Context, Result};
use mcp::Mcp;
use serde_json::{json, Value};
use std::{
    fs::File,
    path::Path,
    process::Command,
    time::{Duration, Instant},
};

fn launcher() -> Result<Command> {
    let install = LinuxEngine::X86Sim.resolve()?;
    install.x86sim_command()
}

/// Keep all streams native, including MCP notifications, binary output and prompts.
/// Only the local CLI accepts arbitrary engine arguments.
pub fn run_native(args: impl Iterator<Item = String>) -> Result<()> {
    let mut command = launcher()?;
    command.args(args);
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        Err(command.exec()).context("starting x86Sim")
    }
    #[cfg(not(unix))]
    std::process::exit(
        command
            .status()
            .context("starting x86Sim")?
            .code()
            .unwrap_or(1),
    )
}

const RPC_TIMEOUT: Duration = Duration::from_secs(20);

pub struct X86Sim {
    pub phone: String,
    pub model: String,
    pub os: String,
    pub paused: bool,
    client: Mcp,
    // Only the session that issued sim_start owns shutdown.
    started: Option<boot::Started>,
    // Preserve the standby state of an attached device on detach.
    restore_paused: Option<bool>,
    last_launch: Option<String>,
    // A hint for choosing the next read. Never save a tap target or UI data.
    tap_release: Option<Instant>,
    _lock: File,
}

impl X86Sim {
    // The launcher advertises its extensions once for all platforms. Its
    // exact-label tap and native wait entry points only accept iOS instances.
    fn ios_input(&self) -> bool {
        self.model.starts_with("iPhone") || self.model.starts_with("iPad")
    }

    pub fn detail(&self) -> String {
        let platform = match self.model.as_str() {
            m if m.starts_with("Apple TV") => "tvOS",
            m if m.starts_with("Apple Watch") => "watchOS",
            m if m.starts_with("Apple Vision") => "visionOS",
            m if m.starts_with("iPad") => "iPadOS",
            _ => "iOS",
        };
        let os = self.os.trim_start_matches(|c: char| !c.is_ascii_digit());
        let version = format!("{platform} {os}");
        format!("{} · x86Sim · {}", version.trim(), self.model)
    }

    /// Managed agents can only address this session. Keep host, file, sharing,
    /// multi-device and lifecycle operations on the explicit native connection.
    pub fn native_action(&mut self, tool: &str, args: Value) -> Result<Value> {
        const SESSION: &[&str] = &[
            "features_list",
            "feature_get",
            "feature_set",
            "features_preset",
            "sim_fold",
            "sim_button",
            "sim_crown",
            "sim_shake",
            "sim_orientation",
            "sim_biometric",
            "sim_gamepad",
            "sim_pointer",
            "sim_system",
            "sim_memory_warning",
            "sim_keyboard",
            "sim_ui",
            "sim_status_bar",
            "sim_locale",
            "sim_timezone",
            "sim_fidelity",
            "sim_gpu",
            "sim_limits",
            "sim_processes",
            "sim_privacy",
            "sim_push",
            "sim_location",
            "sim_logverbose",
            "app_list",
            "app_state",
            "app_logs",
            "app_terminate",
            "sim_appinfo",
            "long_press",
            "exact_tap_and_wait",
            "key",
            "scroll",
            "scroll_to",
            "pinch",
            "drag",
            "set_value",
            "open_url",
            "ax_inspect",
            "ax_audit",
            "ax_action",
            "web_targets",
            "web_console",
            "web_dom",
            "web_network",
            "net_capture",
            "net_log",
            "net_request",
            "profile_start",
            "profile_stop",
        ];
        ensure!(
            args.is_object() && args.get("phone").is_none() && args.get("device").is_none(),
            "pass an arguments object without phone or device"
        );
        if tool == "list" {
            let mut tools = self.client.tools()?;
            tools.retain(|t| {
                t["name"].as_str().is_some_and(|s| {
                    SESSION.contains(&s)
                        && (s != "exact_tap_and_wait" || (self.client.wave2 && self.ios_input()))
                })
            });
            for entry in &mut tools {
                let profile = entry["name"] == "profile_stop";
                if let Some(fields) = entry
                    .pointer_mut("/inputSchema/properties")
                    .and_then(Value::as_object_mut)
                {
                    fields.remove("phone");
                    fields.remove("device");
                    if profile {
                        fields.remove("out");
                    }
                }
                if let Some(required) = entry
                    .pointer_mut("/inputSchema/required")
                    .and_then(Value::as_array_mut)
                {
                    required.retain(|field| {
                        field != "phone" && field != "device" && !(profile && field == "out")
                    });
                }
            }
            return Ok(json!({"tools":tools}));
        }
        ensure!(SESSION.contains(&tool), "use tool=list for managed session tools or mobile-runner x86sim mcp for the native server");
        ensure!(
            tool != "exact_tap_and_wait" || (self.client.wave2 && self.ios_input()),
            "exact_tap_and_wait requires a supported iOS launcher"
        );
        ensure!(
            tool != "profile_stop" || args.get("out").is_none(),
            "profile exports require the native server"
        );
        self.call(tool, args, Duration::from_secs(300))
    }

    fn call(&mut self, name: &str, mut args: Value, timeout: Duration) -> Result<Value> {
        self.tap_release = None;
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
        if self.model.starts_with("Apple TV") {
            let remote = match key {
                "home" => Some("tv"),
                "back" | "backspace" => Some("menu"),
                "enter" => Some("select"),
                _ => None,
            };
            if let Some(button) = remote {
                self.call("sim_button", json!({"name":button}), RPC_TIMEOUT)?;
                return Ok(());
            }
        }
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
