//! One immutable build per delivery. The digest is computed locally and
//! never accepted from an MCP caller or an HTTP header.
use anyhow::{ensure, Context, Result};
use ring::digest;
use std::{fs::File, io::Read, path::Path};
use tempfile::TempPath;

pub(crate) const LIMIT: usize = 256 * 1024 * 1024;

/// A group upload hashes the archive once as it arrives. Only a single
/// installed APK can also be compared with its original archive.
struct UploadBody<R> {
    input: R,
    digest: Option<digest::Context>,
}

impl<R: Read> Read for UploadBody<R> {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        let n = self.input.read(buf)?;
        if let Some(ctx) = &mut self.digest {
            ctx.update(&buf[..n]);
        }
        Ok(n)
    }
}

impl<R> UploadBody<R> {
    fn receipt(self) -> Option<String> {
        let digest = self.digest?.finish();
        Some(digest.as_ref().iter().map(|b| format!("{b:02x}")).collect())
    }
}

pub(crate) struct Staged {
    path: TempPath,
    pub receipt: Option<String>,
}

impl Staged {
    pub fn path(&self) -> Result<&str> {
        self.path.to_str().context("Upload path is not valid UTF-8")
    }

    pub fn apk(path: &Path) -> Result<Self> {
        let metadata = path.metadata().context("APK metadata")?;
        ensure!(metadata.is_file(), "Expected an APK file");
        ensure!(metadata.len() <= LIMIT as u64, "APK exceeds 256 MiB");
        Self::read(
            File::open(path).context("Opening APK")?,
            "apk",
            Some(metadata.len()),
            true,
        )
    }

    pub fn read(input: impl Read, ext: &str, expected: Option<u64>, hash: bool) -> Result<Self> {
        ensure!(matches!(ext, "apk" | "ipa"), "Invalid build type");
        let mut tmp = tempfile::Builder::new()
            .suffix(&format!(".{ext}"))
            .tempfile()?;
        let mut body = UploadBody {
            input: input.take(LIMIT as u64 + 1),
            digest: hash.then(|| digest::Context::new(&digest::SHA256)),
        };
        let bytes = std::io::copy(&mut body, tmp.as_file_mut())?;
        ensure!(bytes <= LIMIT as u64, "upload exceeds 256 MiB");
        ensure!(expected.is_none_or(|len| len == bytes), "incomplete upload");
        ensure!(bytes != 0, "empty upload");
        // Close the writer before Windows installer processes open the file.
        Ok(Self {
            path: tmp.into_temp_path(),
            receipt: body.receipt(),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn one_streaming_receipt_covers_exactly_the_accepted_bytes() -> Result<()> {
        for enabled in [true, false] {
            let mut reader = UploadBody {
                input: (&b"abc-extra"[..]).take(3),
                digest: enabled.then(|| digest::Context::new(&digest::SHA256)),
            };
            let mut body = [0; 3];
            reader.read_exact(&mut body[..1])?;
            reader.read_exact(&mut body[1..])?;
            assert_eq!(body, *b"abc");
            assert_eq!(
                reader.receipt().as_deref(),
                enabled
                    .then_some("ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad")
            );
        }
        Ok(())
    }

    #[test]
    fn ipa_receipt_covers_the_archive_before_extraction() -> Result<()> {
        let staged = Staged::read(&b"abc"[..], "ipa", Some(3), true)?;
        assert_eq!(
            staged.receipt.as_deref(),
            Some("ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad")
        );
        assert!(staged.path()?.ends_with(".ipa"));
        assert!(Staged::read(&b"a"[..], "ipa", Some(2), true).is_err());
        assert!(Staged::read(&b"a"[..], "zip", Some(1), true).is_err());
        Ok(())
    }

    #[test]
    fn a_delivery_cannot_switch_builds_after_the_digest_check() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let source = dir.path().join("Test λ.apk");
        std::fs::write(&source, b"abc")?;
        let staged = Staged::apk(&source)?;
        let delivered = staged.path()?.to_owned();
        std::fs::write(&source, b"def")?;
        assert_eq!(std::fs::read(&delivered)?, b"abc");
        assert_eq!(
            staged.receipt.as_deref(),
            Some("ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad")
        );
        drop(staged);
        assert!(!Path::new(&delivered).exists());
        assert!(Staged::read(&b""[..], "apk", None, true).is_err());
        assert!(Staged::read(&b"a"[..], "apk", Some(2), true).is_err());
        Ok(())
    }
}
