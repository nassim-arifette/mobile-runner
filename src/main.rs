mod actions;
mod android;
mod android_png;
mod appium;
mod build_ios;
mod capture;
mod cli;
mod evidence;
mod fleet;
mod host;
mod install_file;
mod isim;
mod linux_engine;
mod local_rpc;
mod mcp;
mod poll;
mod proc;
mod profile;
mod snapshot;
mod studio;
mod tool_error;
mod vphone;
mod vphone_check;
#[cfg(target_os = "linux")]
mod vphone_linux_worker;
#[cfg(windows)]
mod vphone_worker;
mod vphoned;
mod x86sim;

fn main() {
    if let Err(e) = cli::run(std::env::args().skip(1)) {
        eprintln!("{e:#}");
        std::process::exit(1);
    }
}
