use crate::{
    actions::{self, Reply, Runner},
    evidence::{self, Report},
    snapshot::Snapshot,
};
use anyhow::{ensure, Context, Result};
use serde_json::{json, Value};
use std::{
    collections::BTreeMap,
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc, Mutex,
    },
    time::Instant,
};

#[derive(Default, Clone)]
pub struct Fleet(
    Arc<Mutex<BTreeMap<String, Arc<Mutex<Runner>>>>>,
    Arc<AtomicBool>,
);
#[derive(serde::Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
struct Matrix {
    /// Every selected target must have at least one applicable step.
    targets: Vec<String>,
    steps: Vec<MatrixStep>,
    /// Include a compact UI snapshot at the last successful step. A final
    /// Android wait_for returns the matched screen, before it can change.
    snapshot: Option<Snapshot>,
    /// Save a local report with native PNGs, step durations and optional logs.
    evidence: Option<evidence::Options>,
}
#[derive(serde::Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
struct MatrixStep {
    name: String,
    arguments: Value,
    /// Run only on these members of the matrix, e.g. for platform-specific installs.
    only: Option<Vec<String>>,
}
impl MatrixStep {
    fn applies_to(&self, name: &str) -> bool {
        self.only
            .as_ref()
            .is_none_or(|targets| targets.iter().any(|t| t == name))
    }
}
#[derive(serde::Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
struct Pair {
    /// Boot Android first when two simultaneous cold boots overload the host.
    /// Both devices stay online for parallel run_matrix steps.
    #[serde(default)]
    stagger_boot: bool,
    /// Local Android profile. Defaults to MOBILE_AVD, then MobileRunner.
    avd: Option<String>,
    /// Defaults to true for a disposable worker.
    read_only: Option<bool>,
    /// vphone path, x86Sim phone, Xcode Simulator selector, or isim compatibility preset.
    ios: Option<actions::LocalIos>,
    android_target: Option<String>,
    ios_target: Option<String>,
}

pub fn pair_names(args: &Value) -> Vec<String> {
    [("android_target", "android"), ("ios_target", "ios")]
        .into_iter()
        .map(|(key, fallback)| args[key].as_str().unwrap_or(fallback).to_owned())
        .collect()
}

fn pair_avd(explicit: Option<String>, configured: Option<String>) -> String {
    explicit
        .or_else(|| configured.filter(|name| !name.trim().is_empty()))
        .unwrap_or_else(|| "MobileRunner".into())
}

fn valid_target(key: &str) -> bool {
    !key.is_empty() && key.len() <= 80 && !key.chars().any(char::is_control)
}
pub fn catalog() -> Value {
    let mut tools = actions::catalog();
    let tools = tools.as_array_mut().unwrap();
    for tool in tools.iter_mut().filter(|t| {
        !matches!(
            t["name"].as_str(),
            Some(
                "devices"
                    | "device_catalog"
                    | "list_x86sim"
                    | "check_x86sim"
                    | "inspect_x86sim"
                    | "check_vphone"
                    | "create_android_avd"
                    | "delete_android_avd"
                    | "clone_vphone"
            )
        )
    }) {
        tool["inputSchema"]["properties"]["target"] = json!({"type":"string","description":"Session name, default main. Use distinct names for concurrent devices."});
    }
    tools.push(json!({"name":"sessions","description":"List live and busy sessions by target name.","inputSchema":{"type":"object","properties":{},"additionalProperties":false}}));
    tools.push(json!({"name":"start_pair","description":"Boot Android and iOS on this computer. By default they start in parallel. Set stagger_boot to true to start Android first. Targets default to android and ios. Pass ios.path for vphone, ios.x86sim for an x86Sim phone or ios.udid for Xcode or ios.isim for an isim compatibility preset. Returns both outcomes. A successful session stays open if the other fails. Retry only the failed side.","inputSchema":schemars::schema_for!(Pair)}));
    tools.push(json!({"name":"run_matrix","description":"Run ordered steps in parallel on 1–8 active targets. Supported steps include wait_ready, install, launch, tap, swipe, tap_element, wait_for, type_text and press_key. Use the only field to restrict a step to specific targets. Each target must have at least one applicable step. Stops each target at its first failure. Add an empty snapshot object for a compact view of each successful target. Set evidence.when to failure or always to save local PNGs and a step report. Set evidence.logs to true only for trusted test devices.","inputSchema":schemars::schema_for!(Matrix)}));
    json!(tools)
}
impl Matrix {
    fn execute(&self, runner: &mut Runner, name: &str) -> Value {
        let started = self.evidence.as_ref().map(|_| Instant::now());
        let mut run = actions::MatrixRun::new(runner);
        let mut completed = 0;
        let mut steps = Vec::new();
        let mut row = json!({"target": name, "ok": true});
        for (i, step) in self.steps.iter().enumerate() {
            if !step.applies_to(name) {
                continue;
            }
            let start = started.map(|_| Instant::now());
            let result = run.step(&step.name, step.arguments.clone());
            if let Some(start) = start {
                steps.push(json!({"step": i+1, "tool":step.name, "ok":result.is_ok(),
                                  "duration_ms": start.elapsed().as_millis()}));
            }
            if let Err(e) = result {
                row = json!({"target":name, "ok":false, "failed_step":i+1, "tool":step.name, "error":format!("{e:#}")});
                break;
            }
            completed += 1;
        }
        if row["ok"] == true {
            row["completed"] = json!(completed);
            if let Some(options) = &self.snapshot {
                match run.finish(options) {
                    Ok(page) => row["snapshot"] = page,
                    Err(e) => {
                        row = json!({"target":name, "ok":false, "completed":completed,
                                           "tool":"snapshot", "error":format!("{e:#}")})
                    }
                }
            }
        }
        if let Some(start) = started {
            row["duration_ms"] = json!(start.elapsed().as_millis());
            row["steps"] = Value::Array(steps);
        }
        row
    }
}

impl Fleet {
    fn pair(&self, p: Pair) -> Result<Reply> {
        let android = p.android_target.unwrap_or_else(|| "android".into());
        let ios = p.ios_target.unwrap_or_else(|| "ios".into());
        ensure!(
            valid_target(&android) && valid_target(&ios) && android != ios,
            "choose two distinct valid target names"
        );
        let mut ios_args = serde_json::to_value(p.ios.unwrap_or_default())?;
        ios_args["target"] = json!(ios);
        let avd = pair_avd(p.avd, std::env::var("MOBILE_AVD").ok());
        let args = json!({"target":android,"avd":avd,"read_only":p.read_only.unwrap_or(true)});
        let start = |name: &str, params: Value, target: &str| match self.call(name, params) {
            Ok(Reply::Text(s)) => {
                json!({"target":target,"ok":true,"session":serde_json::from_str::<Value>(&s).unwrap_or(Value::String(s))})
            }
            Ok(Reply::Image(_)) => unreachable!(),
            Err(e) => json!({"target":target,"ok":false,"error":format!("{e:#}")}),
        };
        let results = if p.stagger_boot {
            [
                start("start_android", args, &android),
                start("start_ios", ios_args, &ios),
            ]
        } else {
            std::thread::scope(|scope| {
                let first = scope.spawn(|| start("start_android", args, &android));
                let second = start("start_ios", ios_args, &ios);
                [first.join().unwrap(), second]
            })
        };
        Ok(json!({"ok":results.iter().all(|r|r["ok"]==true),"results":results}).into())
    }
    fn matrix(&self, m: Matrix) -> Result<Reply> {
        ensure!(
            (1..=8).contains(&m.targets.len()) && (1..=100).contains(&m.steps.len()),
            "use 1–8 targets and 1–100 steps"
        );
        ensure!(
            m.targets
                .iter()
                .collect::<std::collections::HashSet<_>>()
                .len()
                == m.targets.len(),
            "duplicate target"
        );
        if let Some(snapshot) = &m.snapshot {
            snapshot.validate()?;
        }
        for step in &m.steps {
            ensure!(
                step.arguments.is_object() && step.arguments.get("target").is_none(),
                "put target selection in only, outside arguments"
            );
            if let Some(only) = &step.only {
                ensure!(
                    !only.is_empty() && only.iter().all(|t| m.targets.contains(t)),
                    "only must be a non-empty subset of targets"
                );
            }
            ensure!(
                matches!(
                    step.name.as_str(),
                    "install"
                        | "wait_ready"
                        | "launch"
                        | "tap"
                        | "swipe"
                        | "tap_element"
                        | "wait_for"
                        | "type_text"
                        | "press_key"
                ),
                "unsupported matrix step: {}",
                step.name
            );
        }
        for target in &m.targets {
            ensure!(
                m.steps.iter().any(|step| step.applies_to(target)),
                "no steps apply to target {target:?}"
            );
        }
        let targets = {
            let slots = self.0.lock().unwrap();
            m.targets
                .iter()
                .map(|key| {
                    Ok((
                        key,
                        slots
                            .get(key)
                            .with_context(|| format!("unknown target {key}"))?
                            .clone(),
                    ))
                })
                .collect::<Result<Vec<_>>>()?
        };
        let report = Report::default();
        let results = std::thread::scope(|scope| {
            let jobs = targets
                .into_iter()
                .enumerate()
                .map(|(i, (name, slot))| {
                    let (matrix, report) = (&m, &report);
                    scope.spawn(move || {
                        let mut runner = slot.lock().unwrap();
                        let mut row = matrix.execute(&mut runner, name);
                        if let Some(options) = &matrix.evidence {
                            report.collect(&mut runner, options, i + 1, &mut row);
                        }
                        row
                    })
                })
                .collect::<Vec<_>>();
            jobs.into_iter()
                .map(|j| j.join().unwrap())
                .collect::<Vec<_>>()
        });
        let mut result = json!({"ok":results.iter().all(|r|r["ok"]==true),"results":results});
        report.finish(&mut result);
        Ok(result.into())
    }
    pub fn close_all(&self) {
        self.1.store(true, Ordering::Release);
        let slots = std::mem::take(&mut *self.0.lock().unwrap());
        // One slow emulator shutdown must not keep every other VM running.
        let slots: Vec<_> = slots.into_values().collect();
        for group in slots.chunks(4) {
            std::thread::scope(|scope| {
                for runner in group {
                    scope.spawn(move || {
                        let _ = runner.lock().unwrap().close();
                    });
                }
            });
        }
    }
    pub fn monitor_idle(&self) {
        let idle_secs: u64 = std::env::var("MOBILE_IDLE_PAUSE_SECS")
            .ok()
            .and_then(|s| s.parse().ok())
            .unwrap_or(20);
        if idle_secs == 0 {
            return;
        }
        let sessions = Arc::downgrade(&self.0);
        std::thread::spawn(move || loop {
            std::thread::sleep(std::time::Duration::from_secs(1));
            let Some(sessions) = sessions.upgrade() else {
                break;
            };
            // Never hold the fleet lock over ADB or QMP I/O.
            let slots: Vec<_> = sessions.lock().unwrap().values().cloned().collect();
            for slot in slots {
                if let Ok(mut runner) = slot.try_lock() {
                    runner.pause_if_idle(std::time::Duration::from_secs(idle_secs));
                }
            }
        });
    }
    pub fn preview(&self, target: &str, live: bool) -> Result<Option<crate::capture::Frame>> {
        let slot = self.0.lock().unwrap().get(target).cloned();
        let Some(slot) = slot else { return Ok(None) };
        let Ok(mut runner) = slot.try_lock() else {
            return Ok(None);
        };
        if runner.is_paused() || runner.engine().is_none() {
            return Ok(None);
        }
        Ok(Some(runner.preview(live)?))
    }
    pub fn sessions(&self) -> Value {
        let slots = self.0.lock().unwrap();
        Value::Array(
            slots
                .iter()
                .filter_map(|(name, r)| {
                    let (engine, detail, serial, paused, profile, ready, disposable) = match r.try_lock() {
                        Ok(r) => {
                            (r.engine()?, r.detail(), r.serial(), r.is_paused(), r.profile_id().map(str::to_owned), r.screen_ready(), r.is_disposable_vphone())
                        }
                        Err(_) => ("Busy", None, None, false, None, None, false),
                    };
                    let mut row=json!({"target":name,"engine":engine,"detail":detail,"serial":serial,"paused":paused,"profile":profile});
                    if let Some(ready)=ready { row["screen_ready"]=json!(ready); }
                    if disposable { row["disposable"]=json!(true); }
                    Some(row)
                })
                .collect(),
        )
    }
    pub fn call(&self, name: &str, mut args: Value) -> Result<Reply> {
        if name == "run_matrix" {
            return self.matrix(serde_json::from_value(args)?);
        }
        if name == "start_pair" {
            return self.pair(serde_json::from_value(args)?);
        }
        let obj = args
            .as_object_mut()
            .context("arguments must be an object")?;
        if name == "sessions" {
            ensure!(obj.is_empty(), "sessions takes no arguments");
            return Ok(self.sessions().into());
        }
        if matches!(
            name,
            "devices"
                | "device_catalog"
                | "list_x86sim"
                | "check_x86sim"
                | "inspect_x86sim"
                | "check_vphone"
                | "create_android_avd"
                | "delete_android_avd"
                | "clone_vphone"
        ) {
            return Runner::default().call(name, args);
        }
        let target = obj.remove("target").unwrap_or(json!("main"));
        let key = target.as_str().context("target must be a name")?;
        ensure!(valid_target(key), "invalid target name");
        let slot = {
            let mut slots = self.0.lock().unwrap();
            ensure!(!self.1.load(Ordering::Acquire), "runner is shutting down");
            if let Some(slot) = slots.get(key) {
                slot.clone()
            } else {
                ensure!(
                    matches!(
                        name,
                        "start_android"
                            | "start_ios"
                            | "attach_android"
                            | "attach_vphone"
                            | "boot_vphone"
                            | "connect_ios"
                    ),
                    "target {key:?} has no session"
                );
                // Prune empty slots only when allocating a new one. The hot
                // path for an existing target should never lock its neighbours.
                slots.retain(|_, v| {
                    Arc::strong_count(v) > 1 || v.lock().unwrap().engine().is_some()
                });
                ensure!(slots.len() < 64, "too many active targets");
                slots.entry(key.to_owned()).or_default().clone()
            }
        };
        let mut runner = slot.lock().unwrap();
        // The shutdown handler may have already closed this slot while an
        // earlier call held it. Never boot a guest into a detached slot.
        ensure!(!self.1.load(Ordering::Acquire), "runner is shutting down");
        let result = runner.call(name, args);
        let empty = runner.engine().is_none();
        drop(runner);
        if empty {
            let mut slots = self.0.lock().unwrap();
            if Arc::strong_count(&slot) == 2
                && slots.get(key).is_some_and(|s| Arc::ptr_eq(s, &slot))
                && slot.try_lock().is_ok_and(|r| r.engine().is_none())
            {
                slots.remove(key);
            }
        }
        result
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pair_uses_the_setup_profile_unless_overridden() {
        assert_eq!(pair_avd(None, None), "MobileRunner");
        assert_eq!(pair_avd(None, Some("  ".into())), "MobileRunner");
        assert_eq!(pair_avd(None, Some("MyAvd".into())), "MyAvd");
        assert_eq!(
            pair_avd(Some("Pixel".into()), Some("MyAvd".into())),
            "Pixel"
        );
    }
}
