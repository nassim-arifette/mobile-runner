//! Windows counts shared pages in every working set. Read only the page
//! metadata for owned guests while their performance panel is open.
use super::super::Resident;
use std::mem::size_of;
use windows_sys::Win32::{
    Foundation::HANDLE,
    System::{
        ProcessStatus::K32QueryWorkingSet,
        SystemInformation::{GetSystemInfo, SYSTEM_INFO},
    },
};

pub(super) fn measure(process: HANDLE, bytes: usize, scratch: &mut Vec<usize>) -> Option<Resident> {
    working_set(process, bytes, scratch, split)
}

pub(super) fn working_set<T>(
    process: HANDLE,
    bytes: usize,
    scratch: &mut Vec<usize>,
    inspect: impl FnOnce(&[usize], usize) -> T,
) -> Option<T> {
    let mut system = SYSTEM_INFO::default();
    // SAFETY: the OS writes to the supplied SYSTEM_INFO.
    unsafe { GetSystemInfo(&mut system) };
    let page = system.dwPageSize as usize;
    // Allow a little growth since GetProcessMemoryInfo. Never allocate a
    // guest-sized buffer or retry on a moving working set.
    let words = bytes.checked_div(page)?.checked_add(4097)?;
    let len = words.checked_mul(size_of::<usize>())?;
    if len > 16 * 1024 * 1024 {
        return None;
    }
    let buf = sample_buffer(scratch, words)?;
    // SAFETY: the handle stays open. PSAPI_WORKING_SET_INFORMATION is a
    // pointer-sized count followed by that many ULONG_PTR page flags.
    if unsafe { K32QueryWorkingSet(process, buf.as_mut_ptr().cast(), len as u32) } == 0 {
        return None;
    }
    Some(inspect(buf[1..].get(..buf[0])?, page))
}

// Limit each read to the current request, even when a larger sample came
// first. The OS supplies a fresh count and writes only the relevant prefix.
fn sample_buffer(scratch: &mut Vec<usize>, words: usize) -> Option<&mut [usize]> {
    if words > scratch.len() {
        scratch.try_reserve_exact(words - scratch.len()).ok()?;
        scratch.resize(words, 0);
    }
    Some(&mut scratch[..words])
}

pub(super) fn share_count(entry: usize) -> usize {
    if entry & (1 << 8) == 0 {
        1
    } else {
        ((entry >> 5) & 7).max(1)
    }
}

fn split(flags: &[usize], page: usize) -> Resident {
    // Shared only means a page *can* be shared. Count it as shared only
    // when at least two processes map it. ShareCount saturates at seven.
    let mut count = [0usize; 8];
    for entry in flags {
        count[share_count(*entry)] += 1;
    }
    let mib = page as f64 / 1_048_576.;
    let charged = (1..=7).map(|n| count[n] as f64 / n as f64).sum::<f64>();
    Resident {
        private_mib: count[1] as f64 * mib,
        shared_mib: (flags.len() - count[1]) as f64 * mib,
        proportional_mib: charged * mib,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn a_smaller_sample_reuses_storage_and_excludes_the_previous_tail() {
        let mut scratch = vec![7; 8];
        let storage = scratch.as_ptr();
        let short = sample_buffer(&mut scratch, 2).unwrap();
        assert_eq!(short.as_ptr(), storage);
        assert_eq!(short.len(), 2);
        let same = sample_buffer(&mut scratch, 8).unwrap();
        assert_eq!(same.as_ptr(), storage);
        assert_eq!(sample_buffer(&mut scratch, 12).unwrap().len(), 12);
        assert!(sample_buffer(&mut scratch, usize::MAX).is_none());
    }

    #[test]
    fn shareable_pages_with_one_user_are_still_private() {
        let shared = 1 << 8;
        let pages = [
            0,
            7 << 5,
            shared,
            shared | 32,
            shared | (2 << 5),
            shared | (4 << 5),
        ];
        let memory = split(&pages, 4096);
        assert_eq!(memory.private_mib * 256., 4.);
        assert_eq!(memory.shared_mib * 256., 2.);
        assert_eq!(memory.proportional_mib * 256., 4.75);
    }
}
