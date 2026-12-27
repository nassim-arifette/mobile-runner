use super::*;
use crate::actions::{tool_kind, ToolKind};
use std::collections::BTreeSet;

const RAW: &[&str] = &[
    "reload_app",
    "vphone_apps",
    "vphone_unlock",
    "vphone_trim_services",
    "vphone_logs",
    "vphone_top",
    "screenshot",
    "source",
    "logcat",
    "device_logs",
];

#[test]
fn each_fleet_tool_has_one_contract_and_preserves_its_input() {
    let mut names = BTreeSet::new();
    let mut stripped = catalog().clone();
    for tool in stripped.as_array_mut().unwrap() {
        let fields = tool.as_object_mut().unwrap();
        let hints = fields.remove("annotations").unwrap();
        let output = fields.remove("outputSchema");
        let name = fields["name"].as_str().unwrap();
        assert!(names.insert(name), "duplicate contract for {name}");
        assert_eq!(output.is_none(), RAW.contains(&name), "{name}");
        let expected = match name {
            _ if matches!(name, "sessions" | "android_stats" | "app_status")
                || tool_kind(name) == ToolKind::HostRead =>
            {
                json!({"readOnlyHint":true,"openWorldHint":false})
            }
            "snapshot" | "screenshot" | "source" | "wait_for" | "wait_ready" | "logcat"
            | "vphone_apps" | "vphone_top" | "vphone_logs" => {
                json!({"readOnlyHint":false,"destructiveHint":false,"openWorldHint":false})
            }
            "create_x86sim" | "clone_x86sim" | "create_android_avd" | "clone_vphone" => {
                json!({"readOnlyHint":false,"destructiveHint":false,"idempotentHint":false})
            }
            _ => json!({"readOnlyHint":false}),
        };
        assert_eq!(hints, expected, "{name}");
        assert_eq!(find(name).unwrap()["annotations"], hints, "{name}");
    }
    assert_eq!(stripped, fleet::catalog());
    assert!(find("unknown_tool").is_none());
}

#[test]
fn target_is_reported_only_for_valid_single_device_calls() {
    for (name, args, expected) in [
        ("snapshot", json!({}), Some("main")),
        (
            "android_action",
            json!({"target":"téléphone 📱"}),
            Some("téléphone 📱"),
        ),
        ("x86sim_action", json!({"target":"bad\nname"}), None),
        ("start_ios", json!({"target":34}), None),
        ("sessions", json!({"target":"guest"}), None),
        ("run_matrix", json!({"targets":["a","b"]}), None),
    ] {
        assert_eq!(
            target(find(name).unwrap(), &args).as_deref(),
            expected,
            "{name}"
        );
    }
}

#[test]
fn schemas_require_declared_fields_and_allow_failure() {
    for tool in catalog().as_array().unwrap() {
        let Some(schema) = tool.get("outputSchema") else {
            continue;
        };
        let name = tool["name"].as_str().unwrap();
        assert_eq!(schema["type"], "object", "{name}");
        let variants = schema["anyOf"].as_array().unwrap();
        assert!(variants.len() >= 2, "{name}");
        assert_eq!(
            variants.last().unwrap(),
            &json!({"required":["error"]}),
            "{name}"
        );
        for variant in variants {
            let required = variant["required"].as_array().unwrap();
            assert!(!required.is_empty(), "empty alternative for {name}");
            for key in required {
                assert!(
                    schema["properties"][key.as_str().unwrap()].is_object(),
                    "{name} {key}"
                );
            }
        }
    }
}

#[test]
fn dispatchers_advertise_every_success_variant() {
    for (name, expected) in [
        (
            "android_images",
            json!([["abi", "images"], ["package", "installed"]]),
        ),
        ("android_action", json!([["action"], ["actions"]])),
        (
            "x86sim_action",
            json!([["tools"], ["content"], ["structuredContent"]]),
        ),
    ] {
        let schema = &find(name).unwrap()["outputSchema"];
        let mut variants: Vec<_> = schema["anyOf"]
            .as_array()
            .unwrap()
            .iter()
            .map(|v| v["required"].clone())
            .collect();
        assert_eq!(variants.pop().unwrap(), json!(["error"]));
        assert_eq!(Value::Array(variants), expected, "{name}");
    }
}

#[test]
fn text_is_verbatim_and_only_supported_results_are_structured() {
    let text = r#"{ "label": "Résumé 📱" }"#;
    for name in RAW {
        let result = success(find(name).unwrap(), text.to_owned(), false);
        assert_eq!(
            result,
            json!({"content":[{"type":"text","text":text}]}),
            "{name}"
        );
    }
    for (name, text, expected) in [
        ("snapshot", text, Some(json!({"label":"Résumé 📱"}))),
        ("sessions", " []\n", Some(json!({"sessions":[]}))),
        ("snapshot", "[]", None),
        ("sessions", "older Studio reply", None),
    ] {
        let tool = find(name).unwrap();
        let reply = success(tool, text.to_owned(), false);
        let content = json!([{"type":"text","text":text}]);
        assert_eq!(reply["content"], content);
        assert_eq!(reply.get("structuredContent"), expected.as_ref());
        assert_eq!(
            success(tool, text.to_owned(), true),
            json!({"content":content})
        );
    }
}

#[test]
fn errors_use_typed_rejections_and_never_parse_device_text() {
    for (error, code, phase, effect, retryable) in [
        (
            tool_error::preflight("STUDIO_BUSY", "wait"),
            "STUDIO_BUSY",
            "preflight",
            "none",
            true,
        ),
        (
            tool_error::preflight("EXPECTATION_TIMEOUT", "late"),
            "EXPECTATION_TIMEOUT",
            "observation",
            "none",
            false,
        ),
        (
            anyhow::anyhow!("STUDIO_BUSY"),
            "EXECUTION_FAILED",
            "execution",
            "unknown",
            false,
        ),
    ] {
        let legacy = failure(&error, None, true);
        assert_eq!(
            legacy,
            json!({"isError":true,"content":[{"type":"text","text":error.to_string()}]})
        );
        let reply = failure(&error, None, false);
        assert_eq!(
            reply["structuredContent"]["error"],
            json!({
                "code":code,"phase":phase,"effect":effect,"retryable":retryable,"target":null
            })
        );
    }
}
