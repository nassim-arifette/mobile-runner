//! Explicit inspection of x86Sim's pre-translated code for selected profiles.
//! Matching build IDs identify reusable code, not bytes resident in RAM.
use super::{valid_name, Mcp, RPC_TIMEOUT};
use anyhow::{ensure, Context, Result};
use serde::Serialize;
use serde_json::{json, Value};
use std::collections::{BTreeMap, BTreeSet};
use std::time::Instant;

#[derive(Default, Serialize)]
struct Group {
    profiles: Vec<String>,
    code_mib: u64,
    current_profiles: usize,
    room_low: bool,
}

// Validate the full request before resolving a launcher or listing devices.
pub(super) fn validate(names: &[String]) -> Result<()> {
    ensure!(
        (1..=crate::fleet::MAX_MATRIX_TARGETS).contains(&names.len()),
        "Select 1–64 x86Sim profiles for the code check"
    );
    let mut seen = BTreeSet::new();
    for name in names {
        ensure!(
            valid_name(name) && seen.insert(name),
            "Select distinct x86Sim profile names"
        );
    }
    Ok(())
}

pub(super) fn inspect(client: &mut Mcp, devices: &Value, names: &[String]) -> Result<Value> {
    let deadline = Instant::now() + RPC_TIMEOUT;
    inspect_with(devices, names, |name| {
        let left = deadline
            .checked_duration_since(Instant::now())
            .context("Code check timed out. Select fewer profiles.")?;
        let mut reply = client.call("aot_status", json!({"phone":name}), left)?;
        Ok(reply["structuredContent"].take())
    })
}

fn inspect_with(
    devices: &Value,
    names: &[String],
    mut read: impl FnMut(&str) -> Result<Value>,
) -> Result<Value> {
    let devices = devices.as_array().context("missing x86Sim devices")?;
    for name in names {
        let mut rows = devices.iter().filter(|d| d["name"] == *name);
        ensure!(
            rows.next().is_some_and(|d| d["installed"] == true) && rows.next().is_none(),
            "Choose installed, unambiguous x86Sim profiles"
        );
    }
    let mut groups = Vec::<Group>::new();
    let mut keys = BTreeMap::new();
    for name in names {
        let data = read(name)?;
        ensure!(
            data["phone"] == *name,
            "x86Sim returned a different profile for the code check"
        );
        let size = data["image_mb"]
            .as_u64()
            .context("missing translated code size")?;
        let image = data["image"].as_str().filter(|s| !s.is_empty());
        let build = data["codegen"].as_str().filter(|s| !s.is_empty());
        // Keep identifiers private. Never infer reuse from just the OS
        // version, an absent image or coincidentally equal file sizes.
        let index = match (image, build) {
            (Some(id), Some(version)) if size > 0 => *keys
                .entry((id.to_owned(), version.to_owned(), size))
                .or_insert(groups.len()),
            _ => groups.len(),
        };
        if index == groups.len() {
            groups.push(Group {
                code_mib: size,
                ..Group::default()
            });
        }
        let group = &mut groups[index];
        group.profiles.push(name.clone());
        group.current_profiles += usize::from(size > 0 && data["image_current"] == true);
        group.room_low |= data["room_low"] == true;
    }
    Ok(json!(groups))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn only_identical_nonempty_translations_match_and_paths_never_escape() {
        let names = ["A λ", "B", "C", "D", "E", "F", "G"].map(str::to_owned);
        let devices = json!(names
            .iter()
            .map(|name| json!({"name":name, "installed":true}))
            .collect::<Vec<_>>());
        let groups = inspect_with(&devices, &names, |name| {
            Ok(json!({
                "phone":name, "image": if name == "C" {"/private/2"} else {"/private/1"},
                "image_current":name != "B", "codegen":if name == "D" {"other"} else {"current"},
                "image_mb": match name { "E" | "F"=>0, "G"=>99, _=>300 },
                "need_rebuild":[{"source":"/private/path"}], "room_low":name=="B"
            }))
        })
        .unwrap();
        assert_eq!(groups.as_array().unwrap().len(), 6);
        assert_eq!(
            groups[0],
            json!({"profiles":["A λ","B"], "code_mib":300,
            "current_profiles":1, "room_low":true})
        );
        assert!(!groups.to_string().contains("private"));
    }

    #[test]
    fn validate_the_whole_selection_before_planning_any_code() {
        let devices = json!([{"name":"A","installed":true},{"name":"B","installed":false}]);
        for names in [vec![], vec!["A", "A"], vec!["A", "B"], vec!["A", "unknown"]] {
            let names = names.into_iter().map(str::to_owned).collect::<Vec<_>>();
            assert!(validate(&names)
                .and_then(|_| inspect_with(&devices, &names, |_| unreachable!()))
                .is_err());
        }
        assert!(inspect_with(&devices, &["A".into()], |_| Ok(
            json!({"phone":"B", "image_mb":4})
        ))
        .is_err());
    }
}
