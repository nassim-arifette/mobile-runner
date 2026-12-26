//! A matching APK skips only its own install step. The comparison is fresh
//! for every device and never depends on names, versions or an install cache.
use super::{Fleet, Matrix, MatrixStep, Reply, Steps};
use crate::{android, install_file::Staged, tool_error};
use anyhow::{ensure, Context, Result};
use serde_json::{json, Value};
use std::path::Path;

impl MatrixStep {
    fn apk_path(&self) -> Result<&Path> {
        let path = Path::new(
            self.arguments["path"]
                .as_str()
                .context("Missing APK path")?,
        );
        ensure!(
            path.extension()
                .is_some_and(|ext| ext.eq_ignore_ascii_case("apk")),
            "skip_matching_apk requires an .apk file"
        );
        Ok(path)
    }

    pub(super) fn validate_install(&self) -> Result<()> {
        if let Some(package) = &self.skip_matching_apk {
            ensure!(
                self.name == "install",
                "skip_matching_apk requires an install step"
            );
            ensure!(
                android::valid_package(package),
                "Expected an Android package name for skip_matching_apk"
            );
            self.apk_path()?;
        }
        Ok(())
    }

    /// Direct MCP callers supply a file. Studio already wrote the upload
    /// and took its digest. Keep the same bytes alive until all jobs finish.
    pub(super) fn stage_install(&mut self) -> Result<()> {
        if self.skip_matching_apk.is_some() && self.staged.is_none() {
            let staged = Staged::apk(self.apk_path()?)?;
            self.arguments["path"] = json!(staged.path()?);
            self.staged = Some(staged);
        }
        Ok(())
    }

    pub(super) fn matches(&self, runner: &mut impl Steps) -> Result<bool> {
        let Some(package) = &self.skip_matching_apk else {
            return Ok(false);
        };
        let digest = self
            .staged
            .as_ref()
            .and_then(|file| file.receipt.as_deref())
            .context("Missing verified APK receipt")?;
        runner.apk_matches(package, digest)
    }
}

impl Fleet {
    /// Only the upload handler can pass in a staged file. Use the same
    /// admission and control checks as a run_matrix call.
    pub(crate) fn install_upload(&self, args: Value, file: Staged) -> Result<Reply> {
        let mut matrix: Matrix =
            serde_json::from_value(args).map_err(|e| tool_error::invalid(e.to_string()))?;
        let [step] = matrix.steps.as_mut_slice() else {
            anyhow::bail!("Expected one install step")
        };
        ensure!(step.name == "install", "Expected an install step");
        step.arguments["path"] = json!(file.path()?);
        step.staged = Some(file);
        self.matrix(matrix, crate::fleet::context::current_gate().as_deref())
    }
}
