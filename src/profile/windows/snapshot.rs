//! Check mapped Quick Boot images for explicit measurements and opt-in farm trims.
//! No addresses, file paths or page contents leave this module.
use super::{
    super::{Reading, Source},
    sharing,
};
use crate::proc::{job_processes, OwnedChild};
use std::{
    mem::size_of,
    os::windows::io::{AsRawHandle, OwnedHandle},
    path::{Path, PathBuf},
    sync::Weak,
    time::{Duration, Instant},
};
use windows_sys::Win32::{
    Foundation::{HANDLE, WAIT_TIMEOUT},
    System::{
        ProcessStatus::{K32GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS},
        Threading::{WaitForSingleObject, PROCESS_SYNCHRONIZE, PROCESS_VM_READ},
    },
};

mod image;
use image::Image;

pub(in crate::profile) struct Snapshot {
    path: PathBuf,
    job: Weak<OwnedHandle>,
}

impl Snapshot {
    pub(in crate::profile) fn from_guest(path: &Path, child: &OwnedChild) -> Option<Self> {
        Some(Self {
            path: path.to_owned(),
            job: child.windows_job()?,
        })
    }

    fn from_source(source: &Source) -> Option<&Self> {
        match source {
            Source::Process(p) => p.snapshot.as_ref(),
            _ => None,
        }
    }

    fn pages(&self, image: &Image, deadline: Instant) -> Option<Pages> {
        // Release the job before walking mappings. A concurrent stop must
        // still be able to close its last handle and terminate the process.
        let processes = job_processes(
            self.job.upgrade()?.as_ref(),
            PROCESS_VM_READ | PROCESS_SYNCHRONIZE,
        )?;
        let mut sample = None;
        for process in processes {
            let handle = process.as_raw_handle();
            let Some(start) = image.view(handle, deadline)? else {
                continue;
            };
            if sample.is_some() {
                return None;
            }
            let mut counters = PROCESS_MEMORY_COUNTERS::default();
            let len = size_of::<PROCESS_MEMORY_COUNTERS>() as u32;
            // SAFETY: the process is a live job member and the OS writes to the
            // supplied fixed-size counter buffer.
            if unsafe { K32GetProcessMemoryInfo(handle, &mut counters, len) } == 0 {
                return None;
            }
            sample = Some(sharing::working_set(
                handle,
                counters.WorkingSetSize,
                |flags, unit| Pages::capture(flags, start, image.size, unit),
            )??);
            if image.view(handle, deadline)?? != start || !alive(handle) {
                return None;
            }
        }
        sample
    }
}

/// Verify a complete, stable RAM image in the owned job before reducing
/// the retained estimate. A snapshot on disk alone is insufficient.
pub(crate) fn mapped_owner(path: &Path, ram_mib: u32, processes: &[OwnedHandle]) -> Option<usize> {
    let deadline = Instant::now() + Duration::from_secs(2);
    let image = Image::open(path)?;
    if image.size / (1024 * 1024) != ram_mib as usize {
        return None;
    }
    let mut owner = None;
    for (index, process) in processes.iter().enumerate() {
        if let Some(base) = image.view(process.as_raw_handle(), deadline)? {
            if owner.is_some() {
                return None;
            }
            owner = Some((index, base));
        }
    }
    let (index, base) = owner?;
    let handle = processes[index].as_raw_handle();
    if image.view(handle, deadline)?? != base || Image::open(path)? != image || !alive(handle) {
        return None;
    }
    Some(index)
}

fn alive(handle: HANDLE) -> bool {
    // SAFETY: the caller keeps the process handle open with SYNCHRONIZE.
    unsafe { WaitForSingleObject(handle, 0) == WAIT_TIMEOUT }
}

pub(in crate::profile) fn complete(sources: &[&Source], readings: &mut [Reading]) {
    if sources.len() < 2 || !readings.iter().all(|r| r.state == "ready") {
        return;
    }
    if let Some(value) = overlap(sources) {
        for reading in readings {
            reading.snapshot_overlap_mib = Some(value);
        }
    }
}

fn overlap(sources: &[&Source]) -> Option<f64> {
    let guests: Vec<_> = sources
        .iter()
        .map(|s| Snapshot::from_source(s))
        .collect::<Option<_>>()?;
    let first = guests.first()?;
    if !guests.iter().all(|g| g.path == first.path) {
        return None;
    }
    let deadline = Instant::now() + Duration::from_secs(3);
    let image = Image::open(&first.path)?;
    let mut common = first.pages(&image, deadline)?;
    for guest in &guests[1..] {
        let pages = guest.pages(&image, deadline)?;
        common.intersect(&pages)?;
    }
    // A group with failed sampling, a changed source or a partial mapping
    // has unknown overlap. Never substitute zero or a subset of the guests.
    (Image::open(&first.path)? == image && Instant::now() < deadline).then(|| common.mib())
}

// A bitmap indexed by offset in a single full-size view. Only two
// bitmaps are live at once, regardless of the number of selected copies.
struct Pages(Vec<u64>);

impl Pages {
    fn capture(flags: &[usize], base: usize, len: usize, unit: usize) -> Option<Self> {
        // PSAPI_WORKING_SET_BLOCK reserves its low twelve bits for metadata.
        if unit != 4096
            || !base.is_multiple_of(unit)
            || len == 0
            || !len.is_multiple_of(unit)
            || len / unit > 4_194_304
        {
            return None;
        }
        let end = base.checked_add(len)?;
        let mut words = vec![0; (len / unit).div_ceil(64)];
        for &flag in flags {
            let address = flag & !4095;
            if (base..end).contains(&address) && sharing::share_count(flag) > 1 {
                let page = (address - base) / unit;
                words[page / 64] |= 1 << (page % 64);
            }
        }
        Some(Self(words))
    }

    fn intersect(&mut self, other: &Self) -> Option<()> {
        if self.0.len() != other.0.len() {
            return None;
        }
        for (lhs, rhs) in self.0.iter_mut().zip(&other.0) {
            *lhs &= *rhs;
        }
        Some(())
    }

    fn mib(&self) -> f64 {
        self.0.iter().map(|word| word.count_ones()).sum::<u32>() as f64 / 256.
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn intersect_offsets_once_across_different_bases_and_exclude_private_pages() {
        let shared = (1 << 8) | (2 << 5);
        let mut x = Pages::capture(
            &[
                0x1000 | shared,
                0x1000 | shared,
                0x2000 | shared,
                0x3000 | shared,
                0x41000 | shared,
                0x42000 | shared,
            ],
            0x1000,
            65 * 4096,
            4096,
        )
        .unwrap();
        let y = Pages::capture(
            &[
                0x9000 | shared,
                0xa000 | (1 << 8) | (1 << 5),
                0xb000 | (3 << 5),
                0x49000 | shared,
                0x4a000 | shared,
            ],
            0x9000,
            65 * 4096,
            4096,
        )
        .unwrap();
        assert_eq!(x.mib(), 4. / 256.);
        x.intersect(&y).unwrap();
        assert_eq!(x.mib(), 2. / 256.);
        x.intersect(&Pages::capture(&[0x11000 | shared], 0x10000, 65 * 4096, 4096).unwrap())
            .unwrap();
        assert_eq!(x.mib(), 0.);
    }

    #[test]
    fn reject_unsupported_or_partial_views() {
        for (base, len, unit) in [
            (1, 4096, 4096),
            (4096, 4097, 4096),
            (4096, 0, 4096),
            (0, 8192, 8192),
            (usize::MAX - 4095, 4096, 4096),
        ] {
            assert!(Pages::capture(&[], base, len, unit).is_none());
        }
    }
}
