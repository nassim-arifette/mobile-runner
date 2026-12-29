//! Stage a VM clone privately, then allocate its guest CID and publish atomically.

use super::{
    catalog::{copy_complete, read_vm_meta},
    lock_file,
};
use anyhow::{ensure, Context, Result};
use serde_json::Value;
#[cfg(any(windows, target_os = "linux"))]
use std::fs::File;
#[cfg(windows)]
use std::process::Stdio;
use std::{fs, path::Path, process::Command};

pub fn clone_vm(
    source: &Path,
    new_name: &str,
    width: Option<u32>,
    height: Option<u32>,
) -> Result<Value> {
    ensure!(
        !new_name.is_empty()
            && new_name.len() <= 64
            && !new_name.starts_with('-')
            && new_name
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | '.')),
        "invalid VM name"
    );
    ensure!(
        width.is_some() == height.is_some(),
        "specify both width and height"
    );
    if let (Some(w), Some(h)) = (width, height) {
        ensure!(
            (240..=1600).contains(&w) && (320..=3200).contains(&h),
            "invalid screen size"
        );
    }
    let src = source
        .canonicalize()
        .context("source VM folder not found")?;
    let disk = src.join("Disk.img");
    ensure!(
        disk.is_file() && !disk.is_symlink(),
        "source VM needs its own Disk.img"
    );
    ensure!(copy_complete(&src), "vphone image copy is incomplete");
    // The launcher locks the writable image. Never snapshot an image being
    // mutated by a managed guest. Concurrent readers can still share it.
    #[cfg(target_os = "linux")]
    let _source_guard = {
        let lock = |path| -> Result<_> {
            let file = File::open(path)?;
            file.try_lock_shared()
                .context("shut down the source VM before cloning")?;
            Ok(file)
        };
        let overlay = src.join("Disk.qcow2");
        (
            lock(disk)?,
            overlay.is_file().then(|| lock(overlay)).transpose()?,
        )
    };
    #[cfg(windows)]
    let _source_guard = {
        use std::os::windows::fs::OpenOptionsExt;
        // Only allow readers for the duration of the copy. A managed boot
        // tests for exclusive access to Disk.img before starting QEMU.
        File::options()
            .read(true)
            .share_mode(1)
            .open(disk)
            .context("shut down the source VM before cloning")?
    };
    let parent = src.parent().context("source VM has no parent directory")?;
    let dest = parent.join(new_name);
    ensure!(!dest.exists(), "a VM named {new_name} already exists");
    // Discovery scans one level. Keep even a slow full copy out of sight until
    // all data and metadata are ready, and clean it up automatically on error.
    let staging = tempfile::tempdir_in(parent)?;
    let copy = staging.path().join("vm");
    copy_tree(&src, &copy)?;
    for name in [
        "Disk.img",
        "Disk.qcow2",
        "nvram.bin",
        "SEPStorage",
        "cid",
        "gfx-res",
        "gfx-res.3x",
    ] {
        ensure!(
            !copy.join(name).is_symlink(),
            "source VM contains a shared {name}"
        );
    }
    if let (Some(w), Some(h)) = (width, height) {
        fs::write(copy.join("gfx-res"), format!("{w}x{h}\n"))?;
        fs::write(copy.join("gfx-res.3x"), format!("{}x{}\n", w * 3, h * 3))?;
    }
    publish(parent, &copy, &dest, new_name)?;
    Ok(read_vm_meta(&dest.canonicalize().unwrap_or(dest)))
}

fn copy_tree(src: &Path, copy: &Path) -> Result<()> {
    #[cfg(unix)]
    {
        let mut cmd = Command::new("cp");
        cmd.arg("-a");
        #[cfg(target_os = "linux")]
        cmd.arg("--reflink=auto");
        let status = crate::proc::start(cmd.arg(src).arg(copy))
            .and_then(|mut child| child.wait())
            .context("failed to clone VM")?;
        ensure!(status.success(), "VM copy failed with {status}");
    }
    #[cfg(windows)]
    {
        let status = Command::new("robocopy")
            .arg(src)
            .arg(copy)
            .args([
                "/E",
                "/NFL",
                "/NDL",
                "/NJH",
                "/NJS",
                "/R:0",
                "/W:0",
                "/XJ",
                "/XF",
                ".mobile-runner.lock",
            ])
            .stdout(Stdio::null())
            .status()
            .context("failed to clone VM with robocopy")?;
        ensure!(status.code().unwrap_or(16) < 8, "robocopy failed");
    }
    Ok(())
}

fn publish(parent: &Path, copy: &Path, dest: &Path, new_name: &str) -> Result<()> {
    // Serialize only CID selection and the atomic publication, never the copy.
    let lock = lock_file(&parent.join(".mobile-runner-clone.lock"))?;
    lock.lock()?;
    ensure!(
        !dest.exists() && !dest.is_symlink(),
        "a VM named {new_name} already exists"
    );
    let mut used_cids = std::collections::BTreeSet::new();
    for entry in fs::read_dir(parent)? {
        if let Ok(s) = fs::read_to_string(entry?.path().join("cid")) {
            if let Ok(cid) = s.trim().parse::<u32>() {
                used_cids.insert(cid);
            }
        }
    }
    let next_cid = (10..u32::MAX)
        .find(|cid| !used_cids.contains(cid))
        .context("no free guest CID")?;
    fs::write(copy.join("cid"), format!("{next_cid}\n"))?;
    fs::rename(copy, dest)?;
    Ok(())
}

#[cfg(all(test, target_os = "linux"))]
mod tests {
    use super::*;
    use std::thread;

    #[test]
    fn clone_publishes_distinct_cids_and_rejects_live_disks() -> Result<()> {
        let root = tempfile::tempdir()?;
        let src = root.path().join("base");
        fs::create_dir(&src)?;
        fs::write(src.join("Disk.img"), b"fixture")?;
        fs::write(src.join("cid"), "10")?;
        let locked = File::open(src.join("Disk.img"))?;
        locked.lock()?;
        assert!(clone_vm(&src, "busy", None, None).is_err());
        drop(locked);
        assert!(!root.path().join("busy").exists());
        assert!(clone_vm(&src, "invalid", Some(0), Some(320)).is_err());
        assert!(!root.path().join("invalid").exists());
        let (one, two) = thread::scope(|s| {
            let a = s.spawn(|| clone_vm(&src, "one", Some(400), Some(800)));
            let b = s.spawn(|| clone_vm(&src, "two", None, None));
            (a.join().unwrap(), b.join().unwrap())
        });
        let (one, two) = (one?, two?);
        assert_ne!(one["cid"], two["cid"]);
        assert_ne!(one["cid"], 10);
        assert_ne!(two["cid"], 10);
        assert_eq!(one["screen"], "400×800");
        assert_eq!(fs::read(root.path().join("two/Disk.img"))?, b"fixture");
        assert!(clone_vm(&src, "one", None, None).is_err());
        Ok(())
    }
}
