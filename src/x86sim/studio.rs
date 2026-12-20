//! Native x86Sim operations requested by a person in the local Studio panel.
//! Keep MCP leases, capture sessions and debug handles across panel actions.
use super::{launcher, Mcp, RPC_TIMEOUT};
use crate::proc::{self, OwnedChild};
use anyhow::{bail, ensure, Context, Result};
use serde::Deserialize;
use serde_json::{json, Value};
use std::{
    process::Stdio,
    sync::Mutex,
    thread,
    time::{Duration, Instant},
};

#[derive(Default)]
pub struct Bridge {
    native: Mutex<Option<Native>>,
    sampler: Mutex<Option<Mcp>>,
    hub: Mutex<Option<OwnedChild>>,
    download: Mutex<()>,
}

struct Native {
    client: Mcp,
    tools: Vec<Value>,
}

#[derive(Deserialize)]
#[serde(tag = "op", rename_all = "snake_case", deny_unknown_fields)]
enum Request {
    Tools {},
    Call { name: String, arguments: Value },
    Stats {},
    Hub {},
    Runtimes {},
    Fetch { build: String },
}

impl Bridge {
    pub fn request(&self, bytes: &[u8]) -> Result<Value> {
        let request = serde_json::from_slice(bytes).context("invalid x86Sim request")?;
        match request {
            Request::Hub {} => self.hub(),
            Request::Runtimes {} => runtimes(),
            Request::Fetch { build } => {
                let _guard = self
                    .download
                    .try_lock()
                    .map_err(|_| anyhow::anyhow!("A download is already running"))?;
                ensure!(
                    build.len() <= 64
                        && !build.is_empty()
                        && build.bytes().all(|b| b.is_ascii_alphanumeric()),
                    "invalid runtime build"
                );
                let catalog = runtimes()?;
                ensure!(
                    catalog["runtimes"]
                        .as_array()
                        .unwrap()
                        .iter()
                        .any(|r| r["build"] == build),
                    "select a build from the x86Sim runtime catalog"
                );
                proc::output(
                    launcher()?.args(["runtime", "fetch", &build]),
                    Duration::from_secs(7200),
                )?;
                Ok(json!({"build":build}))
            }
            // Sampling takes a second. Avoid delaying taps or changing the
            // active client's handles when a device is busy.
            Request::Stats {} => {
                let mut sampler = self
                    .sampler
                    .try_lock()
                    .map_err(|_| anyhow::anyhow!("A sample is already running"))?;
                if sampler.is_none() {
                    *sampler = Some(Mcp::open()?);
                }
                let mut reply = sampler
                    .as_mut()
                    .unwrap()
                    .phones(RPC_TIMEOUT, true)
                    .inspect_err(|_| {
                        *sampler = None;
                    })?;
                for device in reply["phones"].as_array_mut().unwrap() {
                    if let Some(fields) = device.as_object_mut() {
                        fields.remove("path");
                    }
                }
                Ok(json!({"phones":reply["phones"]}))
            }
            Request::Tools {} | Request::Call { .. } => self.invoke(request),
        }
    }

    fn invoke(&self, request: Request) -> Result<Value> {
        let mut slot = self
            .native
            .try_lock()
            .map_err(|_| anyhow::anyhow!("Another x86Sim tool is running"))?;
        if slot.is_none() {
            let mut client = Mcp::open()?;
            let tools = client.tools()?;
            *slot = Some(Native { client, tools });
        } else if matches!(request, Request::Tools {}) {
            // Re-read extensions without losing this client's active handles.
            let native = slot.as_mut().unwrap();
            match native.client.tools() {
                Ok(tools) => native.tools = tools,
                Err(error) => {
                    *slot = None;
                    return Err(error);
                }
            }
        }
        let native = slot.as_mut().unwrap();
        let Request::Call { name, arguments } = request else {
            return Ok(json!({"version": native.client.version, "tools":native.tools}));
        };
        ensure!(arguments.is_object(), "tool arguments must be an object");
        ensure!(
            native.tools.iter().any(|t| t["name"] == name),
            "unknown x86Sim tool"
        );
        // Preserve the full result, including structured errors and media.
        // On a transport error discard the broken connection. Never replay.
        let result = native.client.rpc.request(
            "tools/call",
            json!({"name":name,"arguments":arguments}),
            Duration::from_secs(7200),
        );
        if result.is_err() {
            *slot = None;
        }
        result
    }

    fn hub(&self) -> Result<Value> {
        let mut child = self.hub.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(url) = hub_url()? {
            return Ok(json!({"url": url}));
        }
        // Keep WSL alive even when this is its only foreground process.
        // Leave an existing server alone. Never send its tokens to a log.
        if child.as_mut().is_none_or(|p| p.alive().is_err()) {
            *child = Some(OwnedChild::from_child(
                launcher()?
                    .arg("serve")
                    .stdin(Stdio::null())
                    .stdout(Stdio::null())
                    .stderr(Stdio::null())
                    .spawn()?,
            ));
        }
        let deadline = Instant::now() + Duration::from_secs(25);
        while Instant::now() < deadline {
            thread::sleep(Duration::from_millis(300));
            if let Some(url) = hub_url()? {
                return Ok(json!({"url":url}));
            }
            child.as_mut().unwrap().alive().context("x86Sim hub failed to start. Check the local port with mobile-runner x86sim serve status")?;
        }
        bail!("x86Sim hub is not reachable on loopback. Check the server and WSL localhost forwarding")
    }
}

fn runtimes() -> Result<Value> {
    let output = proc::output(
        launcher()?.args(["runtime", "list", "all", "--json"]),
        Duration::from_secs(120),
    )?;
    let data: Value = serde_json::from_slice(&output).context("invalid x86Sim runtime catalog")?;
    ensure!(
        data["runtimes"].is_array(),
        "x86Sim did not return runtimes"
    );
    Ok(data)
}

fn control_link(status: &str) -> Option<String> {
    let mut control = false;
    for line in status.lines() {
        let line = line.trim();
        if line.starts_with("control (") {
            control = true;
            continue;
        }
        if control && line.ends_with(':') {
            return None;
        }
        if !control {
            continue;
        }
        let Some(link) = line.strip_prefix("local").map(str::trim) else {
            continue;
        };
        let Some(token) = link.strip_prefix("http://127.0.0.1:7380/?t=") else {
            continue;
        };
        if (16..=128).contains(&token.len()) && token.bytes().all(|b| b.is_ascii_hexdigit()) {
            return Some(link.to_owned());
        }
    }
    None
}

fn hub_url() -> Result<Option<String>> {
    // The launcher returns status 1 when the hub is stopped. Other failures
    // can include secret links and must never be copied into an HTTP error.
    let output = match proc::output(launcher()?.args(["serve", "status"]), RPC_TIMEOUT) {
        Ok(bytes) => bytes,
        Err(e) if e.to_string().contains("x86sim serve: not running") => return Ok(None),
        Err(_) => bail!("Cannot read x86Sim hub status"),
    };
    let status = String::from_utf8_lossy(&output);
    if status.contains("not running") {
        return Ok(None);
    }
    let url = control_link(&status).context(
        "No local x86Sim control link on 127.0.0.1:7380. Check mobile-runner x86sim serve status",
    )?;
    let agent = ureq::AgentBuilder::new()
        .redirects(0)
        .timeout(Duration::from_secs(2))
        .build();
    let Ok(reply) = agent.get("http://127.0.0.1:7380/").call() else {
        return Ok(None);
    };
    let html = proc::read_limited(reply.into_reader(), 64 * 1024)?;
    ensure!(
        String::from_utf8_lossy(&html).contains("<title>x86Sim</title>"),
        "Port 7380 does not serve the x86Sim hub"
    );
    Ok(Some(url))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn only_a_local_control_link_can_open() {
        let url = "http://127.0.0.1:7380/?t=00001111222233334444555566667777";
        let status =
            format!("control (watch and drive):\n  local       {url}\nview only:\n  local  {url}");
        assert_eq!(control_link(&status).as_deref(), Some(url));
        for other in ["localhost", "127.0.0.1:7380@example.org", "example.org"] {
            assert!(control_link(&status.replace("127.0.0.1", other)).is_none());
        }
        assert!(control_link(&status.replace("control (", "viewer (")).is_none());
        assert!(control_link(&status.replace(url, &format!("{url}&redirect=1"))).is_none());
    }
    #[test]
    fn reject_arbitrary_commands_before_starting_the_engine() {
        let bridge = Bridge::default();
        for input in [
            r#"{"op":"exec","args":["sh"]}"#,
            r#"{"op":"fetch","build":"--help"}"#,
            r#"{"op":"fetch","build":"a/b"}"#,
            r#"{"op":"hub","listen":"0.0.0.0"}"#,
        ] {
            assert!(bridge.request(input.as_bytes()).is_err());
        }
    }
}
