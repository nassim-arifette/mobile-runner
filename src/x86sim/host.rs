//! Bound the diagnostics returned to callers and keep discovery inexpensive.
use super::{mcp::Mcp, RPC_TIMEOUT};
use crate::local_rpc::diagnostic;
use anyhow::{ensure, Context, Result};
use serde_json::{json, Value};

// Explicit check only. Starting WSL and probing Vulkan on each Studio refresh
// would be expensive. A missing runtime is a useful report, not an RPC error.
pub fn check_host() -> Result<Value> {
    let response = Mcp::open()?.call("host_check", json!({"aot":false}), RPC_TIMEOUT)?;
    host_report(&response["structuredContent"])
}

fn host_report(data: &Value) -> Result<Value> {
    ensure!(
        data["schema"] == 1 && data["ready"].is_boolean(),
        "invalid x86Sim host_check report"
    );
    // Omit the duplicate prose report, paths, queue owners and GPU sockets.
    let mut report = json!({"schema":1,"ready":data["ready"]});
    let mut truncated = false;
    for key in ["checks", "phones"] {
        let rows = data[key]
            .as_array()
            .with_context(|| format!("missing x86Sim host_check {key}"))?;
        truncated |= rows.len() > 64;
        let mut items = Vec::new();
        for row in rows.iter().take(64) {
            ensure!(
                row["name"].is_string() && row["level"].is_string() && row["detail"].is_string(),
                "invalid x86Sim host_check {key} row"
            );
            let mut item = json!({});
            for field in ["name", "level", "detail", "fix", "model", "os", "state"] {
                if let Some(s) = row[field].as_str() {
                    let clipped = diagnostic(&row[field]);
                    truncated |= clipped.len() < s.len();
                    item[field] = Value::String(clipped);
                }
            }
            if key == "phones" {
                item["home"] = json!(row["home"].as_bool());
                item["responsive"] = json!(row["responsive"].as_bool());
            }
            items.push(item);
        }
        report[key] = Value::Array(items);
    }
    let limits = &data["limits"];
    if let Some(can_boot) = limits["can_boot"].as_bool() {
        let reasons = limits["reasons"]
            .as_array()
            .context("missing x86Sim limit reasons")?;
        truncated |= reasons.len() > 8;
        let reasons: Vec<_> = reasons
            .iter()
            .take(8)
            .map(|reason| {
                let clipped = diagnostic(reason);
                truncated |= reason.as_str().is_some_and(|s| clipped.len() < s.len());
                clipped
            })
            .collect();
        report["limits"] = json!({"can_boot":can_boot,"reasons":reasons});
    }
    if truncated {
        report["truncated"] = json!(true);
    }
    Ok(report)
}

pub fn list_phones() -> Result<Value> {
    // phones_list deliberately spends one second sampling CPU, even with no
    // devices. The picker only needs names and installed runtimes. Keep the
    // live state query for start(), where ownership depends on that state.
    let response = Mcp::open()?.call("sim_devices", json!({}), RPC_TIMEOUT)?;
    let devices = response["structuredContent"]["devices"]
        .as_array()
        .context("x86Sim sim_devices did not return a devices array")?;
    let phones = devices
        .iter()
        .map(|device| {
            let name = device["name"]
                .as_str()
                .context("missing x86Sim phone name")?;
            let model = device["label"]
                .as_str()
                .and_then(|label| label.strip_suffix(&format!(" · {name}")));
            Ok(
                json!({"name":name, "model":model, "id":device["id"], "os":device["os"],
                  "installed":device["installed"] == true, "unavailable":device["unavailable"]}),
            )
        })
        .collect::<Result<Vec<_>>>()?;
    Ok(json!({"schema":1,"phones":phones}))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn host_report_bounds_diagnostics_and_requires_real_readiness() -> Result<()> {
        let phone = json!({"name":"qa","level":"ok","detail":"off","home":false,
            "responsive":null,"state":"off","path":"/private/path"});
        let mut data = json!({"schema":1,"ready":true,"phones":vec![phone; 65],
            "checks":[{"name":"GPU","level":"warn","detail":"λ".repeat(1030)}]});
        let report = host_report(&data)?;
        assert_eq!(report["truncated"], true);
        assert_eq!(report["phones"].as_array().unwrap().len(), 64);
        assert_eq!(report["phones"][0]["home"], false);
        assert!(report["phones"][0].get("path").is_none());
        assert_eq!(report["checks"][0]["detail"], "λ".repeat(1024));
        data["ready"] = json!("true");
        assert!(host_report(&data).is_err());
        Ok(())
    }
}
