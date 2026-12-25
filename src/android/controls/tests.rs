use super::*;
use catalog::CONTROLS;

fn render(key: &str, input: &str) -> Result<String> {
    CONTROLS
        .iter()
        .find(|c| c.name == key)
        .unwrap()
        .render(input)
}
fn typed(key: &str, args: Value) -> Result<String> {
    CONTROLS
        .iter()
        .find(|c| c.name == key)
        .unwrap()
        .typed(&serde_json::from_value(args)?)
}

#[test]
fn every_studio_menu_matches_the_advertised_arguments() {
    let catalog = control_catalog("emulator-5554", None, false);
    for action in catalog["actions"].as_array().unwrap() {
        let name = action["action"].as_str().unwrap();
        let hint = action["input"].as_str().unwrap();
        let schema = &action["inputSchema"];
        if hint.is_empty() {
            assert_eq!(schema["required"], json!([]), "{name}");
            assert_eq!(typed(name, json!({})).unwrap(), render(name, "").unwrap());
            assert!(render(name, "extra").is_err(), "{name}");
        } else if hint.contains('|') {
            let keys = schema["required"].as_array().unwrap();
            assert_eq!(keys.len(), 1, "{name}");
            let key = keys[0].as_str().unwrap();
            let field = &schema["properties"][key];
            let values = if field["type"] == "boolean" {
                vec![json!(true), json!(false)]
            } else {
                field["enum"].as_array().unwrap().clone()
            };
            let mut typed_commands = values
                .into_iter()
                .map(|v| typed(name, json!({(key): v})).unwrap())
                .collect::<Vec<_>>();
            let mut studio_commands = hint
                .split('|')
                .map(|v| render(name, v).unwrap())
                .collect::<Vec<_>>();
            typed_commands.sort();
            studio_commands.sort();
            assert_eq!(typed_commands, studio_commands, "{name}");
            assert!(render(name, "__invalid__").is_err(), "{name}");
        }
    }
}

#[test]
fn reset_and_legacy_formats_preserve_the_console_spelling() {
    for action in ["state", "density", "resolution"] {
        assert_eq!(
            typed(action, json!({"reset":true})).unwrap(),
            render(action, "reset").unwrap()
        );
        assert!(typed(action, json!({"reset":false})).is_err());
    }
    assert_eq!(
        render("resolution", " 1080 × 1920 ").unwrap(),
        "wm size 1080x1920"
    );
    assert_eq!(
        render("font", "1.0").unwrap(),
        "settings put system font_scale 1.0"
    );
    assert!(render("font", "1").is_err());
    assert_eq!(
        typed("contrast", json!({"enabled":true})).unwrap(),
        render("contrast", "1").unwrap()
    );
}

#[test]
fn positional_fields_reject_extra_numbers_and_preserve_the_entire_sms() {
    for (name, value) in [
        ("resolution", "240x240x240"),
        ("gps", "0,0,0"),
        ("acceleration", "1:2:3:4"),
    ] {
        assert!(render(name, value).is_err(), "{name}");
    }
    let spaced = "+12   Keep  東京  ";
    assert_eq!(render("sms", spaced).unwrap(), format!("sms send {spaced}"));
    let msg = "東京".repeat(170);
    let sms = |text: &str| typed("sms", json!({"number":"+12", "message":text}));
    assert_eq!(sms(&msg).unwrap(), format!("sms send +12 {msg}"));
    assert!(sms(&format!("{msg}a")).is_err());
}

#[test]
fn snapshot_tags_are_validated_before_the_console_receives_a_command() {
    for action in ["save_snapshot", "load_snapshot"] {
        assert!(render(action, "ready_1-test").is_ok());
        for bad in ["", "a b", "../x", "a;b", &"a".repeat(65)] {
            assert!(render(action, bad).is_err(), "{bad:?}");
        }
    }
}

#[test]
fn discovery_describes_the_transport_without_resuming_or_dispatching() {
    let mut d = Android::test("emulator-5554", true, None);
    d.info.family = Some("Wear OS");
    let catalog = d.control("list", None, None).unwrap();
    assert_eq!(catalog["family"], "Wear OS");
    let actions = catalog["actions"].as_array().unwrap();
    assert_eq!(actions.len(), CONTROLS.len());
    assert!(actions.iter().all(|c| c["inputSchema"]["type"] == "object"));
    let gps = &actions.iter().find(|c| c["action"] == "gps").unwrap()["inputSchema"];
    assert_eq!(gps["required"], json!(["latitude", "longitude"]));
    assert_eq!(gps["properties"]["latitude"]["minimum"], -90.);
    assert_eq!(gps["properties"]["longitude"]["maximum"], 180.);
    assert_eq!(gps["additionalProperties"], false);
    let args = serde_json::from_value(json!({"latitude":91, "longitude":0})).unwrap();
    for (value, field) in [
        (Some("0,0"), "either arguments"),
        (None, "arguments.latitude"),
    ] {
        let err = d.control("gps", value, Some(&args)).unwrap_err();
        assert_eq!(crate::tool_error::code(&err), Some("INVALID_ARGUMENT"));
        assert!(err.to_string().contains(field), "{err}");
    }
    assert!(d.paused);
    let usb = control_catalog("attached-123", None, true);
    assert!(!usb["actions"]
        .as_array()
        .unwrap()
        .iter()
        .any(|a| a["emulator"] == true));
}

#[test]
fn live_trim_requires_an_owned_job_and_takes_no_process_identifiers() {
    let catalog = control_catalog("emulator-5554", None, true);
    let trim = catalog["actions"].as_array().unwrap().last().unwrap();
    assert_eq!(trim["action"], "trim_memory");
    assert_eq!(trim["inputSchema"]["additionalProperties"], false);
    assert_eq!(trim["inputSchema"]["properties"], json!({}));
    for serial in ["emulator-5554", "USB-λ"] {
        let mut d = Android::test(serial, true, None);
        assert!(!d.can_trim_memory());
        let reply = d.control("list", None, None).unwrap();
        assert!(!reply["actions"]
            .as_array()
            .unwrap()
            .iter()
            .any(|a| a["action"] == "trim_memory"));
        let args = Arguments::from([("pid".into(), json!(42))]);
        for (value, arguments) in [(None, None), (Some("123"), None), (None, Some(&args))] {
            let err = d.control("trim_memory", value, arguments).unwrap_err();
            assert_eq!(crate::tool_error::code(&err), Some("INVALID_ARGUMENT"));
            assert!(d.paused);
        }
    }
}

#[test]
fn typed_inputs_round_trip_to_legacy_commands() {
    for (action, args, value) in [
        ("gps", json!({"latitude":-90,"longitude":180}), "-90,180"),
        (
            "acceleration",
            json!({"x":-0.1,"y":0,"z":9.81}),
            "-0.1:0:9.81",
        ),
        (
            "sms",
            json!({"number":"+123","message":"Zoë 東京 λ"}),
            "+123 Zoë 東京 λ",
        ),
        (
            "resolution",
            json!({"width":1080,"height":1920}),
            "1080x1920",
        ),
        ("density", json!({"reset":true}), "reset"),
        ("battery", json!({"percent":100}), "100"),
        ("font", json!({"scale":1}), "1.0"),
        ("rotary", json!({"steps":-2}), "-2"),
        ("charger", json!({"enabled":false}), "off"),
        ("touches", json!({"enabled":true}), "1"),
        ("gpu_profile", json!({"enabled":true}), "visual_bars"),
        ("key", json!({"key":"HOME"}), "HOME"),
        ("app_info", json!({"package":"test.app"}), "test.app"),
        ("save_snapshot", json!({"name":"qa-1"}), "qa-1"),
        ("rotate", json!({}), ""),
    ] {
        assert_eq!(
            typed(action, args).unwrap(),
            render(action, value).unwrap(),
            "{action}"
        );
    }
}

#[test]
fn typed_inputs_reject_wrong_shapes_and_injected_values() {
    for (action, args) in [
        ("gps", json!({"latitude":"48","longitude":2})),
        ("gps", json!({"latitude":0,"longitude":181})),
        ("acceleration", json!({"x":0,"z":0})),
        ("acceleration", json!({"x":0,"y":0,"z":201})),
        ("battery", json!({"percent":12.5})),
        ("charger", json!({"enabled":"on"})),
        ("font", json!({"scale":1.2})),
        ("resolution", json!({"reset":true,"height":1920})),
        ("density", json!({"reset":false})),
        ("rotate", json!({"extra":true})),
        ("speed", json!({"speed":"lte\nkill"})),
        ("sms", json!({"number":"123 extra","message":"hi"})),
        ("sms", json!({"number":"123","message":"hi\nkill"})),
        ("app_info", json!({"package":"test;id"})),
        ("load_snapshot", json!({"name":"../demo"})),
    ] {
        assert!(typed(action, args).is_err(), "{action}");
    }
}
#[test]
fn controls_validate_values_and_keep_console_input_scoped() {
    assert_eq!(render("gps", "48.85, 2.35").unwrap(), "geo fix 2.35 48.85");
    assert_eq!(
        render("sms", "+33123 Hello λ ☃").unwrap(),
        "sms send +33123 Hello λ ☃"
    );
    assert_eq!(
        render("key", "DPAD_LEFT").unwrap(),
        "input keyevent KEYCODE_DPAD_LEFT"
    );
    for (k, v) in [
        ("sms", "12 hi\nkill"),
        ("speed", "foo"),
        ("battery", "105"),
        ("gps", "NaN, 1"),
        ("app_info", "foo;id"),
        ("save_snapshot", "../a"),
        ("density", "0"),
        ("key", "HOME;exit"),
        ("resolution", "0x0"),
    ] {
        assert!(render(k, v).is_err());
    }
}

#[test]
fn parse_guest_counters_and_missing_fields() {
    let v=stats("MemTotal: 4096000 kB\nMemAvailable: 1024000 kB\nUPTIME 123.45 66.0\nPROCESSES 42\nPhysical size: 100x200\nOverride size: 240x320\n  12.5% TOTAL: 3% user\n  level: 76");
    assert_eq!(v["memory_mb"], 3000);
    assert_eq!(v["screen"], "240x320");
    assert_eq!(v["cpu_pct"], 12.5);
    assert_eq!(v["uptime"], 123);
    assert_eq!(v["processes"], 41);
    assert!(stats("")["memory_mb"].is_null());
}
