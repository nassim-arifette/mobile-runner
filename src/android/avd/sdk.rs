//! Android SDK command discovery and avdmanager device profiles.

use crate::proc::{output, sdk_roots};
use std::{path::PathBuf, process::Command, time::Duration};

fn tool_name(name: &str) -> String {
    if cfg!(windows) {
        format!("{name}.bat")
    } else {
        name.to_owned()
    }
}

fn cmdline_tool(name: &str) -> PathBuf {
    let bin = tool_name(name);
    for root in sdk_roots() {
        // The SDK can install 22.0 alongside an older "latest" bootstrap.
        // Prefer a new enough latest, otherwise use the known decimal-aware SDK.
        let tools = root.join("cmdline-tools");
        let latest = std::fs::read_to_string(tools.join("latest/source.properties"))
            .ok()
            .and_then(|text| {
                text.lines().find_map(|line| {
                    let (key, value) = line.split_once('=')?;
                    if key.trim() != "Pkg.Revision" {
                        return None;
                    }
                    value.trim().split('.').next()?.parse::<u32>().ok()
                })
            });
        if latest.is_some_and(|version| version < 22) {
            let upgraded = tools.join("22.0/bin").join(&bin);
            if upgraded.is_file() {
                return upgraded;
            }
        }
        for rel in [
            "cmdline-tools/latest/bin",
            "cmdline-tools/22.0/bin",
            "tools/bin",
        ] {
            let p = root.join(rel).join(&bin);
            if p.is_file() {
                return p;
            }
        }
    }
    PathBuf::from(bin)
}

pub(super) fn sdk_command(name: &str) -> Command {
    let mut command = Command::new(cmdline_tool(name));
    if cfg!(windows) && std::env::var_os("JAVA_HOME").is_none_or(|s| s.is_empty()) {
        let fallback = std::env::var_os("LOCALAPPDATA")
            .map(|dir| PathBuf::from(dir).join("mobile-runner/jdk"));
        if let Some(jdk) = std::iter::once(crate::proc::home().join("jdk"))
            .chain(fallback)
            .find(|dir| dir.join("bin/java.exe").is_file())
        {
            command.env("JAVA_HOME", jdk);
        }
    }
    command
}

pub(super) fn has_tool(name: &str) -> bool {
    if cmdline_tool(name).is_file() {
        return true;
    }
    let bin = tool_name(name);
    std::env::var_os("PATH")
        .is_some_and(|p| std::env::split_paths(&p).any(|d| d.join(&bin).is_file()))
}

pub(super) fn list_device_profiles() -> Vec<serde_json::Value> {
    let mut cmd = sdk_command("avdmanager");
    cmd.args(["list", "device"]);
    let Ok(out) = output(&mut cmd, Duration::from_secs(15)) else {
        return Vec::new();
    };
    parse_device_profiles(&String::from_utf8_lossy(&out))
}

fn profile_priority(id: &str) -> u8 {
    let lower = id.to_lowercase();
    if ["pixel_7", "pixel_8", "pixel_9", "pixel_10"]
        .iter()
        .any(|prefix| lower.starts_with(prefix))
    {
        0
    } else if lower.starts_with("pixel_6") || lower.starts_with("pixel_5") {
        1
    } else if lower.starts_with("pixel") {
        2
    } else if lower.contains("phone") || lower.contains("fold") || lower.contains("tablet") {
        3
    } else {
        4
    }
}

#[derive(Default)]
struct Profile<'a> {
    id: &'a str,
    name: &'a str,
    oem: &'a str,
    tag: &'a str,
    priority: u8,
}

fn parse_device_profiles(text: &str) -> Vec<serde_json::Value> {
    let mut profiles = Vec::new();
    let mut current = Profile::default();
    for line in text.lines().map(str::trim) {
        if let Some(rest) = line.strip_prefix("id:") {
            if !current.id.is_empty() && !current.name.is_empty() {
                profiles.push(current);
            }
            let id = rest
                .split_once('"')
                .and_then(|(_, tail)| tail.split_once('"'))
                .map_or("", |(id, _)| id);
            current = Profile {
                id,
                priority: profile_priority(id),
                ..Profile::default()
            };
        } else if let Some(name) = line.strip_prefix("Name:") {
            current.name = name.trim();
        } else if let Some(oem) = line.strip_prefix("OEM :") {
            current.oem = oem.trim();
        } else if let Some(tag) = line.strip_prefix("Tag :") {
            current.tag = tag.trim();
        }
    }
    if !current.id.is_empty() && !current.name.is_empty() {
        profiles.push(current);
    }
    profiles.sort_by_key(|p| (p.priority, p.name));
    profiles
        .into_iter()
        .map(|p| {
            serde_json::json!({
                "id": p.id, "name": p.name, "oem": p.oem, "tag": p.tag,
                "family": super::library::family(p.id, p.tag), "priority": p.priority
            })
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn profiles_sort_by_priority_then_name_and_skip_incomplete_entries() {
        let profiles = parse_device_profiles(
            "id: 1 or \"tablet\"\nName: Café\nOEM : 日本\n\
             id: 2 or \"pixel_8\"\nName: Z\n\
             id: 3 or \"pixel_10\"\nOEM : ignored\n\
             id: no quotes\nName: ignored\n\
             id: 5 or \"pixel_7\"\nName: A",
        );
        assert_eq!(profiles.len(), 3);
        assert_eq!(profiles[0]["id"], "pixel_7");
        assert_eq!(profiles[0]["oem"], "");
        assert_eq!(profiles[1]["id"], "pixel_8");
        assert_eq!(
            profiles[2],
            serde_json::json!({
                "id": "tablet", "name": "Café", "oem": "日本", "priority": 3,
                "family": "Tablet", "tag": ""
            })
        );
    }

    #[test]
    fn a_profile_tag_applies_only_to_its_own_device() {
        let rows = parse_device_profiles(
            "id: 1 or \"watch\"\nName: Watch\nTag : android-wear\nid: 2 or \"phone\"\nName: Phone",
        );
        assert_eq!(rows[0]["family"], "Phone");
        assert_eq!(rows[1]["family"], "Wear OS");
        assert_eq!(rows[1]["tag"], "android-wear");
    }
}
