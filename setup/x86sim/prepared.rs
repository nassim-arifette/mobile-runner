//! Fast compatibility check for the optional x86Sim 0.22.0 and 0.22.1 upkeep deferral.
//! Read only the dyld identity and A64JC06 header, even for a sparse image.
//! A partial training set can be usable. Coverage still needs a full AOT status check.
use std::fs::File;
use std::io::Read;
use std::path::Path;

fn header<const N: usize>(path: &Path) -> Option<([u8; N], u64)> {
    if !path.symlink_metadata().ok()?.is_file() {
        return None;
    }
    let mut file = File::open(path).ok()?;
    let size = file.metadata().ok()?.len();
    let mut bytes = [0; N];
    file.read_exact(&mut bytes).ok()?;
    Some((bytes, size))
}

pub fn runtime_uuid(path: &Path) -> Option<[u8; 16]> {
    let (bytes, _) = header::<0x68>(path)?;
    let uuid = bytes[0x58..].try_into().ok()?;
    (bytes.starts_with(b"dyld_v1") && uuid != [0; 16]).then_some(uuid)
}

pub fn matches(path: &Path, uuid: [u8; 16], build: u64) -> bool {
    let Some((bytes, size)) = header::<160>(path) else {
        return false;
    };
    let field = |at: usize| u64::from_le_bytes(bytes[at..at + 8].try_into().unwrap());
    if !bytes.starts_with(b"A64JC06\0")
        || bytes[8..24] != uuid
        || field(24) != build
        || field(32) == 0
        || field(40) == 0
    {
        return false;
    }
    // As in the pinned launcher's aot::assemble: blocks, relocations, fastmem
    // sites, links, code and constant pool. Compare logical file lengths.
    let sections = [(40, 24), (56, 8), (64, 24), (152, 16), (32, 1), (144, 1)];
    let expected = sections.into_iter().try_fold(160u64, |total, (at, width)| {
        total.checked_add(field(at).checked_mul(width)?)
    });
    expected == Some(size)
}
