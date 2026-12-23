//! App installation, launch and per-session log selection.
use super::{mcp::Refusal, X86Sim, RPC_TIMEOUT};
use anyhow::{ensure, Context, Result};
use serde_json::{json, Value};
use std::{
    path::Path,
    thread,
    time::{Duration, Instant},
};

const LAUNCH_TIMEOUT: Duration = Duration::from_secs(300);
const RECENT_INSTALL: Duration = Duration::from_secs(20);

#[derive(Default)]
pub(super) struct AppSession {
    installed: Option<(String, Instant)>,
    last_launch: Option<String>,
}

// FrontBoard can explicitly deny a launch just after installd accepted the
// update. A timeout, a crash or a generic "busy" cannot establish non-delivery.
fn denied_during_install(error: &anyhow::Error, id: &str) -> bool {
    let Some(refusal) = error.downcast_ref::<Refusal>() else {
        return false;
    };
    refusal.name == "app_launch"
        && refusal
            .reason
            .contains("domain=FBSOpenApplicationServiceErrorDomain, code=1")
        && refusal
            .reason
            .contains("request was denied by service delegate (SBMainWorkspace) for reason: Busy")
        && refusal.reason.contains(&format!(
            "Application \"{id}\" is installing or uninstalling, and cannot be launched"
        ))
}

fn exact_app<'a>(data: &'a Value, phone: &str, id: &str) -> Option<&'a Value> {
    let [app] = data["apps"].as_array()?.as_slice() else {
        return None;
    };
    (data["phone"] == phone && app["bundle_id"] == id).then_some(app)
}

fn confirmed_stopped(data: &Value, phone: &str, id: &str) -> bool {
    let Some(app) = exact_app(data, phone, id) else {
        return false;
    };
    app["installed"] == true
        && app["running"] == false
        && app
            .get("processes")
            .is_none_or(|p| p.as_array().is_some_and(Vec::is_empty))
}

// Never forward process IDs, paths, log lines or previous crash details.
fn app_summary(data: &Value, phone: &str, id: &str) -> Result<Value> {
    let app = exact_app(data, phone, id).context("x86Sim did not identify this app and phone")?;
    let installed = app["installed"]
        .as_bool()
        .context("missing x86Sim install state")?;
    let running = app["running"]
        .as_bool()
        .context("missing x86Sim process state")?;
    let mut result = json!({"id":id, "paused":false, "installed":installed, "running":running});
    if let Some(rows) = app["processes"]
        .as_array()
        .filter(|v| !v.is_empty() && running)
    {
        let total = rows.iter().try_fold(0., |sum, p| {
            let rss = p["memory_mb"].as_f64().filter(|x| *x > 0.)?;
            Some(sum + rss)
        });
        if let Some(rss) = total.filter(|x| x.is_finite()) {
            result["memory_mib"] = json!(rss);
            result["memory_kind"] = json!("process_rss");
        }
    }
    Ok(result)
}

impl X86Sim {
    pub fn app_status(&mut self, id: &str) -> Result<Value> {
        // An empty filter would request every application.
        if id.len() > 255
            || !id.split('.').all(|segment| {
                !segment.is_empty()
                    && segment
                        .bytes()
                        .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
            })
        {
            return Err(crate::tool_error::invalid(
                "expected an x86Sim bundle identifier",
            ));
        }
        if self.paused {
            return Ok(json!({"id":id, "paused":true}));
        }
        let reply = self.call("app_state", json!({"bundle_id":id}), RPC_TIMEOUT)?;
        app_summary(&reply["structuredContent"], &self.phone, id)
    }

    pub fn install(&mut self, path: &Path) -> Result<()> {
        self.apps.installed = None;
        let reply = self.call(
            "app_install",
            json!({"path":self.client.app_path(path)?}),
            Duration::from_secs(180),
        )?;
        self.apps.installed = reply["structuredContent"]["installed"]["bundle_id"]
            .as_str()
            .map(|id| (id.to_owned(), Instant::now()));
        Ok(())
    }

    pub fn launch(&mut self, id: &str) -> Result<()> {
        ensure!(!id.trim().is_empty(), "bundle id required");
        // Preserve the bundle for diagnostics even if the app crashed.
        self.apps.last_launch = Some(id.to_owned());
        let installed = self.apps.installed.take();
        // The native bridge may wait for a restarted SpringBoard and its
        // reply, then check the PID and watch for crashes.
        let began = Instant::now();
        let args = json!({"bundle_id":id, "after":"none"});
        let Err(error) = self.call("app_launch", args.clone(), LAUNCH_TIMEOUT) else {
            return Ok(());
        };
        if !denied_during_install(&error, id)
            || !installed
                .is_some_and(|(bundle, when)| bundle == id && when.elapsed() < RECENT_INSTALL)
        {
            return Err(error);
        }

        // One new launch is safe only when the previous request was rejected
        // before delivery and the exact installed app has no running process.
        // Never repeat an installation or act on an ambiguous status read.
        thread::sleep(Duration::from_millis(750));
        let state = self.call("app_state", json!({"bundle_id":id}), RPC_TIMEOUT);
        if !state.is_ok_and(|r| confirmed_stopped(&r["structuredContent"], &self.phone, id)) {
            return Err(error);
        }
        self.call(
            "app_launch",
            args,
            LAUNCH_TIMEOUT.saturating_sub(began.elapsed()),
        )?;
        Ok(())
    }

    pub fn logs(&mut self, lines: u16) -> Result<String> {
        let id = self
            .apps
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
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn report_only_verified_apps_and_complete_process_rss() {
        let app = json!({"bundle_id":"com.example.a", "installed":true, "running":true,
            "last_exit":{"line":"private"}, "processes":[{"host_pid":3,"memory_mb":12.5},{"memory_mb":4}]});
        let mut data = json!({"phone":"A λ", "apps":[app]});
        let parse = |d: &Value| app_summary(d, "A λ", "com.example.a");
        assert_eq!(
            parse(&data).unwrap(),
            json!({"id":"com.example.a","paused":false,
          "installed":true,"running":true,"memory_mib":16.5,"memory_kind":"process_rss"})
        );
        data["apps"][0]["processes"][1] = json!({});
        assert!(parse(&data).unwrap().get("memory_mib").is_none());
        assert!(app_summary(&data, "B", "com.example.a").is_err());
        assert!(app_summary(&data, "A λ", "com.example.other").is_err());
        data["apps"] = json!([app, app]);
        assert!(parse(&data).is_err());
    }

    #[test]
    fn only_a_specific_refusal_can_precede_a_second_launch() {
        let reason = concat!(
            "launch org.example.demo: An error was encountered processing the command ",
            "(domain=FBSOpenApplicationServiceErrorDomain, code=1):\n",
            "The request was denied by service delegate (SBMainWorkspace) for reason: ",
            "Busy (\"Application \"org.example.demo\" is installing or uninstalling, and cannot be launched\")."
        );
        let refusal = |name: &str, message: &str| {
            Refusal {
                name: name.into(),
                reason: message.into(),
            }
            .into()
        };
        let launch = refusal("app_launch", reason);
        assert!(denied_during_install(&launch, "org.example.demo"));
        assert!(!denied_during_install(&launch, "org.example.other"));
        assert!(!denied_during_install(
            &refusal("app_install", reason),
            "org.example.demo"
        ));
        assert!(!denied_during_install(
            &anyhow::anyhow!("{reason}"),
            "org.example.demo"
        ));
        for message in ["app crashed", "FrontBoard did not answer in 30 s", "Busy"] {
            assert!(!denied_during_install(
                &refusal("app_launch", message),
                "org.example.demo"
            ));
        }
    }

    #[test]
    fn status_must_identify_one_installed_stopped_app_on_the_same_phone() {
        let id = "org.example.demo";
        let app = json!({"bundle_id":id,"running":false,"installed":true});
        let data = json!({"phone":"QA","apps":[app]});
        assert!(confirmed_stopped(&data, "QA", id));
        assert!(!confirmed_stopped(&data, "Ω", id));
        assert!(!confirmed_stopped(&data, "QA", "org.example.other"));
        for update in [
            json!({"running":true}),
            json!({"running":null}),
            json!({"installed":false}),
            json!({"processes":[{"pid":411}]}),
            json!({"processes":"unknown"}),
        ] {
            let mut probe = data.clone();
            probe["apps"][0]
                .as_object_mut()
                .unwrap()
                .extend(update.as_object().unwrap().clone());
            assert!(!confirmed_stopped(&probe, "QA", id));
        }
    }
}
