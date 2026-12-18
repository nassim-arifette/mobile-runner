//! Compile a trusted local project from the CLI. Keep arbitrary project build
//! phases out of Studio's HTTP server and the MCP device action surface.
use crate::{
    linux_engine::{self, Engine},
    local_rpc, proc,
};
use anyhow::{bail, ensure, Context, Result};
use serde_json::Value;
use std::{fs, path::Path, process::Stdio, time::Instant};

pub const USAGE: &str = "build-ios isim|xcode|x86sim PROJECT [--scheme NAME]";

pub fn run(args: &[String]) -> Result<Value> {
    let [engine, project, options @ ..] = args else {
        bail!("use {USAGE}")
    };
    let scheme = match options {
        [] => "",
        [arg, name]
            if arg == "--scheme"
                && !name.trim().is_empty()
                && !name.starts_with('-')
                && !name.contains(char::is_control) =>
        {
            name
        }
        _ => bail!("use {USAGE}"),
    };
    let project = Path::new(project);
    ensure!(project.is_dir(), "expected a local project directory");
    let tool = match engine.as_str() {
        "isim" => Some(Engine::Isim.resolve()?),
        "x86sim" => Some(Engine::X86Sim.resolve()?),
        "xcode" if cfg!(target_os = "macos") => None,
        "xcode" => bail!("Xcode Simulator builds require macOS"),
        _ => bail!("use {USAGE}"),
    };
    let xcode_project = matches!(
        project.extension().and_then(|s| s.to_str()),
        Some("xcodeproj" | "xcworkspace")
    );
    if engine == "x86sim" {
        ensure!(
            !xcode_project,
            "provide the project root containing the Xcode project to x86sim dev build"
        );
    } else {
        ensure!(
            xcode_project,
            "expected a .xcodeproj or .xcworkspace directory"
        );
    }

    let distro = tool.as_ref().and_then(|i| i.distro.as_deref());
    let bin = tool.as_ref().map_or("xcodebuild", |i| &i.bin);
    let start = Instant::now();
    let root = proc::home().join("builds");
    fs::create_dir_all(&root)?;
    let mut cmd = linux_engine::command(distro, "python3")?;
    let result = cmd
        .args([
            "-I",
            "-B",
            "-c",
            include_str!("build_ios.py"),
            engine,
            bin,
            &local_rpc::app_path(project, distro)?,
            scheme,
            &local_rpc::app_path(&root, distro)?,
            if cfg!(windows) { "wsl" } else { "native" },
        ])
        .stderr(Stdio::inherit())
        .output()
        .context("starting the build helper (requires Python 3.8+)")?;
    ensure!(
        result.status.success(),
        "{engine} build failed with {}",
        result.status
    );
    let mut info: Value = serde_json::from_slice(&result.stdout).context("invalid build result")?;
    let app = Path::new(info["path"].as_str().context("missing output path")?);
    ensure!(
        app.is_absolute() && app.is_dir() && app.join("Info.plist").is_file(),
        "build is inaccessible to this host"
    );
    info["engine"] = engine.as_str().into();
    info["elapsed_ms"] = (start.elapsed().as_millis() as u64).into();
    Ok(info)
}
