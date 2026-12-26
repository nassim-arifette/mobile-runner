//! Host counters for one managed emulator or VM and its live descendants.
//! Working sets include shared pages, so the sum is not a private-memory total.

mod sharing;
pub(super) mod snapshot;
use super::{ProcessSample, Resident};
pub(super) use snapshot::Snapshot;
use std::{
    cell::OnceCell,
    collections::BTreeMap,
    hash::{DefaultHasher, Hash, Hasher},
    mem::size_of,
    os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle},
};
use windows_sys::Win32::{
    Foundation::{GetLastError, ERROR_NO_MORE_FILES, FILETIME, INVALID_HANDLE_VALUE, WAIT_TIMEOUT},
    System::{
        Diagnostics::ToolHelp::{
            CreateToolhelp32Snapshot, Process32FirstW, Process32NextW, PROCESSENTRY32W,
            TH32CS_SNAPPROCESS,
        },
        ProcessStatus::{K32GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS_EX},
        SystemInformation::GetSystemTimeAsFileTime,
        Threading::{
            GetProcessTimes, OpenProcess, WaitForSingleObject, PROCESS_QUERY_INFORMATION,
            PROCESS_QUERY_LIMITED_INFORMATION, PROCESS_SYNCHRONIZE, PROCESS_VM_READ,
        },
    },
};

type Children = BTreeMap<u32, Vec<u32>>;

/// Keep only parent-child edges. Never open handles for unrelated processes.
fn children() -> Option<Children> {
    // SAFETY: TH32CS_SNAPPROCESS ignores the second argument.
    let raw = unsafe { CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) };
    if raw == INVALID_HANDLE_VALUE {
        return None;
    }
    // SAFETY: the snapshot is a new, owned handle closed by CloseHandle.
    let snapshot = unsafe { OwnedHandle::from_raw_handle(raw) };
    let mut entry = PROCESSENTRY32W {
        dwSize: size_of::<PROCESSENTRY32W>() as u32,
        ..Default::default()
    };
    let mut children = Children::new();
    // SAFETY: the snapshot stays open and entry is a sized, writable buffer.
    unsafe {
        let mut ok = Process32FirstW(snapshot.as_raw_handle(), &mut entry);
        while ok != 0 {
            children
                .entry(entry.th32ParentProcessID)
                .or_default()
                .push(entry.th32ProcessID);
            ok = Process32NextW(snapshot.as_raw_handle(), &mut entry);
        }
        (GetLastError() == ERROR_NO_MORE_FILES).then_some(children)
    }
}

fn ticks(t: FILETIME) -> u64 {
    (u64::from(t.dwHighDateTime) << 32) | u64::from(t.dwLowDateTime)
}

struct Counters {
    created: u64,
    cpu_ticks: u64,
    working_set: usize,
    private_commit: usize,
    resident: Option<Resident>,
}

fn counters(pid: u32, scratch: &mut Vec<usize>) -> Option<Counters> {
    let rights = PROCESS_QUERY_LIMITED_INFORMATION | PROCESS_SYNCHRONIZE;
    // QueryWorkingSet requires VM_READ, even for page flags alone. Retain
    // the original counters on systems that only grant limited access.
    // SAFETY: read-only access to the runner's process and its descendants.
    let raw = unsafe {
        OpenProcess(
            PROCESS_QUERY_INFORMATION | PROCESS_VM_READ | PROCESS_SYNCHRONIZE,
            0,
            pid,
        )
    };
    let extended = !raw.is_null();
    let raw = if extended {
        raw
    } else {
        // SAFETY: fallback requests limited counters and a liveness check.
        unsafe { OpenProcess(rights, 0, pid) }
    };
    if raw.is_null() {
        return None;
    }
    // SAFETY: OpenProcess returned a new process handle owned by this scope.
    let process = unsafe { OwnedHandle::from_raw_handle(raw) };
    let h = process.as_raw_handle();
    let mut created = FILETIME::default();
    let mut exited = FILETIME::default();
    let mut kernel = FILETIME::default();
    let mut user = FILETIME::default();
    let mut mem = PROCESS_MEMORY_COUNTERS_EX::default();
    let size = size_of::<PROCESS_MEMORY_COUNTERS_EX>() as u32;
    // SAFETY: h remains open. K32GetProcessMemoryInfo accepts the extended
    // layout via the common prefix pointer and the size of the full buffer.
    unsafe {
        if GetProcessTimes(h, &mut created, &mut exited, &mut kernel, &mut user) == 0
            || K32GetProcessMemoryInfo(h, std::ptr::addr_of_mut!(mem).cast(), size) == 0
            || WaitForSingleObject(h, 0) != WAIT_TIMEOUT
        {
            return None;
        }
    }
    Some(Counters {
        created: ticks(created),
        cpu_ticks: ticks(kernel).checked_add(ticks(user))?,
        working_set: mem.WorkingSetSize,
        private_commit: mem.PrivateUsage,
        resident: if extended {
            sharing::measure(h, mem.WorkingSetSize, scratch)
        } else {
            None
        },
    })
}

/// Use one process tree and one creation cutoff for a whole selection.
/// A batch lives for one call. Cached samples and non-process devices do
/// not need to enumerate any processes.
#[derive(Default)]
pub(super) struct Batch {
    tree: OnceCell<Option<(Children, u64)>>,
    scratch: Vec<usize>,
}

impl Batch {
    pub(super) fn measure(&mut self, pid: u32) -> Option<ProcessSample> {
        if pid == 0 {
            return None;
        }
        let (tree, before) = self
            .tree
            .get_or_init(|| {
                let mut cutoff = FILETIME::default();
                // SAFETY: cutoff points to writable FILETIME storage.
                unsafe { GetSystemTimeAsFileTime(&mut cutoff) };
                Some((children()?, ticks(cutoff)))
            })
            .as_ref()?;
        collect(pid, tree, *before, |id| counters(id, &mut self.scratch))
    }

    pub(super) fn complete(self, sources: &[&super::Source], readings: &mut [super::Reading]) {
        snapshot::complete(sources, readings, self.scratch);
    }
}

pub(super) fn measure(pid: u32) -> Option<ProcessSample> {
    Batch::default().measure(pid)
}

fn collect(
    root: u32,
    children: &Children,
    before: u64,
    mut read: impl FnMut(u32) -> Option<Counters>,
) -> Option<ProcessSample> {
    let mut pending = vec![(root, 0)];
    let mut members = BTreeMap::new();
    let mut cpu_ticks = 0u64;
    let mut bytes = 0u64;
    let mut commit = 0u64;
    let mut resident = Some(Resident::default());
    while let Some((pid, parent_created)) = pending.pop() {
        if members.contains_key(&pid) {
            continue;
        }
        let Some(p) = read(pid) else { continue };
        // A reused PID can leave a stale parent link, or be reassigned between
        // taking the snapshot and opening the process.
        if p.created < parent_created || p.created > before {
            continue;
        }
        members.insert(pid, p.created);
        cpu_ticks = cpu_ticks.checked_add(p.cpu_ticks)?;
        bytes = bytes.checked_add(p.working_set as u64)?;
        commit = commit.checked_add(p.private_commit as u64)?;
        resident = resident.zip(p.resident).map(|(sum, part)| sum + part);
        if let Some(ids) = children.get(&pid) {
            pending.extend(ids.iter().map(|&id| (id, p.created)));
        }
    }
    if members.is_empty() {
        return None;
    }
    // CPU is cumulative. A new helper or an exited child changes the baseline.
    let mut identity = DefaultHasher::new();
    members.hash(&mut identity);
    Some(ProcessSample {
        identity: identity.finish(),
        cpu_seconds: cpu_ticks as f64 / 10_000_000.0,
        memory_mib: bytes as f64 / 1_048_576.0,
        memory_kind: "working_set",
        resident,
        pages: super::PageMetrics {
            private_commit_mib: Some(commit as f64 / 1_048_576.0),
            ..Default::default()
        },
        processes: members.len(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample(created: u64) -> Counters {
        Counters {
            created,
            cpu_ticks: 5_000_000,
            working_set: 1 << 20,
            private_commit: 2 << 20,
            resident: Some(Resident {
                private_mib: 0.75,
                shared_mib: 0.25,
                proportional_mib: 0.875,
            }),
        }
    }

    #[test]
    fn a_sample_batch_uses_one_cutoff_and_does_not_cache_between_requests() {
        let mut batch = Batch::default();
        assert!(batch.measure(0).is_none());
        assert!(batch.tree.get().is_none());
        let pid = std::process::id();
        assert!(batch.measure(pid).is_some());
        let first = batch.tree.get().unwrap().as_ref().unwrap().1;
        assert!(batch.measure(pid).is_some());
        assert_eq!(batch.tree.get().unwrap().as_ref().unwrap().1, first);
        assert!(Batch::default().tree.get().is_none());
    }

    #[test]
    fn reads_current_process_with_limited_rights() {
        let current = counters(std::process::id(), &mut Vec::new()).unwrap();
        assert!(current.created > 0);
        assert!(current.working_set > 0);
        assert!(current.private_commit > 0);
        assert!(measure(0).is_none());
    }

    #[test]
    fn counts_only_live_members_below_the_launcher() {
        let tree = Children::from([
            (1, vec![2, 4, 5, 6]),
            (2, vec![3]),
            (4, vec![7]),
            (8, vec![9]),
        ]);
        let result = collect(1, &tree, 50, |pid| match pid {
            1..=3 => Some(sample(pid as u64 + 10)),
            4 => Some(sample(5)),  // Older than the launcher.
            5 => Some(sample(51)), // Started after the snapshot.
            6 => None,             // Exited.
            _ => panic!("opened a process outside the live tree"),
        })
        .unwrap();
        assert_eq!(result.processes, 3);
        assert_eq!(result.memory_mib, 3.0);
        assert_eq!(result.pages.private_commit_mib, Some(6.));
        let resident = result.resident.unwrap();
        assert_eq!(resident.private_mib, 2.25);
        assert_eq!(resident.shared_mib, 0.75);
        assert_eq!(resident.proportional_mib, 2.625);
        assert_eq!(result.cpu_seconds, 1.5);
        assert!(collect(1, &tree, 50, |_| None).is_none());
    }

    #[test]
    fn replacing_a_child_invalidates_the_cpu_baseline() {
        let tree = Children::from([(1, vec![2])]);
        let identity = |child_start| {
            collect(1, &tree, 50, |pid| {
                Some(sample(if pid == 1 { 1 } else { child_start }))
            })
            .unwrap()
            .identity
        };
        assert_ne!(identity(2), identity(3));
    }
}
