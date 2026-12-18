//! Bounded live matrix progress, readable without a runner lock.

use super::{lock_watch, Fleet, Watch, MAX_TARGETS};
use serde::Serialize;
use serde_json::{json, Value};
use std::{
    sync::Mutex,
    time::{Duration, Instant},
};

/// Completed steps listed per target in matrix progress. Earlier steps all
/// passed, because a target stops at its first failure.
pub(super) const PROGRESS_STEPS: usize = 32;
/// A finished matrix stays in `matrix_status` this long, for late pollers.
pub(super) const PROGRESS_LINGER: Duration = Duration::from_secs(60);

fn millis(duration: Duration) -> u64 {
    u64::try_from(duration.as_millis()).unwrap_or(u64::MAX)
}

/// One finished matrix step of a target.
#[derive(Serialize, Clone, Debug, PartialEq)]
struct StepDone {
    /// 1-based position among the steps that apply to this target.
    step: usize,
    /// 1-based position in the request's `steps`, as `failed_step` counts.
    index: usize,
    ok: bool,
    duration_ms: u64,
}

/// Live progress of one target's `run_matrix`. Holds short labels, never
/// typed text or error messages.
#[derive(Serialize, Clone)]
pub(super) struct Progress {
    run_id: u64,
    /// The `request` of the `run_matrix` call, or null without one. A client
    /// that sent one tells its own run from another one on the same target.
    request: Option<String>,
    /// `running`, then `passed` or `failed`.
    state: &'static str,
    /// `step`, then `snapshot` and `evidence` when requested, then `done`.
    phase: &'static str,
    /// The current step, or the last one that ran. 0 before the first.
    step: usize,
    index: usize,
    /// The steps that apply to this target.
    total: usize,
    tool: String,
    label: String,
    started_ms: u64,
    /// When the current step or phase began.
    step_started_ms: u64,
    /// The most recent finished steps, at most `PROGRESS_STEPS`.
    completed: Vec<StepDone>,
    #[serde(skip_serializing_if = "Option::is_none")]
    finished_ms: Option<u64>,
    #[serde(skip)]
    finished: Option<Instant>,
}

impl Progress {
    pub(super) fn running(&self) -> bool {
        self.finished.is_none()
    }
}

impl Watch {
    /// Forgets matrices that finished more than a minute ago.
    pub(super) fn prune(&mut self, now: Instant) {
        self.progress.retain(|_, p| {
            p.finished
                .is_none_or(|at| now.saturating_duration_since(at) < PROGRESS_LINGER)
        });
    }
}

impl Fleet {
    /// `run_matrix` progress by target: matrices that are running, and those
    /// that finished within the last minute.
    pub fn matrix_status(&self) -> Value {
        let mut watch = self.watch();
        watch.prune(Instant::now());
        json!({"targets": watch.progress, "now_ms": crate::studio::now_ms()})
    }
}

/// Publishes one target's progress while its matrix holds the runner lock.
/// Each update holds the watch lock briefly, never while a step runs.
pub(super) struct Tracker<'a> {
    watch: &'a Mutex<Watch>,
    target: &'a str,
    run_id: u64,
}

impl<'a> Tracker<'a> {
    #[cfg(test)]
    pub(super) fn start(
        watch: &'a Mutex<Watch>,
        target: &'a str,
        run_id: u64,
        total: usize,
    ) -> Self {
        Self::begin(watch, target, run_id, None, total)
    }

    pub(super) fn begin(
        watch: &'a Mutex<Watch>,
        target: &'a str,
        run_id: u64,
        request: Option<&str>,
        total: usize,
    ) -> Self {
        let now = crate::studio::now_ms();
        let mut w = lock_watch(watch);
        w.prune(Instant::now());
        if !w.progress.contains_key(target) && w.progress.len() >= MAX_TARGETS {
            // Finished matrices go first, then the oldest.
            let oldest = w
                .progress
                .iter()
                .min_by_key(|(_, p)| (p.running(), p.started_ms))
                .map(|(name, _)| name.clone());
            if let Some(oldest) = oldest {
                w.progress.remove(&oldest);
            }
        }
        let progress = Progress {
            run_id,
            request: request.map(str::to_owned),
            state: "running",
            phase: "step",
            step: 0,
            index: 0,
            total,
            tool: String::new(),
            label: String::new(),
            started_ms: now,
            step_started_ms: now,
            completed: Vec::new(),
            finished_ms: None,
            finished: None,
        };
        w.progress.insert(target.to_owned(), progress);
        Self {
            watch,
            target,
            run_id,
        }
    }

    fn update(&self, change: impl FnOnce(&mut Progress)) {
        let mut w = lock_watch(self.watch);
        if let Some(progress) = w.progress.get_mut(self.target) {
            if progress.run_id == self.run_id {
                change(progress);
            }
        }
    }

    pub(super) fn step(&self, step: usize, index: usize, tool: &str, args: &Value) {
        let label = crate::studio::step_label(tool, args);
        self.update(|p| {
            p.phase = "step";
            (p.step, p.index) = (step, index);
            p.tool = tool.to_owned();
            p.label = label;
            p.step_started_ms = crate::studio::now_ms();
        });
    }

    pub(super) fn step_done(&self, ok: bool, duration: Duration) {
        self.update(|p| {
            if p.completed.len() >= PROGRESS_STEPS {
                p.completed.remove(0);
            }
            p.completed.push(StepDone {
                step: p.step,
                index: p.index,
                ok,
                duration_ms: millis(duration),
            });
        });
    }

    pub(super) fn phase(&self, phase: &'static str) {
        self.update(|p| {
            p.phase = phase;
            p.step_started_ms = crate::studio::now_ms();
        });
    }

    /// Ends the run once. Later calls change nothing.
    pub(super) fn finish(&self, ok: bool) {
        self.update(|p| {
            if p.finished.is_none() {
                p.state = if ok { "passed" } else { "failed" };
                p.phase = "done";
                p.finished_ms = Some(crate::studio::now_ms());
                p.finished = Some(Instant::now());
            }
        });
    }
}

impl Drop for Tracker<'_> {
    /// A matrix thread that panics must not leave its target running forever.
    fn drop(&mut self) {
        self.finish(false);
    }
}
