//! Temporary workers in a device group use the same validated matrix steps, evidence,
//! progress feed, device claims and Studio control gate as live sessions.
mod admission;
mod density;
mod device;
mod group;
mod lease;
mod shared;
#[cfg(test)]
mod tests;

use super::{workers, Capabilities, MatrixExecution, Tracker};
use crate::{
    actions::{Reply, Runner},
    fleet::{batch_result, context, devices, Access, Slot},
    host, tool_error,
};
use admission::{Admission, Permit};
use anyhow::{ensure, Result};
use density::Density;
use device::{Device, Prepared};
use lease::Lease;
use serde_json::{json, Value};
use std::{
    collections::BTreeMap,
    sync::Arc,
    time::{Duration, Instant},
};

#[derive(serde::Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub(super) struct Farm {
    /// One recipe per target. Android copies discard writes. x86Sim stops
    /// after the job and keeps its app and data changes.
    devices: BTreeMap<String, Device>,
    /// Leave this much physical memory and Windows commit free. Defaults to 768 MiB.
    #[schemars(range(min = 0, max = 1048576))]
    reserve_mib: Option<u64>,
    /// For keep_running only. Wait for RAM or x86Sim host load between
    /// boots. Defaults to 4000 ms per group. Zero disables it.
    #[schemars(range(min = 0, max = 60000))]
    pressure_wait_ms: Option<u64>,
    /// Windows live groups only. Try one trim per restored compact Android 11
    /// or 15 AOSP ATD from one template. x86Sim profiles in the same group
    /// retain their own budgets. Every device keeps its full commit allowance.
    /// Use only for small, tested workloads.
    #[serde(default)]
    trim_after_boot: bool,
    /// Linux only. For at least three live copies of one compact Android 11
    /// or 15 AOSP ATD, use half of verified snapshot savings at most. The
    /// plan stays conservative. This does not enable emulator features.
    #[serde(default)]
    budget_shared_ram: bool,
    /// Validate recipes and report memory estimates without booting any device.
    #[serde(default)]
    pub(super) plan_only: bool,
    /// With steps=[], start a live group in order, keep successful sessions
    /// awake for interactive use, and leave all existing sessions untouched.
    /// On partial failure, farm.retry_targets may list names for a fresh
    /// start with just those recipes. No retry is performed automatically.
    #[serde(default)]
    pub(super) keep_running: bool,
    /// For keep_running only. Pause a device after this many seconds without a
    /// call, also while the rest of the group starts. Its next call resumes it.
    /// Apps do not run or receive anything while paused. Omit or use 0 to keep
    /// the group awake.
    #[schemars(range(min = 0, max = 86400))]
    idle_pause_secs: Option<u32>,
}

const MAX_IDLE_PAUSE_SECS: u32 = 24 * 60 * 60;

impl Farm {
    pub(super) fn run(&self, run: MatrixExecution<'_>) -> Result<Reply> {
        if self.keep_running
            && (!run.matrix.steps.is_empty()
                || run.matrix.evidence.is_some()
                || run.matrix.snapshot.is_some()
                || run.matrix.width() != 1)
        {
            return Err(tool_error::invalid("keep_running starts a live group. Use steps=[], parallelism=1 and omit evidence and snapshot"));
        }
        if self.trim_after_boot && !self.keep_running {
            return Err(tool_error::invalid("trim_after_boot requires keep_running"));
        }
        if self.budget_shared_ram && (!self.keep_running || self.trim_after_boot) {
            return Err(tool_error::invalid(
                "budget_shared_ram requires keep_running without trim_after_boot",
            ));
        }
        let reserve = self.reserve_mib.unwrap_or(768);
        if reserve > 1_048_576 {
            return Err(tool_error::invalid("reserve_mib must be 0..1048576"));
        }
        let pressure_wait =
            self.pressure_wait_ms
                .unwrap_or(if self.keep_running { 4000 } else { 0 });
        if pressure_wait > 60_000 || (!self.keep_running && self.pressure_wait_ms.is_some()) {
            return Err(tool_error::invalid(
                "pressure_wait_ms requires keep_running and must be 0..60000",
            ));
        }
        if self
            .idle_pause_secs
            .is_some_and(|secs| !self.keep_running || secs > MAX_IDLE_PAUSE_SECS)
        {
            return Err(tool_error::invalid(
                "idle_pause_secs requires keep_running and must be 0..86400",
            ));
        }
        let idle_pause = self
            .idle_pause_secs
            .filter(|&secs| secs > 0)
            .map(|secs| Duration::from_secs(secs.into()));
        let jobs = device::prepare(&self.devices, &run)
            .map_err(|e| tool_error::invalid(format!("{e:#}")))?;
        let names = &run.matrix.targets;
        let width = run.matrix.width().min(names.len());
        let memory = host::memory();
        let density = self
            .trim_after_boot
            .then(|| Density::prepare(&jobs, &memory, reserve))
            .transpose()
            .map_err(|e| tool_error::invalid(format!("{e:#}")))?;
        let free = memory.headroom_mib();
        let shared_budget = self
            .budget_shared_ram
            .then(|| shared::SharedBudget::prepare(&jobs, free, reserve))
            .transpose()
            .map_err(|e| tool_error::invalid(format!("{e:#}")))?;
        let lease = Lease::acquire(run.fleet, names, self.plan_only)?;
        let mut summary = json!({
            "plan_only": self.plan_only, "keep_running": self.keep_running, "parallelism": width,
            "reserve_mib": reserve, "available_mib": free,
        });
        if self.keep_running {
            summary["pressure_wait_ms"] = json!(pressure_wait);
        }
        if let Some(delay) = idle_pause {
            summary["idle_pause_secs"] = json!(delay.as_secs());
        }
        if shared_budget.is_some() {
            summary["budget_shared_ram"] = json!(true);
        }
        if let Some(policy) = density {
            summary["trim_after_boot"] = json!(true);
            summary["commit_available_mib"] = json!(policy.commit_available_mib);
            summary["commit_per_copy_mib"] = json!(policy.commit_per_copy_mib);
        }
        let Some(mut lease) = lease else {
            let rows = group::preview(names, &jobs, free, reserve, self.keep_running, density);
            let mut result = batch_result(rows);
            result["farm"] = summary;
            return Ok(result.into());
        };

        let admission = Admission::new(reserve, free)
            .with_commit_limit(density.map(|d| d.commit_budget_mib))
            .with_pressure_wait(pressure_wait);
        let trackers: Vec<_> = names
            .iter()
            .map(|name| {
                let tracker = run.tracker(name);
                tracker.phase("queued");
                tracker
            })
            .collect();
        let start = Instant::now();
        let rows = workers::ordered(names.len(), width, |i| {
            let name = &names[i];
            let tracker = &trackers[i];
            let device = &jobs[i];
            // Live starts are serial. Keep a strong reference through this boot
            // so that the session we budgeted for cannot expire while waiting.
            let shared = (self.keep_running
                && device.has_incremental_cost()
                && admission.kept_low_ram_profile())
            .then(crate::x86sim::limits::shared_session)
            .flatten();
            let estimate = device.estimate(shared.is_some());
            let allowance = shared_budget
                .as_ref()
                .and_then(|budget| budget.allowance(run.fleet, &names[..i], admission.kept()));
            let permit = match allowance {
                Some(mib) => admission.enter_shared(estimate, mib, || headroom(density)),
                None => admission.enter(estimate, || headroom(density)),
            };
            let mut row = match permit {
                Ok(permit) => {
                    let job = Job {
                        run: &run,
                        name,
                        device,
                        position: i + 1,
                        keep_running: self.keep_running,
                        idle_pause,
                        density,
                        tracker,
                    };
                    job.execute(&lease.slots[name], permit)
                }
                Err((code, message)) => failed(name, "admission", code, &message),
            };
            if let Some(mib) = allowance {
                row["shared_allowance_mib"] = json!(mib);
            }
            row["engine"] = json!(device.engine());
            row["estimated_mib"] = json!(estimate);
            if row["retained_mib"].is_null() {
                row["retained_mib"] = json!(device.retained_mib(estimate, None));
            }
            tracker.finish(row["ok"] == true);
            row
        });
        if self.keep_running {
            for (name, row) in names.iter().zip(&rows) {
                if row["ok"] == true {
                    lease.publish(name, idle_pause.is_none());
                }
            }
            let (holds, waited, load) = admission.pressure();
            summary["pressure_holds"] = json!(holds);
            summary["pressure_waited_ms"] = json!(waited);
            if load > 0 {
                summary["x86sim_load_waited_ms"] = json!(load);
            }
            summary["started"] = json!(admission.kept());
            let retry = group::retry_targets(&rows);
            if !retry.is_empty() {
                summary["retry_targets"] = json!(retry);
            }
            if density.is_some() {
                summary["trimmed"] = json!(rows
                    .iter()
                    .filter(|row| row["trimmed_after_boot"] == true)
                    .count());
            }
        }
        summary["peak_active"] = json!(admission.peak());
        summary["duration_ms"] = json!(start.elapsed().as_millis());
        let mut result = batch_result(rows);
        result["farm"] = summary;
        drop(trackers);
        run.report.finish(&mut result);
        Ok(result.into())
    }
}

fn headroom(density: Option<Density>) -> Option<u64> {
    let memory = host::memory();
    if density.is_some() {
        memory.checked_commit_mib()?;
    }
    memory.headroom_mib()
}

fn failed(name: &str, phase: &str, code: &str, message: &str) -> Value {
    json!({"target":name,"ok":false,"completed":0,"phase":phase,"code":code,"error":message})
}

struct Job<'a> {
    run: &'a MatrixExecution<'a>,
    name: &'a str,
    position: usize,
    keep_running: bool,
    idle_pause: Option<Duration>,
    density: Option<Density>,
    device: &'a Prepared<'a>,
    tracker: &'a Tracker<'a>,
}

impl Job<'_> {
    fn check(&self) -> Result<()> {
        self.run.fleet.check_running()?;
        if let Some(gate) = self.run.gate {
            ensure!(
                gate(self.name, false)? == Access::Act,
                "a device in the group is under manual control"
            );
        }
        Ok(())
    }

    fn boot(&self, runner: &mut Runner, permit: &mut Permit<'_>) -> Result<()> {
        let fleet = self.run.fleet;
        self.check()?;
        fleet.watch().begin_session(self.name);
        let reply = context::reserving(fleet, self.name, || {
            self.device.boot(runner, |timeout| {
                self.check()?;
                let waited = permit
                    .wait_for_load(timeout, std::thread::sleep, || headroom(self.density))
                    .map_err(|(code, why)| tool_error::preflight(code, why))?;
                self.check()?;
                Ok(waited)
            })
        })?;
        fleet.register(self.name, devices::started_devices(runner, &[], &reply))?;
        if let Some(session) = fleet.watch().sessions.get_mut(self.name) {
            session.profile = Arc::new(runner.profile_source());
        }
        self.check()
    }

    fn execute(&self, slot: &Slot, mut permit: Permit<'_>) -> Value {
        self.tracker.phase("boot");
        let mut runner = slot.lock().unwrap();
        let started = Instant::now();
        let trim_policy = self.device.trim_policy(self.density);
        let mut trimmed = false;
        let ready = self.boot(&mut runner, &mut permit).and_then(|()| {
            if self.keep_running {
                permit
                    .check_live(|| headroom(self.density), std::thread::sleep)
                    .map_err(|why| tool_error::preflight("FARM_LOW_MEMORY", why))?;
                self.check()?;
                if let Some(policy) = trim_policy {
                    trimmed = runner.trim_restored_copy(policy.ram_mib);
                    self.check()?;
                }
            }
            Ok(())
        });
        let boot_ms = started.elapsed().as_millis();
        let mut row = match ready {
            Ok(()) if self.keep_running => {
                let retained = self
                    .device
                    .retained_mib(permit.startup_mib(), trim_policy.filter(|_| trimmed));
                permit.keep(retained, self.device.low_ram_profile());
                if let Some(delay) = self.idle_pause {
                    // The idle window starts now, not when the group did.
                    runner.touch();
                    if let Some(session) = self.run.fleet.watch().sessions.get_mut(self.name) {
                        session.idle_pause = Some(delay);
                    }
                }
                let mut row = json!({
                    "target": self.name, "ok": true,
                    "session": self.run.fleet.session_id(self.name), "boot_ms": boot_ms,
                    "kept_awake": self.idle_pause.is_none(), "retained_mib": retained
                });
                if trim_policy.is_some() {
                    row["trimmed_after_boot"] = json!(trimmed);
                }
                return row;
            }
            Ok(()) => {
                permit.ready();
                self.run
                    .steps(self.position, self.name, &mut runner, self.tracker)
            }
            Err(error) => failed(
                self.name,
                "boot",
                tool_error::code(&error).unwrap_or("FARM_BOOT_FAILED"),
                &format!("{error:#}"),
            ),
        };
        row["boot_ms"] = json!(boot_ms);
        self.tracker.phase("stopping");
        let closing = Instant::now();
        if let Err(error) = runner.close() {
            permit.stop_failed();
            row["ok"] = json!(false);
            row["stop_error"] = json!(format!("{error:#}"));
            if row["error"].is_null() {
                row["error"] = row["stop_error"].clone();
                row["code"] = json!("FARM_STOP_FAILED");
                row["phase"] = json!("stopping");
            }
        }
        // Drop a failed Android shutdown's owned child before releasing RAM
        // or the device claim. Never hand a partially closed guest to a peer.
        *runner = Runner::default();
        self.run.fleet.watch().end_session(self.name);
        row["stop_ms"] = json!(closing.elapsed().as_millis());
        row
    }
}
