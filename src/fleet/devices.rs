//! Device identity and exclusive ownership across target names.

use super::{remove_unused, Fleet, Watch, MAX_TARGETS};
use crate::{
    actions::{Reply, Runner},
    profile::Source,
};
use anyhow::{bail, Result};
use serde_json::Value;
use std::net::SocketAddr;

/// The devices an attach call asks for, as keys that are the same for every
/// target: `adb:<serial>`, `qmp:<endpoint>` plus `vphoned:<control>` for a
/// vphone and its guest channel, or `udid:<udid>`. Other tools ask for none.
pub fn requested_devices(name: &str, args: &Value) -> Vec<String> {
    let text = |key: &str| {
        args[key]
            .as_str()
            .filter(|s| !s.trim().is_empty() && s.len() <= 512)
    };
    match name {
        "attach_android" => text("serial")
            .map(|serial| format!("adb:{serial}"))
            .into_iter()
            .collect(),
        // The guest channel carries installs, launches and typed text, so it
        // is as exclusive as the QMP endpoint.
        "attach_vphone" => text("endpoint")
            .map(qmp_key)
            .into_iter()
            .chain(text("control").map(vphoned_key))
            .collect(),
        "connect_ios" => text("udid").map(udid_key).into_iter().collect(),
        _ => vec![],
    }
}

/// `tcp:` endpoints are compared as socket addresses, so `tcp:127.0.0.1:04444`
/// and `tcp:127.0.0.1:4444` name the same VM.
fn qmp_key(endpoint: &str) -> String {
    let endpoint = endpoint.trim();
    match endpoint
        .strip_prefix("tcp:")
        .and_then(|addr| addr.parse::<SocketAddr>().ok())
    {
        Some(addr) => format!("qmp:tcp:{addr}"),
        None => format!("qmp:{endpoint}"),
    }
}

pub(crate) fn udid_key(udid: &str) -> String {
    format!("udid:{}", udid.trim().to_ascii_lowercase())
}

/// x86Sim ignores case in the names of its devices.
pub(crate) fn phone_key(name: &str) -> String {
    format!("x86sim:{}", name.trim().to_ascii_lowercase())
}

/// A vphoned control endpoint as the client resolves it, so `5001` and
/// `tcp:127.0.0.1:5001` on Windows, or `5` and `vsock:5` on Linux without a
/// hybrid socket, name the same guest. A spec the client cannot parse is
/// compared as text.
pub(super) fn vphoned_key(control: &str) -> String {
    let control = control.trim();
    match crate::vphoned::Endpoint::parse(control) {
        Ok(endpoint) => format!("vphoned:{}", endpoint.key()),
        Err(_) => format!("vphoned:{control}"),
    }
}

/// The devices that a successful start or attach left on `runner`: its adb
/// serial or x86Sim device, the devices the call asked for, or the QMP
/// endpoint and guest channel, or the udid, in its reply.
pub(super) fn started_devices(runner: &Runner, wanted: &[String], reply: &Reply) -> Vec<String> {
    if let Some(serial) = runner.serial() {
        return vec![format!("adb:{serial}")];
    }
    if let Source::Phone { name, .. } = runner.profile_source() {
        return vec![phone_key(&name)];
    }
    if !wanted.is_empty() {
        return wanted.to_vec();
    }
    let Reply::Text(text) = reply else {
        return vec![];
    };
    let Ok(reply) = serde_json::from_str::<Value>(text) else {
        return vec![];
    };
    let text = |key: &str| reply[key].as_str().filter(|s| !s.trim().is_empty());
    match (text("endpoint"), text("udid")) {
        (Some(endpoint), _) => {
            let control = text("control").map(vphoned_key);
            std::iter::once(qmp_key(endpoint)).chain(control).collect()
        }
        (None, Some(udid)) => vec![udid_key(udid)],
        (None, None) => vec![],
    }
}

/// Fails when a target other than `target` drives one of `devices`.
fn check_owners(watch: &Watch, target: &str, devices: &[String]) -> Result<()> {
    for device in devices {
        let owner = watch
            .devices
            .iter()
            .find(|(name, keys)| name.as_str() != target && keys.contains(device));
        if let Some((owner, _)) = owner {
            let shown = device
                .split_once(':')
                .map_or(device.as_str(), |(_, rest)| rest);
            bail!("{shown} is already attached as {owner}. Use that target or stop it first");
        }
    }
    Ok(())
}

impl Fleet {
    /// The devices `target` drives, as `requested_devices` names them, or
    /// reserves while its start boots. Never waits for a busy runner.
    pub fn devices(&self, target: &str) -> Vec<String> {
        self.watch()
            .devices
            .get(target)
            .cloned()
            .unwrap_or_default()
    }

    /// Ends the session of every target other than `target` that holds one of
    /// `devices` although its device is gone for good (`Runner::device_gone`).
    /// A started emulator that crashed, was killed or had its window closed
    /// keeps its claim on `adb:emulator-<port>`, and the next emulator takes
    /// the same port, so without this every later start would be refused
    /// until the person stopped the dead session. Never waits for a busy
    /// runner, and never holds the watch lock while it takes the slots lock.
    fn end_stale_owners(&self, target: &str, devices: &[String]) {
        let owners: Vec<String> = self
            .watch()
            .devices
            .iter()
            .filter(|(name, keys)| {
                name.as_str() != target && keys.iter().any(|key| devices.contains(key))
            })
            .map(|(name, _)| name.clone())
            .collect();
        self.end_exited_owners(owners);
    }

    /// Recheck under the runner lock. A new process may own the name by
    /// the time discovery releases the slot map. Never close a live device.
    pub(super) fn end_exited_owners(&self, owners: Vec<String>) {
        for owner in owners {
            let Some(slot) = self.slots.lock().unwrap().get(&owner).cloned() else {
                continue;
            };
            let Ok(mut runner) = slot.try_lock() else {
                continue;
            };
            if !runner.device_gone() {
                continue;
            }
            // `stop` runs no adb command for an emulator that has exited.
            let _ = runner.close();
            {
                let mut watch = self.watch();
                watch.end_session(&owner);
                if watch.ended.len() >= MAX_TARGETS {
                    watch.ended.remove(0);
                }
                watch.ended.push(owner.clone());
            }
            drop(runner);
            remove_unused(&mut self.slots.lock().unwrap(), &owner, &slot);
        }
    }

    /// Adds `devices` to those of `target`. Fails, and adds none, when
    /// another target already drives one of them, so one device never has
    /// two names. A target whose device is gone for good gives its claim up.
    pub(super) fn claim(&self, target: &str, devices: &[String]) -> Result<()> {
        self.end_stale_owners(target, devices);
        let mut watch = self.watch();
        check_owners(&watch, target, devices)?;
        let mine = watch.devices.entry(target.to_owned()).or_default();
        for device in devices {
            if !mine.contains(device) {
                mine.push(device.clone());
            }
        }
        Ok(())
    }

    /// Records `devices` as all that `target` drives after a start or attach
    /// succeeded, unless another target drives one of them.
    pub(super) fn register(&self, target: &str, devices: Vec<String>) -> Result<()> {
        self.end_stale_owners(target, &devices);
        let mut watch = self.watch();
        check_owners(&watch, target, &devices)?;
        if devices.is_empty() {
            watch.devices.remove(target);
        } else {
            watch.devices.insert(target.to_owned(), devices);
        }
        Ok(())
    }
}
