//! Read-only launcher comparison. No device is started or attached.
//! Use a direct executable so /proc measures the MCP process itself.
use super::{env, Mcp};
use anyhow::{ensure, Context, Result};
use serde_json::json;
use std::{
    collections::BTreeSet,
    fs, thread,
    time::{Duration, Instant},
};

#[test]
#[ignore = "requires an explicit local x86Sim 0.21.0, 0.22.0, 0.22.1, 0.23.0 or M2 launcher on Linux"]
fn launcher_processes() -> Result<()> {
    let count = env::var("MOBILE_BENCH_CLIENTS")?.parse::<usize>()?;
    let shared = env::var("MOBILE_X86SIM_SHARED_MCP")?;
    ensure!(matches!(shared.as_str(), "0" | "1") && (1..=16).contains(&count));
    ensure!(!env::var("MOBILE_X86SIM_BIN")?.is_empty());
    let started = Instant::now();
    let mut clients = (0..count)
        .map(|_| Mcp::open_session(false))
        .collect::<Result<Vec<_>>>()?;
    let init_us = started.elapsed().as_micros();
    let version = clients[0].version.clone();
    ensure!(
        clients
            .iter()
            .all(|c| c.version == version && c.features.shareable()),
        "incompatible launcher"
    );
    let children = clients
        .iter()
        .map(|c| c.rpc.child_id())
        .collect::<Result<BTreeSet<_>>>()?;
    assert_eq!(children.len(), if shared == "1" { 1 } else { count });
    let mut samples = Vec::new();
    let mut profiles = None;
    for _ in 0..5 {
        let now = Instant::now();
        thread::scope(|scope| {
            let calls = clients
                .iter_mut()
                .map(|c| scope.spawn(move || c.boot_phones("", None, Duration::from_secs(30))))
                .collect::<Vec<_>>();
            for call in calls {
                let result = call.join().expect("inventory thread panicked")?;
                let rows = result.list["phones"]
                    .as_array()
                    .context("missing inventory")?;
                ensure!(
                    *profiles.get_or_insert(rows.len()) == rows.len(),
                    "inventory changed"
                );
            }
            Ok::<_, anyhow::Error>(())
        })?;
        samples.push(now.elapsed().as_micros());
    }

    let mut pss = 0;
    let mut private = 0;
    for pid in &children {
        let rollup = fs::read_to_string(format!("/proc/{pid}/smaps_rollup"))?;
        let kib = |key: &str| -> Result<u64> {
            let field = rollup
                .lines()
                .find_map(|line| line.strip_prefix(key))
                .context("missing rollup field")?;
            Ok(field
                .split_whitespace()
                .next()
                .context("missing value")?
                .parse()?)
        };
        pss += kib("Pss:")?;
        private += kib("Private_Clean:")? + kib("Private_Dirty:")?;
    }
    let handles = clients
        .iter()
        .map(|c| c.rpc.downgrade().unwrap())
        .collect::<Vec<_>>();
    drop(clients);
    ensure!(handles.iter().all(|rpc| rpc.expired()));
    eprintln!(
        "M2_MEASUREMENT {}",
        json!({
            "version":version, "profiles":profiles,
            "clients":count, "shared":shared=="1", "processes":children.len(),
            "init_us":init_us, "round_us":samples, "pss_kib":pss, "private_kib":private,
        })
    );
    Ok(())
}
