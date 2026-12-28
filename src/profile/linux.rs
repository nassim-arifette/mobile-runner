//! Host-side accounting for an owned emulator and the helpers it launches.

pub(super) mod snapshot;

use super::{ProcessSample, Resident};
use std::{collections::BTreeSet, fs, path::Path};

pub(super) fn measure(pid: u32) -> Option<ProcessSample> {
    // SAFETY: sysconf reads numeric host settings and takes no pointers.
    let (ticks, page) = unsafe {
        (
            libc::sysconf(libc::_SC_CLK_TCK),
            libc::sysconf(libc::_SC_PAGESIZE),
        )
    };
    if ticks <= 0 || page <= 0 {
        return None;
    }
    sample_tree(Path::new("/proc"), pid, ticks as u64, page as u64)
}

struct Stat {
    parent: u32,
    started: u64,
    ticks: u64,
    rss_pages: u64,
}

fn stat(dir: &Path) -> Option<Stat> {
    let bytes = fs::read(dir.join("stat")).ok()?;
    // The comm field can contain spaces, ')' and non-UTF-8 bytes.
    let end = bytes.iter().rposition(|&b| b == b')')?;
    let mut fields = std::str::from_utf8(&bytes[end + 1..])
        .ok()?
        .split_ascii_whitespace();
    if matches!(fields.next()?, "Z" | "X" | "x") {
        return None;
    }
    let parent = fields.next()?.parse().ok()?;
    // Fields 14..17 include CPU time from children already waited on.
    let mut ticks = fields.nth(9)?.parse::<u64>().ok()?;
    for _ in 0..3 {
        ticks = ticks.checked_add(fields.next()?.parse().ok()?)?;
    }
    let started = fields.nth(4)?.parse().ok()?; // field 22
    let rss_pages = fields.nth(1)?.parse().ok()?; // field 24
    Some(Stat {
        parent,
        started,
        ticks,
        rss_pages,
    })
}

#[derive(Clone, Copy)]
struct Rollup {
    pss: u64,
    resident: Option<Resident>,
    ksm: Option<u64>,
    swap_pss: Option<u64>,
}

fn rollup(dir: &Path) -> Option<Rollup> {
    let text = fs::read_to_string(dir.join("smaps_rollup")).ok()?;
    let kib = |field: &str| {
        let mut words = text
            .lines()
            .find_map(|s| s.strip_prefix(field))?
            .split_ascii_whitespace();
        let value = words.next()?.parse::<u64>().ok()?;
        (words.next()? == "kB").then_some(value)
    };
    let pss = kib("Pss:")?;
    let details = || {
        Some(Resident {
            private_mib: kib("Private_Clean:")?.checked_add(kib("Private_Dirty:")?)? as f64 / 1024.,
            shared_mib: kib("Shared_Clean:")?.checked_add(kib("Shared_Dirty:")?)? as f64 / 1024.,
            proportional_mib: pss as f64 / 1024.,
        })
    };
    Some(Rollup {
        pss,
        resident: details(),
        ksm: kib("KSM:"),
        swap_pss: kib("SwapPss:"),
    })
}

// Each thread has its own children list. Avoid enumerating unrelated host
// processes or counting individual threads as additional processes.
fn children(dir: &Path) -> Option<Vec<u32>> {
    let mut result = Vec::new();
    let mut supported = false;
    for thread in fs::read_dir(dir.join("task")).ok()?.flatten() {
        let Ok(line) = fs::read_to_string(thread.path().join("children")) else {
            continue; // A thread can exit during enumeration.
        };
        supported = true;
        result.extend(
            line.split_ascii_whitespace()
                .filter_map(|s| s.parse::<u32>().ok()),
        );
    }
    supported.then_some(result)
}

/// Return None for older kernels and restricted process trees. Per-region
/// MADV_MERGEABLE by itself does not mean the whole process opted in.
fn ksm_merge_any(dir: &Path) -> Option<usize> {
    fs::read_to_string(dir.join("ksm_stat"))
        .ok()?
        .lines()
        .find_map(|line| {
            let value = line.strip_prefix("ksm_merge_any:")?;
            match value.trim() {
                "yes" => Some(1),
                "no" => Some(0),
                _ => None,
            }
        })
}

fn sample_tree(
    root: &Path,
    pid: u32,
    ticks_per_second: u64,
    page_bytes: u64,
) -> Option<ProcessSample> {
    let root_dir = root.join(pid.to_string());
    let identity = stat(&root_dir)?.started;
    let mut pending = vec![(pid, None)];
    let mut seen = BTreeSet::new();
    let mut ticks = 0u64;
    let mut pages = 0u64;
    let mut pss = Some(0u64);
    let mut ksm = Some(0u64);
    let mut merge_any = Some(0usize);
    let mut swap_pss = Some(0u64);
    let mut resident = Some(Resident::default());
    while let Some((id, parent)) = pending.pop() {
        let dir = root.join(id.to_string());
        let Some(before) = stat(&dir) else {
            continue;
        };
        if parent.is_some_and(|p| p != before.parent) || seen.contains(&id) {
            continue;
        }
        let children = children(&dir);
        let memory = rollup(&dir);
        let next_merge_any = merge_any.and_then(|total| total.checked_add(ksm_merge_any(&dir)?));
        // A PID may have exited or been reused while reading its mappings.
        let Some(after) = stat(&dir) else {
            continue;
        };
        if after.started != before.started || after.parent != before.parent {
            continue;
        }
        seen.insert(id);
        ticks = ticks.checked_add(before.ticks)?;
        pages = pages.checked_add(before.rss_pages)?;
        pss = pss.and_then(|total| total.checked_add(memory?.pss));
        merge_any = next_merge_any;
        ksm = ksm.and_then(|total| total.checked_add(memory?.ksm?));
        swap_pss = swap_pss.and_then(|total| total.checked_add(memory?.swap_pss?));
        resident = resident.and_then(|total| Some(total + memory?.resident?));
        pending.extend(children?.into_iter().map(|child| (child, Some(id))));
    }
    if !seen.contains(&pid) || stat(&root_dir)?.started != identity {
        return None;
    }
    // Use one accounting basis for the entire tree, including on kernels
    // that restrict access to a single helper's proportional memory.
    let (memory_mib, memory_kind) = match pss {
        Some(kib) => (kib as f64 / 1024., "pss"),
        None => (pages.checked_mul(page_bytes)? as f64 / 1048576., "rss"),
    };
    Some(ProcessSample {
        identity,
        cpu_seconds: ticks as f64 / ticks_per_second as f64,
        memory_mib,
        memory_kind,
        resident,
        pages: super::PageMetrics::from_kib(ksm, swap_pss, merge_any),
        processes: seen.len(),
    })
}

/// x86Sim can see CPU counters across sibling user namespaces while only
/// the parent namespace can read PSS. Use the same launchd bootstrap marker
/// as x86Sim. A device name or a PID file alone is insufficient.
pub(super) fn phone_memory(path: &str, reading: &mut super::Reading) {
    let root = Path::new("/proc");
    let Some(server) = phone_server(root, path) else {
        return;
    };
    // A group probe can already have supplied the PSS and process count.
    // Only the separate graphics helper can still need a native lookup.
    if reading.resident.is_none() {
        let Some(sample) = measure(server) else {
            return;
        };
        if phone_server(root, path) != Some(server) {
            return;
        }
        reading.memory_mib = Some(sample.memory_mib);
        reading.memory_kind = Some(sample.memory_kind);
        reading.resident = sample.resident;
        reading.pages = sample.pages;
        reading.processes = Some(sample.processes);
    }
    if reading.gpu_helper_mib.is_none() {
        reading.gpu_helper_mib = helper_memory(root, server);
    }
}

fn unique_process(root: &Path, comm: &str, marker: &[u8]) -> Option<u32> {
    let mut found = None;
    for entry in fs::read_dir(root).ok()?.flatten() {
        let Ok(pid) = entry.file_name().to_string_lossy().parse::<u32>() else {
            continue;
        };
        let dir = entry.path();
        if fs::read_to_string(dir.join("comm")).is_ok_and(|s| s.trim_end() == comm)
            && fs::read(dir.join("cmdline"))
                .is_ok_and(|s| s.split(|b| *b == 0).any(|arg| arg == marker))
        {
            if found.is_some() {
                return None;
            }
            found = Some(pid);
        }
    }
    found
}

fn phone_server(root: &Path, path: &str) -> Option<u32> {
    if !path.starts_with('/') || path.contains('\0') {
        return None;
    }
    let marker = format!("/Volumes/SystemRoot{path}/data/var/run/launchd_bootstrap.plist");
    let mut pid = unique_process(root, "launchd_sim", marker.as_bytes())?;
    for _ in 0..12 {
        let dir = root.join(pid.to_string());
        match fs::read_to_string(dir.join("comm")).ok()?.trim_end() {
            "darlingserver" => return Some(pid),
            "launchd_sim" | "mldr" => pid = stat(&dir)?.parent,
            _ => return None,
        }
    }
    None
}

fn helper_memory(root: &Path, server: u32) -> Option<f64> {
    // The helper can belong to a different phone. Match its socket instead
    // of taking the first mtlvk process on the host.
    let env = fs::read(root.join(server.to_string()).join("environ")).ok()?;
    let socket = env
        .split(|b| *b == 0)
        .find_map(|s| s.strip_prefix(b"X86SIM_MTLVK_SOCKET="))?;
    if !socket.starts_with(b"/") {
        return None;
    }
    let pid = unique_process(root, "mtlvk", socket)?;
    let kib = rollup(&root.join(pid.to_string()))?.pss;
    (unique_process(root, "mtlvk", socket) == Some(pid)).then_some(kib as f64 / 1024.)
}

#[cfg(test)]
mod tests {
    use super::*;

    pub(super) fn process(root: &Path, pid: u32, parent: u32, children: &str) {
        let dir = root.join(pid.to_string());
        let task = dir.join("task").join(pid.to_string());
        fs::create_dir_all(&task).unwrap();
        fs::write(task.join("children"), children).unwrap();
        let stat = format!(
            "{pid} (QEMU ) 模拟器) S {parent} 1 1 0 0 0 0 0 0 0 30 10 5 5 20 0 1 0 6677 0 512\n"
        );
        fs::write(dir.join("stat"), stat).unwrap();
        fs::write(
            dir.join("smaps_rollup"),
            "Rss: 2048 kB\nPss: 1024 kB\nPss_Anon: 50 kB\n\
             Shared_Clean: 1024 kB\nShared_Dirty: 512 kB\n\
             Private_Clean: 128 kB\nPrivate_Dirty: 384 kB\n",
        )
        .unwrap();
    }

    #[test]
    fn resolves_only_the_matching_unambiguous_guest_tree() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        let marker = b"launchd_sim\0/Volumes/SystemRoot/qa/data/var/run/launchd_bootstrap.plist\0";
        for (pid, parent, comm) in [
            (7, 1, "darlingserver"),
            (8, 7, "mldr"),
            (9, 8, "launchd_sim"),
        ] {
            process(root, pid, parent, "");
            fs::write(root.join(pid.to_string()).join("comm"), comm).unwrap();
        }
        fs::write(root.join("9/cmdline"), marker).unwrap();
        assert_eq!(phone_server(root, "/qa"), Some(7));
        assert_eq!(phone_server(root, "/other"), None);
        process(root, 10, 8, "");
        fs::write(root.join("10/comm"), "launchd_sim").unwrap();
        fs::write(root.join("10/cmdline"), marker).unwrap();
        assert_eq!(phone_server(root, "/qa"), None);
    }

    #[test]
    fn counts_owned_descendants_once_across_threads() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        process(root, 10, 1, "20 30 40");
        process(root, 20, 10, "21");
        process(root, 21, 20, "");
        process(root, 30, 2, ""); // PID reused by another parent
        let task = root.join("10/task/11");
        fs::create_dir(&task).unwrap();
        fs::write(task.join("children"), "20 50").unwrap();
        process(root, 50, 10, "");
        let sample = sample_tree(root, 10, 100, 4096).unwrap();
        assert_eq!(sample.identity, 6677);
        assert_eq!(sample.processes, 4);
        assert_eq!(sample.cpu_seconds, 2.);
        assert_eq!(sample.memory_kind, "pss");
        assert_eq!(sample.memory_mib, 4.);
        let resident = sample.resident.unwrap();
        assert_eq!(resident.private_mib, 2.);
        assert_eq!(resident.shared_mib, 6.);
        assert_eq!(resident.proportional_mib, 4.);
        assert!(sample.pages.ksm_mapped_mib.is_none());
        assert!(sample.pages.ksm_merge_any_processes.is_none());
        assert!(sample.pages.swap_pss_mib.is_none());
    }

    #[test]
    fn report_merged_pages_and_swap_only_with_full_coverage() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        process(root, 10, 1, "20");
        process(root, 20, 10, "");
        for pid in [10, 20] {
            let path = root.join(format!("{pid}/smaps_rollup"));
            let text = fs::read_to_string(&path).unwrap();
            fs::write(
                path,
                text + "KSM: 256 kB\n" + if pid == 10 { "SwapPss: 12 kB\n" } else { "" },
            )
            .unwrap();
        }
        fs::write(
            root.join("10/ksm_stat"),
            "ksm_merged_pages 4\nksm_merge_any: yes\n",
        )
        .unwrap();
        let other = root.join("20/ksm_stat");
        for raw in ["ksm_mergeable: yes", "ksm_merge_any: unknown"] {
            fs::write(&other, raw).unwrap();
            let partial = sample_tree(root, 10, 100, 4096).unwrap();
            assert!(partial.pages.ksm_merge_any_processes.is_none());
            assert_eq!(partial.pages.ksm_mapped_mib, Some(0.5));
        }
        fs::write(other, "ksm_merge_any: no\nksm_mergeable: yes\n").unwrap();
        let sample = sample_tree(root, 10, 100, 4096).unwrap();
        assert_eq!(sample.pages.ksm_merge_any_processes, Some(1));
        assert_eq!(sample.pages.ksm_mapped_mib, Some(0.5));
        assert!(sample.pages.swap_pss_mib.is_none());
        assert_eq!(sample.memory_mib, 2.);
    }

    #[test]
    fn falls_back_to_rss_for_the_entire_tree_and_rejects_dead_roots() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        process(root, 10, 1, "20");
        process(root, 20, 10, "");
        fs::remove_file(root.join("20/smaps_rollup")).unwrap();
        let sample = sample_tree(root, 10, 100, 4096).unwrap();
        assert_eq!(sample.memory_kind, "rss");
        assert!(sample.resident.is_none());
        assert_eq!(sample.memory_mib, 4.);
        fs::write(root.join("10/stat"), "10 (gone) Z 1").unwrap();
        assert!(sample_tree(root, 10, 100, 4096).is_none());
    }
}
