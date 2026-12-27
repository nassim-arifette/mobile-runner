//! Host probes, profile management and native controls. Automatic discovery never boots a device.
use super::{
    done,
    tools::{
        AndroidAction, AndroidImages, App, AvdName, CheckVm, CloneVm, CloneX86Sim, Empty, NewAvd,
        NewX86Sim, X86Action, X86List,
    },
    Device, Reply, Runner,
};
use crate::{android, proc::output, vphone, x86sim};
use anyhow::{bail, ensure, Context, Result};
use serde_json::{json, Value};
use std::{path::Path, thread, time::Duration};

pub(super) fn simulators(timeout: Duration) -> Result<Vec<Value>> {
    let bytes = output(
        std::process::Command::new("xcrun").args([
            "simctl",
            "list",
            "devices",
            "available",
            "--json",
        ]),
        timeout,
    )
    .context(
        "install Xcode, select its developer directory and install an iOS Simulator runtime",
    )?;
    let response: Value = serde_json::from_slice(&bytes)?;
    let runtimes = response["devices"]
        .as_object()
        .context("missing simctl devices")?;
    let mut list = Vec::new();
    for (runtime, devices) in runtimes {
        let Some(version) = runtime.strip_prefix("com.apple.CoreSimulator.SimRuntime.iOS-") else {
            continue;
        };
        for d in devices.as_array().into_iter().flatten() {
            if d["isAvailable"] != false && d["name"].is_string() && d["udid"].is_string() {
                list.push(json!({"device":d["name"],"udid":d["udid"],"state":d["state"],"version":version.replace('-',".")}));
            }
        }
    }
    Ok(list)
}

pub(super) fn x86sim_phone() -> Option<String> {
    if cfg!(windows) || cfg!(target_os = "linux") {
        std::env::var("MOBILE_X86SIM_PHONE")
            .ok()
            .filter(|s| !s.trim().is_empty())
    } else {
        None
    }
}

pub fn doctor() -> Value {
    fn probe(result: Result<Vec<u8>>) -> Value {
        match result {
            Ok(v) => json!({"ok":true,"output":String::from_utf8_lossy(&v).trim()}),
            Err(e) => json!({"ok":false,"error":format!("{e:#}")}),
        }
    }
    let launcher = vphone::find_launcher();
    let ios =
        cfg!(target_os = "macos").then(|| thread::spawn(|| simulators(Duration::from_secs(15))));
    let adb = thread::spawn(|| {
        probe(output(
            android::adb().args(["devices", "-l"]),
            Duration::from_secs(10),
        ))
    });
    let avds = probe(output(
        android::emulator().arg("-list-avds"),
        Duration::from_secs(10),
    ));
    let adb = adb.join().unwrap();
    let sims = ios.map(|t| t.join().unwrap()).unwrap_or_else(|| Ok(vec![]));
    let ios_error = sims.as_ref().err().map(|e| format!("{e:#}"));
    let vms = vphone::discover_vms();
    // Studio refreshes this frequently. Never start a WSL distribution or
    // run an AppImage as part of automatic discovery.
    let phone = x86sim_phone();
    let budget = x86sim::limits::budget(true).ok();
    json!({
        "host": {"os":std::env::consts::OS,"arch":std::env::consts::ARCH},
        "local_ios": if cfg!(target_os="macos") {"simulator"} else if phone.is_some() {"x86sim"} else {"vphone"},
         "isim_configured":crate::linux_engine::Engine::Isim.configured(),
        "x86sim_configured":crate::linux_engine::Engine::X86Sim.configured(),
        "x86sim_phone":phone,
        "x86sim_low_ram":x86sim::limits::low_ram(None).ok(),
        "x86sim_density":crate::linux_engine::x86sim_density().ok(),
        "x86sim_low_ram_estimate_mib":budget.map(|b| b.first),
        "x86sim_low_ram_additional_mib":budget.map(|b| b.next),
        "ios_simulators": sims.unwrap_or_default(),
        "ios_simulator_error":ios_error,
        "adb": adb,
        "avds": avds,
        "running_avds": android::running_avds(adb["output"].as_str().unwrap_or_default()),
        "avd_details": android::discover_avds(avds["output"].as_str().unwrap_or_default()),
        "vphone_launcher": launcher.is_some(),
        "vphone_launcher_path": launcher,
        "vphone_vms": vms,
        "appium_configured": std::env::var_os("MOBILE_APPIUM_URL").is_some()
    })
}

impl Runner {
    pub(super) fn devices(&mut self, _: Empty) -> Result<Reply> {
        Ok(doctor().into())
    }

    pub(super) fn list_x86sim(&mut self, options: X86List) -> Result<Reply> {
        Ok(x86sim::list_phones(
            options.live.unwrap_or(false),
            options.cache_for.as_deref(),
            options.include_firmware.unwrap_or(false),
        )?
        .into())
    }

    pub(super) fn create_x86sim(&mut self, a: NewX86Sim) -> Result<Reply> {
        Ok(x86sim::create(
            &a.model,
            &a.name,
            a.runtime.as_deref(),
            a.firmware.as_deref(),
        )?
        .into())
    }

    pub(super) fn clone_x86sim(&mut self, a: CloneX86Sim) -> Result<Reply> {
        Ok(x86sim::clone_device(&a.source, &a.name)?.into())
    }

    pub(super) fn x86sim_action(&mut self, a: X86Action) -> Result<Reply> {
        let Device::X86Sim(device) = self.current()? else {
            bail!("select an x86Sim session")
        };
        Ok(device
            .native_action(&a.tool, a.arguments.unwrap_or_else(|| json!({})))?
            .into())
    }

    pub(super) fn check_x86sim(&mut self, _: Empty) -> Result<Reply> {
        Ok(x86sim::check_host()?.into())
    }

    pub(super) fn inspect_x86sim(&mut self, a: App) -> Result<Reply> {
        Ok(x86sim::inspect_build(Path::new(&a.path))?.into())
    }

    pub(super) fn check_vphone(&mut self, a: CheckVm) -> Result<Reply> {
        let vm = a.path.as_deref().map(Path::new);
        Ok(crate::vphone_check::check_host(vm).into())
    }

    pub(super) fn device_catalog(&mut self, _: Empty) -> Result<Reply> {
        Ok(json!({
            "android": android::catalog(),
            "iphone_presets": vphone::iphone_presets(),
            "vphone_vms": vphone::discover_vms()
        })
        .into())
    }

    pub(super) fn android_images(&mut self, a: AndroidImages) -> Result<Reply> {
        Ok(android::images(a.install.as_deref())?.into())
    }

    pub(super) fn android_stats(&mut self, _: Empty) -> Result<Reply> {
        let Device::Android(d) = self.current()? else {
            bail!("select an Android session")
        };
        Ok(d.stats()?.into())
    }

    pub(super) fn android_action(&mut self, a: AndroidAction) -> Result<Reply> {
        let Device::Android(d) = self.current()? else {
            bail!("select an Android session")
        };
        Ok(
            d.control(&a.action, a.value.as_deref(), a.arguments.as_ref())?
                .into(),
        )
    }

    pub(super) fn create_android_avd(&mut self, a: NewAvd) -> Result<Reply> {
        let info = if let Some(pkg) = &a.package {
            ensure!(
                a.api.is_none()
                    && a.api_minor.is_none()
                    && a.preview.is_none()
                    && a.variant.is_none()
                    && !a.download.unwrap_or(false),
                "use an installed package alone or choose the API and variant"
            );
            android::create_template(&a.name, &a.device, pkg)?
        } else {
            android::create_avd(
                &a.name,
                &a.device,
                a.api
                    .context("choose an API or an installed system image package")?,
                a.api_minor.unwrap_or(0),
                a.preview.as_deref(),
                a.variant.as_deref(),
                a.download.unwrap_or(false),
            )?
        };
        Ok(json!({"created":true,"name":a.name,"info":info}).into())
    }

    pub(super) fn delete_android_avd(&mut self, a: AvdName) -> Result<Reply> {
        android::delete_avd(&a.name)?;
        Ok(done())
    }

    pub(super) fn clone_vphone(&mut self, a: CloneVm) -> Result<Reply> {
        let vm = vphone::clone_vm(Path::new(&a.source), &a.name, a.width, a.height)?;
        Ok(json!({"cloned":true,"vm":vm}).into())
    }
}
