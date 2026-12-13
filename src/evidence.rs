//! Opt-in local evidence for a matrix. Each target is captured under the
//! same session lock as its actions, before any other agent can move the UI.
use crate::{actions::Runner, proc};
use anyhow::{ensure, Context, Result};
use serde::Deserialize;
use serde_json::{json, Value};
use std::{
    fs,
    path::{Path, PathBuf},
    sync::OnceLock,
};

#[derive(Default, Deserialize, schemars::JsonSchema)]
#[serde(rename_all = "snake_case")]
enum When {
    #[default]
    Failure,
    Always,
}

#[derive(Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct Options {
    /// Capture failed targets only (default) or every target.
    #[serde(default)]
    when: When,
    /// Include recent logs. Device logs can contain sensitive data from other apps.
    #[serde(default)]
    logs: bool,
    /// Required for log capture on vphone. Use the iOS executable name.
    process: Option<String>,
}

pub(crate) fn tail(text: &str, lines: usize) -> &str {
    let start = text.ceil_char_boundary(text.len().saturating_sub(64 * 1024));
    let text = text[start..].trim_end_matches(['\r', '\n']);
    let index = text.rmatch_indices('\n').nth(lines.saturating_sub(1));
    index.map_or(text, |(pos, _)| &text[pos + 1..])
}

fn new_directory() -> Result<PathBuf> {
    let root = std::path::absolute(proc::home().join("reports"))?;
    fs::create_dir_all(&root)?;
    let mut builder = tempfile::Builder::new();
    builder.prefix("run-").rand_bytes(14);
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        builder.permissions(fs::Permissions::from_mode(0o700));
    }
    Ok(builder.tempdir_in(root)?.keep())
}

#[derive(Default)]
pub(crate) struct Report {
    directory: OnceLock<Result<PathBuf, String>>,
}

fn record(files: &mut Value, key: &str, result: Result<String>) {
    match result {
        Ok(name) => files[key] = json!(name),
        Err(e) => files[format!("{key}_error")] = json!(format!("{e:#}")),
    }
}

fn screenshot(runner: &mut Runner, dir: &Path, index: usize) -> Result<String> {
    let png = runner.frame()?.png()?;
    ensure!(
        png.starts_with(b"\x89PNG\r\n\x1a\n") && png.ends_with(b"IEND\xaeB\x60\x82"),
        "invalid PNG screenshot"
    );
    let name = format!("target-{index}.png");
    fs::write(dir.join(&name), png).context("writing screenshot")?;
    Ok(name)
}

impl Report {
    pub(crate) fn collect(
        &self,
        runner: &mut Runner,
        opts: &Options,
        index: usize,
        row: &mut Value,
    ) {
        row["engine"] = json!(runner.engine());
        if matches!(opts.when, When::Failure) && row["ok"] == true {
            return;
        }
        let Ok(dir) = self
            .directory
            .get_or_init(|| new_directory().map_err(|e| format!("{e:#}")))
        else {
            return;
        };
        // Never derive a path from a client-supplied target, ID, or step.
        let mut files = json!({});
        record(&mut files, "screenshot", screenshot(runner, dir, index));
        if opts.logs {
            let log = runner
                .recent_logs(80, opts.process.as_deref())
                .and_then(|text| {
                    let name = format!("target-{index}.log");
                    fs::write(dir.join(&name), text).context("writing logs")?;
                    Ok(name)
                });
            record(&mut files, "log", log);
        }
        row["evidence"] = files;
    }

    pub(crate) fn finish(self, result: &mut Value) {
        let Some(dir) = self.directory.into_inner() else {
            return;
        };
        let dir = match dir {
            Ok(dir) => dir,
            Err(error) => {
                result["report_error"] = json!(error);
                return;
            }
        };
        let path = dir.join("report.json");
        // Do not persist input arguments, pasted text or accessibility trees.
        // Callers can still request snapshots in the live response.
        let mut report = result.clone();
        report["schema"] = json!(1);
        for row in report["results"].as_array_mut().unwrap() {
            row.as_object_mut().unwrap().remove("snapshot");
            if row["tool"] == "type_text" {
                row["error"] = json!("text input failed");
            }
        }
        match fs::write(&path, serde_json::to_vec_pretty(&report).unwrap()) {
            Ok(()) => result["report"] = json!(path.to_string_lossy()),
            Err(e) => result["report_error"] = json!(format!("writing {}: {e}", path.display())),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn log_tail_is_byte_and_line_bounded_with_unicode() {
        assert_eq!(tail("old\r\nnew\nmore\n", 2), "new\nmore");
        assert_eq!(tail("only", 80), "only");
        let long = "€".repeat(30000);
        let end = tail(&long, 2);
        assert!(end.len() <= 65536 && end.len() >= 65534);
        assert_eq!(tail("", 1), "");
    }
}
