//! Group memory estimates come from the host. A low-memory flag alone never
//! reduces the reservation. Individual tools cannot submit an estimate.
use anyhow::{ensure, Context, Result};

const DEFAULT_MIB: u64 = 4352;
const ESTIMATE: &str = "MOBILE_X86SIM_FARM_ESTIMATE_MIB";
const ADDITIONAL: &str = "MOBILE_X86SIM_FARM_ADDITIONAL_MIB";

pub(crate) fn low_ram(explicit: Option<bool>) -> Result<bool> {
    crate::proc::boot_flag(
        explicit,
        "MOBILE_X86SIM_LOW_RAM",
        std::env::var("MOBILE_X86SIM_LOW_RAM").ok().as_deref(),
    )
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Budget {
    pub first: u64,
    pub next: u64,
}

fn setting(name: &str) -> Result<Option<String>> {
    std::env::var_os(name)
        .map(|s| {
            s.into_string()
                .ok()
                .with_context(|| format!("invalid {name}"))
        })
        .transpose()
}

/// Treat host load as a transient refusal only when the launcher reports
/// both a blocked boot and a live threshold. Leave other gates to x86Sim.
pub(super) fn load_limited(inventory: &serde_json::Value) -> bool {
    let host = &inventory["limits"];
    host["can_boot"] == false
        && host["reasons"].as_array().is_some_and(|r| r.len() == 1)
        && host["usage"]["load1"]
            .as_f64()
            .zip(host["limits"]["max_load"].as_f64())
            .is_some_and(|(load, max)| max > 0.0 && load >= max)
}

pub(crate) struct SharedSession {
    _client: super::Mcp,
}

pub(crate) fn shared_session() -> Option<SharedSession> {
    super::mcp::low_ram_session().map(|client| SharedSession { _client: client })
}

pub(crate) fn budget(low_ram: bool) -> Result<Budget> {
    if !low_ram {
        return parse(None, None);
    }
    // Reject invalid host settings in the plan, before any earlier job boots.
    crate::linux_engine::x86sim_density()?;
    let first = setting(ESTIMATE)?;
    let next = setting(ADDITIONAL)?;
    let mut budget = parse(first.as_deref(), next.as_deref())?;
    if next.is_some() && !super::mcp::sharing_enabled()? {
        budget.next = budget.first;
    }
    Ok(budget)
}

fn parse(first: Option<&str>, next: Option<&str>) -> Result<Budget> {
    ensure!(
        first.is_some() || next.is_none(),
        "{ADDITIONAL} requires {ESTIMATE}"
    );
    let mib = |key: &str, value: &str, min: u64, max: u64| {
        value
            .parse::<u64>()
            .ok()
            .filter(|mib| (min..=max).contains(mib))
            .with_context(|| format!("{key} must be a whole number between {min} and {max} MiB"))
    };
    let first = first
        .map(|s| mib(ESTIMATE, s, 1024, 65536))
        .transpose()?
        .unwrap_or(DEFAULT_MIB);
    let next = next
        .map(|s| mib(ADDITIONAL, s, 384, first))
        .transpose()?
        .unwrap_or(first);
    Ok(Budget { first, next })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_single_live_load_refusal_can_defer_a_boot() {
        let reply = |load, max, can_boot, reasons: &[&str]| {
            serde_json::json!({
                "limits": {
                    "limits": {"max_load": max},
                    "usage": {"load1": load},
                    "can_boot": can_boot,
                    "reasons": reasons,
                }
            })
        };
        assert!(load_limited(&reply(17.1, 16., false, &["load"])));
        assert!(load_limited(&reply(16., 16., false, &["load"])));
        assert!(!load_limited(&reply(16., 16., true, &["load"])));
        assert!(!load_limited(&reply(2., 16., false, &["memory"])));
        assert!(!load_limited(&reply(18., 16., false, &["load", "count"])));
        assert!(!load_limited(&reply(18., 0., false, &["memory"])));
        assert!(!load_limited(&serde_json::json!({"limits": null})));
        assert!(!load_limited(&serde_json::json!({})));
    }

    #[test]
    fn only_a_bounded_host_estimate_changes_the_farm_budget() {
        let standard = Budget {
            first: 4352,
            next: 4352,
        };
        assert_eq!(parse(None, None).unwrap(), standard);
        assert_eq!(budget(false).unwrap(), standard);
        for value in ["1024", "1664", "2048", "65536"] {
            let b = parse(Some(value), None).unwrap();
            assert_eq!(b.first.to_string(), value);
            assert_eq!(b.first, b.next);
        }
        for value in ["", "0", "1023", "-2048", "1.5", "1 GiB", "65537", "東京"] {
            assert!(parse(Some(value), None).is_err());
        }
    }

    #[test]
    fn extra_profiles_need_a_calibrated_first_cost_and_a_bounded_increment() {
        let first = Some("2304");
        assert_eq!(
            parse(first, Some("512")).unwrap(),
            Budget {
                first: 2304,
                next: 512
            }
        );
        assert!(parse(None, Some("512")).is_err());
        for v in ["0", "383", "2305", "512 MiB", ""] {
            assert!(parse(first, Some(v)).is_err());
        }
    }
}
