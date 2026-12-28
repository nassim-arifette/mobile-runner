//! Host cost of a running device. A source lives exactly as long as its
//! session. Sampling never needs the runner lock or sends a device action.

#[cfg(target_os = "linux")]
mod linux;
#[cfg(windows)]
mod windows;
#[cfg(windows)]
pub(crate) use windows::snapshot::mapped_owner;
mod x86sim;

use serde::Serialize;
use std::{
    sync::Mutex,
    time::{Duration, Instant},
};

const MIN_INTERVAL: Duration = Duration::from_secs(1);

pub(crate) enum Source {
    Pending,
    Unavailable,
    Process(Box<Process>),
    Phone { name: String, since: Instant },
}

impl Source {
    pub(crate) fn process(pid: Option<u32>) -> Self {
        match pid {
            Some(pid) => Self::Process(Box::new(Process {
                pid,
                #[cfg(any(windows, target_os = "linux"))]
                snapshot: None,
                last: Mutex::default(),
            })),
            None => Self::Unavailable,
        }
    }

    #[cfg(any(windows, target_os = "linux"))]
    pub(crate) fn with_snapshot(
        mut self,
        image: Option<&std::path::Path>,
        child: Option<&crate::proc::OwnedChild>,
    ) -> Self {
        if let (Self::Process(process), Some(image), Some(child)) = (&mut self, image, child) {
            process.snapshot = Snapshot::from_guest(image, child);
        }
        self
    }

    pub(crate) fn phone(name: String) -> Self {
        Self::Phone {
            name,
            since: Instant::now(),
        }
    }
}

#[derive(Default)]
pub(crate) struct Profiler {
    phones: x86sim::Phones,
}

impl Profiler {
    /// Only explicit group measurements request the per-process split for
    /// x86Sim. Regular performance polling keeps using the launcher sample.
    pub(crate) fn selected<'a>(&self, sources: impl Iterator<Item = &'a Source>) -> Vec<Reading> {
        let sources: Vec<_> = sources.collect();
        let mut readings = Vec::with_capacity(sources.len());
        #[cfg(windows)]
        let mut batch = windows::Batch::default();
        #[cfg(windows)]
        let mut sample = |pid| batch.measure(pid);
        #[cfg(not(windows))]
        let mut sample = measure;
        readings.extend(sources.iter().map(|source| match source {
            // Fill all phones together. A concurrent reader leaves the whole set busy.
            Source::Phone { .. } => Reading::empty("busy"),
            _ => self.read_with(source, &mut sample),
        }));
        #[cfg(windows)]
        batch.complete(&sources, &mut readings);
        #[cfg(target_os = "linux")]
        linux::snapshot::complete(&sources, &mut readings);
        self.phones.selected(&sources, &mut readings);
        readings
    }

    /// Called only on a bounded background worker. Contending clients skip
    /// a tick instead of queuing more measurements behind a slow device.
    pub(crate) fn read(&self, source: &Source) -> Reading {
        self.read_with(source, &mut measure)
    }

    fn read_with(
        &self,
        source: &Source,
        sample: &mut impl FnMut(u32) -> Option<ProcessSample>,
    ) -> Reading {
        match source {
            Source::Pending => Reading::empty("pending"),
            Source::Unavailable => Reading::empty("unavailable"),
            Source::Process(p) => p.read(sample),
            Source::Phone { name, since } => self.phones.read(name, *since),
        }
    }
}

/// Resident pages in the sampled process tree. "shared" is counted in full
/// in each process, while "proportional" divides a page among its users.
#[derive(Clone, Copy, Default, Serialize)]
struct Resident {
    private_mib: f64,
    shared_mib: f64,
    proportional_mib: f64,
}

impl std::ops::Add for Resident {
    type Output = Self;

    fn add(self, rhs: Self) -> Self {
        Self {
            private_mib: self.private_mib + rhs.private_mib,
            shared_mib: self.shared_mib + rhs.shared_mib,
            proportional_mib: self.proportional_mib + rhs.proportional_mib,
        }
    }
}

/// Optional counters outside the resident split. Linux KSM counts all
/// mappings. Swap PSS and Windows private commit are separate costs.
#[derive(Clone, Copy, Default, Serialize)]
struct PageMetrics {
    #[serde(skip_serializing_if = "Option::is_none")]
    private_commit_mib: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    ksm_mapped_mib: Option<f64>,
    // Process-wide eligibility is separate from pages already merged. A
    // process can also opt in individual regions without the global flag.
    #[serde(skip_serializing_if = "Option::is_none")]
    ksm_merge_any_processes: Option<usize>,
    #[serde(skip_serializing_if = "Option::is_none")]
    swap_pss_mib: Option<f64>,
}

#[cfg(any(windows, target_os = "linux"))]
impl PageMetrics {
    fn from_kib(
        ksm: Option<u64>,
        swap_pss: Option<u64>,
        ksm_merge_any_processes: Option<usize>,
    ) -> Self {
        Self {
            private_commit_mib: None,
            ksm_mapped_mib: ksm.map(|n| n as f64 / 1024.),
            ksm_merge_any_processes,
            swap_pss_mib: swap_pss.map(|n| n as f64 / 1024.),
        }
    }
}

/// A group comparison always covers every selected phone. Keep its process
/// scope explicit so a client cannot sum or confuse two different readings.
#[cfg(any(windows, target_os = "linux"))]
#[derive(Clone, Copy, Debug, PartialEq, Serialize)]
enum Translation {
    #[serde(rename = "translated_overlap_mib")]
    WholeGuest(f64),
    #[serde(rename = "springboard_overlap_mib")]
    SpringBoard(f64),
}

#[derive(Clone, Serialize)]
pub(crate) struct Reading {
    state: &'static str,
    sampled_at_ms: Option<u64>,
    cpu_pct: Option<f64>,
    memory_mib: Option<f64>,
    memory_kind: Option<&'static str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    resident: Option<Resident>,
    #[serde(flatten)]
    pages: PageMetrics,
    // Same intersection on each selected row. Never cached or summed.
    #[cfg(any(windows, target_os = "linux"))]
    #[serde(skip_serializing_if = "Option::is_none")]
    snapshot_overlap_mib: Option<f64>,
    #[cfg(any(windows, target_os = "linux"))]
    #[serde(flatten, skip_serializing_if = "Option::is_none")]
    translation: Option<Translation>,
    gpu_helper_mib: Option<f64>,
    gpu_shared_by: Option<usize>,
    #[serde(skip_serializing_if = "Option::is_none")]
    gpu_buffers: Option<&'static str>,
    processes: Option<usize>,
}

impl Reading {
    /// Proportional RAM and the common file offsets for an explicit group
    /// request. A swapped or incomplete guest cannot support admission.
    pub(crate) fn shared_snapshot_cost(&self) -> Option<(f64, f64)> {
        #[cfg(target_os = "linux")]
        if self.state == "ready"
            && self.memory_kind == Some("pss")
            && self.pages.swap_pss_mib == Some(0.)
        {
            return Some((self.resident?.proportional_mib, self.snapshot_overlap_mib?));
        }
        None
    }

    pub(crate) fn empty(state: &'static str) -> Self {
        Self {
            state,
            sampled_at_ms: None,
            cpu_pct: None,
            memory_mib: None,
            memory_kind: None,
            resident: None,
            pages: PageMetrics::default(),
            #[cfg(any(windows, target_os = "linux"))]
            snapshot_overlap_mib: None,
            #[cfg(any(windows, target_os = "linux"))]
            translation: None,
            gpu_helper_mib: None,
            gpu_shared_by: None,
            gpu_buffers: None,
            processes: None,
        }
    }
}

#[cfg(target_os = "linux")]
use linux::{measure, snapshot::Snapshot};
#[cfg(windows)]
use windows::{measure, Snapshot};
#[cfg(not(any(windows, target_os = "linux")))]
fn measure(_: u32) -> Option<ProcessSample> {
    None
}

struct ProcessSample {
    identity: u64,
    cpu_seconds: f64,
    memory_mib: f64,
    memory_kind: &'static str,
    resident: Option<Resident>,
    pages: PageMetrics,
    processes: usize,
}

pub(crate) struct Process {
    pid: u32,
    #[cfg(any(windows, target_os = "linux"))]
    snapshot: Option<Snapshot>,
    last: Mutex<Option<Point>>,
}

struct Point {
    time: Instant,
    sample: Option<ProcessSample>,
    reading: Reading,
}

impl Process {
    fn read(&self, sample: impl FnOnce(u32) -> Option<ProcessSample>) -> Reading {
        let Ok(mut last) = self.last.try_lock() else {
            return Reading::empty("busy");
        };
        if let Some(point) = last.as_ref().filter(|p| p.time.elapsed() < MIN_INTERVAL) {
            return point.reading.clone();
        }
        let sample = sample(self.pid);
        let time = Instant::now();
        let reading = match &sample {
            None => Reading::empty("unavailable"),
            Some(current) => Reading {
                sampled_at_ms: Some(crate::studio::now_ms()),
                cpu_pct: last.as_ref().and_then(|prev| {
                    cpu_percent(
                        prev.sample.as_ref()?,
                        current,
                        time.duration_since(prev.time),
                    )
                }),
                memory_mib: Some(current.memory_mib),
                memory_kind: Some(current.memory_kind),
                resident: current.resident,
                pages: current.pages,
                processes: Some(current.processes),
                ..Reading::empty("ready")
            },
        };
        *last = Some(Point {
            time,
            sample,
            reading: reading.clone(),
        });
        reading
    }
}

// One saturated core is 100%. Drop the baseline after an idle gap, a process
// replacement or a reset. A missing CPU value is different from idle.
fn cpu_percent(prev: &ProcessSample, current: &ProcessSample, elapsed: Duration) -> Option<f64> {
    let delta = current.cpu_seconds - prev.cpu_seconds;
    if prev.identity != current.identity
        || delta < 0.0
        || elapsed.is_zero()
        || elapsed > Duration::from_secs(10)
    {
        return None;
    }
    Some((1000. * delta / elapsed.as_secs_f64()).round() / 10.)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[cfg(target_os = "linux")]
    #[test]
    fn only_a_complete_unswapped_snapshot_can_support_a_budget() {
        let mut r = Reading::empty("ready");
        r.resident = Some(Resident {
            proportional_mib: 600.,
            ..Resident::default()
        });
        r.memory_kind = Some("pss");
        r.snapshot_overlap_mib = Some(125.);
        assert_eq!(r.shared_snapshot_cost(), None);
        r.pages.swap_pss_mib = Some(0.125);
        assert_eq!(r.shared_snapshot_cost(), None);
        r.pages.swap_pss_mib = Some(0.);
        assert_eq!(r.shared_snapshot_cost(), Some((600., 125.)));
        r.state = "busy";
        assert_eq!(r.shared_snapshot_cost(), None);
        r.state = "ready";
        r.snapshot_overlap_mib = None;
        assert_eq!(r.shared_snapshot_cost(), None);
    }

    fn sample(cpu_seconds: f64) -> ProcessSample {
        ProcessSample {
            identity: 55,
            cpu_seconds,
            memory_mib: 23.5,
            memory_kind: "pss",
            resident: None,
            pages: PageMetrics::default(),
            processes: 1,
        }
    }
    #[test]
    fn cpu_has_a_baseline_and_one_core_can_be_exceeded() {
        let two = Duration::from_secs(2);
        assert_eq!(cpu_percent(&sample(1.), &sample(4.), two), Some(150.));
        assert_eq!(cpu_percent(&sample(2.), &sample(2.), two), Some(0.));
        assert_eq!(cpu_percent(&sample(4.), &sample(3.), two), None);
        assert_eq!(
            cpu_percent(&sample(2.), &sample(4.), Duration::from_secs(15)),
            None
        );
        let replaced = ProcessSample {
            identity: 9,
            ..sample(4.)
        };
        assert_eq!(cpu_percent(&sample(1.), &replaced, two), None);
    }
    #[test]
    fn parallel_panels_do_not_queue_and_reuse_the_last_sample() {
        let Source::Process(process) = Source::process(Some(9)) else {
            unreachable!()
        };
        let r = process.read(|pid| {
            assert_eq!(pid, 9);
            assert_eq!(process.read(|_| unreachable!()).state, "busy");
            Some(sample(1.))
        });
        assert!(r.cpu_pct.is_none());
        assert_eq!(r.memory_mib, Some(23.5));
        assert_eq!(
            process.read(|_| unreachable!()).sampled_at_ms,
            r.sampled_at_ms
        );
    }
}
