use crate::actions::{self, Reply, Runner};
use anyhow::{ensure, Context, Result};
use serde_json::{json, Value};
use std::{
    collections::BTreeMap,
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc, Mutex,
    },
};

#[derive(Default, Clone)]
pub struct Fleet(
    Arc<Mutex<BTreeMap<String, Arc<Mutex<Runner>>>>>,
    Arc<AtomicBool>,
);
#[derive(serde::Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
struct Matrix {
    targets: Vec<String>,
    steps: Vec<MatrixStep>,
}
#[derive(serde::Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
struct MatrixStep {
    name: String,
    arguments: Value,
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
                    | "create_android_avd"
                    | "delete_android_avd"
                    | "clone_vphone"
            )
        )
    }) {
        tool["inputSchema"]["properties"]["target"] = json!({"type":"string","description":"Session name, default main. Use distinct names for concurrent devices."});
    }
    tools.push(json!({"name":"sessions","description":"List live and busy sessions by target name.","inputSchema":{"type":"object","properties":{},"additionalProperties":false}}));
    tools.push(json!({"name":"run_matrix","description":"Run an ordered sequence in parallel on 1–8 active targets. Supported steps: install, launch, tap, swipe, tap_element, wait_for and type_text. Stops each target at its first failure; returns per-target results.","inputSchema":schemars::schema_for!(Matrix)}));
    json!(tools)
}
impl Fleet {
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
        for step in &m.steps {
            ensure!(
                matches!(
                    step.name.as_str(),
                    "install"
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
        let results = std::thread::scope(|scope| {
            let jobs=targets.into_iter().map(|(name,slot)|{let steps=&m.steps;scope.spawn(move||{
                let mut r=slot.lock().unwrap();
                for (i,s) in steps.iter().enumerate(){if let Err(e)=r.call(&s.name,s.arguments.clone()){
                    return json!({"target":name,"ok":false,"failed_step":i+1,"tool":s.name,"error":format!("{e:#}")});
                }}
                json!({"target":name,"ok":true,"completed":steps.len()})
            })}).collect::<Vec<_>>();
            jobs.into_iter()
                .map(|j| j.join().unwrap())
                .collect::<Vec<_>>()
        });
        Ok(json!({"ok":results.iter().all(|r|r["ok"]==true),"results":results}).into())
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
                    let (engine, detail, serial, paused, profile) = match r.try_lock() {
                        Ok(r) => {
                            (r.engine()?, r.detail(), r.serial(), r.is_paused(), r.profile_id().map(str::to_owned))
                        }
                        Err(_) => ("Busy", None, None, false, None),
                    };
                    Some(json!({"target":name,"engine":engine,"detail":detail,"serial":serial,"paused":paused,"profile":profile}))
                })
                .collect(),
        )
    }
    pub fn call(&self, name: &str, mut args: Value) -> Result<Reply> {
        if name == "run_matrix" {
            return self.matrix(serde_json::from_value(args)?);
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
                | "create_android_avd"
                | "delete_android_avd"
                | "clone_vphone"
        ) {
            return Runner::default().call(name, args);
        }
        let target = obj.remove("target").unwrap_or(json!("main"));
        let key = target.as_str().context("target must be a name")?;
        ensure!(
            !key.is_empty() && key.len() <= 80 && !key.chars().any(char::is_control),
            "invalid target name"
        );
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
