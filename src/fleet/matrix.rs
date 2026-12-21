//! Validate an entire matrix before starting any thread. Workers run in
//! parallel across targets and sequentially under each target's runner lock.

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
    fn step(&mut self, name: &str, args: Value, final_page: Option<&Snapshot>) -> Result<()>;
    fn snapshot(self, options: &Snapshot) -> Result<Value>;
}

impl Steps for actions::MatrixRun<'_> {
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
    targets: Vec<String>,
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
        ensure!(
            (1..=super::MAX_MATRIX_TARGETS).contains(&self.targets.len())
                && (1..=100).contains(&self.steps.len()),
            "use 1–8 targets and 1–100 steps"
        );
        ensure!(
            self.targets.iter().collect::<HashSet<_>>().len() == self.targets.len(),
            "duplicate target"
        );
        if let Some(snapshot) = &self.snapshot {
            snapshot.validate()?;
        }
        for (i, step) in self.steps.iter().enumerate() {
            step.validate_targets(&self.targets)?;
            let validate = actions::matrix_step(&step.name)?;
            if self.preflight {
                validate(&step.arguments)
                    .with_context(|| format!("step {} ({})", i + 1, step.name))?;
            }
        }
        for target in &self.targets {
            ensure!(valid_target(target), "invalid target name");
            ensure!(
                self.steps.iter().any(|step| step.applies_to(target)),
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
            let result = run.step(&step.name, step.arguments.clone(), final_page);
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
        if let Some(start) = started {
            row["duration_ms"] = json!(start.elapsed().as_millis());
            row["steps"] = Value::Array(steps);
        }
        row
    }
}

impl Fleet {
    pub(super) fn matrix(&self, mut matrix: Matrix, gate: Option<&Gate>) -> Result<Reply> {
        matrix
            .validate()
            .map_err(|e| tool_error::invalid(format!("{e:#}")))?;
        let targets = self.matrix_targets(&matrix.targets)?;
        if matrix.preflight {
            self.preflight_matrix(
                &targets,
                &matrix.steps,
                matrix.sessions.get_or_insert_with(BTreeMap::new),
            )?;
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

        // Spawn all targets before joining, and keep the caller's order even
        // when later targets finish first.
        let results = std::thread::scope(|scope| {
            let jobs = targets
                .into_iter()
                .enumerate()
                .map(|(i, (name, slot))| {
                    let run = &run;
                    scope.spawn(move || run.execute(i + 1, name, slot))
                })
                .collect::<Vec<_>>();
            jobs.into_iter()
                .map(|job| job.join().unwrap())
                .collect::<Vec<_>>()
        });
        let mut result = batch_result(results);
        run.report.finish(&mut result);
        Ok(result.into())
    }

    fn matrix_targets<'a>(&self, targets: &'a [String]) -> Result<Vec<(&'a str, Slot)>> {
        let slots = self.slots.lock().unwrap();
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
        steps: &[MatrixStep],
        sessions: &mut BTreeMap<String, u64>,
    ) -> Result<()> {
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
            let capabilities = Capabilities::new(engine, runner.serial().as_deref(), guest);
            for (i, step) in steps.iter().enumerate().filter(|(_, s)| s.applies_to(name)) {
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
        }
        Ok(())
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
        let tracker = Tracker::begin(
            &self.fleet.watch,
            name,
            self.run_id,
            self.matrix.request.as_deref(),
            self.matrix.total(name),
        );
        let mut row = self.matrix.execute(&mut runner, name, &tracker);
        if let Some(options) = &self.matrix.evidence {
            tracker.phase("evidence");
            self.report
                .collect(&mut runner, options, position, &mut row);
        }
        tracker.finish(row["ok"] == true);
        // The steps resumed a device the idle monitor paused.
        if !runner.is_paused() {
            self.fleet.watch().asleep.remove(name);
        }
        row
    }
}
