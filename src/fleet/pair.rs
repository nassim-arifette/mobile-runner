//! Start Android and iOS independently. A failed side must never tear down
//! the other, whether the boots run concurrently or in sequence.

use super::{batch_result, valid_target, Fleet, Gate};
use crate::actions::{self, Reply};
use anyhow::Result;
use serde_json::{json, Value};

#[derive(serde::Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub(super) struct Pair {
    /// Boot Android first when two simultaneous cold boots overload the host.
    /// Both devices stay online for parallel run_matrix steps.
    #[serde(default)]
    stagger_boot: bool,
    /// Local Android profile. Defaults to MOBILE_AVD, then MobileRunner.
    avd: Option<String>,
    /// Defaults to true for a disposable worker.
    read_only: Option<bool>,
    /// vphone path, x86Sim device, Xcode Simulator selector, or isim compatibility preset.
    ios: Option<actions::LocalIos>,
    android_target: Option<String>,
    ios_target: Option<String>,
}

pub fn pair_names(args: &Value) -> Vec<String> {
    [("android_target", "android"), ("ios_target", "ios")]
        .into_iter()
        .map(|(key, fallback)| args[key].as_str().unwrap_or(fallback).to_owned())
        .collect()
}

fn pair_avd(explicit: Option<String>, configured: Option<String>) -> String {
    explicit
        .or_else(|| configured.filter(|name| !name.trim().is_empty()))
        .unwrap_or_else(|| "MobileRunner".into())
}

impl Fleet {
    pub(super) fn pair(&self, p: Pair, gate: Option<&Gate>) -> Result<Reply> {
        let android = p.android_target.unwrap_or_else(|| "android".into());
        let ios = p.ios_target.unwrap_or_else(|| "ios".into());
        if !valid_target(&android) || !valid_target(&ios) || android == ios {
            return Err(crate::tool_error::invalid(
                "choose two distinct valid target names",
            ));
        }
        let mut ios_args = serde_json::to_value(p.ios.unwrap_or_default())?;
        ios_args["target"] = json!(ios);
        let avd = pair_avd(p.avd, std::env::var("MOBILE_AVD").ok());
        let args = json!({"target":android,"avd":avd,"read_only":p.read_only.unwrap_or(true)});
        let start =
            |name: &str, params: Value, target: &str| match self.dispatch(name, params, gate) {
                Ok(Reply::Text(s)) => {
                    let session = serde_json::from_str::<Value>(&s).unwrap_or(Value::String(s));
                    json!({"target": target, "ok": true, "session": session})
                }
                Ok(Reply::Image(_)) => unreachable!(),
                Err(e) => json!({"target": target, "ok": false, "error": format!("{e:#}")}),
            };
        let results = if p.stagger_boot {
            [
                start("start_android", args, &android),
                start("start_ios", ios_args, &ios),
            ]
        } else {
            std::thread::scope(|scope| {
                let first = scope.spawn(|| start("start_android", args, &android));
                let second = start("start_ios", ios_args, &ios);
                [first.join().unwrap(), second]
            })
        };
        Ok(batch_result(results).into())
    }
}

#[cfg(test)]
mod tests {
    use super::pair_avd;

    #[test]
    fn pair_uses_the_setup_profile_unless_overridden() {
        assert_eq!(pair_avd(None, None), "MobileRunner");
        assert_eq!(pair_avd(None, Some("  ".into())), "MobileRunner");
        assert_eq!(pair_avd(None, Some("MyAvd".into())), "MyAvd");
        assert_eq!(
            pair_avd(Some("Pixel".into()), Some("MyAvd".into())),
            "Pixel"
        );
    }
}
