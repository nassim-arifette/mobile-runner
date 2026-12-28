//! Select and attach one engine. Reserve a simulator before it starts booting.
use super::{
    discovery::{simulators, x86sim_phone},
    tools::{Avd, Endpoint, LocalIos, Remote, Serial, Vm},
    Device, Reply, Runner,
};
use crate::{
    android::Android,
    appium::Appium,
    isim::Isim,
    vphone::{self, Vphone},
    x86sim::X86Sim,
};
use anyhow::{bail, ensure, Context, Result};
use serde_json::{json, Value};
use std::{path::Path, time::Duration};

#[derive(Debug, PartialEq, Eq)]
enum LocalEngine {
    Isim(String),
    X86Sim(String),
    Vphone,
    Simulator,
}

impl LocalIos {
    fn select_engine(
        &self,
        macos: bool,
        configured_phone: impl FnOnce() -> Option<String>,
    ) -> Result<LocalEngine> {
        let simulator = self.device.is_some()
            || self.udid.is_some()
            || self.wda_local_port.is_some()
            || self.mjpeg_server_port.is_some();
        let vm = self.path.is_some() || self.port.is_some() || self.disposable.unwrap_or(false);
        ensure!(
            self.x86sim_low_ram.is_none() || self.x86sim.is_some(),
            "x86sim_low_ram requires an explicit x86sim device"
        );

        if let Some(preset) = &self.isim {
            ensure!(
                !simulator && !vm && self.x86sim.is_none(),
                "choose only one local iOS engine"
            );
            return Ok(LocalEngine::Isim(preset.clone()));
        }
        let default_phone = || {
            if simulator || vm {
                None
            } else {
                configured_phone()
            }
        };
        if let Some(phone) = self.x86sim.clone().or_else(default_phone) {
            ensure!(
                !simulator && !vm,
                "choose x86sim, a vphone VM or a local Xcode simulator"
            );
            ensure!(!phone.trim().is_empty(), "x86Sim device name required");
            return Ok(LocalEngine::X86Sim(phone));
        }
        ensure!(
            !simulator || !vm,
            "choose a vphone VM or a local Xcode simulator"
        );
        if simulator || (macos && !vm) {
            Ok(LocalEngine::Simulator)
        } else {
            Ok(LocalEngine::Vphone)
        }
    }
}

fn default_vm_path() -> Result<String> {
    let vms = vphone::discover_vms();
    ensure!(
        !vms.is_empty(),
        "no prepared local iOS VM. Run setup ios, prepare Disk.img and set MOBILE_VPHONE_VMS or path"
    );
    ensure!(
        vms.len() == 1,
        "multiple iOS VMs. Choose a path from devices"
    );
    Ok(vms[0]["path"]
        .as_str()
        .context("invalid VM path")?
        .to_owned())
}

fn match_simulator(
    sims: &[Value],
    device: Option<&str>,
    udid: Option<&str>,
) -> Result<(String, Option<String>)> {
    let mut matching = sims.iter().filter(|s| {
        device.is_none_or(|name| s["device"] == name) && udid.is_none_or(|id| s["udid"] == id)
    });
    let sim = matching
        .next()
        .context("no matching iOS Simulator. Check devices and installed Xcode runtimes")?;
    ensure!(
        matching.next().is_none(),
        "multiple iOS Simulators. Choose a udid from devices"
    );
    // Discovery only includes records with both a device name and a UDID.
    Ok((
        sim["device"]
            .as_str()
            .context("missing simulator name")?
            .to_owned(),
        Some(
            sim["udid"]
                .as_str()
                .context("missing simulator udid")?
                .to_owned(),
        ),
    ))
}

impl Runner {
    pub(crate) fn farm_android(
        &mut self,
        avd: &str,
        options: crate::android::BootOptions,
    ) -> Result<Reply> {
        self.start_android(Avd {
            avd: avd.to_owned(),
            window: Some(false),
            read_only: Some(true),
            options: Some(options),
        })
    }

    pub(crate) fn farm_x86sim(
        &mut self,
        phone: &str,
        low_ram: bool,
        wait_load: impl FnMut(std::time::Duration) -> Result<bool>,
    ) -> Result<Reply> {
        self.free()?;
        let (mut session, timeout) = X86Sim::claim(phone, Some(low_ram))?;
        let ready = session.boot(timeout, true, wait_load);
        // Keep ownership even when readiness fails. The group always closes
        // this slot and must see a failed shutdown before admitting more work.
        self.device = Some(Device::X86Sim(Box::new(session)));
        ready?;
        Ok(json!({"engine":"x86Sim","phone":phone}).into())
    }

    pub(super) fn start_ios(&mut self, a: LocalIos) -> Result<Reply> {
        self.free()?;
        match a.select_engine(cfg!(target_os = "macos"), x86sim_phone)? {
            LocalEngine::Isim(preset) => {
                let session = Isim::start(&preset)?;
                self.device = Some(Device::Isim(Box::new(session)));
                Ok(json!({
                    "engine": "isim", "local": true, "preset": preset, "screen_ready": false,
                    "coordinates": "pixels", "compatibility_layer": true
                })
                .into())
            }
            LocalEngine::X86Sim(phone) => {
                let session = X86Sim::start(&phone, a.x86sim_low_ram)?;
                self.device = Some(Device::X86Sim(Box::new(session)));
                Ok(json!({
                    "engine": "x86Sim", "local": true, "phone": phone, "coordinates": "pixels"
                })
                .into())
            }
            LocalEngine::Vphone => self.boot_vphone(Vm {
                path: match a.path {
                    Some(path) => path,
                    None => default_vm_path()?,
                },
                port: a.port,
                disposable: a.disposable,
            }),
            LocalEngine::Simulator => self.start_simulator(a),
        }
    }

    fn start_simulator(&mut self, a: LocalIos) -> Result<Reply> {
        let appium = std::env::var_os("MOBILE_APPIUM_BIN");
        let (device, udid) = match (appium, &a.device) {
            (Some(_), Some(name)) => (name.clone(), a.udid),
            _ => {
                ensure!(
                    cfg!(target_os = "macos"),
                    "Xcode Simulator requires macOS. On Windows/Linux use start_ios with a vphone path"
                );
                // CoreSimulator can still be bringing up system services after
                // bootstatus reports success, especially on a cold CI runner.
                let sims = simulators(Duration::from_secs(90))?;
                match_simulator(&sims, a.device.as_deref(), a.udid.as_deref())?
            }
        };
        // Reserved before the simulator boots, so no other target attaches it
        // meanwhile.
        if let Some(udid) = &udid {
            crate::fleet::reserve(&crate::fleet::udid_key(udid))?;
        }
        let d = Appium::start_local(
            &device,
            udid.as_deref(),
            a.wda_local_port,
            a.mjpeg_server_port,
        )?;
        let scale = d.scale;
        self.device = Some(Device::Remote(d));
        Ok(json!({"engine":"appium","local":true,"device":device,"udid":udid,"scale":scale,"coordinates":"pixels"}).into())
    }

    pub(super) fn boot_vphone(&mut self, a: Vm) -> Result<Reply> {
        self.free()?;
        let disposable = a.disposable.unwrap_or(false);
        let (phone, port) = Vphone::boot(Path::new(&a.path), a.port, disposable)?;
        let (endpoint, control) = phone.endpoints(port);
        self.device = Some(Device::Vphone(Box::new(phone)));
        let mut reply =
            json!({"engine":"vphone","endpoint":endpoint,"control":control,"coordinates":"pixels"});
        if disposable {
            reply["disposable"] = json!(true);
        }
        Ok(reply.into())
    }

    pub(super) fn attach_vphone(&mut self, a: Endpoint) -> Result<Reply> {
        self.free()?;
        let mut phone = Vphone::attach(&a.endpoint, a.control.clone())?;
        // A numeric Linux control endpoint is a guest CID. Only use an unambiguous match.
        if cfg!(target_os = "linux") {
            if let Some(cid) = a.control.and_then(|s| s.trim().parse::<u32>().ok()) {
                let mut matches = vphone::discover_vms()
                    .into_iter()
                    .filter(|vm| vm["cid"] == cid);
                if let (Some(vm), None) = (matches.next(), matches.next()) {
                    phone.vm = Some(vm);
                }
            }
        }
        self.device = Some(Device::Vphone(Box::new(phone)));
        Ok(json!({"engine":"vphone","coordinates":"pixels"}).into())
    }

    pub(super) fn start_android(&mut self, a: Avd) -> Result<Reply> {
        self.free()?;
        let d = Android::start(
            &a.avd,
            a.window.unwrap_or(false),
            a.read_only.unwrap_or(false),
            a.options.unwrap_or_default(),
        )?;
        let result = json!({"serial":d.serial,"owned":true,"info":d.info});
        self.device = Some(Device::Android(Box::new(d)));
        Ok(result.into())
    }

    pub(super) fn attach_android(&mut self, a: Serial) -> Result<Reply> {
        self.free()?;
        self.device = Some(Device::Android(Box::new(Android::attach(a.serial)?)));
        Ok(json!({"attached":true}).into())
    }

    pub(super) fn connect_ios(&mut self, a: Remote) -> Result<Reply> {
        self.free()?;
        let preinstalled = match (
            a.platform_version.as_deref(),
            a.preinstalled_wda_bundle_id.as_deref(),
        ) {
            (None, None) => None,
            (Some(version), Some(id)) => Some((version, id)),
            _ => bail!("provide both platform_version and preinstalled_wda_bundle_id"),
        };
        let d = Appium::start(
            &a.device,
            a.udid.as_deref(),
            a.bundle_id.as_deref(),
            a.app.as_deref(),
            a.wda_local_port,
            a.mjpeg_server_port,
            preinstalled,
        )?;
        let scale = d.scale;
        self.device = Some(Device::Remote(d));
        Ok(json!({"engine":"appium","coordinates":"pixels","scale":scale}).into())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn explicit_engines_take_priority_over_host_defaults() {
        let configured = || Some("shared".to_owned());
        let defaults = LocalIos::default();
        assert_eq!(
            defaults.select_engine(false, configured).unwrap(),
            LocalEngine::X86Sim("shared".into())
        );
        assert_eq!(
            defaults.select_engine(false, || None).unwrap(),
            LocalEngine::Vphone
        );
        assert_eq!(
            defaults.select_engine(true, || None).unwrap(),
            LocalEngine::Simulator
        );

        for (input, expected) in [
            (
                json!({"x86sim": "private"}),
                LocalEngine::X86Sim("private".into()),
            ),
            (
                json!({"isim": "iphone15"}),
                LocalEngine::Isim("iphone15".into()),
            ),
            (json!({"disposable": true}), LocalEngine::Vphone),
            (json!({"wda_local_port": 8100}), LocalEngine::Simulator),
        ] {
            let args: LocalIos = serde_json::from_value(input).unwrap();
            assert_eq!(
                args.select_engine(true, || panic!("unexpected environment lookup"))
                    .unwrap(),
                expected
            );
        }
    }

    #[test]
    fn reject_ambiguous_engines_before_boot() {
        for input in [
            json!({"isim": "iphone15", "x86sim": "other"}),
            json!({"x86sim": "other", "path": "vm"}),
            json!({"udid": "id", "port": 2222}),
            json!({"x86sim": " "}),
            json!({"path":"vm","x86sim_low_ram":true}),
            json!({"x86sim_low_ram":true}),
        ] {
            let args: LocalIos = serde_json::from_value(input).unwrap();
            assert!(args.select_engine(false, || None).is_err());
        }
    }

    #[test]
    fn duplicate_simulator_names_require_a_matching_udid() {
        let sims = [
            json!({"device":"Téléphone","udid":"one"}),
            json!({"device":"Téléphone","udid":"two"}),
        ];
        assert!(match_simulator(&sims, Some("Téléphone"), None).is_err());
        assert!(match_simulator(&sims, Some("Other"), Some("one")).is_err());
        assert_eq!(
            match_simulator(&sims, Some("Téléphone"), Some("two")).unwrap(),
            ("Téléphone".into(), Some("two".into()))
        );
    }
}
