//! Experimental Apple firmware is a separate catalog. Creating a profile
//! never fetches a multi-gigabyte image. Only Studio offers a download.
use super::{Mcp, RPC_TIMEOUT};
use crate::proc;
use anyhow::{ensure, Context, Result};
use serde::{Deserialize, Serialize};
use std::time::Duration;

#[derive(Deserialize)]
struct Catalog {
    schema: u32,
    firmwares: Vec<Firmware>,
}

// Omit restore URLs, host paths and existing profile names from discovery.
#[derive(Deserialize, Serialize)]
pub(super) struct Firmware {
    id: String,
    model: String,
    model_id: String,
    os: String,
    build: String,
    installed: bool,
    download_bytes: u64,
    disk_gb: u32,
    #[serde(skip_serializing)]
    offered: bool,
}

fn parse(bytes: &[u8]) -> Result<Vec<Firmware>> {
    let catalog: Catalog =
        serde_json::from_slice(bytes).context("invalid x86Sim firmware catalog")?;
    ensure!(catalog.schema == 1, "unsupported x86Sim firmware catalog");
    let mut ids = std::collections::BTreeSet::new();
    let mut offered = Vec::new();
    for row in catalog.firmwares.into_iter().filter(|f| f.offered) {
        ensure!(
            row.id.len() <= 128
                && row.id.starts_with(|c: char| c.is_ascii_alphanumeric())
                && row
                    .id
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b))
                && ids.insert(row.id.clone())
                && !row.model.is_empty()
                && row.download_bytes > 0
                && row.disk_gb > 0,
            "invalid or ambiguous x86Sim firmware"
        );
        offered.push(row);
    }
    Ok(offered)
}

pub(super) fn list(client: &Mcp) -> Result<Vec<Firmware>> {
    let bytes = proc::output(
        client
            .firmware_launcher()?
            .args(["firmware", "list", "--json"]),
        RPC_TIMEOUT,
    )?;
    parse(&bytes)
}

fn selected(client: &Mcp, id: &str) -> Result<Firmware> {
    list(client)?
        .into_iter()
        .find(|f| f.id == id)
        .context("select an offered x86Sim firmware ID")
}

pub(super) fn fetch(id: &str) -> Result<()> {
    let client = Mcp::open()?;
    let row = selected(&client, id)?;
    ensure!(!row.installed, "this x86Sim firmware is already installed");
    proc::output(
        client
            .firmware_launcher()?
            .args(["firmware", "fetch", &row.id]),
        Duration::from_secs(7200),
    )?;
    ensure!(
        selected(&client, id)?.installed,
        "x86Sim did not confirm firmware installation"
    );
    Ok(())
}

pub(super) fn create(client: &Mcp, id: &str, model: &str, name: &str) -> Result<()> {
    let row = selected(client, id)?;
    ensure!(
        row.model == model,
        "x86Sim firmware does not match the selected model"
    );
    ensure!(
        row.installed,
        "download this firmware in Studio before creating a retail device"
    );
    // Upstream sim_add_device accepts simulator runtimes only. Use the
    // immutable firmware ID to distinguish devices with the same OS build.
    proc::output(
        client.firmware_launcher()?.args([
            "device", "create", "--retail", "--model", &row.id, "--", name,
        ]),
        Duration::from_secs(300),
    )?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn row(id: &str) -> serde_json::Value {
        json!({
            "model":"iPhone 14", "id":id, "model_id":"iPhone14,7", "build":"24C101",
            "os":"iOS 27.3.1", "installed":false, "offered":true, "disk_gb":22,
            "download_bytes":10_947_959_290_u64, "url":"private", "devices":["private"]
        })
    }

    #[test]
    fn only_offer_usable_models_and_hide_restore_urls_and_names() {
        let mut hidden = row("unavailable");
        hidden["offered"] = json!(false);
        let catalog = json!({"schema":1,"firmwares":[row("iPhone14-7_27.3.1_24C101"), hidden]});
        let rows = parse(catalog.to_string().as_bytes()).unwrap();
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].download_bytes, 10_947_959_290);
        assert!(!serde_json::to_string(&rows).unwrap().contains("private"));
    }

    #[test]
    fn reject_ambiguous_ids_arguments_and_unknown_schemas() {
        for catalog in [
            json!({"schema":1,"firmwares":[row("a"),row("a")]}),
            json!({"schema":1,"firmwares":[row("--help")]}),
            json!({"schema":1,"firmwares":[row("a/b")]}),
            json!({"schema":2,"firmwares":[row("a")]}),
        ] {
            assert!(parse(catalog.to_string().as_bytes()).is_err());
        }
    }
}
