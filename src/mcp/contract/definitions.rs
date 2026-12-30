//! Every fleet tool explicitly declares both its side effects and its output.
//! Only stable result shapes are structured. Logs and external text stay raw.
use serde_json::{json, Value};

enum Access {
    ReadOnly,
    // Reading a session can wake a paused target.
    Observe,
    Create,
    Write,
}

struct Definition {
    access: Access,
    output: Option<Value>,
}

impl Access {
    fn raw(self) -> Definition {
        Definition {
            access: self,
            output: None,
        }
    }

    fn object(self, properties: Value, required: &[&str]) -> Definition {
        self.variants(properties, &[required])
    }

    fn variants(self, mut properties: Value, alternatives: &[&[&str]]) -> Definition {
        properties["error"] = json!({"type":"object",
            "required":["code","phase","effect","retryable","target"],
            "properties":{"code":{"type":"string"},"target":{"type":["string","null"]},
                "retryable":{"type":"boolean"},"phase":{"enum":["preflight","observation","execution"]},
                "effect":{"enum":["none","unknown"]}}});
        let mut variants: Vec<_> = alternatives
            .iter()
            .map(|keys| json!({"required":keys}))
            .collect();
        variants.push(json!({"required":["error"]}));
        let mut schema = json!({"type":"object"});
        schema["properties"] = properties;
        schema["anyOf"] = Value::Array(variants);
        Definition {
            access: self,
            output: Some(schema),
        }
    }
}

pub(super) fn annotate(tool: &mut Value) {
    let definition = for_tool(tool["name"].as_str().unwrap());
    tool["annotations"] = match definition.access {
        Access::ReadOnly => json!({"readOnlyHint":true,"openWorldHint":false}),
        Access::Observe => {
            json!({"readOnlyHint":false,"destructiveHint":false,"openWorldHint":false})
        }
        Access::Create => {
            json!({"readOnlyHint":false,"destructiveHint":false,"idempotentHint":false})
        }
        Access::Write => json!({"readOnlyHint":false}),
    };
    if let Some(schema) = definition.output {
        tool["outputSchema"] = schema;
    }
}

fn for_tool(name: &str) -> Definition {
    use Access::*;
    let string = json!({"type":"string"});
    let boolean = json!({"type":"boolean"});
    let integer = json!({"type":"integer","minimum":0});
    let mib = json!({"type":"number","minimum":0});
    let object = json!({"type":"object"});
    let objects = json!({"type":"array","items":object});
    let strings = json!({"type":"array","items":string});
    match name {
        "sessions" => ReadOnly.object(
            json!({"sessions":{"type":"array","items":{
                "type":"object","required":["target","engine","paused"],
                "properties":{"target":string,"engine":string,"session":integer,"paused":boolean,
                    "held_by_human":boolean,"farm_reserved":boolean,"keep_awake":boolean, "can_trim_memory":boolean,
                    "sleeping":boolean,"idle_pause_secs":integer,"idle_pause_error":string,
                    "performance":{"type":"object","properties":{
                        "state":string, "private_commit_mib":mib, "snapshot_overlap_mib":mib, "translated_overlap_mib":mib,
                        "springboard_overlap_mib":mib,
                        "gpu_helper_mib":{"type":["number","null"],"minimum":0},
                        "gpu_shared_by":{"type":["integer","null"],"minimum":1},
                        "gpu_buffers":{"type":"string","enum":["shared","mixed","copied"]},
                        "ksm_mapped_mib":mib, "ksm_merge_any_processes":integer, "processes":{"type":["integer","null"],"minimum":0},
                        "swap_pss_mib":mib, "resident":{"type":"object","properties":{
                           "private_mib":{"type":"number"},"shared_mib":{"type":"number"},
                           "proportional_mib":{"type":"number"}}}}},
                    "capabilities":{"type":"object","properties":{
                        "available":boolean,"tools":strings,"limits":strings}}}
            }},"accounting":{"type":"object","required":["selected","measured","missing"],"properties":{
                "selected":integer,"measured":integer,"missing":strings,"sample_span_ms":integer,
                "proportional_mib":mib,"private_mib":mib,"common_share_mib":mib,
                "gpu_helper_users":integer,"gpu_helper_share_mib":mib,
                "ksm_mapped_mib":mib,"swap_pss_mib":mib,"private_commit_mib":mib,"snapshot_overlap_mib":mib,"translated_overlap_mib":mib,
                "springboard_overlap_mib":mib
            }}}),
            &["sessions"],
        ),
        "start_android" => Write.object(
            json!({"serial":string,"owned":boolean,"info":object}),
            &["serial", "owned"],
        ),
        "start_ios" | "connect_ios" | "boot_vphone" | "attach_vphone" => Write.object(
            json!({"engine":string,"coordinates":string,"phone":string,"screen_ready":boolean}),
            &["engine", "coordinates"],
        ),
        "attach_android" => Write.object(json!({"attached":boolean}), &["attached"]),
        "create_android_avd" => Create.object(
            json!({"created":boolean,"name":string}),
            &["created", "name"],
        ),
        "clone_vphone" => Create.object(json!({"cloned":boolean,"vm":object}), &["cloned", "vm"]),
        "android_images" => Write.variants(
            json!({"abi":string,"images":objects,"package":string,"installed":boolean}),
            &[&["abi", "images"], &["package", "installed"]],
        ),
        "pause_device" | "pause_vphone" => Write.object(json!({"paused":boolean}), &["paused"]),
        "resume_device" | "resume_vphone" => Write.object(json!({"resumed":boolean}), &["resumed"]),
        "delete_android_avd" | "install" | "launch" | "tap" | "tap_element" | "swipe"
        | "type_text" | "press_key" | "stop" => Write.object(json!({"ok":boolean}), &["ok"]),
        "wait_ready" => Observe.object(json!({"ok":boolean}), &["ok"]),
        "snapshot" => Observe.object(
            json!({"tag":string,"unchanged":boolean,"engine":string,"offset":integer,
            "next_offset":integer,"truncated":boolean,"elements":objects}),
            &["tag"],
        ),
        "run_matrix" | "start_pair" => Write.object(
            json!({"ok":boolean,"parallelism":integer,"farm":{"type":"object","properties":{
                "parallelism":integer,"plan_only":boolean,"peak_active":integer,
                "keep_running":boolean,"started":integer,"idle_pause_secs":integer,
                "retry_targets":{"type":"array","items":string,"uniqueItems":true},
                "trim_after_boot":boolean,"trimmed":integer,"budget_shared_ram":boolean,
                "commit_available_mib":integer,"commit_per_copy_mib":integer,
                "reserve_mib":integer,"duration_ms":integer,
                "pressure_wait_ms":integer,"pressure_waited_ms":integer,"pressure_holds":integer,
                "available_mib":{"type":["integer","null"]}}},
                "results":{"type":"array","items":{
                "type":"object","required":["target","ok"],"properties":{
                    "target":string,"ok":boolean,"failed_step":integer,"completed":integer,
                    "unchanged_apk_steps":{"type":"array","items":{"type":"integer","minimum":1}},
                    "code":string,"tool":string,"error":string,"snapshot":object,
                    "engine":string,"phase":string,"boot_ms":integer,"stop_ms":integer,
                    "session":integer,"kept_awake":boolean,"trimmed_after_boot":boolean,
                    "estimated_mib":integer,"retained_mib":integer,"shared_allowance_mib":integer,
                    "fits_now":{"type":["boolean","null"]},"fits_live_group":{"type":["boolean","null"]},
                    "stop_error":string}
            }}}),
            &["ok", "results"],
        ),
        "tap_and_observe" => Write.object(
            json!({"tapped":boolean,"changed":boolean,"snapshot":object,
            "matched":boolean,"timed_out":boolean,"observation":object,"observation_error":string}),
            &["tapped"],
        ),
        "wait_for" => Observe.object(
            json!({"ok":boolean,"matched":boolean,"observation":object}),
            &["ok"],
        ),
        "scroll_until" => Write.object(
            json!({"found":boolean,"swipes":integer,"reason":string,"snapshot":object,
                "observation":object,"observation_error":string}),
            &["found", "swipes", "reason"],
        ),
        "check_x86sim" | "check_vphone" => ReadOnly.object(
            json!({"ready":boolean,"checks":objects,"phones":objects,"diagnosis":object}),
            &["ready"],
        ),
        "list_x86sim" => ReadOnly.object(
            json!({"models":strings,"runtimes":strings,"phones":objects,"specs":object,"code_groups":objects,
                "supports_clone":boolean,"supports_firmware":boolean,"firmwares":{"type":"array","items":{"type":"object","properties":{
                    "id":string,"model_id":string,"model":string,"os":string,"build":string,
                    "installed":boolean,"download_bytes":integer,"disk_gb":integer}}}}),
            &["models", "runtimes", "phones"],
        ),
        "clone_x86sim" => Create.object(
            json!({"name":string,"id":string,"installed":boolean}),
            &["name", "id", "installed"],
        ),
        "create_x86sim" => Create.object(
            json!({"name":string,"installed":boolean}),
            &["name", "installed"],
        ),
        "inspect_x86sim" => ReadOnly.object(
            json!({"scope":string,"kind":string,"binary_count":integer,"binaries":objects}),
            &["scope", "binary_count", "binaries"],
        ),
        // Both dispatchers can mutate a device even though list only observes it.
        "x86sim_action" => Write.variants(
            json!({"tools":objects,"content":objects,"structuredContent":object}),
            &[&["tools"], &["content"], &["structuredContent"]],
        ),
        "app_status" => ReadOnly.object(
            json!({"id":string, "paused":boolean, "installed":boolean, "running":boolean,"apk_matches":boolean,
                "memory_mib":{"type":"number","minimum":0}, "swap_pss_mib":{"type":"number","minimum":0},
                "memory_kind":{"enum":["guest_pss","process_rss"]}}),
            &["id","paused"],
        ),
        "android_stats" => ReadOnly.object(json!({"paused":boolean}), &["paused"]),
        "android_action" => Write.variants(
            json!({"action":string,"actions":objects,"emulator":boolean}),
            &[&["action"], &["actions"]],
        ),
        "devices" => ReadOnly.object(
            json!({"host":object,"adb":object,"avds":object,"x86sim_configured":boolean,
                "x86sim_low_ram":{"type":["boolean","null"]},
                "x86sim_density":{"type":["boolean","null"]},
                "x86sim_low_ram_estimate_mib":{"type":["integer","null"],"minimum":1024,"maximum":65536},
                "x86sim_low_ram_additional_mib":{"type":["integer","null"],"minimum":384,"maximum":65536}}),
            &["host"],
        ),
        "device_catalog" => {
            ReadOnly.object(json!({"android":object,"vphone_vms":objects}), &["android"])
        }
        "screenshot" | "source" | "logcat" | "vphone_apps" | "vphone_top" | "vphone_logs" => {
            Observe.raw()
        }
        "reload_app" | "vphone_unlock" | "vphone_trim_services" | "device_logs" => Write.raw(),
        // Only the static fleet catalog reaches this point. Client names go through find.
        _ => panic!("missing MCP contract for fleet tool {name}"),
    }
}
