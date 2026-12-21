mod actions;
mod android;
mod android_png;
mod appium;
mod build_ios;
mod capture;
mod evidence;
mod fleet;
mod hash;
mod isim;
mod linux_engine;
mod local_rpc;
mod mcp;
mod proc;
mod snapshot;
mod studio;
mod vphone;
mod vphone_check;
#[cfg(target_os = "linux")]
mod vphone_linux_worker;
#[cfg(windows)]
mod vphone_worker;
mod vphoned;
mod x86sim;
use actions::Reply;
use anyhow::{bail, Context, Result};
use fleet::Fleet;
use serde::Deserialize;
use serde_json::{json, Value};
use std::{env, fs, path::PathBuf, thread};

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Step {
    name: String,
    #[serde(default = "empty")]
    arguments: Value,
}
fn empty() -> Value {
    json!({})
}
fn run_scenario(
    call: impl Fn(&str, Value) -> Result<Reply>,
    path: String,
    dir: PathBuf,
) -> Result<()> {
    let steps: Vec<Step> = serde_json::from_slice(&fs::read(path)?)?;
    for (i, step) in steps.into_iter().enumerate() {
        let n = i + 1;
        let result = call(&step.name, step.arguments)
            .with_context(|| format!("step {n} ({})", step.name))?;
        let value = match result {
            Reply::Text(s) => serde_json::from_str(&s).unwrap_or(Value::String(s)),
            Reply::Image(bytes) => {
                fs::create_dir_all(&dir)?;
                let file = dir.join(format!("step-{n:03}.png"));
                fs::write(&file, bytes)?;
                json!({"png":file})
            }
        };
        println!("{}", json!({"step":n,"tool":step.name,"result":value}));
        if matches!(step.name.as_str(), "run_matrix" | "start_pair") && value["ok"] == false {
            bail!("{} failed at step {n}", step.name);
        }
    }
    Ok(())
}
fn run() -> Result<()> {
    let mut args = env::args().skip(1);
    let f = Fleet::default();
    let command = args.next();
    if matches!(command.as_deref(), Some("run" | "mcp" | "studio") | None) {
        if !matches!(command.as_deref(), Some("run" | "mcp")) {
            f.monitor_idle();
        }
        let sessions = f.clone();
        ctrlc::set_handler(move || {
            studio::forget_link();
            sessions.close_all();
            std::process::exit(130);
        })?;
    }
    match command.as_deref() {
        Some("setup")=>{
            let runtime=args.next().context("choose android, ios, isim or x86sim")?;
            match runtime.as_str() {
                "isim" => linux_engine::Engine::Isim.setup(&args.collect::<Vec<_>>())?,
                "x86sim" => linux_engine::Engine::X86Sim.setup(&args.collect::<Vec<_>>())?,
                _ => {
                    proc::setup_script(&runtime, &args.collect::<Vec<_>>())?;
                }
            }
        }
        Some("build-ios")=>println!("{}",build_ios::run(&args.collect::<Vec<_>>())?),
        Some("doctor")=>println!("{}",serde_json::to_string_pretty(&actions::doctor())?),
        Some("list-x86sim")=>println!("{}",serde_json::to_string_pretty(&x86sim::list_phones()?)?),
        Some("check-x86sim")=>println!("{}",serde_json::to_string_pretty(&x86sim::check_host()?)?),
        Some("inspect-x86sim")=>{
            let path=args.next().context("use inspect-x86sim BUILD")?;
            if args.next().is_some() { bail!("use inspect-x86sim BUILD"); }
            println!("{}", serde_json::to_string_pretty(&x86sim::inspect_build(std::path::Path::new(&path))?)?);
        }
        Some("check-vphone")=>{
            let path=args.next().map(PathBuf::from);
            if args.next().is_some() { bail!("use check-vphone [VM_FOLDER]"); }
            println!("{}", serde_json::to_string_pretty(&vphone_check::check_host(path.as_deref()))?);
        }
        Some("tools")=>println!("{}",serde_json::to_string_pretty(&fleet::catalog())?),
        Some("mcp")=>{
            // Removes Studio's link file however this arm ends, also on an
            // error or a panic (`studio::forget_link`).
            let _link=studio::LinkGuard;
            match args.next().as_deref(){
                Some("--join")=>{
                    let studio=studio::Client::from_env()?;
                    return mcp::serve(&|name,args|studio.call(name,args));
                }
                Some("--studio")=>{
                    let s=studio::Studio::new()?;
                    s.announce("Mobile Runner Studio");
                    let shared=f.clone();
                    thread::spawn(move||s.run(shared));
                }
                None=>{}
                Some(_)=>bail!("use mcp [--studio | --join]"),
            }
            f.monitor_idle();
            let result=mcp::serve(&|name,args|f.call(name,args));
            studio::forget_link();
            f.close_all();
            result?;
        }
        Some("studio")|None=>{
            let _link=studio::LinkGuard;
            let no_browser=args.any(|a|a=="--no-browser");
            let s=studio::Studio::new()?;
            s.announce("Open Mobile Runner Studio");
            if !no_browser {
                #[cfg(target_os="linux")]
                let mut open=std::process::Command::new("xdg-open");
                #[cfg(target_os="macos")]
                let mut open=std::process::Command::new("open");
                #[cfg(windows)]
                let mut open={let mut c=std::process::Command::new("rundll32.exe"); c.arg("url.dll,FileProtocolHandler"); c};
                // The launcher and the browser it starts must not write to
                // this stderr, which may be a log: xdg-open and open print the
                // link, token included, when they cannot open it.
                #[cfg(any(target_os="linux",target_os="macos",windows))]
                let _=open.arg(&s.url).stdout(std::process::Stdio::null()).stderr(std::process::Stdio::null()).spawn();
            }
            s.run(f);
        }
        Some("run")=>{
            let first=args.next().context("provide a JSON scenario")?;
            let join=first=="--join";
            let path=if join {args.next().context("provide a JSON scenario after --join")?} else {first};
            let dir=args.next().map(PathBuf::from).unwrap_or_else(||"artifacts".into());
            if args.next().is_some() || dir == std::path::Path::new("--join") {
                bail!("use run [--join] SCENARIO.json [ARTIFACT_DIR]");
            }
            if join {
                let studio=studio::Client::from_env()?;
                return run_scenario(|name,args|studio.call(name,args),path,dir);
            }
            // The Ctrl+C handler owns a second Fleet reference. Dropping the
            // local handle alone would leave owned emulators running on errors.
            let result=run_scenario(|name,args|f.call(name,args),path,dir);
            f.close_all();
            result?;
        }
        Some("--version")=>println!("mobile-runner {}",env!("CARGO_PKG_VERSION")),
        Some("--help")|Some("-h")=>println!("mobile-runner [studio | mcp [--studio | --join] | doctor | list-x86sim | check-x86sim | inspect-x86sim BUILD | check-vphone [VM_FOLDER] | setup android|ios | setup ios --use LINUX_ENGINE_DIR | setup isim|x86sim [ARCHIVE | --use LINUX_PATH] | {} | tools | run [--join] SCENARIO.json [ARTIFACT_DIR]]",build_ios::USAGE),
        Some(other)=>bail!("unknown command {other}; use --help")
    }
    Ok(())
}
fn main() {
    if let Err(e) = run() {
        eprintln!("{e:#}");
        std::process::exit(1);
    }
}
