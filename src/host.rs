//! Read local memory counters without starting a device or querying the fleet.

use crate::proc::read_limited;
use serde::Serialize;
use std::{collections::BTreeMap, path::Path, time::Duration};

const MIB: u64 = 1024 * 1024;

/// Memory in MiB. A value the host cannot report is `null`.
#[derive(Serialize, Default, Debug, PartialEq)]
pub(super) struct Memory {
    total_mib: Option<u64>,
    available_mib: Option<u64>,
    /// Windows: the commit limit (RAM plus page files) and what is left of it.
    commit_limit_mib: Option<u64>,
    commit_available_mib: Option<u64>,
}

impl Memory {
    /// A smaller resident budget is safe only when both Windows counters are present.
    pub(crate) fn checked_commit_mib(&self) -> Option<u64> {
        self.available_mib.and(self.commit_available_mib)
    }

    /// Either exhausted physical memory or exhausted Windows commit can
    /// prevent a guest from starting. Never substitute total machine RAM.
    pub(crate) fn headroom_mib(&self) -> Option<u64> {
        self.available_mib
            .into_iter()
            .chain(self.commit_available_mib)
            .min()
    }
}

/// Every branch compiles on every host, so each parser is type-checked and
/// tested everywhere.
pub(super) fn memory() -> Memory {
    if cfg!(windows) {
        windows_memory()
    } else if cfg!(target_os = "linux") {
        read_meminfo(Path::new("/proc/meminfo"))
    } else if cfg!(target_os = "macos") {
        mac_memory()
    } else {
        Memory::default()
    }
}

#[cfg(windows)]
fn windows_memory() -> Memory {
    use windows_sys::Win32::System::{
        ProcessStatus::{K32GetPerformanceInfo, PERFORMANCE_INFORMATION},
        SystemInformation::{GlobalMemoryStatusEx, MEMORYSTATUSEX},
    };
    let mut memory = Memory::default();
    let mut status = MEMORYSTATUSEX {
        dwLength: std::mem::size_of::<MEMORYSTATUSEX>() as u32,
        ..Default::default()
    };
    // SAFETY: `status` is a writable MEMORYSTATUSEX whose dwLength is set.
    if unsafe { GlobalMemoryStatusEx(&mut status) } != 0 {
        memory.total_mib = Some(status.ullTotalPhys / MIB);
        memory.available_mib = Some(status.ullAvailPhys / MIB);
    }
    // System-wide values, unlike the page file fields of MEMORYSTATUSEX,
    // which a job object can lower for this process.
    let mut info = PERFORMANCE_INFORMATION::default();
    let size = std::mem::size_of::<PERFORMANCE_INFORMATION>() as u32;
    // SAFETY: `info` is a writable PERFORMANCE_INFORMATION of `size` bytes.
    if unsafe { K32GetPerformanceInfo(&mut info, size) } != 0 {
        let page = info.PageSize as u64;
        let mib = |pages: usize| (pages as u64).saturating_mul(page) / MIB;
        memory.commit_limit_mib = Some(mib(info.CommitLimit));
        memory.commit_available_mib = Some(mib(info.CommitLimit.saturating_sub(info.CommitTotal)));
    }
    memory
}

#[cfg(not(windows))]
fn windows_memory() -> Memory {
    Memory::default()
}

/// Reads a Linux `/proc/meminfo`. An unreadable file gives nulls.
fn read_meminfo(path: &Path) -> Memory {
    let text = std::fs::File::open(path)
        .ok()
        .and_then(|file| read_limited(file, 64 * 1024).ok());
    text.map_or_else(Memory::default, |bytes| {
        parse_meminfo(&String::from_utf8_lossy(&bytes))
    })
}

/// `MemTotal` and `MemAvailable`, in kB. Kernels before 3.14 lack
/// `MemAvailable`; free memory plus buffers and page cache approximates it.
fn parse_meminfo(text: &str) -> Memory {
    let mut kib = BTreeMap::new();
    for line in text.lines() {
        let Some((key, value)) = line.split_once(':') else {
            continue;
        };
        let mut parts = value.split_whitespace();
        if let (Some(number), Some("kB")) = (parts.next(), parts.next()) {
            if let Ok(number) = number.parse::<u64>() {
                kib.insert(key.trim(), number);
            }
        }
    }
    let get = |key: &str| kib.get(key).copied();
    let available = get("MemAvailable").or_else(|| {
        let cached = get("Buffers")
            .unwrap_or(0)
            .saturating_add(get("Cached").unwrap_or(0));
        Some(get("MemFree")?.saturating_add(cached))
    });
    Memory {
        total_mib: get("MemTotal").map(|kb| kb / 1024),
        available_mib: available.map(|kb| kb / 1024),
        ..Memory::default()
    }
}

/// macOS, best effort: `hw.memsize`, and free, inactive and speculative pages
/// from `vm_stat`. A tool that fails gives nulls.
fn mac_memory() -> Memory {
    let run = |program: &str, args: &[&str]| {
        let mut command = std::process::Command::new(program);
        command.args(args);
        let bytes = crate::proc::output(&mut command, Duration::from_secs(5)).ok()?;
        String::from_utf8(bytes).ok()
    };
    let total =
        run("/usr/sbin/sysctl", &["-n", "hw.memsize"]).and_then(|s| s.trim().parse::<u64>().ok());
    let available = run("/usr/bin/vm_stat", &[]).and_then(|s| parse_vm_stat(&s));
    Memory {
        total_mib: total.map(|bytes| bytes / MIB),
        available_mib: available.map(|bytes| bytes / MIB),
        ..Memory::default()
    }
}

/// Available bytes from `vm_stat`: free, inactive and speculative pages times
/// the page size in its header.
fn parse_vm_stat(text: &str) -> Option<u64> {
    let mut lines = text.lines();
    let header = lines.next()?;
    let page: u64 = header
        .split("page size of ")
        .nth(1)?
        .split_whitespace()
        .next()?
        .parse()
        .ok()?;
    let mut pages = None;
    for line in lines {
        let Some((key, value)) = line.split_once(':') else {
            continue;
        };
        if matches!(
            key.trim(),
            "Pages free" | "Pages inactive" | "Pages speculative"
        ) {
            let count: u64 = value.trim().trim_end_matches('.').parse().ok()?;
            pages = Some(pages.unwrap_or(0u64).saturating_add(count));
        }
    }
    Some(pages?.saturating_mul(page))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn headroom_uses_the_tightest_known_budget() {
        let mut memory = Memory::default();
        assert_eq!(memory.headroom_mib(), None);
        memory.available_mib = Some(4096);
        assert_eq!(memory.headroom_mib(), Some(4096));
        memory.commit_available_mib = Some(2048);
        assert_eq!(memory.headroom_mib(), Some(2048));
        memory.available_mib = Some(0);
        assert_eq!(memory.headroom_mib(), Some(0));
        memory.available_mib = None;
        assert_eq!(memory.headroom_mib(), Some(2048));
    }

    #[test]
    fn host_memory_parsers_read_linux_and_macos_formats() {
        let meminfo = "MemTotal:       32604160 kB\nMemFree:         1048576 kB\n\
                       MemAvailable:   11929600 kB\nBuffers:          204800 kB\n\
                       Cached:          4096000 kB\nHugePages_Total:       0\n\
                       Hugepagesize:       2048 kB\n";
        let expected = Memory {
            total_mib: Some(31840),
            available_mib: Some(11650),
            ..Memory::default()
        };
        assert_eq!(parse_meminfo(meminfo), expected);
        // Kernels before 3.14: free memory, buffers and page cache.
        let old =
            "MemTotal: 2097152 kB\nMemFree: 524288 kB\nBuffers: 102400 kB\nCached: 409600 kB\n";
        assert_eq!(parse_meminfo(old).available_mib, Some(1012));
        for bad in [
            "",
            "MemTotal: lots kB\nMemAvailable: 5 MB\n",
            "MemTotal 5 kB",
            "\0\u{feff}",
        ] {
            assert_eq!(parse_meminfo(bad), Memory::default(), "{bad:?}");
        }
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("meminfo");
        std::fs::write(&path, meminfo).unwrap();
        assert_eq!(read_meminfo(&path), expected);
        assert_eq!(read_meminfo(&dir.path().join("missing")), Memory::default());
        // Reads are bounded: an oversized file gives nulls.
        let padded = format!("{meminfo}{}", "Pad: 1 kB\n".repeat(8 * 1024));
        std::fs::write(&path, padded).unwrap();
        assert_eq!(read_meminfo(&path), Memory::default());
        let vm_stat = "Mach Virtual Memory Statistics: (page size of 16384 bytes)\n\
                       Pages free:                               12000.\n\
                       Pages active:                            500000.\n\
                       Pages inactive:                           40000.\n\
                       Pages speculative:                         8000.\n\
                       Pages throttled:                              0.\n";
        assert_eq!(parse_vm_stat(vm_stat), Some(60_000 * 16_384));
        for bad in [
            "",
            "Mach Virtual Memory Statistics: (page size of 4096 bytes)\n",
            "Pages free: 1.\n",
            "Mach Virtual Memory Statistics: (page size of 4096 bytes)\nPages free: many.\n",
        ] {
            assert_eq!(parse_vm_stat(bad), None, "{bad:?}");
        }
    }

    #[test]
    fn host_memory_is_reported_on_this_platform() {
        let memory = memory();
        if cfg!(any(windows, target_os = "linux")) {
            let total = memory.total_mib.unwrap();
            assert!(
                total > 0 && memory.available_mib.unwrap() <= total,
                "{memory:?}"
            );
        }
        if cfg!(windows) {
            let limit = memory.commit_limit_mib.unwrap();
            assert!(memory.commit_available_mib.unwrap() <= limit, "{memory:?}");
        } else {
            assert_eq!(
                (memory.commit_limit_mib, memory.commit_available_mib),
                (None, None)
            );
        }
    }
}
