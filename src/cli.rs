//! Parse the command line before acquiring any device or starting a server.
mod scenario;

use crate::{
    actions, android, build_ios, fleet::Fleet, linux_engine::Engine, mcp, proc, studio,
    vphone_check, x86sim,
};
use anyhow::{bail, Context, Result};
use scenario::Scenario;
use serde::Serialize;
use std::{path::PathBuf, thread};

#[derive(Debug, PartialEq)]
enum McpMode {
    Local,
    WithStudio,
    Join,
}

#[derive(Debug, PartialEq)]
enum Command {
    Studio {
        open_browser: bool,
    },
    Mcp(McpMode),
    Run(Scenario),
    Setup {
        runtime: String,
        options: Vec<String>,
    },
    BuildIos(Vec<String>),
    Android(Vec<String>),
    X86Sim(Vec<String>),
    Doctor,
    ListX86Sim {
        include_firmware: bool,
    },
    CheckX86Sim,
    InspectX86Sim(PathBuf),
    CheckVphone(Option<PathBuf>),
    Tools,
    Version,
    Help,
}

impl Command {
    fn parse(mut args: impl Iterator<Item = String>) -> Result<Self> {
        Ok(match args.next().as_deref() {
            Some("studio") | None => Self::Studio {
                open_browser: !args.any(|arg| arg == "--no-browser"),
            },
            Some("mcp") => Self::Mcp(match args.next().as_deref() {
                Some("--join") => McpMode::Join,
                Some("--studio") => McpMode::WithStudio,
                None => McpMode::Local,
                Some(_) => bail!("use mcp [--studio | --join]"),
            }),
            Some("run") => Self::Run(Scenario::parse(args)?),
            Some("setup") => Self::Setup {
                runtime: args.next().context("choose android, ios, isim or x86sim")?,
                options: args.collect(),
            },
            Some("build-ios") => Self::BuildIos(args.collect()),
            Some("android") => Self::Android(args.collect()),
            Some("x86sim") => Self::X86Sim(args.collect()),
            Some("doctor") => Self::Doctor,
            Some("list-x86sim") => Self::ListX86Sim {
                include_firmware: match args.next().as_deref() {
                    None => false,
                    Some("--firmware") if args.next().is_none() => true,
                    _ => bail!("use list-x86sim [--firmware]"),
                },
            },
            Some("check-x86sim") => Self::CheckX86Sim,
            Some("inspect-x86sim") => {
                let path = args.next().context("use inspect-x86sim BUILD")?;
                if args.next().is_some() {
                    bail!("use inspect-x86sim BUILD");
                }
                Self::InspectX86Sim(path.into())
            }
            Some("check-vphone") => {
                let path = args.next().map(PathBuf::from);
                if args.next().is_some() {
                    bail!("use check-vphone [VM_FOLDER]");
                }
                Self::CheckVphone(path)
            }
            Some("tools") => Self::Tools,
            Some("--version") => Self::Version,
            Some("--help" | "-h") => Self::Help,
            Some(other) => bail!("unknown command {other}; use --help"),
        })
    }
}

pub(crate) fn run(args: impl Iterator<Item = String>) -> Result<()> {
    match Command::parse(args)? {
        Command::Studio { open_browser } => run_studio(open_browser)?,
        Command::Mcp(mode) => serve_mcp(mode)?,
        Command::Run(scenario) => {
            let fleet = session()?;
            if scenario.join {
                let client = studio::Client::from_env()?;
                return scenario.execute(|name, args| client.call(name, args));
            }
            let result = scenario.execute(|name, args| fleet.call(name, args));
            // The signal handler owns a second reference even after the scenario ends.
            fleet.close_all();
            result?;
        }
        Command::Setup { runtime, options } => match runtime.as_str() {
            "isim" => Engine::Isim.setup(&options)?,
            "x86sim" => Engine::X86Sim.setup(&options)?,
            _ => proc::setup_script(&runtime, &options)?,
        },
        Command::BuildIos(options) => println!("{}",build_ios::run(&options)?),
        Command::Android(options) => return android::run_native(options.into_iter()),
        Command::X86Sim(options) => return x86sim::run_native(options.into_iter()),
        Command::Doctor => pretty(&actions::doctor())?,
        Command::ListX86Sim { include_firmware } => pretty(&x86sim::list_phones(false, None, include_firmware)?)?,
        Command::CheckX86Sim => pretty(&x86sim::check_host()?)?,
        Command::InspectX86Sim(path) => pretty(&x86sim::inspect_build(&path)?)?,
        Command::CheckVphone(path) => pretty(&vphone_check::check_host(path.as_deref()))?,
        Command::Tools => pretty(mcp::catalog())?,
        Command::Version => println!("mobile-runner {}",env!("CARGO_PKG_VERSION")),
        Command::Help => println!(
            concat!(
                "mobile-runner [studio | mcp [--studio | --join] | doctor | ",
                "android adb|emulator|avdmanager|sdkmanager [ARGS ...] | x86sim [COMMAND ...] | list-x86sim [--firmware] | ",
                "check-x86sim | inspect-x86sim BUILD | check-vphone [VM_FOLDER] | setup android|ios | ",
                "setup ios --use LINUX_ENGINE_DIR | setup isim|x86sim [ARCHIVE | --use LINUX_PATH] | ",
                "setup x86sim --use LINUX_PATH --optimized | ",
                "{} | tools | run [--join] SCENARIO.json [ARTIFACT_DIR]]"
            ),
            build_ios::USAGE
        ),
    }
    Ok(())
}

fn pretty(value: &impl Serialize) -> Result<()> {
    println!("{}", serde_json::to_string_pretty(value)?);
    Ok(())
}

fn session() -> Result<Fleet> {
    let fleet = Fleet::default();
    let sessions = fleet.clone();
    ctrlc::set_handler(move || {
        studio::forget_link();
        sessions.close_all();
        std::process::exit(130);
    })?;
    Ok(fleet)
}

fn serve_mcp(mode: McpMode) -> Result<()> {
    let fleet = session()?;
    let _link = studio::LinkGuard;
    match mode {
        McpMode::Join => {
            let client = studio::Client::from_env()?;
            return mcp::serve(&|name, args| client.call(name, args));
        }
        McpMode::WithStudio => {
            let server = studio::Studio::new()?;
            server.announce("Mobile Runner Studio");
            let shared = fleet.clone();
            thread::spawn(move || server.run(shared));
        }
        McpMode::Local => {}
    }
    fleet.monitor_idle();
    let result = mcp::serve(&|name, args| fleet.call(name, args));
    studio::forget_link();
    fleet.close_all();
    result
}

fn run_studio(open_browser: bool) -> Result<()> {
    let fleet = session()?;
    fleet.monitor_idle();
    let _link = studio::LinkGuard;
    let server = studio::Studio::new()?;
    server.announce("Open Mobile Runner Studio");
    if open_browser {
        open_url(&server.url);
    }
    server.run(fleet);
    Ok(())
}

fn open_url(url: &str) {
    use std::process::{Command, Stdio};

    #[cfg(target_os = "linux")]
    let mut open = Command::new("xdg-open");
    #[cfg(target_os = "macos")]
    let mut open = Command::new("open");
    #[cfg(windows)]
    let mut open = {
        let mut command = Command::new("rundll32.exe");
        command.arg("url.dll,FileProtocolHandler");
        command
    };
    // Browser launchers may echo a URL containing the session token on failure.
    #[cfg(any(target_os = "linux", target_os = "macos", windows))]
    let _ = open
        .arg(url)
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn();
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(args: &[&str]) -> Result<Command> {
        Command::parse(args.iter().map(|arg| arg.to_string()))
    }

    #[test]
    fn studio_is_the_default_and_mcp_modes_are_distinct() {
        assert_eq!(parse(&[]).unwrap(), Command::Studio { open_browser: true });
        assert_eq!(
            parse(&["studio", "--no-browser"]).unwrap(),
            Command::Studio {
                open_browser: false
            }
        );
        assert_eq!(parse(&["mcp"]).unwrap(), Command::Mcp(McpMode::Local));
        assert_eq!(
            parse(&["mcp", "--join"]).unwrap(),
            Command::Mcp(McpMode::Join)
        );
        assert_eq!(
            parse(&["mcp", "--studio"]).unwrap(),
            Command::Mcp(McpMode::WithStudio)
        );
        assert!(parse(&["mcp", "--unknown"]).is_err());
    }

    #[test]
    fn firmware_discovery_is_explicit() {
        for (args, include_firmware) in [
            (&["list-x86sim"][..], false),
            (&["list-x86sim", "--firmware"][..], true),
        ] {
            assert_eq!(
                parse(args).unwrap(),
                Command::ListX86Sim { include_firmware }
            );
        }
        assert!(parse(&["list-x86sim", "--firmware", "fetch"]).is_err());
        assert!(parse(&["list-x86sim", "--unknown"]).is_err());
    }

    #[test]
    fn scenario_paths_are_positional() {
        assert_eq!(
            parse(&["run", "--join", "my test.json"]).unwrap(),
            Command::Run(Scenario {
                join: true,
                path: "my test.json".into(),
                artifacts: "artifacts".into()
            })
        );
        for args in [
            &["run", "--join"][..],
            &["run", "s.json", "--join"],
            &["run", "s.json", "dir", "extra"],
        ] {
            assert!(parse(args).is_err());
        }
    }

    #[test]
    fn setup_forwards_arguments_and_inspection_checks_arity() {
        assert_eq!(
            parse(&["setup", "x86sim", "--use", "/test dir"]).unwrap(),
            Command::Setup {
                runtime: "x86sim".into(),
                options: vec!["--use".into(), "/test dir".into()]
            }
        );
        assert!(parse(&["inspect-x86sim"]).is_err());
        assert!(parse(&["inspect-x86sim", "a", "b"]).is_err());
        assert!(parse(&["check-vphone", "a", "b"]).is_err());
    }
}
