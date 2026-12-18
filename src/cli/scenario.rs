//! Execute a JSON scenario in order and emit one result per completed step.
use crate::actions::Reply;
use anyhow::{bail, Context, Result};
use serde::Deserialize;
use serde_json::{json, Value};
use std::{
    fs,
    io::{self, Write},
    path::{Path, PathBuf},
};

#[derive(Debug, PartialEq)]
pub(super) struct Scenario {
    pub(super) join: bool,
    pub(super) path: PathBuf,
    pub(super) artifacts: PathBuf,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Step {
    name: String,
    #[serde(default = "empty_arguments")]
    arguments: Value,
}

fn empty_arguments() -> Value {
    json!({})
}

impl Scenario {
    pub(super) fn parse(mut args: impl Iterator<Item = String>) -> Result<Self> {
        let first = args.next().context("provide a JSON scenario")?;
        let join = first == "--join";
        let path = if join {
            args.next()
                .context("provide a JSON scenario after --join")?
        } else {
            first
        };
        let artifacts = args
            .next()
            .map(PathBuf::from)
            .unwrap_or_else(|| "artifacts".into());
        if args.next().is_some() || artifacts == Path::new("--join") {
            bail!("use run [--join] SCENARIO.json [ARTIFACT_DIR]");
        }
        Ok(Self {
            join,
            path: path.into(),
            artifacts,
        })
    }

    pub(super) fn execute(self, call: impl Fn(&str, Value) -> Result<Reply>) -> Result<()> {
        let steps = serde_json::from_slice(&fs::read(self.path)?)?;
        run_steps(steps, &self.artifacts, call, io::stdout())
    }
}

fn run_steps(
    steps: Vec<Step>,
    artifacts: &Path,
    call: impl Fn(&str, Value) -> Result<Reply>,
    mut output: impl Write,
) -> Result<()> {
    for (index, Step { name, arguments }) in steps.into_iter().enumerate() {
        let n = index + 1;
        let reply = call(&name, arguments).with_context(|| format!("step {n} ({name})"))?;
        let result = match reply {
            Reply::Text(text) => serde_json::from_str(&text).unwrap_or(Value::String(text)),
            Reply::Image(bytes) => {
                fs::create_dir_all(artifacts)?;
                let file = artifacts.join(format!("step-{n:03}.png"));
                fs::write(&file, bytes)?;
                json!({"png": file})
            }
        };
        writeln!(
            output,
            "{}",
            json!({"step": n, "tool": name, "result": result})
        )?;
        if matches!(name.as_str(), "run_matrix" | "start_pair") && result["ok"] == false {
            bail!("{name} failed at step {n}");
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reports_text_and_numbered_screenshots() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("captures");
        let steps = serde_json::from_str(r#"[{"name":"log"},{"name":"screenshot"}]"#).unwrap();
        let mut output = Vec::new();
        run_steps(
            steps,
            &path,
            |name, args| {
                assert_eq!(args, json!({}));
                Ok(match name {
                    "log" => Reply::Text("Café ☕".into()),
                    "screenshot" => Reply::Image(vec![1, 2, 3]),
                    _ => panic!("unexpected step"),
                })
            },
            &mut output,
        )
        .unwrap();
        let rows: Vec<Value> = serde_json::Deserializer::from_slice(&output)
            .into_iter()
            .collect::<serde_json::Result<_>>()
            .unwrap();
        let file = path.join("step-002.png");
        assert_eq!(rows[0], json!({"step":1,"tool":"log","result":"Café ☕"}));
        assert_eq!(
            rows[1],
            json!({"step":2,"tool":"screenshot","result":{"png":file}})
        );
        assert_eq!(fs::read(file).unwrap(), [1, 2, 3]);
    }

    #[test]
    fn a_failed_batch_is_reported_before_execution_stops() {
        let steps = serde_json::from_str(r#"[{"name":"run_matrix"},{"name":"tap"}]"#).unwrap();
        let mut output = Vec::new();
        let error = run_steps(
            steps,
            Path::new("."),
            |name, _| {
                assert_eq!(name, "run_matrix");
                Ok(Reply::Text(r#"{"ok":false}"#.into()))
            },
            &mut output,
        )
        .unwrap_err();
        assert_eq!(error.to_string(), "run_matrix failed at step 1");
        assert_eq!(
            serde_json::from_slice::<Value>(&output).unwrap()["result"]["ok"],
            false
        );
    }
}
