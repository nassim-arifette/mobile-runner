//! Device catalogs and creation. Read-only queries can share a launcher.
use super::{
    boot::{self, lock_phone},
    firmware, launcher,
    mcp::{self, Mcp},
    RPC_TIMEOUT,
};
use crate::proc;
use anyhow::{ensure, Context, Result};
use serde_json::{json, Value};
use std::time::Duration;

mod code;

pub fn list_phones(
    live: bool,
    cache_for: Option<&[String]>,
    include_firmware: bool,
) -> Result<Value> {
    if let Some(names) = cache_for {
        code::validate(names)?;
    }
    // Keep ordinary discovery fast. Device groups request fresh state explicitly,
    // then checks it again under the exclusive lock when the device starts.
    let mut inventory = mcp::query(|client| {
        let controls = if live {
            client.profile_controls()?
        } else {
            Default::default()
        };
        let mut inventory = device_catalog(client)?;
        if client.supports_firmware() {
            inventory["supports_firmware"] = json!(true);
        }
        if live {
            inventory["supports_clone"] = json!(controls.can_clone);
            let status = client.phones(RPC_TIMEOUT, false)?;
            for device in inventory["phones"].as_array_mut().unwrap() {
                let mut matches = status["phones"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .filter(|row| row["name"] == device["name"]);
                // The live inventory distinguishes simulator runtimes from
                // firmware. Ignore stale state if a name has been reused.
                let current = match (matches.next(), matches.next()) {
                    (Some(row), None)
                        if device["id"].is_null()
                            || row["id"].is_null()
                            || device["id"] == row["id"] =>
                    {
                        Some(row)
                    }
                    _ => None,
                };
                device["state"] = json!(current.and_then(|row| row["state"].as_str()));
                let kind = current.and_then(|row| row["kind"].as_str());
                // Explicit null keeps an incomplete firmware-capable row out
                // of the device group picker. Legacy inventories omit this field.
                if kind.is_some() || client.supports_firmware() {
                    device["kind"] = json!(kind);
                }
                if device["name"]
                    .as_str()
                    .is_some_and(|name| controls.linked_boots.contains(name))
                {
                    device["paired_boot"] = json!(true);
                }
            }
        }
        // Firmware inventory scans installed volumes. Keep it off ordinary
        // discovery, group planning and status polls.
        if include_firmware {
            inventory["firmwares"] = json!(firmware::list(client)?);
        }
        if let Some(selected) = cache_for {
            inventory["code_groups"] = code::inspect(client, &inventory["phones"], selected)?;
        }
        Ok(inventory)
    })?;
    if inventory["models"]
        .as_array()
        .is_some_and(|models| !models.is_empty())
    {
        // sim_devices has names only. Older engines may not have the formatted
        // CLI model table. Do not lose their inventory in that case.
        if let Ok(bytes) = proc::output(launcher()?.args(["device", "models"]), RPC_TIMEOUT) {
            inventory["specs"] = model_specs(&String::from_utf8_lossy(&bytes));
        }
    }
    Ok(inventory)
}

fn model_specs(table: &str) -> Value {
    let mut specs = json!({});
    for row in table.lines() {
        let fields: Vec<_> = row.split_whitespace().collect();
        let Some(i) = fields
            .iter()
            .position(|v| v.starts_with('@') && v.ends_with('x'))
        else {
            continue;
        };
        if i < 3 {
            continue;
        }
        let Some((w, h)) = fields[i - 1].split_once('x') else {
            continue;
        };
        let (Ok(width), Ok(height)) = (w.parse::<u32>(), h.parse::<u32>()) else {
            continue;
        };
        specs[fields[..i - 2].join(" ")] = json!({"width":width, "height":height,
            "scale":fields[i], "identifier":fields[i-2], "platform":fields.get(i+1).unwrap_or(&"iOS")});
    }
    specs
}

fn device_catalog(client: &mut Mcp) -> Result<Value> {
    let response = client.call("sim_devices", json!({}), RPC_TIMEOUT)?;
    let devices = response["structuredContent"]["devices"]
        .as_array()
        .context("x86Sim sim_devices did not return a devices array")?;
    let phones = devices
        .iter()
        .map(|device| {
            let name = device["name"]
                .as_str()
                .context("missing x86Sim device name")?;
            let model = device["label"]
                .as_str()
                .and_then(|label| label.strip_suffix(&format!(" · {name}")));
            Ok(
                json!({"name":name, "model":model, "id":device["id"], "os":device["os"],
                  "installed":device["installed"] == true, "unavailable":device["unavailable"]}),
            )
        })
        .collect::<Result<Vec<_>>>()?;
    let strings = |key: &str| {
        response["structuredContent"][key]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
            .collect::<Vec<_>>()
    };
    Ok(
        json!({"schema":1,"phones":phones,"models":strings("models"),
        "runtimes":strings("runtimes"),"version":client.version}),
    )
}

pub(crate) fn valid_name(name: &str) -> bool {
    name == name.trim()
        && (1..=256).contains(&name.len())
        && !name.contains(['/', '\\'])
        && !name.contains(char::is_control)
}

fn require_unused_name(inventory: &Value, name: &str) -> Result<()> {
    ensure!(
        !inventory["phones"]
            .as_array()
            .context("missing x86Sim phones")?
            .iter()
            .any(|d| d["name"]
                .as_str()
                .is_some_and(|s| s.eq_ignore_ascii_case(name))
                || d["id"] == name),
        "this x86Sim name is already in use"
    );
    Ok(())
}

/// Copy one explicitly selected, powered-off template. Upstream copies the
/// entire data directory, including application state. Never retry a write.
pub fn clone_device(source: &str, name: &str) -> Result<Value> {
    ensure!(
        valid_name(source) && valid_name(name) && !source.eq_ignore_ascii_case(name),
        "provide the exact template name and a distinct new device name"
    );
    // Both locks are nonblocking, so competing copies release either lock on contention.
    let dir = proc::home().join("x86sim");
    let _source = lock_phone(&dir, source)?;
    let _destination = lock_phone(&dir, name)?;
    let mut client = Mcp::open()?;
    let controls = client.profile_controls()?;
    ensure!(
        controls.can_clone,
        "this x86Sim launcher does not offer sim_clone"
    );
    ensure!(
        !controls.linked_boots.contains(source),
        "choose an independent template. The selected pair starts together"
    );
    let before = client.phones(RPC_TIMEOUT, false)?;
    require_unused_name(&before, name)?;
    let template = boot::select_phone(&before, source)?;
    boot::require_stopped_simulator(template, client.supports_firmware(), "cloning")?;
    let id = template["id"]
        .as_str()
        .filter(|s| !s.is_empty())
        .context("x86Sim did not identify the template")?;
    client
        .call(
            "sim_clone",
            json!({"phone":source, "name":name}),
            Duration::from_secs(300),
        )
        .context("check the x86Sim catalog before retrying the copy")?;
    let catalog = device_catalog(&mut client)
        .context("copy returned successfully. Refresh the x86Sim catalog before retrying")?;
    let original =
        boot::exact_phone(&catalog, source).context("check the template in the x86Sim catalog")?;
    let copy = boot::exact_phone(&catalog, name)
        .context("copy returned successfully. Check the x86Sim catalog before retrying")?;
    ensure!(
        original["id"] == id
            && copy["id"]
                .as_str()
                .is_some_and(|s| !s.is_empty() && s != id)
            && !before["phones"]
                .as_array()
                .unwrap()
                .iter()
                .any(|d| d["id"] == copy["id"])
            && copy["installed"] == true
            && copy["model"] == original["model"]
            && copy["os"] == original["os"],
        "could not verify the new x86Sim profile. Check the catalog before retrying"
    );
    Ok(copy.clone())
}

pub fn create(
    model: &str,
    name: &str,
    runtime: Option<&str>,
    firmware_id: Option<&str>,
) -> Result<Value> {
    ensure!(
        runtime.is_none() || firmware_id.is_none(),
        "choose either a simulator runtime or a firmware ID"
    );
    ensure!(
        valid_name(name),
        "provide a device name without slashes or surrounding whitespace"
    );
    let _lock = lock_phone(&proc::home().join("x86sim"), name)?;
    let mut client = Mcp::open()?;
    let inventory = device_catalog(&mut client)?;
    require_unused_name(&inventory, name)?;
    if let Some(id) = firmware_id {
        firmware::create(&client, id, model, name)?;
    } else {
        ensure!(
            inventory["models"]
                .as_array()
                .unwrap()
                .iter()
                .any(|m| m == model),
            "unknown x86Sim model. Refresh the device catalog"
        );
        let mut args = json!({"model":model, "name":name});
        if let Some(rt) = runtime {
            ensure!(
                valid_name(rt),
                "provide an installed runtime version or build"
            );
            args["ios"] = json!(rt);
        }
        client.call("sim_add_device", args, Duration::from_secs(300))?;
    }
    let created = device_catalog(&mut client).context(
        "device creation returned successfully. Refresh the catalog to check the device",
    )?;
    let row = created["phones"]
        .as_array()
        .unwrap()
        .iter()
        .find(|r| r["name"] == name)
        .context(
            "device creation returned successfully. Check the name in the catalog before retrying",
        )?;
    let mut row = row.clone();
    if firmware_id.is_some() {
        ensure!(
            row["model"] == format!("{model} (retail)") && row["installed"] == true,
            "check the new firmware profile in the x86Sim catalog before retrying"
        );
        row["kind"] = json!("retail");
    }
    Ok(row)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn feature_names_support_watch_and_spatial_displays() {
        let specs = model_specs("Apple Watch Ultra 3 (49mm) Watch7,12 422x514 @2x watchOS\nApple Vision Pro (at 1080p) RealityDevice14,1 1920x1080 @1x visionOS");
        assert_eq!(specs["Apple Watch Ultra 3 (49mm)"]["width"], 422);
        assert_eq!(specs["Apple Vision Pro (at 1080p)"]["platform"], "visionOS");
    }
}
