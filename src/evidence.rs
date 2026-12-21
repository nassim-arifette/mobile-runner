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

/// The directory that holds one `run-*` directory per matrix report.
pub(crate) fn root() -> Result<PathBuf> {
    Ok(std::path::absolute(proc::home().join("reports"))?)
}

fn max_reports() -> usize {
    std::env::var("MOBILE_MAX_REPORTS")
        .ok()
        .and_then(|v| v.trim().parse().ok())
        .unwrap_or(50)
}

fn prune_old_reports(root: &Path, keep: usize) {
    if keep == 0 {
        return;
    }
    let Ok(rd) = fs::read_dir(root) else {
        return;
    };
    let mut runs: Vec<(std::time::SystemTime, PathBuf)> = rd
        .flatten()
        .filter_map(|entry| {
            let name = entry.file_name();
            let name = name.to_str()?;
            if !run_name(name) {
                return None;
            }
            let meta = entry.metadata().ok()?;
            if !meta.is_dir() {
                return None;
            }
            let mtime = meta.modified().unwrap_or(std::time::UNIX_EPOCH);
            Some((mtime, entry.path()))
        })
        .collect();
    if runs.len() <= keep {
        return;
    }
    runs.sort_by_key(|(mtime, _)| *mtime);
    let drop_count = runs.len() - keep;
    for (_, path) in runs.into_iter().take(drop_count) {
        let _ = fs::remove_dir_all(path);
    }
}

fn new_directory() -> Result<PathBuf> {
    let root = root()?;
    fs::create_dir_all(&root)?;
    let keep = max_reports();
    if keep > 0 {
        prune_old_reports(&root, keep.saturating_sub(1));
    }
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
        // Callers can still request snapshots in the live response; build the
        // sanitized report directly without cloning potentially huge snapshots.
        let mut report = serde_json::Map::new();
        report.insert("schema".into(), json!(1));
        if let Some(obj) = result.as_object() {
            for (k, v) in obj {
                if k == "results" {
                    let rows: Vec<Value> = v
                        .as_array()
                        .into_iter()
                        .flatten()
                        .map(|row| {
                            let Some(row_obj) = row.as_object() else {
                                return row.clone();
                            };
                            let mut sanitized = serde_json::Map::with_capacity(row_obj.len());
                            let is_type_text = row_obj.get("tool") == Some(&json!("type_text"));
                            for (rk, rv) in row_obj {
                                if rk == "snapshot" {
                                    continue;
                                }
                                if rk == "error" && is_type_text {
                                    sanitized.insert(rk.clone(), json!("text input failed"));
                                } else {
                                    sanitized.insert(rk.clone(), rv.clone());
                                }
                            }
                            Value::Object(sanitized)
                        })
                        .collect();
                    report.insert(k.clone(), Value::Array(rows));
                } else {
                    report.insert(k.clone(), v.clone());
                }
            }
        }
        let report = Value::Object(report);
        match fs::write(&path, serde_json::to_vec_pretty(&report).unwrap()) {
            Ok(()) => result["report"] = json!(path.to_string_lossy()),
            Err(e) => result["report_error"] = json!(format!("writing {}: {e}", path.display())),
        }
    }
}

/// Largest evidence file that Studio serves.
pub(crate) const SERVE_MAX: u64 = 16 * 1024 * 1024;

/// A report directory name: `run-` and 1–64 of `[A-Za-z0-9_-]`.
fn run_name(name: &str) -> bool {
    name.strip_prefix("run-").is_some_and(|id| {
        (1..=64).contains(&id.len())
            && id
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-'))
    })
}

/// Windows opens a device for these names, whatever the extension.
fn device_name(stem: &str) -> bool {
    let first = stem.split('.').next().unwrap_or_default();
    let upper = first.to_ascii_uppercase();
    let numbered = upper.len() == 4
        && (upper.starts_with("COM") || upper.starts_with("LPT"))
        && upper.as_bytes()[3].is_ascii_digit();
    numbered || matches!(upper.as_str(), "CON" | "PRN" | "AUX" | "NUL")
}

/// Checks an evidence file name and returns its media type. The name is 1–96
/// of `[A-Za-z0-9_.-]`, without a leading dot or `..`, then `.png`, `.log`,
/// `.txt` or `.json` in lower case.
fn media_type(name: &str) -> Option<&'static str> {
    let (stem, ext) = name.rsplit_once('.')?;
    let mime = match ext {
        "png" => "image/png",
        "log" | "txt" => "text/plain; charset=utf-8",
        "json" => "application/json",
        _ => return None,
    };
    let valid = (1..=96).contains(&stem.len())
        && !name.starts_with('.')
        && !name.contains("..")
        && stem
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'.' | b'-'))
        && !device_name(stem);
    valid.then_some(mime)
}

/// Reads `<run-dir>/<file>` from the reports directory `root` for Studio and
/// returns its media type and bytes. Any refusal returns None, so callers can
/// answer 404 without revealing whether a file exists: a name outside the
/// allowlists, a path that resolves outside `root` through a link, anything
/// other than a regular file, a file over 16 MiB, or an I/O error.
pub(crate) fn serve(root: &Path, path: &str) -> Option<(&'static str, Vec<u8>)> {
    let (run, name) = path.split_once('/')?;
    let mime = media_type(name)?;
    if !run_name(run) {
        return None;
    }
    let root = fs::canonicalize(root).ok()?;
    let file = fs::canonicalize(root.join(run).join(name)).ok()?;
    // Once links are resolved, the file must sit in a directory of the root.
    if file.strip_prefix(&root).ok()?.components().count() != 2
        || !fs::metadata(&file).ok()?.is_file()
    {
        return None;
    }
    let handle = fs::File::open(&file).ok()?;
    let meta = handle.metadata().ok()?;
    if !meta.is_file() || meta.len() > SERVE_MAX {
        return None;
    }
    // The file may grow after the check, so the read is bounded as well.
    let bytes = proc::read_limited(handle, SERVE_MAX as usize).ok()?;
    Some((mime, bytes))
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

    #[test]
    fn prunes_oldest_run_directories_above_limit() -> Result<()> {
        let dir = tempfile::tempdir()?;
        for name in ["run-a", "run-b", "run-c", "run-d", "keep-other"] {
            fs::create_dir(dir.path().join(name))?;
            std::thread::sleep(std::time::Duration::from_millis(15));
        }
        prune_old_reports(dir.path(), 2);
        let mut left: Vec<String> = fs::read_dir(dir.path())?
            .flatten()
            .map(|e| e.file_name().to_string_lossy().into_owned())
            .collect();
        left.sort();
        assert_eq!(left, vec!["keep-other", "run-c", "run-d"]);
        Ok(())
    }

    const PNG: &[u8] = b"\x89PNG\r\n\x1a\nIEND\xaeB\x60\x82";

    /// A reports directory inside a parent that also holds a private file.
    fn reports() -> (tempfile::TempDir, PathBuf) {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("reports");
        let run = root.join("run-Ab3_x-9");
        fs::create_dir_all(&run).unwrap();
        fs::write(run.join("target-1.png"), PNG).unwrap();
        fs::write(run.join("target-1.log"), "app ✓\nline 2\n").unwrap();
        fs::write(run.join("report.json"), br#"{"schema":1}"#).unwrap();
        fs::write(run.join("notes.v2.txt"), "Unicode ✓").unwrap();
        fs::write(dir.path().join("secret.txt"), "private").unwrap();
        fs::write(root.join("secret.txt"), "not in a run").unwrap();
        (dir, root)
    }

    #[test]
    fn serves_report_files_with_their_media_type() {
        let (_dir, root) = reports();
        let cases = [
            ("target-1.png", "image/png", PNG.to_vec()),
            (
                "target-1.log",
                "text/plain; charset=utf-8",
                "app ✓\nline 2\n".into(),
            ),
            (
                "report.json",
                "application/json",
                br#"{"schema":1}"#.to_vec(),
            ),
            (
                "notes.v2.txt",
                "text/plain; charset=utf-8",
                "Unicode ✓".into(),
            ),
        ];
        for (name, mime, bytes) in cases {
            let path = format!("run-Ab3_x-9/{name}");
            assert_eq!(serve(&root, &path), Some((mime, bytes)), "{name}");
        }
        // The longest accepted names.
        let run = format!("run-{}", "r".repeat(64));
        let name = format!("{}.json", "f".repeat(96));
        fs::create_dir(root.join(&run)).unwrap();
        fs::write(root.join(&run).join(&name), b"{}").unwrap();
        assert!(serve(&root, &format!("{run}/{name}")).is_some());
        // The root may be given through a non-canonical path.
        let indirect = root.join("run-Ab3_x-9").join("..");
        assert!(serve(&indirect, "run-Ab3_x-9/report.json").is_some());
    }

    #[test]
    fn refuses_names_outside_the_allowlists() {
        let (_dir, root) = reports();
        let long_run = format!("run-{}/report.json", "r".repeat(65));
        let long_name = format!("run-Ab3_x-9/{}.json", "f".repeat(97));
        // Over-long names are refused even when the files exist.
        let long_dir = root.join(long_run.split('/').next().unwrap());
        fs::create_dir(&long_dir).unwrap();
        fs::write(long_dir.join("report.json"), b"{}").unwrap();
        fs::write(root.join("run-Ab3_x-9").join(&long_name[12..]), b"{}").unwrap();
        fs::create_dir(root.join("other")).unwrap();
        fs::write(root.join("other").join("report.json"), b"{}").unwrap();
        fs::write(root.join("run-Ab3_x-9").join(".hidden.json"), b"{}").unwrap();
        fs::write(root.join("run-Ab3_x-9").join("page.html"), b"<script>").unwrap();
        let refused = [
            "",
            "run-Ab3_x-9",
            "run-Ab3_x-9/",
            "/run-Ab3_x-9/report.json",
            "run-Ab3_x-9//report.json",
            "run-Ab3_x-9/report.json/",
            "run-Ab3_x-9/./report.json",
            // Traversal, plain or encoded, with either separator.
            "../secret.txt",
            "run-Ab3_x-9/../secret.txt",
            "run-Ab3_x-9/../../secret.txt",
            "run-Ab3_x-9/..\\..\\secret.txt",
            "run-Ab3_x-9\\..\\secret.txt/x.txt",
            "run-Ab3_x-9/..%2F..%2Fsecret.txt",
            "run-Ab3_x-9%2F..%2F..%2Fsecret.txt/x.txt",
            "%2e%2e/secret.txt",
            "run-%2e%2e/secret.txt",
            "run-..%5Csecret/x.txt",
            "run-Ab3_x-9/%2e%2e%2fsecret.txt",
            "run-Ab3_x-9/report%2ejson",
            // Absolute paths and other directories.
            "run-Ab3_x-9//etc/passwd",
            "run-Ab3_x-9/C:\\secret.txt",
            "run-Ab3_x-9/C:secret.txt",
            "C:/secret.txt",
            "other/report.json",
            "Run-Ab3_x-9/report.json",
            "run-/report.json",
            "run-a.b/report.json",
            "run-a b/report.json",
            long_run.as_str(),
            // Names, extensions and Windows aliases.
            "run-Ab3_x-9/.hidden.json",
            "run-Ab3_x-9/..json",
            "run-Ab3_x-9/.png",
            "run-Ab3_x-9/report..json",
            "run-Ab3_x-9/page.html",
            "run-Ab3_x-9/target-1.PNG",
            "run-Ab3_x-9/target-1.svg",
            "run-Ab3_x-9/target-1.png.exe",
            "run-Ab3_x-9/target-1",
            "run-Ab3_x-9/target-1.png ",
            "run-Ab3_x-9/target-1.png.",
            "run-Ab3_x-9/target-1.png::$DATA",
            "run-Ab3_x-9/TARGET~1.PNG",
            "run-Ab3_x-9/target-1.png?raw=1",
            "run-Ab3_x-9/target-1.png#x",
            "run-Ab3_x-9/target\0.png",
            "run-Ab3_x-9/tärget.png",
            "run-Ab3_x-9/CON.txt",
            "run-Ab3_x-9/nul.log",
            "run-Ab3_x-9/Com1.png",
            "run-Ab3_x-9/lpt9.json",
            "run-Ab3_x-9/aux.report.json",
            long_name.as_str(),
            // Valid names that do not exist.
            "run-Ab3_x-9/target-2.png",
            "run-missing/report.json",
        ];
        for path in refused {
            assert_eq!(serve(&root, path), None, "{path:?}");
        }
        assert!(serve(&root.join("missing"), "run-Ab3_x-9/report.json").is_none());
    }

    #[test]
    fn serves_regular_files_up_to_16_mib_only() {
        let (_dir, root) = reports();
        let run = root.join("run-Ab3_x-9");
        fs::create_dir(run.join("folder.png")).unwrap();
        assert_eq!(serve(&root, "run-Ab3_x-9/folder.png"), None);
        let big = fs::File::create(run.join("big.png")).unwrap();
        big.set_len(SERVE_MAX).unwrap();
        let (_, bytes) = serve(&root, "run-Ab3_x-9/big.png").unwrap();
        assert_eq!(bytes.len() as u64, SERVE_MAX);
        big.set_len(SERVE_MAX + 1).unwrap();
        assert_eq!(serve(&root, "run-Ab3_x-9/big.png"), None);
        // A file in place of a run directory.
        fs::write(root.join("run-file"), b"{}").unwrap();
        assert_eq!(serve(&root, "run-file/report.json"), None);
    }

    #[test]
    fn links_cannot_escape_the_reports_directory() {
        let (dir, root) = reports();
        let run = root.join("run-Ab3_x-9");
        let outside = dir.path().join("secret.txt");
        #[cfg(unix)]
        let (file_link, dir_link) = (
            std::os::unix::fs::symlink(&outside, run.join("escape.txt")),
            std::os::unix::fs::symlink(dir.path(), root.join("run-escape")),
        );
        #[cfg(windows)]
        let (file_link, dir_link) = (
            std::os::windows::fs::symlink_file(&outside, run.join("escape.txt")),
            // Junctions need no privilege, unlike symbolic links.
            std::process::Command::new("cmd")
                .arg("/C")
                .arg("mklink")
                .arg("/J")
                .arg(root.join("run-escape"))
                .arg(dir.path())
                .output()
                .map_err(|e| e.to_string())
                .and_then(|o| {
                    o.status
                        .success()
                        .then_some(())
                        .ok_or_else(|| "mklink failed".to_owned())
                }),
        );
        if let Err(e) = &file_link {
            eprintln!("skipped the file link case, links are unavailable: {e}");
        }
        if let Err(e) = &dir_link {
            eprintln!("skipped the directory link case, links are unavailable: {e}");
        }
        if file_link.is_ok() {
            assert_eq!(serve(&root, "run-Ab3_x-9/escape.txt"), None);
            // A link that stays within a run directory is still served.
            #[cfg(unix)]
            std::os::unix::fs::symlink(run.join("report.json"), run.join("alias.json")).unwrap();
            #[cfg(windows)]
            std::os::windows::fs::symlink_file(run.join("report.json"), run.join("alias.json"))
                .unwrap();
            assert!(serve(&root, "run-Ab3_x-9/alias.json").is_some());
        }
        if dir_link.is_ok() {
            assert!(root.join("run-escape").join("secret.txt").exists());
            assert_eq!(serve(&root, "run-escape/secret.txt"), None);
        }
    }
}
