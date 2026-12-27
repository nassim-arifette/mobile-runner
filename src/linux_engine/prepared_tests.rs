//! Exercise the file checks in the optional launcher without building x86Sim or starting WSL.
#[path = "../../setup/x86sim/prepared.rs"]
mod prepared;

use std::fs;

const UUID: [u8; 16] = [0x7b; 16];
const BUILD: u64 = 0x0059_567c_0006_005d;

fn image() -> Vec<u8> {
    // One block, relocation, fastmem site and link, 32 code bytes, and 16 bytes of pool.
    let mut image = vec![0; 160 + 24 + 8 + 24 + 16 + 32 + 16];
    image[..8].copy_from_slice(b"A64JC06\0");
    image[8..24].copy_from_slice(&UUID);
    for (offset, value) in [
        (24, BUILD),
        (32, 32),
        (40, 1),
        (56, 1),
        (64, 1),
        (144, 16),
        (152, 1),
    ] {
        image[offset..offset + 8].copy_from_slice(&value.to_le_bytes());
    }
    image
}

#[test]
fn read_only_the_selected_runtime_header() -> std::io::Result<()> {
    let dir = tempfile::tempdir()?;
    let file = dir.path().join("runtime λ");
    let mut header = [0; 104];
    header[88..].copy_from_slice(&UUID);
    assert_eq!(prepared::runtime_uuid(&file), None);
    fs::write(&file, header)?;
    assert_eq!(prepared::runtime_uuid(&file), None);
    header[..7].copy_from_slice(b"dyld_v1");
    fs::write(&file, &header[..103])?;
    assert_eq!(prepared::runtime_uuid(&file), None);
    fs::write(&file, header)?;
    assert_eq!(prepared::runtime_uuid(&file), Some(UUID));
    header[88..].fill(0);
    fs::write(&file, header)?;
    assert_eq!(prepared::runtime_uuid(&file), None);
    Ok(())
}

#[test]
fn renamed_or_unrelated_translations_keep_maintenance_enabled() -> std::io::Result<()> {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("expected.aot");
    fs::write(dir.path().join("previous.aot"), image())?;
    assert!(!prepared::matches(&path, UUID, BUILD));
    fs::write(&path, image())?;
    assert!(prepared::matches(&path, UUID, BUILD));
    assert!(!prepared::matches(&path, [0x2a; 16], BUILD));
    for change in [1, 1 << 20, 1 << 48] {
        assert!(!prepared::matches(&path, UUID, BUILD ^ change));
    }
    Ok(())
}

#[test]
fn short_or_malformed_images_keep_maintenance_enabled() -> std::io::Result<()> {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("partial.aot");
    let valid = image();
    for size in [0, 40, 159, 160, valid.len() - 1] {
        fs::write(&path, &valid[..size])?;
        assert!(!prepared::matches(&path, UUID, BUILD));
    }
    for offset in [0, 32, 40, 56, 64, 144, 152] {
        let mut bytes = valid.clone();
        bytes[offset..offset + 8].fill(0xff);
        fs::write(&path, bytes)?;
        assert!(!prepared::matches(&path, UUID, BUILD));
    }
    let mut empty = valid;
    empty[32..40].fill(0);
    empty.truncate(empty.len() - 32);
    fs::write(&path, empty)?;
    assert!(!prepared::matches(&path, UUID, BUILD));
    Ok(())
}

#[test]
#[cfg(unix)]
fn links_and_special_files_are_never_prepared_images() -> std::io::Result<()> {
    use std::os::unix::{fs::symlink, net::UnixListener};
    let dir = tempfile::tempdir()?;
    let source = dir.path().join("unrelated");
    let link = dir.path().join("linked.aot");
    fs::write(&source, image())?;
    symlink(source, &link)?;
    assert!(!prepared::matches(&link, UUID, BUILD));
    let socket = dir.path().join("socket.aot");
    let _listener = UnixListener::bind(&socket)?;
    assert!(!prepared::matches(&socket, UUID, BUILD));
    Ok(())
}
