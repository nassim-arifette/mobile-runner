use super::*;

#[test]
fn manual_control_refuses_only_agent_actions_on_the_held_target() {
    let desk = desk_with(&["pixel-1", "ios"]);
    assert_eq!(
        desk.control("ghost", true),
        Err("ghost has no session".into())
    );
    desk.control("pixel-1", true).unwrap();
    let agent = Some("mcp:Claude Code");
    let held = |extra: Value| {
        let mut args = json!({"target": "pixel-1"});
        args.as_object_mut()
            .unwrap()
            .extend(extra.as_object().unwrap().clone());
        args
    };
    let refused = [
        ("tap", held(json!({"x": 1, "y": 2}))),
        ("swipe", held(json!({"x": 1, "y": 2, "to_x": 3, "to_y": 4}))),
        ("tap_element", held(json!({"label": "OK"}))),
        ("tap_and_observe", held(json!({"label": "OK"}))),
        ("type_text", held(json!({"text": "secret"}))),
        ("press_key", held(json!({"key": "back"}))),
        ("install", held(json!({"path": "C:/a.apk"}))),
        ("launch", held(json!({"id": "org.demo"}))),
        (
            "reload_app",
            held(json!({"path": "C:/a.apk", "id": "org.demo"})),
        ),
        ("wait_for", held(json!({"label": "OK"}))),
        ("wait_ready", held(json!({}))),
        ("vphone_logs", held(json!({"process": "App"}))),
        ("pause_device", held(json!({}))),
        ("resume_device", held(json!({}))),
        ("stop", held(json!({}))),
        ("start_android", held(json!({"avd": "Pixel"}))),
        ("made_up_tool", held(json!({}))),
        (
            "run_matrix",
            json!({"targets": ["ios", "pixel-1"], "steps": []}),
        ),
        (
            "start_pair",
            json!({"android_target": "pixel-1", "ios_target": "ios-2"}),
        ),
    ];
    for (name, args) in &refused {
        let result = record(&desk, agent, name, args.clone(), done());
        assert_eq!(result, Err(REFUSED.into()), "{name}");
    }
    let allowed = [
        ("screenshot", held(json!({}))),
        ("snapshot", held(json!({"limit": 5}))),
        ("source", held(json!({}))),
        ("logcat", held(json!({}))),
        ("device_logs", held(json!({}))),
        ("vphone_apps", held(json!({}))),
        ("sessions", json!({})),
        ("devices", json!({})),
        ("create_android_avd", json!({"name": "pixel-1"})),
        ("tap", json!({"target": "ios", "x": 1, "y": 1})),
        ("tap", json!({"x": 1, "y": 1})),
        ("run_matrix", json!({"targets": ["ios"], "steps": []})),
    ];
    for (name, args) in &allowed {
        assert!(
            record(&desk, agent, name, args.clone(), done()).is_ok(),
            "{name}"
        );
    }
    // Studio's own page is never refused.
    for (name, args) in &refused {
        assert!(
            record(&desk, None, name, args.clone(), done()).is_ok(),
            "{name}"
        );
    }
    let events = events(&desk);
    assert_eq!(
        (
            events[0]["actor"].as_str(),
            events[0]["tool"].as_str(),
            events[0]["summary"].as_str()
        ),
        (Some(STUDIO), Some("control"), Some("Took over pixel-1"))
    );
    let blocked: Vec<&Value> = events.iter().filter(|e| e["blocked"] == true).collect();
    assert_eq!(blocked.len(), refused.len());
    let mut first = blocked[0].clone();
    first["ts_ms"] = json!(0);
    assert_eq!(
        first,
        json!({"id": 2, "ts_ms": 0, "actor": "mcp:Claude Code", "target": "pixel-1", "tool": "tap",
               "summary": "Tap at 1, 2", "x": 1, "y": 2, "ok": false, "duration_ms": 0,
               "error": REFUSED, "blocked": true})
    );
    assert!(!desk
        .activity(0, ACTIVITY_MAX)
        .to_string()
        .contains("secret"));
    // Handing back is idempotent and lets agents act again.
    desk.control("pixel-1", false).unwrap();
    desk.control("pixel-1", false).unwrap();
    desk.control("never-held", false).unwrap();
    assert_eq!(desk.held(), json!({"held": []}));
    assert!(record(&desk, agent, "tap", held(json!({"x": 1, "y": 2})), done()).is_ok());
    let backs = summaries(&desk)
        .iter()
        .filter(|s| s.starts_with("Handed"))
        .count();
    assert_eq!(backs, 1);
}

#[test]
fn manual_control_expires_and_ends_with_the_session() {
    let alive = Arc::new(std::sync::atomic::AtomicBool::new(true));
    let desk = Arc::new(Desk::with_live(Box::new({
        let alive = alive.clone();
        move |t| t == "pixel-1" && alive.load(std::sync::atomic::Ordering::SeqCst)
    })));
    desk.control("pixel-1", true).unwrap();
    let held = desk.held_at(Instant::now() + HOLD_TTL - Duration::from_secs(60));
    let since = held["held"][0]["since_ms"].as_u64().unwrap();
    assert_eq!(
        held,
        json!({"held": [{"target": "pixel-1", "since_ms": since, "expires_ms": since + 1_800_000}]})
    );
    // Taking over again renews the hold without a second event.
    desk.control("pixel-1", true).unwrap();
    assert_eq!(summaries(&desk), ["Took over pixel-1"]);
    assert_eq!(desk.held_at(Instant::now() + HOLD_TTL), json!({"held": []}));
    assert_eq!(
        summaries(&desk).last().unwrap(),
        "Handed pixel-1 back automatically after 30 minutes"
    );
    // A hold ends with its session, at the latest on the next agent call.
    desk.control("pixel-1", true).unwrap();
    alive.store(false, std::sync::atomic::Ordering::SeqCst);
    let tap = json!({"target": "pixel-1", "x": 1, "y": 2});
    assert!(record(&desk, Some("mcp:Claude Code"), "tap", tap, done()).is_ok());
    let summaries = summaries(&desk);
    assert_eq!(
        summaries[summaries.len() - 2..],
        ["Released pixel-1 because its session ended", "Tap at 1, 2"]
    );
    assert_eq!(desk.held(), json!({"held": []}));
    assert_eq!(
        desk.control("pixel-1", true),
        Err("pixel-1 has no session".into())
    );
}

#[test]
fn sessions_mark_targets_under_manual_control() {
    let desk = desk_with(&["pixel-1"]);
    let rows = json!([{"target": "ios", "engine": "vphone"}, {"target": "pixel-1", "engine": "Android", "paused": false}]);
    let list = |actor: Option<&str>| {
        let ticket = desk
            .admit(actor.map(str::to_owned), Info::new("sessions", &json!({})))
            .unwrap();
        match ticket.finish(Ok(Reply::Text(rows.to_string()))) {
            Ok(Reply::Text(text)) => serde_json::from_str::<Value>(&text).unwrap(),
            _ => panic!("sessions must reply with text"),
        }
    };
    assert_eq!(list(None), rows);
    desk.control("pixel-1", true).unwrap();
    for actor in [None, Some("mcp:Claude Code")] {
        let mut marked = rows.clone();
        marked[1]["held_by_human"] = json!(true);
        assert_eq!(list(actor), marked);
    }
    assert_eq!(mark_held("not json".into(), &BTreeMap::new()), "not json");
}

#[test]
fn manual_control_covers_the_held_device_under_every_name() {
    let desk = desk_of(
        &["pixel-1", "pixel-1b", "pixel-2"],
        &[
            ("pixel-1", "adb:emulator-5554"),
            ("pixel-1b", "adb:emulator-5554"),
            ("pixel-2", "adb:emulator-5556"),
        ],
    );
    desk.control("pixel-1", true).unwrap();
    let agent = Some("mcp:Claude Code");
    let alias = |target: &str| {
        format!("{target} uses the same device as pixel-1, which is under manual control in Studio. Retry after the user hands it back.")
    };
    // Attaching the held device under a new name.
    let attach = json!({"target": "pixel-1c", "serial": "emulator-5554"});
    assert_eq!(
        record(&desk, agent, "attach_android", attach.clone(), done()),
        Err(alias("pixel-1c"))
    );
    // Acting through a name that already drives it.
    for (name, args) in [
        ("tap", json!({"target": "pixel-1b", "x": 1, "y": 2})),
        (
            "type_text",
            json!({"target": "pixel-1b", "text": "hunter2"}),
        ),
        ("install", json!({"target": "pixel-1b", "path": "C:/a.apk"})),
        (
            "run_matrix",
            json!({"targets": ["pixel-2", "pixel-1b"], "steps": []}),
        ),
    ] {
        let result = record(&desk, agent, name, args, done());
        assert_eq!(result, Err(alias("pixel-1b")), "{name}");
    }
    // Other devices, read-only calls and Studio's own page pass.
    let other = json!({"target": "pixel-3", "serial": "emulator-5558"});
    for (actor, name, args) in [
        (agent, "attach_android", other),
        (agent, "tap", json!({"target": "pixel-2", "x": 1, "y": 1})),
        (agent, "snapshot", json!({"target": "pixel-1b"})),
        (None, "attach_android", attach.clone()),
        (None, "tap", json!({"target": "pixel-1b", "x": 1, "y": 1})),
    ] {
        assert!(record(&desk, actor, name, args, done()).is_ok(), "{name}");
    }
    let feed = desk.activity(0, ACTIVITY_MAX);
    assert!(!feed.to_string().contains("hunter2"));
    let blocked = feed["events"].as_array().unwrap().iter();
    assert_eq!(blocked.filter(|e| e["blocked"] == true).count(), 5);
    // Once a call holds the device, the same rule applies.
    let recheck = |target: &str, read_only: bool| {
        let access = desk.recheck(target, read_only, false, &[]);
        access.map_err(|e| e.to_string())
    };
    assert_eq!(recheck("pixel-1b", false), Err(alias("pixel-1b")));
    assert_eq!(recheck("pixel-1b", true), Ok(Access::Watch));
    assert_eq!(recheck("pixel-2", false), Ok(Access::Act));
    // Handing back releases every name.
    desk.control("pixel-1", false).unwrap();
    assert_eq!(recheck("pixel-1b", false), Ok(Access::Act));
    assert!(record(&desk, agent, "attach_android", attach, done()).is_ok());
}

#[test]
fn agents_only_watch_a_held_device_and_never_wake_it() {
    let desk = desk_with(&["pixel-1"]);
    desk.control("pixel-1", true).unwrap();
    let paused = "pixel-1 is paused under manual control in Studio. Retry after the user resumes it or hands it back.";
    assert_eq!(
        desk.recheck("pixel-1", true, false, &[]).unwrap(),
        Access::Watch
    );
    let refusal = desk.recheck("pixel-1", true, true, &[]).unwrap_err();
    assert!(refusal.is::<Refusal>());
    assert_eq!(refusal.to_string(), paused);
    let refusal = desk.recheck("pixel-1", false, false, &[]).unwrap_err();
    assert_eq!(refusal.to_string(), REFUSED);
    // Targets that are not held act as usual, paused or not.
    assert_eq!(
        desk.recheck("pixel-2", true, true, &[]).unwrap(),
        Access::Act
    );
    // Studio's own page has no gate.
    let snapshot = || Info::new("snapshot", &json!({"target": "pixel-1"}));
    assert!(desk.admit(None, snapshot()).unwrap().gate().is_none());
    // An agent's read-only call is admitted. Its gate refuses it when the
    // device is paused, and the feed shows it as blocked.
    let ticket = desk
        .admit(Some("mcp:Claude Code".into()), snapshot())
        .unwrap();
    let gate = ticket.gate().unwrap();
    assert_eq!(gate("pixel-1", false).unwrap(), Access::Watch);
    let result = ticket.finish(Err(gate("pixel-1", true).unwrap_err()));
    assert!(result.is_err_and(|e| e.is::<Refusal>()));
    let last = events(&desk).pop().unwrap();
    assert_eq!(
        (
            &last["tool"],
            &last["ok"],
            &last["read_only"],
            &last["blocked"],
            &last["error"]
        ),
        (
            &json!("snapshot"),
            &json!(false),
            &json!(true),
            &json!(true),
            &json!(paused)
        )
    );
    // Handed back, the call may wake the device again.
    desk.control("pixel-1", false).unwrap();
    assert_eq!(gate("pixel-1", true).unwrap(), Access::Act);
}

#[test]
fn a_hold_ends_with_its_session_even_when_the_name_comes_back() {
    let fleet = Fleet::default();
    let desk = Arc::new(Desk::new(fleet.clone()));
    let attached = || {
        let device = crate::android::Android::test("emulator-5554", false, None);
        crate::actions::Runner::test_android(device)
    };
    let agent = Some("mcp:Claude Code");
    let tap = || json!({"target": "pixel-1", "x": 1, "y": 2});
    let stop = || json!({"target": "pixel-1"});
    fleet.test_runner("pixel-1", attached());
    desk.control("pixel-1", true).unwrap();
    assert_eq!(
        record(&desk, agent, "tap", tap(), done()),
        Err(REFUSED.into())
    );
    // Studio stops the device. Its hold ends with the call, before a new
    // session can take the name: read without `held()` or `activity()`,
    // which prune by themselves.
    let stopped = fleet.call("stop", stop());
    assert!(record(&desk, None, "stop", stop(), stopped).is_ok());
    {
        let board = desk.board();
        assert!(board.holds.is_empty(), "released at the end of the call");
        let last = board.events.back().unwrap();
        assert_eq!(last.summary, "Released pixel-1 because its session ended");
    }
    assert_eq!(desk.held(), json!({"held": []}));
    fleet.test_runner("pixel-1", attached());
    assert!(record(&desk, agent, "tap", tap(), done()).is_ok());
    // A session that ends outside Studio, followed by a new one under the
    // same name before Studio looks, ends the hold too.
    desk.control("pixel-1", true).unwrap();
    fleet.call("stop", stop()).unwrap();
    fleet.test_runner("pixel-1", attached());
    assert!(record(&desk, agent, "tap", tap(), done()).is_ok());
    let summaries = summaries(&desk);
    let released = "Released pixel-1 because its session ended";
    assert_eq!(summaries.iter().filter(|s| *s == released).count(), 2);
    // A hold on a session that goes on stays.
    desk.control("pixel-1", true).unwrap();
    assert!(fleet.call("pause_vphone", stop()).is_err());
    assert_eq!(desk.held()["held"].as_array().unwrap().len(), 1);
    assert_eq!(
        record(&desk, agent, "tap", tap(), done()),
        Err(REFUSED.into())
    );
}

#[test]
fn a_session_whose_emulator_exited_ends_in_the_feed_when_a_start_takes_its_port() {
    let fleet = Fleet::default();
    let desk = Arc::new(Desk::new(fleet.clone()));
    // pixel-1's emulator, on port 5554, exited. The person had taken it over.
    fleet.test_runner("pixel-1", Fleet::test_android("emulator-5554", false, true));
    fleet.test_device("pixel-1", "adb:emulator-5554");
    desk.control("pixel-1", true).unwrap();
    // pixel-2's start reserves port 5554 for its new emulator.
    let slot = fleet.test_slot("pixel-2");
    let booting = slot.lock().unwrap();
    fleet.test_reserve("pixel-2", "adb:emulator-5554").unwrap();
    drop(booting);
    let start = json!({"target": "pixel-2", "avd": "Pixel_9"});
    record(&desk, None, "start_android", start, done()).unwrap();
    let tail: Vec<(String, String)> = events(&desk)
        .iter()
        .map(|e| {
            (
                e["tool"].as_str().unwrap().into(),
                e["summary"].as_str().unwrap().into(),
            )
        })
        .collect();
    assert_eq!(
        tail[1..],
        [
            (
                "control".into(),
                "Ended pixel-1 because its emulator exited".into()
            ),
            ("start_android".into(), "Start Android Pixel_9".into()),
            (
                "control".into(),
                "Released pixel-1 because its session ended".into()
            ),
        ]
    );
    assert_eq!(desk.held(), json!({"held": []}));
    assert!(!fleet.has_session("pixel-1"));
}

#[test]
fn manual_control_covers_a_vphone_under_its_guest_channel() {
    let fleet = Fleet::default();
    let slot = fleet.test_slot("vp-a");
    let busy = slot.lock().unwrap();
    let attach = |endpoint: &str, control: &str| json!({"target": "vp-b", "endpoint": endpoint, "control": control});
    let first = attach("tcp:127.0.0.1:5000", "tcp:127.0.0.1:5001");
    for device in crate::fleet::requested_devices("attach_vphone", &first) {
        fleet.test_device("vp-a", &device);
    }
    let desk = Arc::new(Desk::new(fleet));
    desk.control("vp-a", true).unwrap();
    let agent = Some("mcp:Claude Code");
    let alias = "vp-b uses the same device as vp-a, which is under manual control in Studio. Retry after the user hands it back.";
    // Another QMP endpoint with the same guest channel, however written.
    for control in ["tcp:127.0.0.1:5001", " tcp:127.0.0.1:05001"] {
        let other = attach("tcp:127.0.0.1:6000", control);
        assert_eq!(
            record(&desk, agent, "attach_vphone", other, done()),
            Err(alias.into()),
            "{control}"
        );
    }
    // Another guest channel is another device.
    let other = attach("tcp:127.0.0.1:6000", "tcp:127.0.0.1:6001");
    assert!(record(&desk, agent, "attach_vphone", other, done()).is_ok());
    drop(busy);
}
