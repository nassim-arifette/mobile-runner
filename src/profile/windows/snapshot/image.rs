//! Match a single contiguous view of the measured RAM image in a job member.
//! Use Windows file identity and mapping metadata only. Never read guest bytes.
use std::{
    fs::OpenOptions,
    mem::size_of,
    os::windows::{fs::OpenOptionsExt, io::AsRawHandle},
    path::Path,
    ptr,
    time::Instant,
};
use windows_sys::Win32::{
    Foundation::{GetLastError, ERROR_INVALID_PARAMETER, HANDLE},
    Storage::FileSystem::{
        GetFileInformationByHandle, GetFinalPathNameByHandleW, BY_HANDLE_FILE_INFORMATION,
        FILE_READ_ATTRIBUTES, VOLUME_NAME_NT,
    },
    System::{
        Memory::{VirtualQueryEx, MEMORY_BASIC_INFORMATION, MEM_COMMIT, MEM_MAPPED},
        ProcessStatus::K32GetMappedFileNameW,
    },
};

#[derive(PartialEq)]
pub(super) struct Image {
    native: Vec<u16>,
    volume: u32,
    index: u64,
    modified: u64,
    pub(super) size: usize,
}

impl Image {
    pub(super) fn open(path: &Path) -> Option<Self> {
        let file = OpenOptions::new()
            .access_mode(FILE_READ_ATTRIBUTES)
            .open(path)
            .ok()?;
        let handle = file.as_raw_handle();
        let mut info = BY_HANDLE_FILE_INFORMATION::default();
        let mut native = vec![0u16; 32768];
        // SAFETY: the handle stays open and both buffers are sized as passed.
        let len = unsafe {
            if GetFileInformationByHandle(handle, &mut info) == 0 {
                return None;
            }
            GetFinalPathNameByHandleW(
                handle,
                native.as_mut_ptr(),
                native.len() as u32,
                VOLUME_NAME_NT,
            )
        } as usize;
        if len == 0 || len >= native.len() {
            return None;
        }
        native.truncate(len);
        let join = |hi: u32, lo: u32| (u64::from(hi) << 32) | u64::from(lo);
        let index = join(info.nFileIndexHigh, info.nFileIndexLow);
        let size = usize::try_from(join(info.nFileSizeHigh, info.nFileSizeLow)).ok()?;
        if index == 0 || size == 0 {
            return None;
        }
        Some(Self {
            native,
            volume: info.dwVolumeSerialNumber,
            index,
            modified: join(
                info.ftLastWriteTime.dwHighDateTime,
                info.ftLastWriteTime.dwLowDateTime,
            ),
            size,
        })
    }

    /// The outer option denotes a successful scan. An inner None is a
    /// launcher or helper that does not map this file.
    pub(super) fn view(&self, process: HANDLE, deadline: Instant) -> Option<Option<usize>> {
        let mut cursor = 0usize;
        let mut region = MEMORY_BASIC_INFORMATION::default();
        let mut name = vec![0u16; self.native.len().checked_add(2)?];
        let mut last = None;
        let mut view = View::default();
        for count in 0..250_000 {
            if count % 512 == 0 && Instant::now() >= deadline {
                return None;
            }
            let bytes = size_of::<MEMORY_BASIC_INFORMATION>();
            // SAFETY: VirtualQueryEx only returns region metadata. The
            // address belongs to the target and is never dereferenced here.
            let n = unsafe {
                VirtualQueryEx(process, ptr::without_provenance(cursor), &mut region, bytes)
            };
            if n == 0 {
                // SAFETY: read the calling thread's error immediately.
                if unsafe { GetLastError() } != ERROR_INVALID_PARAMETER || !super::alive(process) {
                    return None;
                }
                return view.finish(self.size);
            }
            if n != bytes || region.RegionSize == 0 || region.BaseAddress as usize != cursor {
                return None;
            }
            let end = cursor.checked_add(region.RegionSize)?;
            if region.State == MEM_COMMIT && region.Type == MEM_MAPPED {
                let allocation = region.AllocationBase as usize;
                if last != Some(allocation) {
                    // SAFETY: the buffer capacity is in UTF-16 code units.
                    // A truncated or unnamed mapping cannot match the path.
                    let n = unsafe {
                        K32GetMappedFileNameW(
                            process,
                            region.BaseAddress,
                            name.as_mut_ptr(),
                            name.len() as u32,
                        )
                    } as usize;
                    if n == self.native.len() && name[..n] == self.native {
                        view.begin(allocation)?;
                    }
                    last = Some(allocation);
                }
                if view.start == Some(allocation) {
                    view.extend(cursor, end)?;
                }
            }
            cursor = end;
        }
        None
    }
}

#[derive(Default)]
struct View {
    start: Option<usize>,
    end: usize,
}

impl View {
    fn begin(&mut self, base: usize) -> Option<()> {
        if self.start.is_some() || base == 0 {
            return None;
        }
        self.start = Some(base);
        self.end = base;
        Some(())
    }

    // Copy-on-write can split an allocation into regions with different
    // protections. Only contiguous spans can use the same file offset.
    fn extend(&mut self, begin: usize, end: usize) -> Option<()> {
        if self.end != begin || begin >= end {
            return None;
        }
        self.end = end;
        Some(())
    }

    fn finish(self, len: usize) -> Option<Option<usize>> {
        if let Some(base) = self.start {
            if base.checked_add(len)? != self.end {
                return None;
            }
        }
        Some(self.start)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn only_a_single_full_contiguous_view_is_comparable() {
        let mut view = View::default();
        assert_eq!(View::default().finish(8192), Some(None));
        view.begin(4096).unwrap();
        assert!(view.begin(8192).is_none());
        assert!(view.extend(8192, 12288).is_none());
        view.extend(4096, 8192).unwrap();
        view.extend(8192, 12288).unwrap();
        assert_eq!(view.finish(8192), Some(Some(4096)));
        let mut short = View::default();
        short.begin(4096).unwrap();
        short.extend(4096, 8192).unwrap();
        assert_eq!(short.finish(8192), None);
    }

    #[test]
    fn identify_a_unicode_file_without_reading_its_contents() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("測定.img");
        std::fs::write(&path, [0u8; 4096]).unwrap();
        let image = Image::open(&path).unwrap();
        assert!(Image::open(&path) == Some(image));
        let before = Image::open(&path).unwrap();
        std::fs::write(&path, [0u8; 8192]).unwrap();
        assert!(Image::open(&path) != Some(before));
    }
}
