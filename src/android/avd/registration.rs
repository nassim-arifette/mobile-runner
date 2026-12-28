//! Resolve the SDK's AVD registration once per inventory row. Only readers
//! use this path. Creation and removal stay with avdmanager.

use std::{
    fs,
    io::{ErrorKind, Read},
    path::{Path, PathBuf},
};

/// Bound metadata reads even if another tool is replacing its configuration.
pub(super) fn read_ini(path: &Path) -> std::io::Result<String> {
    const LIMIT: u64 = 64 * 1024;
    let metadata = path.metadata()?;
    if !metadata.is_file() || metadata.len() > LIMIT {
        return Err(ErrorKind::InvalidData.into());
    }
    let mut text = String::new();
    fs::File::open(path)?
        .take(LIMIT + 1)
        .read_to_string(&mut text)?;
    if text.len() as u64 > LIMIT {
        return Err(ErrorKind::InvalidData.into());
    }
    Ok(text)
}

/// A moved AVD can live anywhere on a local disk. A stale directory with
/// the original name must not supply screen or snapshot metadata.
pub(super) fn profile_dir(home: &Path, name: &str) -> Option<PathBuf> {
    if !super::valid_name(name) || matches!(name, "." | "..") {
        return None;
    }
    let file = home.join(format!("{name}.ini"));
    let conventional = || home.join(format!("{name}.avd"));
    let text = match read_ini(&file) {
        Ok(text) => text,
        Err(err) if err.kind() == ErrorKind::NotFound => return Some(conventional()),
        Err(_) => return None,
    };
    let mut paths = text
        .trim_start_matches('\u{feff}')
        .lines()
        .filter_map(|line| {
            let (key, value) = line.split_once('=')?;
            (key.trim() == "path").then_some(value.trim())
        });
    let Some(path) = paths.next() else {
        return Some(conventional());
    };
    let dir = Path::new(path);
    if paths.next().is_some() || !dir.is_absolute() || path.contains('\0') {
        return None;
    }
    #[cfg(windows)]
    {
        use std::path::{Component, Prefix};
        let Component::Prefix(prefix) = dir.components().next()? else {
            return None;
        };
        if !matches!(prefix.kind(), Prefix::Disk(_) | Prefix::VerbatimDisk(_)) {
            return None;
        }
    }
    Some(dir.to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;
    use anyhow::Result;

    #[test]
    fn use_conventional_folder_only_without_an_explicit_path() -> Result<()> {
        let root = tempfile::tempdir()?;
        let home = root.path();
        let data = home.join("Pixel.avd");
        let file = home.join("Pixel.ini");
        assert_eq!(profile_dir(home, "Pixel"), Some(data.clone()));
        fs::write(&file, "target=android-35\n")?;
        assert_eq!(profile_dir(home, "Pixel"), Some(data.clone()));
        let other = home.join("Moved AVD = 2");
        fs::write(
            &file,
            format!(
                "\u{feff}path = {}\r\npath.rel=avd/Pixel.avd\r\n",
                other.display()
            ),
        )?;
        assert_eq!(profile_dir(home, "Pixel"), Some(other));
        for value in [
            "path=".into(),
            "path=../Elsewhere.avd".into(),
            format!("path={0}\npath={0}\n", data.display()),
            format!("path={}\n{}", data.display(), "x".repeat(65536)),
        ] {
            fs::write(&file, value)?;
            assert_eq!(profile_dir(home, "Pixel"), None);
        }
        for name in ["..", ".", "../Pixel", "x/y", ""] {
            assert_eq!(profile_dir(home, name), None);
        }
        fs::remove_file(&file)?;
        fs::create_dir(&file)?;
        assert_eq!(profile_dir(home, "Pixel"), None);
        Ok(())
    }

    #[cfg(windows)]
    #[test]
    fn ignore_network_and_device_paths_in_registrations() -> Result<()> {
        let root = tempfile::tempdir()?;
        for path in [
            r"\\host\share\Pixel.avd",
            r"\\?\UNC\host\share\Pixel.avd",
            r"\\.\pipe\Pixel",
        ] {
            fs::write(root.path().join("Pixel.ini"), format!("path={path}"))?;
            assert!(profile_dir(root.path(), "Pixel").is_none());
        }
        Ok(())
    }
}
