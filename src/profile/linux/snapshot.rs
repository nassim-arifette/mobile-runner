//! Intersect resident, shared Quick Boot offsets for explicit group measurements.
//! Only inspect the owned emulator root. Never read or return guest memory.

use super::super::{Process, Reading, Source};
use crate::proc::OwnedChild;
use std::{
    collections::BTreeSet,
    fs::{self, File},
    io::{BufRead, BufReader, Read},
    os::unix::fs::{FileExt, MetadataExt},
    path::{Path, PathBuf},
    sync::Mutex,
    time::{Duration, Instant, SystemTime},
};

#[cfg(test)]
mod tests;

pub(in crate::profile) struct Snapshot {
    path: PathBuf,
    started: u64,
}

impl Snapshot {
    pub(in crate::profile) fn from_guest(path: &Path, child: &OwnedChild) -> Option<Self> {
        let dir = Path::new("/proc").join(child.child.id().to_string());
        Some(Self {
            path: path.to_owned(),
            started: super::stat(&dir)?.started,
        })
    }
}

/// A missing or unstable reading must not look like zero common pages.
pub(in crate::profile) fn complete(sources: &[&Source], readings: &mut [Reading]) {
    static SCAN: Mutex<()> = Mutex::new(());
    if sources.len() < 2 || !readings.iter().all(|r| r.state == "ready") {
        return;
    }
    let Ok(_permit) = SCAN.try_lock() else { return };
    // SAFETY: sysconf reads a numeric host property and takes no pointers.
    let page = unsafe { libc::sysconf(libc::_SC_PAGESIZE) };
    if page < 4096 {
        return;
    }
    let deadline = Instant::now() + Duration::from_secs(3);
    if let Some(value) = overlap(Path::new("/proc"), sources, readings, page as u64, deadline) {
        for reading in readings {
            reading.snapshot_overlap_mib = Some(value);
        }
    }
}

fn current(process: &Process, reading: &Reading, started: u64) -> Option<()> {
    let last = process.last.try_lock().ok()?;
    let point = last.as_ref()?;
    (point.reading.sampled_at_ms == reading.sampled_at_ms
        && point.sample.as_ref()?.identity == started)
        .then_some(())
}

fn overlap(
    root: &Path,
    sources: &[&Source],
    readings: &[Reading],
    page: u64,
    deadline: Instant,
) -> Option<f64> {
    let mut pids = BTreeSet::new();
    let mut guests = Vec::with_capacity(sources.len());
    for (source, reading) in sources.iter().zip(readings) {
        let Source::Process(owner) = source else {
            return None;
        };
        let snapshot = owner.snapshot.as_ref()?;
        if !pids.insert(owner.pid) {
            return None;
        }
        current(owner, reading, snapshot.started)?;
        guests.push((owner, snapshot, reading, root.join(owner.pid.to_string())));
    }
    let path = &guests.first()?.1.path;
    if guests.iter().any(|(_, s, _, _)| s.path != *path) {
        return None;
    }
    let image = Image::open(path, page)?;
    let mut views = Vec::with_capacity(guests.len());
    let pages = (image.bytes / page) as usize;
    let mut common = vec![u64::MAX; pages.div_ceil(64)];
    // Never hold a session or sample lock while walking the host page tables.
    for (_, snapshot, _, dir) in &guests {
        if super::stat(dir)?.started != snapshot.started {
            return None;
        }
        let base = image.view(dir, page, deadline)?;
        let file = File::open(dir.join("pagemap")).ok()?;
        intersect(&file, base / page, pages, &mut common, deadline)?;
        views.push(base);
    }
    for ((owner, snapshot, reading, dir), base) in guests.iter().zip(views) {
        if image.view(dir, page, deadline)? != base || super::stat(dir)?.started != snapshot.started
        {
            return None;
        }
        current(owner, reading, snapshot.started)?;
    }
    if Image::open(path, page)? != image || Instant::now() >= deadline {
        return None;
    }
    let count: u64 = common.iter().map(|mask| u64::from(mask.count_ones())).sum();
    Some((count * page) as f64 / 1_048_576.)
}

#[derive(PartialEq)]
struct Image {
    dev: u64,
    inode: u64,
    bytes: u64,
    modified: SystemTime,
}

impl Image {
    fn open(path: &Path, page: u64) -> Option<Self> {
        let meta = fs::symlink_metadata(path).ok()?;
        // At the maximum supported guest size the intersection needs 1 MiB.
        if !meta.is_file()
            || !(page..=32 * 1024 * 1024 * 1024).contains(&meta.len())
            || !meta.len().is_multiple_of(page)
        {
            return None;
        }
        Some(Self {
            dev: meta.dev(),
            inode: meta.ino(),
            bytes: meta.len(),
            modified: meta.modified().ok()?,
        })
    }

    /// The kernel may split a mapping into several VMAs. Require a single
    /// full, contiguous view with file offsets in order, even after sampling.
    fn view(&self, dir: &Path, page: u64, deadline: Instant) -> Option<u64> {
        let mut maps = BufReader::new(File::open(dir.join("maps")).ok()?.take(16 << 20));
        let mut line = Vec::new();
        let mut base = None;
        let mut covered = 0;
        loop {
            line.clear();
            if Instant::now() >= deadline {
                return None;
            }
            if maps.read_until(b'\n', &mut line).ok()? == 0 {
                break;
            }
            // Ignore the path column, which may have spaces or non-UTF-8 bytes.
            let mut fields = line
                .split(u8::is_ascii_whitespace)
                .filter(|b| !b.is_empty());
            let mut next = || std::str::from_utf8(fields.next()?).ok();
            let range = next()?;
            let permissions = next()?;
            let offset = next()?;
            let device = next()?;
            if next()?.parse::<u64>().ok()? != self.inode {
                continue;
            }
            let (major, minor) = device.split_once(':')?;
            if u32::from_str_radix(major, 16).ok()? != libc::major(self.dev)
                || u32::from_str_radix(minor, 16).ok()? != libc::minor(self.dev)
            {
                continue;
            }
            let (start, end) = range.split_once('-')?;
            let lo = u64::from_str_radix(start, 16).ok()?;
            let hi = u64::from_str_radix(end, 16).ok()?;
            if permissions != "rw-p"
                || !lo.is_multiple_of(page)
                || !hi.is_multiple_of(page)
                || hi <= lo
                || u64::from_str_radix(offset, 16).ok()? != covered
                || base.get_or_insert(lo).checked_add(covered)? != lo
            {
                return None;
            }
            covered = covered.checked_add(hi - lo)?;
        }
        if maps.get_ref().limit() == 0 || covered != self.bytes {
            return None;
        }
        base
    }
}

// Linux pagemap bits 63, 62, 61 and 56. A copy-on-write page can still
// be resident in this address range after it stopped using the file.
const PRESENT: u64 = 1 << 63;
const SWAPPED: u64 = 1 << 62;
const FILE_PAGE: u64 = 1 << 61;
const EXCLUSIVE: u64 = 1 << 56;
const SHARED: u64 = PRESENT | FILE_PAGE;

fn intersect(
    file: &File,
    first: u64,
    pages: usize,
    common: &mut [u64],
    deadline: Instant,
) -> Option<()> {
    const CHUNK: usize = 8192;
    let mut buffer = vec![0; CHUNK * 8];
    let mut offset = first.checked_mul(8)?;
    for start in (0..pages).step_by(CHUNK) {
        if Instant::now() >= deadline {
            return None;
        }
        let bytes = &mut buffer[..(pages - start).min(CHUNK) * 8];
        file.read_exact_at(bytes, offset).ok()?;
        offset = offset.checked_add(bytes.len() as u64)?;
        for (word, entries) in common[start / 64..].iter_mut().zip(bytes.chunks(64 * 8)) {
            let mut mask = 0;
            for (bit, &entry) in entries.as_chunks::<8>().0.iter().enumerate() {
                let flags = u64::from_ne_bytes(entry);
                if flags & (SHARED | SWAPPED | EXCLUSIVE) == SHARED {
                    mask |= 1_u64 << bit;
                }
            }
            *word &= mask;
        }
    }
    Some(())
}
