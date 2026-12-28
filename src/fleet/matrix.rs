//! Validate before dispatch. A bounded worker pool keeps steps sequential
//! on each device, including temporary guests in a device group.

mod farm;
mod install;
mod workers;

use super::{batch_result, progress::Tracker, valid_target, Capabilities, Fleet, Gate, Slot};
use crate::{
    actions::{self, Reply, Runner},
    evidence::{self, Report},
    snapshot::Snapshot,
    tool_error,
};
use anyhow::{ensure, Context, Result};
use serde_json::{json, Value};
use std::{
    collections::{BTreeMap, HashSet},
    time::Instant,
};

#[cfg(test)]
mod tests;

/// What a matrix needs from one device. Tests substitute slow fakes.
trait Steps {
    fn apk_matches(&mut self, package: &str, digest: &str) -> Result<bool>;
    fn step(&mut self, name: &str, args: Value, final_page: Option<&Snapshot>) -> Result<()>;
    fn snapshot(self, options: &Snapshot) -> Result<Value>;
}

impl Steps for actions::MatrixRun<'_> {
    fn apk_matches(&mut self, package: &str, digest: &str) -> Result<bool> {
        actions::MatrixRun::apk_matches(self, package, digest)
    }

    fn step(&mut self, name: &str, args: Value, final_page: Option<&Snapshot>) -> Result<()> {
        actions::MatrixRun::step(self, name, args, final_page)
    }
    fn snapshot(self, options: &Snapshot) -> Result<Value> {
        self.finish(options)
    }
}

#[derive(serde::Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub(super) struct Matrix {
    /// Every selected target must have at least one applicable step.
    #[schemars(length(min = 1, max = 64))]
    targets: Vec<String>,
    /// Maximum concurrent targets, 1 to 8. Defaults to 1 for a device group and
    /// 8 for live sessions. Linux uses 2 for live calls launching apps
    /// on more than 8 runner-owned Android emulators.
    #[schemars(range(min = 1, max = 8))]
    parallelism: Option<usize>,
    /// Preview capacity, start a live group, or run tests on temporary workers.
    farm: Option<farm::Farm>,
    /// One to 100 steps. Use [] to check capacity or start a live group.
    #[schemars(length(max = 100))]
    steps: Vec<MatrixStep>,
    /// Include a compact UI snapshot at the last successful step. A final
    /// expectation or Android/x86Sim label wait returns the matched screen.
    snapshot: Option<Snapshot>,
    /// Save a local report with native PNGs, step durations and optional logs.
    evidence: Option<evidence::Options>,
    /// Studio: an id for this call, echoed as `request` in its progress, so
    /// the page tells its own run from another one on the same target.
    #[schemars(skip)]
    request: Option<String>,
    /// Expected session numbers from sessions, keyed by target. A replacement
    /// device under the same name will never receive the steps.
    sessions: Option<BTreeMap<String, u64>>,
    /// Check all step arguments and known engine restrictions before running
    /// any step. Pin the checked sessions until dispatch. This is not a dry run.
    #[serde(default)]
    preflight: bool,
}

#[derive(serde::Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
struct MatrixStep {
    #[schemars(schema_with = "step_name_schema")]
    name: String,
    #[schemars(with = "serde_json::Map<String, Value>")]
    arguments: Value,
    /// Run only on these members of the matrix, e.g. for platform-specific installs.
    only: Option<Vec<String>>,
    /// Android install steps only. Skip reinstalling the named package when
    /// the device's single APK equals this file by SHA-256. Maximum 256 MiB.
    skip_matching_apk: Option<String>,
    #[serde(skip)]
    #[schemars(skip)]
    staged: Option<crate::install_file::Staged>,
}

fn step_name_schema(gen: &mut schemars::gen::SchemaGenerator) -> schemars::schema::Schema {
    let mut schema = gen.subschema_for::<String>().into_object();
    schema.enum_values = Some(actions::matrix_names().map(Value::from).collect());
    schema.into()
}

impl MatrixStep {
    fn applies_to(&self, name: &str) -> bool {
        self.only
            .as_ref()
            .is_none_or(|targets| targets.iter().any(|t| t == name))
    }

    fn validate_targets(&self, targets: &[String]) -> Result<()> {
        ensure!(
            self.arguments.is_object() && self.arguments.get("target").is_none(),
            "put target selection in only, outside arguments"
        );
        ensure!(
            self.arguments.get("session").is_none(),
            "put expected session numbers in the matrix sessions map"
        );
        if let Some(only) = &self.only {
            ensure!(
                !only.is_empty() && only.iter().all(|t| targets.contains(t)),
                "only must be a non-empty subset of targets"
            );
        }
        Ok(())
    }
}

impl Matrix {
    fn validate(&self) -> Result<()> {
        let allow_empty = self
            .farm
            .as_ref()
            .is_some_and(|farm| farm.plan_only || farm.keep_running);
        ensure!(
            (1..=super::MAX_MATRIX_TARGETS).contains(&self.targets.len())
                && (usize::from(!allow_empty)..=100).contains(&self.steps.len()),
            "use 1–64 targets and 1–100 steps"
        );
        ensure!(
            self.targets.iter().collect::<HashSet<_>>().len() == self.targets.len(),
            "duplicate target"
        );
        ensure!(
            (1..=super::MAX_PARALLEL).contains(&self.width()),
            "parallelism must be 1..8"
        );
        ensure!(
            self.farm.is_none() || self.sessions.is_none(),
            "a device group requires unused targets. Omit sessions"
        );
        if let Some(snapshot) = &self.snapshot {
            snapshot.validate()?;
        }
        for (i, step) in self.steps.iter().enumerate() {
            step.validate_targets(&self.targets)?;
            step.validate_install()?;
            let validate = actions::matrix_step(&step.name)?;
            let guarded = super::guarded_tap(&step.name, &step.arguments)?;
            if guarded {
                ensure!(
                    self.sessions.as_ref().is_some_and(|pins| self
                        .targets
                        .iter()
                        .filter(|target| step.applies_to(target))
                        .all(|target| pins.contains_key(target))),
                    "if_tag requires sessions for all targets of this step"
                );
            }
            if self.preflight || guarded {
                validate(&step.arguments)
                    .with_context(|| format!("step {} ({})", i + 1, step.name))?;
            }
        }
        for target in &self.targets {
            ensure!(valid_target(target), "invalid target name");
            ensure!(
                (allow_empty && self.steps.is_empty())
                    || self.steps.iter().any(|step| step.applies_to(target)),
                "no steps apply to target {target:?}"
            );
        }
        if let Some(request) = &self.request {
            ensure!(
                (1..=64).contains(&request.len())
                    && request
                        .bytes()
                        .all(|b| b.is_ascii_alphanumeric() || b"-_.".contains(&b)),
                "request must be 1–64 letters, digits, '-', '_' or '.'"
            );
        }
        if let Some(sessions) = &self.sessions {
            ensure!(
                sessions.keys().all(|t| self.targets.contains(t)),
                "sessions must name only targets of this run"
            );
            ensure!(
                sessions.values().all(|&id| id > 0),
                "session numbers must be positive"
            );
        }
        Ok(())
    }

    fn width(&self) -> usize {
        self.parallelism.unwrap_or(if self.farm.is_some() {
            1
        } else {
            super::MAX_PARALLEL
        })
    }

    fn validate_device(&self, name: &str, capabilities: &Capabilities) -> Result<()> {
        for (i, step) in self
            .steps
            .iter()
            .enumerate()
            .filter(|(_, s)| s.applies_to(name))
        {
            if step.skip_matching_apk.is_some() && !capabilities.is_android() {
                return Err(tool_error::invalid(format!(
                    "target {name:?}, step {}: skip_matching_apk requires Android",
                    i + 1
                )));
            }
            capabilities
                .validate(&step.name, &step.arguments)
                .map_err(|e| {
                    tool_error::invalid(format!(
                        "target {name:?}, step {} ({}): {e:#}",
                        i + 1,
                        step.name
                    ))
                })?;
        }
        Ok(())
    }

    /// The number of steps that run on `name`.
    fn total(&self, name: &str) -> usize {
        self.steps.iter().filter(|s| s.applies_to(name)).count()
    }

    fn execute(&self, runner: &mut Runner, name: &str, tracker: &Tracker) -> Value {
        self.drive(actions::MatrixRun::new(runner), name, tracker)
    }

    /// Runs the steps for `name` in order and publishes progress around each.
    fn drive(&self, mut run: impl Steps, name: &str, tracker: &Tracker) -> Value {
        let started = self.evidence.as_ref().map(|_| Instant::now());
        let mut completed = 0;
        let mut steps = Vec::new();
        let mut unchanged = Vec::new();
        let mut row = json!({"target": name, "ok": true});
        let mut applicable = self
            .steps
            .iter()
            .enumerate()
            .filter(|(_, step)| step.applies_to(name))
            .peekable();
        while let Some((i, step)) = applicable.next() {
            tracker.step(completed + 1, i + 1, &step.name, &step.arguments);
            let final_page = self
                .snapshot
                .as_ref()
                .filter(|_| applicable.peek().is_none());
            let start = Instant::now();
            let result = step.matches(&mut run).and_then(|same| {
                if same {
                    unchanged.push(i + 1);
                    Ok(())
                } else {
                    run.step(&step.name, step.arguments.clone(), final_page)
                }
            });
            let elapsed = start.elapsed();
            tracker.step_done(result.is_ok(), elapsed);
            if started.is_some() {
                steps.push(json!({"step": i+1, "tool":step.name, "ok":result.is_ok(),
                                  "duration_ms": elapsed.as_millis()}));
            }
            if let Err(e) = result {
                row = json!({"target":name, "ok":false, "failed_step":i+1, "tool":step.name, "error":format!("{e:#}")});
                if let Some(code) = tool_error::code(&e) {
                    row["code"] = json!(code);
                }
                break;
            }
            completed += 1;
        }
        if row["ok"] == true {
            row["completed"] = json!(completed);
            if let Some(options) = &self.snapshot {
                tracker.phase("snapshot");
                match run.snapshot(options) {
                    Ok(page) => row["snapshot"] = page,
                    Err(e) => {
                        row = json!({"target":name, "ok":false, "completed":completed,
                                           "tool":"snapshot", "error":format!("{e:#}")})
                    }
                }
            }
        }
        if !unchanged.is_empty() {
            row["unchanged_apk_steps"] = json!(unchanged);
        }
        if let Some(start) = started {
            row["duration_ms"] = json!(start.elapsed().as_millis());
            row["steps"] = Value::Array(steps);
        }
        row
    }
}

impl Fleet {
    pub(super) fn matrix(&self, mut matrix: Matrix, gate: Option<&Gate>) -> Result<Reply> {
        // A delayed job must never be redirected to a replacement session.
        matrix.preflight |= matrix.farm.is_some()
            || matrix
                .steps
                .iter()
                .any(|step| step.skip_matching_apk.is_some());
        matrix
            .validate()
            .map_err(|e| tool_error::invalid(format!("{e:#}")))?;
        let mut width = matrix.width();
        let targets = if matrix.farm.is_none() {
            let targets = self.matrix_targets(&matrix.targets)?;
            if matrix.preflight || matrix.targets.len() > width {
                let mut sessions = matrix.sessions.take().unwrap_or_default();
                width = self.preflight_matrix(&targets, &matrix, &mut sessions)?;
                matrix.sessions = Some(sessions);
            }
            targets
        } else {
            Vec::new()
        };
        if !matrix.farm.as_ref().is_some_and(|f| f.plan_only) {
            for step in &mut matrix.steps {
                step.stage_install()?;
            }
        }
        let run = MatrixExecution {
            fleet: self,
            matrix: &matrix,
            gate,
            report: Report::default(),
            run_id: {
                let mut watch = self.watch();
                watch.runs += 1;
                watch.runs
            },
        };

        if let Some(farm) = &matrix.farm {
            return farm.run(run);
        }
        let width = width.min(targets.len());
        let results = workers::ordered(targets.len(), width, |i| {
            let (name, slot) = &targets[i];
            run.execute(i + 1, name, slot.clone())
        });
        let mut result = batch_result(results);
        result["parallelism"] = json!(width);
        run.report.finish(&mut result);
        Ok(result.into())
    }

    fn matrix_targets<'a>(&self, targets: &'a [String]) -> Result<Vec<(&'a str, Slot)>> {
        let slots = self.slots.lock().unwrap();
        let watch = self.watch();
        ensure!(
            !targets.iter().any(|name| watch.farm.contains(name)),
            "a selected target belongs to an active device group"
        );
        targets
            .iter()
            .map(|key| {
                let slot = slots.get(key).ok_or_else(|| {
                    tool_error::preflight("NO_SESSION", format!("unknown target {key}"))
                })?;
                Ok((key.as_str(), slot.clone()))
            })
            .collect()
    }

    /// Hold one device lock at a time. Pin the observed sessions so a
    /// replacement after validation can never receive a validated step.
    fn preflight_matrix(
        &self,
        targets: &[(&str, Slot)],
        matrix: &Matrix,
        sessions: &mut BTreeMap<String, u64>,
    ) -> Result<usize> {
        let mut launches = 0;
        for &(name, ref slot) in targets {
            let runner = slot.lock().unwrap();
            let engine = runner
                .engine()
                .ok_or_else(|| tool_error::no_session(name))?;
            let (id, guest) = {
                let watch = self.watch();
                let session = watch
                    .sessions
                    .get(name)
                    .ok_or_else(|| tool_error::no_session(name))?;
                (session.id, watch.has_guest(name))
            };
            if *sessions.entry(name.to_owned()).or_insert(id) != id {
                return Err(tool_error::preflight(
                    "SESSION_CHANGED",
                    format!("target {name:?} has a new session. Refresh sessions before retrying"),
                ));
            }
            if matrix.preflight {
                let capabilities = Capabilities::new(engine, runner.serial().as_deref(), guest);
                matrix.validate_device(name, &capabilities)?;
            }
            if cfg!(target_os = "linux")
                && matrix.parallelism.is_none()
                && engine == "Android"
                && !runner.attached_android()
                && matrix
                    .steps
                    .iter()
                    .any(|s| s.name == "launch" && s.applies_to(name))
            {
                launches += 1;
            }
        }
        // Eight simultaneous cold launches timed out in large Linux groups.
        // Narrow this call only. Later input batches can use all workers.
        Ok(if launches > super::MAX_PARALLEL {
            2
        } else {
            matrix.width()
        })
    }
}

/// Shared, immutable context for the workers of one validated matrix.
struct MatrixExecution<'a> {
    fleet: &'a Fleet,
    matrix: &'a Matrix,
    gate: Option<&'a Gate>,
    report: Report,
    run_id: u64,
}

impl MatrixExecution<'_> {
    fn tracker<'a>(&'a self, name: &'a str) -> Tracker<'a> {
        Tracker::begin(
            &self.fleet.watch,
            name,
            self.run_id,
            self.matrix.request.as_deref(),
            self.matrix.total(name),
        )
    }

    fn steps(
        &self,
        position: usize,
        name: &str,
        runner: &mut Runner,
        tracker: &Tracker<'_>,
    ) -> Value {
        let mut row = self.matrix.execute(runner, name, tracker);
        if let Some(options) = &self.matrix.evidence {
            tracker.phase("evidence");
            self.report.collect(runner, options, position, &mut row);
        }
        row
    }

    fn execute(&self, position: usize, name: &str, slot: Slot) -> Value {
        let mut runner = slot.lock().unwrap();
        // The target may have been taken over while this
        // thread waited for the device. A refused target
        // runs no step and gets no progress or evidence.
        if let Some(Err(refusal)) = self.gate.map(|g| g(name, runner.is_paused())) {
            return json!({"target": name, "ok": false, "completed": 0,
                          "blocked": true, "error": format!("{refusal:#}")});
        }
        // The name may have gone to another device since the
        // caller looked (a stop, then a start or attach under
        // the same name). That device runs none of these steps.
        let expected = self.matrix.sessions.as_ref().and_then(|s| s.get(name));
        if let Some(&expected) = expected {
            let actual = self.fleet.session_id(name);
            if actual != Some(expected) {
                return json!({"target": name, "ok": false, "completed": 0,
                              "code": if actual.is_some() { "SESSION_CHANGED" } else { "NO_SESSION" },
                              "error": format!("{name} has a new session since this test was set up, so no step ran. Select it again to test it")});
            }
        }
        // Progress lives outside the runner, so `sessions`
        // and `matrix_status` see it while this lock is held.
        let tracker = self.tracker(name);
        let row = self.steps(position, name, &mut runner, &tracker);
        tracker.finish(row["ok"] == true);
        // The steps resumed a device the idle monitor paused.
        if !runner.is_paused() {
            self.fleet.watch().asleep.remove(name);
        }
        row
    }
}
