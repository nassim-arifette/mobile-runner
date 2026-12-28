//! Identify the saved RAM format separately from any evidence of sharing.

use std::path::{Path, PathBuf};

pub(super) struct QuickBoot {
    dir: PathBuf,
    pub(super) file_backed: bool,
}

impl QuickBoot {
    pub(super) fn find(avd: &str) -> Option<Self> {
        if !super::valid_name(avd) {
            return None;
        }
        let dir = super::avd_home_dir()?
            .join(format!("{avd}.avd"))
            .join("snapshots/default_boot");
        Self::inspect(&dir)
    }

    fn inspect(dir: &Path) -> Option<Self> {
        let size = |name| {
            dir.join(name)
                .metadata()
                .ok()
                .filter(|m| m.is_file())
                .map_or(0, |m| m.len())
        };
        if size("snapshot.pb") == 0 {
            return None;
        }
        let file_backed = size("ram.img") > 0;
        // The SDK also writes a small ram.bin index for a file-backed
        // image (329 or 337 bytes on our hosts). Ignore a leftover index
        // smaller than one 4 KiB page when the image itself is absent.
        if !file_backed && size("ram.bin") < 4096 {
            return None;
        }
        Some(Self {
            dir: dir.to_owned(),
            file_backed,
        })
    }

    pub(super) fn image(&self) -> Option<PathBuf> {
        self.file_backed.then(|| self.dir.join("ram.img"))
    }

    pub(super) fn ram_mib(&self) -> Option<u32> {
        saved_ram_mib(&self.dir)
    }
}

/// Report only the recorded hardware size. The SDK can still reject a
/// snapshot because of other hardware, image or emulator version changes.
fn saved_ram_mib(dir: &Path) -> Option<u32> {
    use std::io::Read;
    let file = std::fs::File::open(dir.join("hardware.ini")).ok()?;
    let mut text = String::new();
    file.take(65537).read_to_string(&mut text).ok()?;
    if text.len() > 65536 {
        return None;
    }
    let mut fields = text.lines().filter_map(|line| {
        let (key, value) = line.split_once('=')?;
        (key.trim() == "hw.ramSize").then_some(value.trim())
    });
    let field = fields.next()?;
    let mib = field.strip_suffix('M').unwrap_or(field).parse().ok()?;
    (fields.next().is_none() && (1..=32768).contains(&mib)).then_some(mib)
}

#[cfg(test)]
mod tests {
    use super::*;
    use anyhow::Result;

    #[test]
    fn quick_boot_detects_serialized_ram_without_assuming_shared_pages() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let root = dir.path();
        let data = root.join("ram.bin");
        std::fs::write(&data, [1; 8192])?;
        assert!(QuickBoot::inspect(root).is_none());
        std::fs::write(root.join("snapshot.pb"), b"metadata")?;
        let state = QuickBoot::inspect(root).unwrap();
        assert!(!state.file_backed);
        assert!(state.image().is_none());
        // Some SDKs also write a small ram.bin index next to the RAM image.
        std::fs::write(&data, [1; 337])?;
        assert!(QuickBoot::inspect(root).is_none());
        std::fs::write(root.join("ram.img"), b"ram")?;
        assert_eq!(
            QuickBoot::inspect(root).unwrap().image(),
            Some(root.join("ram.img"))
        );
        Ok(())
    }

    #[test]
    fn quick_boot_requires_both_ram_and_snapshot_metadata() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let root = dir.path();
        assert!(QuickBoot::inspect(root).is_none());
        std::fs::write(root.join("ram.img"), b"ram")?;
        assert!(QuickBoot::inspect(root).is_none());
        std::fs::write(root.join("snapshot.pb"), b"")?;
        assert!(QuickBoot::inspect(root).is_none());
        std::fs::write(root.join("snapshot.pb"), b"metadata")?;
        assert_eq!(
            QuickBoot::inspect(root).unwrap().image(),
            Some(root.join("ram.img"))
        );
        assert_eq!(saved_ram_mib(root), None);
        let hw = root.join("hardware.ini");
        for (text, expected) in [
            ("avd.name = λ\r\nhw.ramSize = 640\r\n", Some(640)),
            ("hw.ramSize=512M", Some(512)),
            ("hw.ramSize=0", None),
            ("hw.ramSize=512\nhw.ramSize=2560", None),
            ("disk.size=1000", None),
        ] {
            std::fs::write(&hw, text)?;
            assert_eq!(saved_ram_mib(root), expected);
        }
        Ok(())
    }
}
