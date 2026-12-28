//! Joined MCP and CLI clients. Only loopback Studio URLs are accepted.

use super::BOOT_QUEUE;
use crate::{actions::Reply, proc::read_limited};
use anyhow::{Context, Result};
use serde_json::{json, Value};
use std::time::Duration;

pub struct Client {
    agent: ureq::Agent,
    url: String,
    token: String,
}

fn joined_timeout(name: &str, args: &Value) -> Duration {
    let default = Duration::from_secs(630);
    // Match wait_ready's default and maximum in actions/wait.rs. The transport
    // must allow time to return the device result after the wait expires.
    let wait = |args: &Value| {
        Duration::from_millis(
            args["timeout_ms"]
                .as_u64()
                .unwrap_or(180_000)
                .min(5_400_000),
        )
    };
    match name {
        // A joined client may wait behind the entire Studio boot queue.
        "start_android" | "start_pair" => Duration::from_secs((BOOT_QUEUE as u64 + 1) * 1800 + 60),
        "start_ios" | "create_android_avd" | "android_images" => Duration::from_secs(3600),
        "wait_ready" => default.max(wait(args) + Duration::from_secs(60)),
        "run_matrix" => {
            // Include queued jobs. Admission can serialize every boot in a group
            // even if the caller requested several concurrent workers.
            let farm = args["farm"].is_object();
            let width = args["parallelism"]
                .as_u64()
                .unwrap_or(crate::fleet::MAX_PARALLEL as u64)
                .clamp(1, crate::fleet::MAX_PARALLEL as u64) as usize;
            let mut waits = Vec::new();
            if let (Some(targets), Some(steps)) =
                (args["targets"].as_array(), args["steps"].as_array())
            {
                for target in targets.iter().take(crate::fleet::MAX_MATRIX_TARGETS) {
                    let mut total = Duration::ZERO;
                    for step in steps.iter().take(100) {
                        if step["name"] == "wait_ready"
                            && step["only"]
                                .as_array()
                                .is_none_or(|only| only.contains(target))
                        {
                            total += wait(&step["arguments"]);
                        }
                    }
                    waits.push(total);
                }
            }
            let count = waits.len();
            let extra = if farm || count > width {
                waits.into_iter().sum::<Duration>()
            } else {
                waits.into_iter().max().unwrap_or_default()
            };
            let boot = if farm {
                Duration::from_secs(1860 * count as u64)
            } else {
                Duration::ZERO
            };
            Duration::from_secs(3600) + boot + extra
        }
        _ => default,
    }
}

impl Client {
    pub fn from_env() -> Result<Self> {
        let link = std::env::var("MOBILE_STUDIO_URL")
            .context("use the MCP configuration copied from Studio")?;
        Self::from_link(&link)
    }

    pub(super) fn from_link(link: &str) -> Result<Self> {
        let (base, token) = link
            .strip_prefix("http://")
            .and_then(|s| s.split_once("/#"))
            .context("invalid Studio URL")?;
        let addr: std::net::SocketAddr = base.parse()?;
        anyhow::ensure!(
            addr.ip().is_loopback()
                && token.len() == 48
                && token.bytes().all(|b| b.is_ascii_hexdigit()),
            "invalid local Studio address"
        );
        let agent = ureq::AgentBuilder::new().redirects(0).build();
        Ok(Self {
            agent,
            url: format!("http://{addr}/call"),
            token: token.to_owned(),
        })
    }

    pub fn call(&self, name: &str, args: Value) -> Result<Reply> {
        let request = self
            .agent
            .post(&self.url)
            .timeout(joined_timeout(name, &args))
            .set("X-Mobile-Token", &self.token)
            // Studio shows who made the call and applies manual-control
            // holds to it. Scenarios from `run --join` never initialize MCP.
            .set("X-Mobile-Actor", crate::mcp::actor().unwrap_or("run"));
        let result = request.send_json(json!({"name":name,"arguments":args}));
        let r = match result {
            Ok(r) => r,
            Err(ureq::Error::Status(status, r)) => {
                // Joined agents need the same distinctions as the Studio owner.
                // Never infer a safe retry from text supplied by a device.
                let code = match status {
                    409 => Some("MANUAL_CONTROL"),
                    503 => Some("STUDIO_BUSY"),
                    403 => Some("STUDIO_ACCESS_DENIED"),
                    400 => r.header("X-Mobile-Error-Code"),
                    _ => None,
                }
                .map(str::to_owned);
                let message = r.into_string()?;
                if let Some(code) = code {
                    return Err(crate::tool_error::preflight(&code, message));
                }
                anyhow::bail!("{message}")
            }
            Err(e) => return Err(e.into()),
        };
        let image = r.header("Content-Type") == Some("image/png");
        let bytes = read_limited(r.into_reader(), crate::proc::LIMIT)?;
        Ok(if image {
            Reply::Image(bytes)
        } else {
            Reply::Text(String::from_utf8(bytes)?)
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn joined_client_accepts_only_loopback_links_with_a_complete_token() {
        let token = "ab".repeat(24);
        for host in ["127.0.0.1:7777", "[::1]:7777"] {
            let link = format!("http://{host}/#{token}");
            let client = Client::from_link(&link).unwrap();
            assert_eq!(client.url, format!("http://{host}/call"));
            assert_eq!(client.token, token);
        }
        for link in [
            format!("http://192.0.2.1:7777/#{token}"),
            format!("http://localhost:7777/#{token}"),
            format!("https://127.0.0.1:7777/#{token}"),
            format!("http://127.0.0.1:7777/?token={token}"),
            format!("http://127.0.0.1:7777/#{}", &token[1..]),
            format!("http://127.0.0.1:7777/#{}z", &token[1..]),
        ] {
            assert!(Client::from_link(&link).is_err());
        }
    }

    #[test]
    fn joined_readiness_allows_response_time_and_caps_large_waits() {
        let timeout = |args| joined_timeout("wait_ready", &args).as_secs();
        assert_eq!(timeout(json!({})), 630);
        assert_eq!(timeout(json!({"timeout_ms": 600_000})), 660);
        assert_eq!(timeout(json!({"timeout_ms": 5_400_000})), 5460);
        assert_eq!(timeout(json!({"timeout_ms": u64::MAX})), 5460);
    }

    #[test]
    fn joined_matrix_adds_serial_waits_on_the_longest_target() {
        let args = json!({"targets": ["android", "ios"], "steps": [
            {"name": "wait_ready", "arguments": {}},
            {"name": "wait_ready", "only": ["ios"], "arguments": {"timeout_ms": 5_400_000}},
            {"name": "wait_ready", "only": ["android"], "arguments": {"timeout_ms": 600_000}},
            {"name": "wait_for", "arguments": {"timeout_ms": 60_000}}
        ]});
        assert_eq!(
            joined_timeout("run_matrix", &args).as_secs(),
            3600 + 180 + 5400
        );
    }
}
