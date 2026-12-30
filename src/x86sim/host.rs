//! Bound the diagnostics returned to callers and keep discovery inexpensive.
use super::{mcp, RPC_TIMEOUT};
use crate::{
    linux_engine::{in_wsl, Engine as LinuxEngine},
    local_rpc::diagnostic,
};
use anyhow::{ensure, Context, Result};
use serde_json::{json, Value};
use std::time::Duration;

// Explicit check only. Starting WSL and probing Vulkan on each Studio refresh
// would be expensive. A missing runtime is a useful report, not an RPC error.
pub fn check_host() -> Result<Value> {
    let install = LinuxEngine::X86Sim.resolve()?;
    mcp::query(|client| {
        let response = client.call("host_check", json!({"aot":false}), RPC_TIMEOUT)?;
        let mut data = response["structuredContent"].clone();
        explain_gpu(&mut data, install.gpu_advice(), in_wsl());
        // host_check omits input and display health. The read-only summary skips
        // probes on frozen devices. Keep the host report if this optional RPC fails.
        let live = if data["phones"].as_array().is_some_and(|p| !p.is_empty()) {
            client.phones(Duration::from_secs(5), false).ok()
        } else {
            None
        };
        host_report(&data, live.as_ref())
    })
}

// x86Sim only says that phones draw on the CPU. Add how to change that. In
// WSL 2, leave out its row about native Linux drivers. They cannot work there,
// and the row still warns once the phones draw on the GPU.
fn explain_gpu(data: &mut Value, advice: &str, wsl: bool) {
    let Some(checks) = data.get_mut("checks").and_then(Value::as_array_mut) else {
        return;
    };
    checks.retain(|check| !wsl || check["name"] != "Graphics (Vulkan)");
    for check in checks {
        if check["name"] == "GPU for phones" && check["level"] != "ok" {
            let fix = check["fix"].as_str().unwrap_or_default();
            check["fix"] = json!(format!("{fix} {advice}").trim_start());
        }
    }
}

fn host_report(data: &Value, live: Option<&Value>) -> Result<Value> {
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
                item["diagnosis"] = boot_diagnosis(row, live);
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
    let names = |level: &str| {
        report["checks"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|check| check["level"] == level)
            .map(|check| check["name"].as_str().unwrap())
            .collect::<Vec<_>>()
    };
    let failures = names("fail");
    let (phase, next) = if failures.contains(&"Runtimes") {
        (
            "missing_runtime",
            "Check list_x86sim for installed runtimes.",
        )
    } else if limits["can_boot"] == false {
        ("boot_limited", "Review limits.reasons before a new boot.")
    } else if data["ready"] == false || !failures.is_empty() {
        (
            "host_requirements",
            "Review the failed host checks and their fixes.",
        )
    } else {
        (
            "checks_passed",
            "Check each device's diagnosis before sending input.",
        )
    };
    report["diagnosis"] = json!({"phase":phase, "next_check":next,
        "failed_checks":failures, "warnings":names("warn")});
    Ok(report)
}

// Never infer working input from a running process or from the home marker.
// Match the original name before clipping. If two observations disagree on
// identity or boot state, discard the extra sample.
fn boot_diagnosis(row: &Value, live: Option<&Value>) -> Value {
    let mut matches = live
        .and_then(|list| list["phones"].as_array())
        .into_iter()
        .flatten()
        .filter(|p| p["name"] == row["name"]);
    let sample = matches.next().filter(|p| {
        matches.next().is_none()
            && ["model", "os", "state", "home"]
                .iter()
                .all(|&k| row[k].is_null() || row[k] == p[k])
    });
    let phone = sample.unwrap_or(row);
    let state = phone["state"].as_str();
    let installed = phone["installed"].as_bool();
    let display = phone["backboardd"].as_bool();
    let input = phone["input"]
        .as_str()
        .filter(|s| !s.is_empty())
        .map(|s| s == "ready");
    let home = phone["home"] == true;
    let responsive = phone["responsive"].as_bool();
    let (phase, next) = if installed == Some(false) {
        (
            "missing_runtime",
            "Check the device's OS version against list_x86sim.runtimes.",
        )
    } else if phone["unavailable"].as_str().is_some_and(|s| !s.is_empty()) {
        (
            "unavailable",
            "Review list_x86sim for the device's unavailable reason.",
        )
    } else if phone["paused"] == true {
        ("paused", "Check the session's pause state before resuming.")
    } else if state == Some("off") {
        (
            "off",
            "Review host checks and limits before starting the device.",
        )
    } else if state == Some("stopping") {
        ("stopping", "Wait for shutdown and check again.")
    } else if phone["stalled"].as_str().is_some_and(|s| !s.is_empty()) {
        ("stalled", "Review the boot watchdog report in x86Sim.")
    } else if state == Some("starting") || (state == Some("running") && phone["home"] == false) {
        (
            "starting",
            "Check again for the home screen and SpringBoard response.",
        )
    } else if phone["locked"] == true {
        ("locked", "Check the lock screen in x86Sim.")
    } else if display == Some(false) {
        (
            "display_unavailable",
            "Check whether backboardd is running.",
        )
    } else if input == Some(false) {
        (
            "input_unavailable",
            "Check SimulatorHID and the input service.",
        )
    } else if state == Some("unresponsive") || phone["hung"] == true || responsive == Some(false) {
        ("unresponsive", "Check whether SpringBoard responds.")
    } else if state == Some("running")
        && home
        && responsive == Some(true)
        && display == Some(true)
        && input == Some(true)
        && phone["locked"] == false
        && installed == Some(true)
    {
        (
            "interactive",
            "Check the desired app with snapshot or wait_for.",
        )
    } else {
        (
            "unknown",
            "Check again for current runtime, display and input health.",
        )
    };
    let interactive = (phase != "unknown").then_some(phase == "interactive");
    let last = if interactive == Some(true) {
        Some("interactive")
    } else if home && responsive == Some(true) {
        Some("springboard")
    } else if home {
        Some("home")
    } else if matches!(state, Some("starting" | "running")) {
        Some("process")
    } else {
        installed.filter(|v| *v).map(|_| "runtime")
    };
    json!({"phase":phase, "last_successful_phase":last, "next_check":next,
        "interactive":interactive, "runtime_installed":installed, "display_ready":display,
        "input_ready":input, "paused":phone["paused"].as_bool(), "locked":phone["locked"].as_bool()})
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
        let report = host_report(&data, None)?;
        assert_eq!(report["truncated"], true);
        assert_eq!(report["diagnosis"]["warnings"], json!(["GPU"]));
        assert_eq!(report["diagnosis"]["phase"], "checks_passed");
        assert_eq!(report["phones"].as_array().unwrap().len(), 64);
        assert_eq!(report["phones"][0]["home"], false);
        assert!(report["phones"][0].get("path").is_none());
        assert_eq!(report["checks"][0]["detail"], "λ".repeat(1024));
        data["ready"] = json!("true");
        assert!(host_report(&data, None).is_err());
        Ok(())
    }

    #[test]
    fn a_phone_drawn_on_the_cpu_comes_with_the_next_step() -> Result<()> {
        let on_cpu = json!({"schema":1,"ready":true,"phones":[],"checks":[
            {"name":"Graphics (Vulkan)","level":"warn","detail":"no GPU device node",
                "fix":"Install your GPU's Vulkan driver."},
            {"name":"GPU for phones","level":"warn","detail":"CPU (VROOOM)",
                "fix":"No usable GPU: phones draw on the CPU (vrooom), slower."},
            {"name":"Memory","level":"warn","detail":"6.8 GB","fix":"Close apps."}]});
        let mut data = on_cpu.clone();
        explain_gpu(&mut data, "Run the GPU setup.", false);
        assert_eq!(data["checks"][0], on_cpu["checks"][0]);
        assert_eq!(
            data["checks"][1]["fix"],
            "No usable GPU: phones draw on the CPU (vrooom), slower. Run the GPU setup."
        );
        assert_eq!(data["checks"][2], on_cpu["checks"][2]);
        // WSL 2 has no native Linux driver, also when the phones draw on the GPU.
        let mut data = on_cpu;
        data["checks"][1]["level"] = json!("ok");
        data["checks"][1]["fix"] = json!("");
        explain_gpu(&mut data, "Run the GPU setup.", true);
        assert_eq!(
            host_report(&data, None)?["diagnosis"]["warnings"],
            json!(["Memory"])
        );
        assert_eq!(data["checks"][0]["fix"], "");
        // A malformed answer stays an error of the report.
        for mut data in [json!(null), json!([]), json!({"checks":7})] {
            explain_gpu(&mut data, "Run the GPU setup.", true);
            assert!(host_report(&data, None).is_err());
        }
        Ok(())
    }

    #[test]
    fn boot_diagnosis_keeps_host_requirements_separate_from_device_health() -> Result<()> {
        let phone = json!({"name":"QA 東京", "level":"ok", "detail":"running",
            "state":"running", "home":true, "responsive":true});
        let mut data = json!({"schema":1,"ready":false,"phones":[phone],
            "checks":[{"name":"Memory","level":"fail","detail":"6.8 GB"}],
            "limits":{"can_boot":true,"reasons":[]}});
        let status = json!({"name":"QA 東京","state":"running","home":true,
            "responsive":true,"installed":true,"locked":false,"input":"ready",
            "backboardd":true,"path":"/private/path"});
        let live = json!({"phones":[status]});
        let report = host_report(&data, Some(&live))?;
        assert_eq!(report["ready"], false);
        assert_eq!(report["diagnosis"]["failed_checks"], json!(["Memory"]));
        assert_eq!(report["diagnosis"]["phase"], "host_requirements");
        assert_eq!(report["phones"][0]["diagnosis"]["interactive"], true);
        assert!(!report.to_string().contains("/private/path"));
        data["limits"]["can_boot"] = json!(false);
        assert_eq!(
            host_report(&data, None)?["diagnosis"]["phase"],
            "boot_limited"
        );
        for (changes, expected) in [
            (
                json!({"input":"down: /private/socket"}),
                "input_unavailable",
            ),
            (json!({"backboardd":false}), "display_unavailable"),
            (json!({"installed":false}), "missing_runtime"),
            (json!({"locked":true}), "locked"),
            (json!({"paused":true}), "paused"),
            (json!({"responsive":false}), "unresponsive"),
        ] {
            let mut observed = live.clone();
            observed["phones"][0]
                .as_object_mut()
                .unwrap()
                .extend(changes.as_object().unwrap().clone());
            let diagnosis = boot_diagnosis(&phone, Some(&observed));
            assert_eq!(diagnosis["phase"], expected);
            assert_eq!(diagnosis["interactive"], false);
            assert!(!diagnosis.to_string().contains("/private/"));
        }
        Ok(())
    }

    #[test]
    fn boot_diagnosis_never_assumes_unobserved_input_or_merges_stale_rows() {
        let phone = json!({"name":"qa","home":true,"state":"running","responsive":true});
        let live = json!({"name":"qa","home":true,"state":"running","responsive":true,
            "installed":true,"locked":false,"input":"ready","backboardd":true});
        for sample in [
            None,
            Some(json!({"phones":[live,live]})),
            Some(json!({"phones":[{"name":"qa","state":"off","input":"ready"}]})),
        ] {
            let diagnosis = boot_diagnosis(&phone, sample.as_ref());
            assert_eq!(diagnosis["phase"], "unknown");
            assert_eq!(diagnosis["last_successful_phase"], "springboard");
            assert!(diagnosis["interactive"].is_null());
            assert!(diagnosis["input_ready"].is_null());
        }
    }
}
