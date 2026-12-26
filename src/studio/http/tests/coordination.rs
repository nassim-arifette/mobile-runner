use super::*;

#[test]
fn activity_and_control_routes_check_auth_and_refuse_agents() {
    let dir = tempfile::tempdir().unwrap();
    let desk = desk_with(&["pixel-1"]);
    let reports = dir.path().join("reports");
    let (host, token) = serve_with(&dir.path().join("prefs.json"), &reports, desk.clone());
    let agent = ureq::AgentBuilder::new().redirects(0).build();
    let call = |method: &str, path: &str, headers: &[(&str, &str)], body: &str| {
        let mut req = agent.request(method, &format!("http://{host}{path}"));
        for (k, v) in headers {
            req = req.set(k, v);
        }
        let res = match req.send_string(body) {
            Ok(res) | Err(ureq::Error::Status(_, res)) => res,
            Err(e) => panic!("{e}"),
        };
        let status = res.status();
        let mime = res.header("Content-Type").unwrap_or_default().to_owned();
        let nosniff = res.header("X-Content-Type-Options") == Some("nosniff");
        let no_store = res.header("Cache-Control") == Some("no-store");
        let no_frames = res.header("X-Frame-Options") == Some("DENY")
            && res.header("Content-Security-Policy") == Some(studio_csp());
        assert!(
            nosniff && no_store && no_frames,
            "security headers on {method} {path}"
        );
        (status, mime, res.into_string().unwrap())
    };
    let json_of = |body: &str| serde_json::from_str::<Value>(body).unwrap();
    let auth = ("X-Mobile-Token", token.as_str());
    let actor = ("X-Mobile-Actor", "mcp:Claude Code");
    for (method, path) in [
        ("GET", "/activity"),
        ("GET", "/control"),
        ("POST", "/control"),
    ] {
        assert_eq!(call(method, path, &[], "").0, 403, "{method} {path}");
        let rebound = [auth, ("Host", "attacker.example")];
        assert_eq!(call(method, path, &rebound, "").0, 403, "{method} {path}");
    }
    let (status, mime, body) = call("GET", "/activity", &[auth], "");
    assert_eq!((status, mime.as_str()), (200, "application/json"));
    let feed = json_of(&body);
    assert_eq!(
        (
            &feed["events"],
            &feed["next"],
            &feed["truncated"],
            &feed["agents"],
            &feed["running"]
        ),
        (&json!([]), &json!(0), &json!(false), &json!([]), &json!([]))
    );
    // Take over.
    let take = r#"{"target":"pixel-1","owner":"human"}"#;
    let (status, mime, body) = call("POST", "/control", &[auth], take);
    assert_eq!((status, mime.as_str()), (200, "application/json"));
    let reply = json_of(&body);
    assert_eq!(
        (&reply["ok"], &reply["target"], &reply["owner"]),
        (&json!(true), &json!("pixel-1"), &json!("human"))
    );
    assert_eq!(reply["held"][0]["target"], "pixel-1");
    let usage = r#"send {"target":"<target>","owner":"human"} or "owner":"agent""#;
    let oversized = format!(
        r#"{{"target":"pixel-1","owner":"human","pad":"{}"}}"#,
        "x".repeat(1024)
    );
    for (body, message) in [
        (
            r#"{"target":"ghost","owner":"human"}"#,
            "ghost has no session",
        ),
        (
            r#"{"target":"pixel-1","owner":"robot"}"#,
            r#"owner must be "human" or "agent""#,
        ),
        (r#"{"target":"","owner":"human"}"#, "invalid target name"),
        (
            r#"{"target":"a\nb","owner":"agent"}"#,
            "invalid target name",
        ),
        (r#"{"target":"pixel-1"}"#, usage),
        (r#"{"target":"pixel-1","owner":"human","extra":1}"#, usage),
        ("[]", usage),
        ("", usage),
        (oversized.as_str(), "control requests are limited to 1 KiB"),
    ] {
        let (status, mime, text) = call("POST", "/control", &[auth], body);
        assert_eq!(
            (status, mime.as_str(), text.as_str()),
            (400, TEXT, message),
            "{body}"
        );
    }
    assert_eq!(call("DELETE", "/control", &[auth], "").0, 405);
    assert_eq!(call("POST", "/activity", &[auth], "").0, 405);
    assert_eq!(call("GET", "/activity?limit=0", &[auth], "").0, 400);
    let (_, _, body) = call("GET", "/control", &[auth], "");
    assert_eq!(json_of(&body)["held"][0]["target"], "pixel-1");
    // An agent's action on the held target is refused. Studio's is not,
    // and neither is a read-only call: both reach the (empty) fleet.
    let tap = r#"{"name":"tap","arguments":{"target":"pixel-1","x":10,"y":20}}"#;
    assert_eq!(
        call("POST", "/call", &[auth, actor], tap),
        (409, TEXT.into(), REFUSED.into())
    );
    let (status, _, body) = call("POST", "/call", &[auth], tap);
    assert!(
        status == 400 && body.contains("has no session"),
        "{status} {body}"
    );
    let snapshot = r#"{"name":"snapshot","arguments":{"target":"pixel-1"}}"#;
    let (status, _, body) = call("POST", "/call", &[auth, actor], snapshot);
    assert!(
        status == 400 && body.contains("has no session"),
        "{status} {body}"
    );
    let upload = [auth, actor, ("X-Mobile-Target", "pixel-1")];
    assert_eq!(
        call("POST", "/upload", &upload, "PK"),
        (409, TEXT.into(), REFUSED.into())
    );
    let sessions = r#"{"name":"sessions"}"#;
    assert_eq!(call("POST", "/call", &[auth, actor], sessions).2, "[]");
    let typing = r#"{"name":"type_text","arguments":{"target":"other","text":"hunter2"}}"#;
    assert_eq!(call("POST", "/call", &[auth, actor], typing).0, 400);
    let (_, _, body) = call("GET", "/activity?since=0&limit=200", &[auth], "");
    assert!(
        !body.contains("hunter2") && !body.contains(&token),
        "{body}"
    );
    let feed = json_of(&body);
    let events = feed["events"].as_array().unwrap();
    let shown: Vec<(&str, &str, bool)> = events
        .iter()
        .map(|e| {
            let actor = e["actor"].as_str().unwrap();
            (actor, e["summary"].as_str().unwrap(), e["blocked"] == true)
        })
        .collect();
    assert_eq!(
        shown,
        [
            ("studio", "Took over pixel-1", false),
            ("mcp:Claude Code", "Tap at 10, 20", true),
            ("studio", "Tap at 10, 20", false),
            ("mcp:Claude Code", "Read the screen", false),
            ("mcp:Claude Code", "Install an uploaded .apk file", true),
            ("mcp:Claude Code", "Type 7 characters", false),
        ]
    );
    assert!(events[2]["error"]
        .as_str()
        .unwrap()
        .contains("has no session"));
    assert_eq!((&events[1]["x"], &events[1]["y"]), (&json!(10), &json!(20)));
    assert_eq!(feed["agents"].as_array().unwrap().len(), 1);
    assert_eq!(
        (&feed["agents"][0]["actor"], &feed["agents"][0]["calls"]),
        (&json!("mcp:Claude Code"), &json!(5))
    );
    let (_, _, body) = call("GET", "/activity?since=2&limit=2", &[auth], "");
    let page = json_of(&body);
    let ids: Vec<&Value> = page["events"]
        .as_array()
        .unwrap()
        .iter()
        .map(|e| &e["id"])
        .collect();
    assert_eq!(ids, [&json!(5), &json!(6)]);
    assert_eq!(
        (&page["next"], &page["truncated"]),
        (&json!(6), &json!(true))
    );
    // Hand back.
    let back = r#"{"target":"pixel-1","owner":"agent"}"#;
    let (status, _, body) = call("POST", "/control", &[auth], back);
    assert_eq!((status, json_of(&body)["held"].clone()), (200, json!([])));
    let (status, _, body) = call("POST", "/call", &[auth, actor], tap);
    assert!(
        status == 400 && body.contains("has no session"),
        "{status} {body}"
    );
}

#[test]
fn joined_clients_name_themselves_and_respect_manual_control() {
    let dir = tempfile::tempdir().unwrap();
    let desk = desk_with(&["pixel-1"]);
    desk.control("pixel-1", true).unwrap();
    let (host, token) = serve_with(&dir.path().join("prefs.json"), dir.path(), desk.clone());
    let client = Client::from_link(&format!("http://{host}/#{token}")).unwrap();
    match client.call("tap", json!({"target": "pixel-1", "x": 1, "y": 2})) {
        Err(e) => assert_eq!(format!("{e:#}"), REFUSED),
        Ok(_) => panic!("a held target must refuse a joined client"),
    }
    let Ok(Reply::Text(sessions)) = client.call("sessions", json!({})) else {
        panic!("sessions must reply with text");
    };
    assert_eq!(sessions, "[]");
    let feed = desk.activity(0, ACTIVITY_MAX);
    let actor = feed["events"][1]["actor"].as_str().unwrap();
    // `run` until an MCP client in this test process has initialized.
    assert!(matches!(actor, "run" | "mcp:Test Client 1"), "{actor}");
    assert_eq!(
        (&feed["agents"][0]["actor"], &feed["agents"][0]["calls"]),
        (&json!(actor), &json!(2))
    );
}

#[test]
fn agents_cannot_attach_a_held_device_under_another_name() {
    let dir = tempfile::tempdir().unwrap();
    let fleet = Fleet::default();
    let slot = fleet.test_slot("pixel-1");
    // A busy runner has a session, so it can be taken over.
    let busy = slot.lock().unwrap();
    fleet.test_device("pixel-1", "adb:emulator-5554");
    let desk = Arc::new(Desk::new(fleet.clone()));
    let prefs = dir.path().join("prefs.json");
    let (host, token) = serve_fleet(&prefs, dir.path(), desk.clone(), fleet);
    let auth = ("X-Mobile-Token", token.as_str());
    let actor = ("X-Mobile-Actor", "mcp:Claude Code");
    let take = r#"{"target":"pixel-1","owner":"human"}"#;
    assert_eq!(http(&host, "POST", "/control", &[auth], take).0, 200);
    let attach =
        r#"{"name":"attach_android","arguments":{"target":"pixel-1b","serial":"emulator-5554"}}"#;
    let alias = "pixel-1b uses the same device as pixel-1, which is under manual control in Studio. Retry after the user hands it back.";
    assert_eq!(
        http(&host, "POST", "/call", &[auth, actor], attach),
        (409, alias.into())
    );
    // Studio's own page is not held back, but one device never gets a
    // second name. The refusal comes before adb.
    let taken = "emulator-5554 is already attached as pixel-1. Use that target or stop it first";
    assert_eq!(
        http(&host, "POST", "/call", &[auth], attach),
        (400, taken.into())
    );
    let back = r#"{"target":"pixel-1","owner":"agent"}"#;
    assert_eq!(http(&host, "POST", "/control", &[auth], back).0, 200);
    assert_eq!(
        http(&host, "POST", "/call", &[auth, actor], attach),
        (400, taken.into())
    );
    let events = events(&desk);
    let blocked: Vec<&Value> = events.iter().filter(|e| e["blocked"] == true).collect();
    assert_eq!(blocked.len(), 1);
    assert_eq!(
        (&blocked[0]["summary"], &blocked[0]["error"]),
        (&json!("Attach emulator-5554"), &json!(alias))
    );
    drop(busy);
}

#[test]
fn agent_calls_that_waited_for_the_device_respect_a_new_hold() {
    let dir = tempfile::tempdir().unwrap();
    let fleet = Fleet::default();
    let slot = fleet.test_slot("pixel-1");
    // Another call, such as a long install from the page, holds the device.
    let busy = slot.lock().unwrap();
    let desk = desk_of(&["pixel-1"], &[]);
    let (host, token) = serve_studio(dir.path(), desk.clone(), fleet);
    // Sends one request and waits until Studio admitted it. tiny_http
    // can leave a connection unserved when several arrive at once while
    // the others block.
    let admitted = || desk.activity(0, 1)["running"].as_array().unwrap().len();
    let send =
        |path: &'static str, headers: Vec<(&'static str, &'static str)>, body: &'static str| {
            let (host, token) = (host.clone(), token.clone());
            let before = admitted();
            let call = thread::spawn(move || {
                let mut all = vec![("X-Mobile-Token", token.as_str())];
                all.extend(headers);
                http(&host, "POST", path, &all, body)
            });
            eventually("an admitted call", || admitted() > before);
            call
        };
    let agent = ("X-Mobile-Actor", "mcp:Claude Code");
    let tap = send(
        "/call",
        vec![agent],
        r#"{"name":"tap","arguments":{"target":"pixel-1","x":1,"y":2}}"#,
    );
    let matrix = send(
        "/call",
        vec![agent],
        r#"{"name":"run_matrix","arguments":{"targets":["pixel-1"],"steps":[{"name":"type_text","arguments":{"text":"hunter2"}}]}}"#,
    );
    let upload = send("/upload", vec![agent, ("X-Mobile-Target", "pixel-1")], "PK");
    let watch = send(
        "/call",
        vec![agent],
        r#"{"name":"snapshot","arguments":{"target":"pixel-1"}}"#,
    );
    let own = send(
        "/call",
        vec![],
        r#"{"name":"tap","arguments":{"target":"pixel-1","x":3,"y":4}}"#,
    );
    // All five were admitted, and wait for the device, before the person
    // takes over.
    assert_eq!(admitted(), 5);
    desk.control("pixel-1", true).unwrap();
    drop(busy);
    assert_eq!(tap.join().unwrap(), (409, REFUSED.into()));
    assert_eq!(upload.join().unwrap(), (409, REFUSED.into()));
    let (status, body) = matrix.join().unwrap();
    assert_eq!(status, 200, "{body}");
    let reply: Value = serde_json::from_str(&body).unwrap();
    assert_eq!(
        reply["results"],
        json!([{"target": "pixel-1", "ok": false, "completed": 0, "blocked": true, "error": REFUSED}])
    );
    // A read-only call only watches, and Studio's own call acts. Both
    // reach the runner, which has no device.
    for call in [watch, own] {
        let (status, body) = call.join().unwrap();
        assert_eq!(
            (status, body.as_str()),
            (400, "start or attach a device first")
        );
    }
    let feed = desk.activity(0, ACTIVITY_MAX);
    assert!(!feed.to_string().contains("hunter2"));
    assert_eq!(feed["running"], json!([]));
    let events = feed["events"].as_array().unwrap();
    let find = |tool: &str, actor: &str| {
        let found = events
            .iter()
            .find(|e| e["tool"] == tool && e["actor"] == actor);
        found.unwrap_or_else(|| panic!("no {tool} event from {actor}"))
    };
    for tool in ["tap", "install"] {
        let event = find(tool, "mcp:Claude Code");
        assert_eq!(
            (&event["ok"], &event["blocked"], &event["error"]),
            (&json!(false), &json!(true), &json!(REFUSED)),
            "{tool}"
        );
    }
    let event = find("run_matrix", "mcp:Claude Code");
    assert_eq!(
        (event.get("blocked"), &event["error"]),
        (None, &json!("1 of 1 targets failed"))
    );
    let event = find("snapshot", "mcp:Claude Code");
    assert_eq!(
        (event.get("blocked"), &event["read_only"]),
        (None, &json!(true))
    );
    assert!(find("tap", STUDIO).get("blocked").is_none());
}

#[test]
fn boot_workers_list_a_boot_as_running_until_its_reply() {
    let dir = tempfile::tempdir().unwrap();
    let fleet = Fleet::default();
    let slot = fleet.test_slot("pixel-2");
    // The boot waits for this runner, so the test can watch it run.
    let busy = slot.lock().unwrap();
    let desk = desk_with(&[]);
    let (host, token) = serve_studio(dir.path(), desk.clone(), fleet);
    let auth = [("X-Mobile-Token", token.as_str())];
    let boot = || {
        let (_, body) = http(&host, "GET", "/host", &auth, "");
        serde_json::from_str::<Value>(&body).unwrap()["boot"].clone()
    };
    // The extra argument fails in the runner, so no emulator starts.
    let start = thread::spawn({
        let (host, token) = (host.clone(), token.clone());
        move || {
            let body = r#"{"name":"start_android","arguments":{"target":"pixel-2","avd":"Pixel","extra":true}}"#;
            http(
                &host,
                "POST",
                "/call",
                &[("X-Mobile-Token", token.as_str())],
                body,
            )
        }
    });
    eventually("a running boot", || boot()["running"] == 1);
    let now = boot();
    assert_eq!(
        (&now["running_targets"], &now["queued"]),
        (&json!(["pixel-2"]), &json!([]))
    );
    let running = desk.activity(0, 1)["running"].clone();
    assert_eq!(
        (&running[0]["tool"], &running[0]["target"]),
        (&json!("start_android"), &json!("pixel-2"))
    );
    drop(busy);
    let (status, body) = start.join().unwrap();
    assert_eq!(status, 400);
    assert!(body.starts_with("invalid tool arguments"), "{body}");
    // The boot leaves `running` once its reply has been sent.
    eventually("an idle boot queue", || boot()["running"] == 0);
    let idle = boot();
    assert_eq!(
        (&idle["running_targets"], &idle["queued"]),
        (&json!([]), &json!([]))
    );
    let feed = desk.activity(0, ACTIVITY_MAX);
    assert_eq!(feed["running"], json!([]));
    let events = feed["events"].as_array().unwrap();
    assert_eq!(events.len(), 1);
    assert_eq!(
        (&events[0]["tool"], &events[0]["target"], &events[0]["ok"]),
        (&json!("start_android"), &json!("pixel-2"), &json!(false))
    );
    // A worker stops when the queue closes.
    let (closed, queue) = mpsc::sync_channel::<Booting>(1);
    drop(closed);
    boot_worker(&Mutex::new(queue), &Fleet::default());
}

#[test]
fn waiting_calls_never_hold_the_http_workers() {
    let dir = tempfile::tempdir().unwrap();
    let fleet = Fleet::default();
    let slot = fleet.test_slot("pixel-1");
    // Every call on pixel-1 waits for this runner.
    let busy = slot.lock().unwrap();
    let desk = desk_of(&["pixel-1"], &[]);
    let (host, token) = serve_studio(dir.path(), desk.clone(), fleet);
    let admitted = || desk.activity(0, 1)["running"].as_array().unwrap().len();
    let calls: Vec<_> = (0..HTTP_WORKERS + 2)
        .map(|x| {
            let (host, token) = (host.clone(), token.clone());
            let before = admitted();
            let call = thread::spawn(move || {
                let body =
                    format!(r#"{{"name":"tap","arguments":{{"target":"pixel-1","x":{x},"y":1}}}}"#);
                let headers = [
                    ("X-Mobile-Token", token.as_str()),
                    ("X-Mobile-Actor", "mcp:Claude Code"),
                ];
                http(&host, "POST", "/call", &headers, &body)
            });
            eventually("an admitted call", || admitted() > before);
            call
        })
        .collect();
    // More calls wait than there are HTTP workers. The page still gets
    // its feed, its status and manual control at once.
    let auth = [("X-Mobile-Token", token.as_str())];
    let quick = |method: &str, path: &str, body: &str| {
        let started = Instant::now();
        let (status, reply) = http(&host, method, path, &auth, body);
        let waited = started.elapsed();
        assert!(
            waited < Duration::from_secs(2),
            "{method} {path} took {waited:?}"
        );
        (status, reply)
    };
    assert_eq!(quick("GET", "/activity", "").0, 200);
    assert_eq!(quick("GET", "/control", "").0, 200);
    assert_eq!(quick("GET", "/matrix-status", "").0, 200);
    let take = r#"{"target":"pixel-1","owner":"human"}"#;
    assert_eq!(quick("POST", "/control", take).0, 200);
    let back = r#"{"target":"pixel-1","owner":"agent"}"#;
    assert_eq!(quick("POST", "/control", back).0, 200);
    drop(busy);
    for call in calls {
        assert_eq!(
            call.join().unwrap(),
            (400, "start or attach a device first".into())
        );
    }
    // A client can receive its response before the detached worker returns
    // and drops its CallSlot. Wait for both before filling the queue again.
    eventually("all calls finished and released their slots", || {
        admitted() == 0 && desk.calls.load(Ordering::Acquire) == 0
    });
    // Past `CALLS_MAX` running calls, a call is refused at once.
    let running: Vec<CallSlot> = (0..CALLS_MAX)
        .map(|_| CallSlot::take(&desk).unwrap())
        .collect();
    assert!(CallSlot::take(&desk).is_none());
    let headers = [auth[0], ("X-Mobile-Actor", "mcp:Claude Code")];
    let tap = r#"{"name":"tap","arguments":{"target":"pixel-1","x":1,"y":1}}"#;
    assert_eq!(
        http(&host, "POST", "/call", &headers, tap),
        (503, "Studio is busy, retry later".into())
    );
    drop(running);
    assert_eq!(desk.calls.load(Ordering::Acquire), 0);
    let last = events(&desk).pop().unwrap();
    assert_eq!(
        (&last["ok"], &last["error"]),
        (&json!(false), &json!("Studio is busy, retry later"))
    );
    assert_eq!(desk.activity(0, 1)["running"], json!([]));
}

#[test]
fn an_attach_that_waited_respects_a_hold_on_its_device() {
    let dir = tempfile::tempdir().unwrap();
    let fleet = Fleet::default();
    let held = fleet.test_slot("pixel-1");
    let held_busy = held.lock().unwrap();
    fleet.test_device("pixel-1", "adb:emulator-5554");
    // pixel-1b is busy too, so the attach waits for its runner.
    let waiting = fleet.test_slot("pixel-1b");
    let busy = waiting.lock().unwrap();
    let desk = Arc::new(Desk::new(fleet.clone()));
    let (host, token) = serve_studio(dir.path(), desk.clone(), fleet.clone());
    let admitted = || desk.activity(0, 1)["running"].as_array().unwrap().len();
    let attach = thread::spawn(move || {
        let body = r#"{"name":"attach_android","arguments":{"target":"pixel-1b","serial":"emulator-5554"}}"#;
        let headers = [
            ("X-Mobile-Token", token.as_str()),
            ("X-Mobile-Actor", "mcp:Claude Code"),
        ];
        http(&host, "POST", "/call", &headers, body)
    });
    eventually("the attach is admitted", || admitted() == 1);
    // The person takes the device over while the attach waits.
    desk.control("pixel-1", true).unwrap();
    drop(busy);
    let alias = "pixel-1b uses the same device as pixel-1, which is under manual control in Studio. Retry after the user hands it back.";
    assert_eq!(attach.join().unwrap(), (409, alias.into()));
    let last = events(&desk).pop().unwrap();
    assert_eq!(
        (&last["tool"], &last["blocked"], &last["error"]),
        (&json!("attach_android"), &json!(true), &json!(alias))
    );
    assert!(fleet.devices("pixel-1b").is_empty());
    drop(held_busy);
}
