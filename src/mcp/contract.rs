//! The wire contract lives here so CLI scenarios and Studio keep their raw
//! text, JSON and PNG replies. No device output is used to infer error codes.
use crate::{fleet, studio, tool_error};
use serde_json::{json, Value};
use std::sync::OnceLock;

pub(crate) fn catalog() -> &'static Value {
    static TOOLS: OnceLock<Value> = OnceLock::new();
    TOOLS.get_or_init(|| {
        let mut tools = fleet::catalog();
        for tool in tools.as_array_mut().unwrap() {
            let name = tool["name"].as_str().unwrap();
            let schema = output(name);
            let hints = annotations(name);
            tool["annotations"] = hints;
            if let Some(schema) = schema {
                tool["outputSchema"] = schema;
            }
        }
        tools
    })
}

pub(super) fn find(name: &str) -> Option<&'static Value> {
    catalog().as_array()?.iter().find(|t| t["name"] == name)
}

pub(super) fn target(tool: &Value, args: &Value) -> Option<String> {
    tool["inputSchema"]["properties"].get("target")?;
    let name = match args.get("target") {
        None => "main",
        Some(raw) => raw.as_str()?,
    };
    fleet::valid_target(name).then(|| name.to_owned())
}

fn annotations(name: &str) -> Value {
    // Snapshot and screenshot can wake a paused target. Dispatchers include
    // writes even though some operations (such as list) are observational.
    match name {
        "sessions" | "device_catalog" | "devices" | "android_stats" | "check_vphone"
        | "list_x86sim" | "check_x86sim" | "inspect_x86sim" => {
            json!({"readOnlyHint":true,"openWorldHint":false})
        }
        "snapshot" | "screenshot" | "source" | "wait_for" | "wait_ready" | "logcat"
        | "vphone_apps" | "vphone_top" | "vphone_logs" => {
            json!({"readOnlyHint":false,"destructiveHint":false,"openWorldHint":false})
        }
        "create_x86sim" | "create_android_avd" | "clone_vphone" => {
            json!({"readOnlyHint":false,"destructiveHint":false,"idempotentHint":false})
        }
        _ => json!({"readOnlyHint":false}),
    }
}

// Declare only stable result shapes. In particular we never interpret source,
// logs, external tool text or a base64 image as a JSON document.
fn output(name: &str) -> Option<Value> {
    let string = json!({"type":"string"});
    let boolean = json!({"type":"boolean"});
    let integer = json!({"type":"integer","minimum":0});
    let object = json!({"type":"object"});
    let objects = json!({"type":"array","items":object});
    let strings = json!({"type":"array","items":string});
    let (mut properties, required) = match name {
        "sessions" => (
            json!({"sessions":{"type":"array","items":{
                "type":"object","required":["target","engine","paused"],
                "properties":{"target":string,"engine":string,"session":integer,"paused":boolean,
                    "held_by_human":boolean,"capabilities":{"type":"object","properties":{
                        "available":boolean,"tools":strings,"limits":strings}}}
            }}}),
            json!(["sessions"]),
        ),
        "start_android" => (
            json!({"serial":string,"owned":boolean,"info":object}),
            json!(["serial", "owned"]),
        ),
        "start_ios" | "connect_ios" | "boot_vphone" | "attach_vphone" => (
            json!({"engine":string,"coordinates":string,"phone":string,"screen_ready":boolean}),
            json!(["engine", "coordinates"]),
        ),
        "attach_android" => (json!({"attached":boolean}), json!(["attached"])),
        "create_android_avd" => (
            json!({"created":boolean,"name":string}),
            json!(["created", "name"]),
        ),
        "clone_vphone" => (
            json!({"cloned":boolean,"vm":object}),
            json!(["cloned", "vm"]),
        ),
        "android_images" => (
            json!({"abi":string,"images":objects,"package":string,"installed":boolean}),
            json!([]),
        ),
        "pause_device" | "pause_vphone" => (json!({"paused":boolean}), json!(["paused"])),
        "resume_device" | "resume_vphone" => (json!({"resumed":boolean}), json!(["resumed"])),
        "delete_android_avd" | "install" | "launch" | "wait_ready" | "tap" | "tap_element"
        | "swipe" | "type_text" | "press_key" | "stop" => (json!({"ok":boolean}), json!(["ok"])),
        "snapshot" => (
            json!({"tag":string,"unchanged":boolean,"engine":string,"offset":integer,
            "next_offset":integer,"truncated":boolean,"elements":objects}),
            json!(["tag"]),
        ),
        "run_matrix" | "start_pair" => (
            json!({"ok":boolean,"results":{"type":"array","items":{
                "type":"object","required":["target","ok"],"properties":{
                    "target":string,"ok":boolean,"failed_step":integer,"completed":integer,
                    "code":string,"tool":string,"error":string,"snapshot":object}
            }}}),
            json!(["ok", "results"]),
        ),
        "tap_and_observe" => (
            json!({"tapped":boolean,"changed":boolean,"snapshot":object,
            "matched":boolean,"timed_out":boolean,"observation":object,"observation_error":string}),
            json!(["tapped"]),
        ),
        "wait_for" => (
            json!({"ok":boolean,"matched":boolean,"observation":object}),
            json!(["ok"]),
        ),
        "scroll_until" => (
            json!({"found":boolean,"swipes":integer,"reason":string,"snapshot":object,
                "observation":object,"observation_error":string}),
            json!(["found", "swipes", "reason"]),
        ),
        "check_x86sim" | "check_vphone" => (
            json!({"ready":boolean,"checks":objects,
            "phones":objects,"diagnosis":object}),
            json!(["ready"]),
        ),
        "list_x86sim" => (
            json!({"models":strings,"runtimes":strings,"phones":objects,"specs":object}),
            json!(["models", "runtimes", "phones"]),
        ),
        "create_x86sim" => (
            json!({"name":string,"installed":boolean}),
            json!(["name", "installed"]),
        ),
        "inspect_x86sim" => (
            json!({"scope":string,"kind":string,"binary_count":integer,"binaries":objects}),
            json!(["scope", "binary_count", "binaries"]),
        ),
        "x86sim_action" => (
            json!({"tools":objects,"content":objects,"structuredContent":object}),
            json!([]),
        ),
        "android_stats" => (json!({"paused":boolean}), json!(["paused"])),
        "android_action" => (
            json!({"action":string,"actions":objects,"emulator":boolean}),
            json!([]),
        ),
        "devices" => (
            json!({"host":object,"adb":object,"avds":object,"x86sim_configured":boolean}),
            json!(["host"]),
        ),
        "device_catalog" => (
            json!({"android":object,"vphone_vms":objects}),
            json!(["android"]),
        ),
        _ => return None,
    };
    properties["error"] = json!({"type":"object",
        "required":["code","phase","effect","retryable","target"],
        "properties":{"code":string,"target":{"type":["string","null"]},"retryable":boolean,
            "phase":{"enum":["preflight","observation","execution"]},
            "effect":{"enum":["none","unknown"]}}});
    let mut schema = json!({"type":"object","properties":properties});
    let mut variants = match name {
        "android_images" => {
            json!([{"required":["abi","images"]},{"required":["package","installed"]}])
        }
        "android_action" => json!([{"required":["action"]},{"required":["actions"]}]),
        "x86sim_action" => {
            json!([{"required":["tools"]},{"required":["content"]},{"required":["structuredContent"]}])
        }
        _ => json!([{"required":required}]),
    };
    variants
        .as_array_mut()
        .unwrap()
        .push(json!({"required":["error"]}));
    schema["anyOf"] = variants;
    Some(schema)
}

pub(super) fn success(tool: &Value, text: String, legacy: bool) -> Value {
    let mut result = json!({"content":[{"type":"text"}]});
    if !legacy && tool.get("outputSchema").is_some() {
        // A joined client can talk to a Studio from before structured results.
        // Preserve the original reply verbatim, including older text formats.
        if let Ok(value) = serde_json::from_str::<Value>(&text) {
            if tool["name"] == "sessions" && value.is_array() {
                result["structuredContent"] = json!({"sessions":value});
            } else if value.is_object() {
                result["structuredContent"] = value;
            }
        }
    }
    result["content"][0]["text"] = Value::String(text);
    result
}

pub(super) fn failure(error: &anyhow::Error, target: Option<String>, legacy: bool) -> Value {
    let mut result =
        json!({"isError":true,"content":[{"type":"text","text":format!("{error:#}")}]});
    if !legacy {
        let rejection = if studio::refused(error) {
            Some("MANUAL_CONTROL")
        } else {
            tool_error::code(error)
        };
        let phase = match rejection {
            Some("EXPECTATION_TIMEOUT") => "observation",
            Some(_) => "preflight",
            None => "execution",
        };
        result["structuredContent"] = json!({"error":{
            "code":rejection.unwrap_or("EXECUTION_FAILED"),
            "phase":phase,"target":target,
            "effect":if rejection.is_some() {"none"} else {"unknown"},
            "retryable":rejection == Some("STUDIO_BUSY")
        }});
    }
    result
}
