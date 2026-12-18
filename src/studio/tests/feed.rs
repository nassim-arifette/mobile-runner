use super::*;
use crate::studio::metadata::QUIET;

#[test]
fn target_names_are_shown_as_given_without_the_session_token() {
    let token = "0123456789abcdef".repeat(3);
    let fleet = Fleet::default();
    let desk = Arc::new(Desk::new(fleet).with_secret(&token.to_ascii_uppercase()));
    let tap = |target: &str| json!({"target": target, "x": 1, "y": 2});
    // A name such as uuid4().hex, or a SHA-256, stays as it is.
    let uuid = "6f1c2b0e9d4a4c1b8e7f0a2d3c4b5a69";
    let sha = "ab".repeat(32);
    let names = [
        uuid.to_owned(),
        format!("pixel-{sha}"),
        format!("t-{token}"),
        format!("t-{}", token.to_ascii_uppercase()),
        // Over 80 bytes: no session has this name. Redacted, then clipped,
        // so not a character of the token is left.
        format!("{}{token}", "x".repeat(48)),
        format!("{}{token}", "x".repeat(70)),
    ];
    for name in &names {
        record(&desk, Some("mcp:Claude Code"), "tap", tap(name), done()).unwrap();
    }
    let shown: Vec<String> = events(&desk)
        .iter()
        .map(|e| e["target"].as_str().unwrap().to_owned())
        .collect();
    assert_eq!(
        shown,
        [
            uuid.to_owned(),
            format!("pixel-{sha}"),
            "t-[redacted]".into(),
            "t-[redacted]".into(),
            format!("{}[redacted]", "x".repeat(48)),
            format!("{}[redacted]", "x".repeat(70)),
        ]
    );
    // `running` and the boot list show the same names.
    let pair = json!({"android_target": format!("a-{token}"), "ios_target": uuid});
    let ticket = desk.admit(None, Info::new("start_pair", &pair)).unwrap();
    assert_eq!(
        ticket.info.shown,
        ["a-[redacted]".to_owned(), uuid.to_owned()]
    );
    let running = desk.activity(0, 1)["running"].clone();
    assert_eq!(running[0]["targets"], json!(["a-[redacted]", uuid]));
    let _boot = desk.enqueue(ticket.info.shown.clone());
    assert_eq!(desk.boot_status(1)["queued"], json!(["a-[redacted]", uuid]));
    drop(ticket);
    // A Studio without the token (tests) masks nothing.
    let plain = desk_with(&[]);
    record(&plain, None, "tap", tap(&format!("t-{token}")), done()).unwrap();
    assert_eq!(events(&plain)[0]["target"], format!("t-{token}"));
    assert_eq!(mask_secret("aXb", ""), "aXb");
    assert_eq!(mask_secret("é-AB-ab", "ab"), "é-[redacted]-[redacted]");
}

#[test]
fn activity_ring_is_bounded_and_pages_from_the_newest() {
    let desk = desk_with(&[]);
    for i in 0..250u16 {
        let args = json!({"target": "pixel-1", "x": i, "y": 1});
        record(&desk, None, "tap", args, done()).unwrap();
    }
    assert_eq!(desk.board().events.len(), ACTIVITY_MAX);
    let ids = |reply: &Value| -> Vec<u64> {
        reply["events"]
            .as_array()
            .unwrap()
            .iter()
            .map(|e| e["id"].as_u64().unwrap())
            .collect()
    };
    let all = desk.activity(0, ACTIVITY_MAX);
    assert_eq!(ids(&all), (51..=250).collect::<Vec<_>>());
    assert_eq!(
        (all["next"].as_u64(), all["truncated"].as_bool()),
        (Some(250), Some(true))
    );
    let mut newest = all["events"][199].clone();
    assert!(newest["ts_ms"].as_u64().unwrap() > 1_700_000_000_000);
    newest["ts_ms"] = json!(0);
    newest["duration_ms"] = json!(0);
    assert_eq!(
        newest,
        json!({"id": 250, "ts_ms": 0, "actor": "studio", "target": "pixel-1", "tool": "tap",
               "summary": "Tap at 249, 1", "x": 249, "y": 1, "ok": true, "duration_ms": 0})
    );
    let reply = desk.activity(240, 5);
    assert_eq!(ids(&reply), (246..=250).collect::<Vec<_>>());
    assert_eq!(reply["truncated"], true);
    let reply = desk.activity(245, 5);
    assert_eq!(ids(&reply), (246..=250).collect::<Vec<_>>());
    assert_eq!(reply["truncated"], false);
    let reply = desk.activity(250, 5);
    assert!(ids(&reply).is_empty() && reply["truncated"] == false && reply["next"] == 250);
    // A cursor from before a Studio restart reads as 0.
    let reply = desk.activity(9_999, 3);
    assert_eq!(ids(&reply), [248, 249, 250]);
    assert_eq!(
        (reply["next"].as_u64(), reply["truncated"].as_bool()),
        (Some(250), Some(true))
    );
}

#[test]
fn activity_errors_hide_typed_text_paths_urls_and_tokens() {
    let desk = desk_with(&[]);
    let agent = Some("mcp:Claude Code");
    let token = "0123456789abcdef".repeat(3);
    let path = "C:\\Users\\Jane Doe\\builds\\app.apk";
    let typing = json!({"target": "pixel-1", "text": "hunter2"});
    let failed = Err(anyhow::anyhow!("adb input text 'hunter2' failed"));
    record(&desk, agent, "type_text", typing, failed).unwrap();
    let message = format!(
        "could not read {path}: see http://127.0.0.1:5000/#{token} and /tmp/jane/secret.log, token {token}."
    );
    let install = json!({"target": "pixel-1", "path": path});
    record(
        &desk,
        agent,
        "install",
        install,
        Err(anyhow::anyhow!(message)),
    )
    .unwrap();
    let long = Err(anyhow::anyhow!("{}", "line\nbreak ".repeat(60)));
    record(&desk, agent, "launch", json!({"id": "org.demo"}), long).unwrap();
    // A failed matrix or pair never copies per-device errors.
    let matrix = json!({"targets": ["a", "b"], "steps": [{"name": "type_text", "arguments": {"text": "hunter2"}}]});
    let rows =
        json!({"ok": false, "results": [{"ok": true}, {"ok": false, "error": "typed hunter2"}]});
    record(&desk, agent, "run_matrix", matrix, Ok(rows.into())).unwrap();
    let pair = json!({"ok": false, "results": [{"ok": false}, {"ok": true}]});
    record(&desk, agent, "start_pair", json!({}), Ok(pair.into())).unwrap();
    let fine = json!({"ok": true, "results": [{"ok": true}]});
    record(
        &desk,
        agent,
        "run_matrix",
        json!({"targets": ["a"]}),
        Ok(fine.into()),
    )
    .unwrap();
    let feed = desk.activity(0, ACTIVITY_MAX).to_string();
    for secret in ["hunter2", "Jane", token.as_str(), "127.0.0.1", "/tmp"] {
        assert!(!feed.contains(secret), "{secret} in {feed}");
    }
    let events = events(&desk);
    assert_eq!(events[0]["summary"], "Type 7 characters");
    assert_eq!(
        events[0]["error"],
        "Typing failed. Details are hidden because they can contain the typed text."
    );
    assert_eq!(events[1]["summary"], "Install app.apk");
    assert_eq!(
        events[1]["error"],
        "could not read app.apk: see [url] and secret.log, token [redacted]."
    );
    let error = events[2]["error"].as_str().unwrap();
    assert_eq!(error.chars().count(), ERROR_MAX);
    assert!(error.starts_with("line break line") && error.ends_with('…'));
    assert_eq!(
        (events[3]["ok"].as_bool(), events[3]["error"].as_str()),
        (Some(false), Some("1 of 2 targets failed"))
    );
    assert_eq!(events[3]["targets"], json!(["a", "b"]));
    assert!(events[3].get("target").is_none());
    assert_eq!(events[4]["error"], "1 of 2 devices failed to start");
    assert_eq!(events[4]["targets"], json!(["android", "ios"]));
    assert_eq!(
        (events[5]["ok"].as_bool(), events[5].get("error")),
        (Some(true), None)
    );
}

#[test]
fn polling_is_not_recorded_but_agents_are_seen() {
    let desk = desk_with(&[]);
    let agent = Some("mcp:Claude Code");
    for name in QUIET {
        record(&desk, agent, name, json!({}), done()).unwrap();
    }
    record(&desk, None, "sessions", json!({}), done()).unwrap();
    let feed = desk.activity(0, ACTIVITY_MAX);
    assert_eq!(
        (feed["events"].clone(), feed["next"].clone()),
        (json!([]), json!(0))
    );
    assert_eq!(feed["agents"].as_array().unwrap().len(), 1);
    assert_eq!(feed["agents"][0]["actor"], "mcp:Claude Code");
    assert_eq!(feed["agents"][0]["calls"], QUIET.len());
    assert_eq!(feed["running"], json!([]));
    // Read-only calls are recorded and marked. Studio is never an agent.
    record(
        &desk,
        Some("run"),
        "snapshot",
        json!({"target": "a"}),
        done(),
    )
    .unwrap();
    record(
        &desk,
        None,
        "tap",
        json!({"target": "a", "x": 1, "y": 1}),
        done(),
    )
    .unwrap();
    let events = events(&desk);
    assert_eq!(
        (
            events[0]["actor"].as_str(),
            events[0]["read_only"].as_bool()
        ),
        (Some("run"), Some(true))
    );
    assert!(events[1].get("read_only").is_none() && events[1]["actor"] == STUDIO);
    let actors: Vec<Value> = desk.activity(0, 1)["agents"]
        .as_array()
        .unwrap()
        .iter()
        .map(|a| a["actor"].clone())
        .collect();
    assert_eq!(actors, [json!("run"), json!("mcp:Claude Code")]);
    // Agents drop out after 10 minutes unless a call is still running.
    let later = Instant::now() + AGENT_WINDOW;
    assert_eq!(desk.activity_at(0, 1, later)["agents"], json!([]));
    let wait = Info::new("wait_for", &json!({"target": "a", "label": "Done"}));
    let ticket = desk.admit(Some("mcp:Busy".into()), wait).unwrap();
    let reply = desk.activity_at(0, 1, later + AGENT_WINDOW);
    assert_eq!(reply["agents"].as_array().unwrap().len(), 1);
    assert_eq!(reply["agents"][0]["actor"], "mcp:Busy");
    let mut running = reply["running"].clone();
    assert!(running[0]["since_ms"].as_u64().unwrap() > 0);
    running[0]["since_ms"] = json!(0);
    assert_eq!(
        running,
        json!([{"actor": "mcp:Busy", "target": "a", "tool": "wait_for",
                "summary": "Wait for \"Done\"", "since_ms": 0}])
    );
    // Dropping a ticket without finishing it still clears `running`.
    drop(ticket);
    assert_eq!(desk.activity(0, 1)["running"], json!([]));
    // The actor table is bounded.
    for i in 0..AGENTS_MAX + 8 {
        record(
            &desk,
            Some(&format!("mcp:a{i}")),
            "sessions",
            json!({}),
            done(),
        )
        .unwrap();
    }
    assert_eq!(desk.board().agents.len(), AGENTS_MAX);
    assert_eq!(
        desk.activity(0, 1)["agents"][0]["actor"],
        format!("mcp:a{}", AGENTS_MAX + 7)
    );
}

#[test]
fn in_process_mcp_calls_use_the_running_studio() {
    let desk = desk_with(&["in-process"]);
    assert!(LOCAL.set(desk.clone()).is_ok(), "only this test sets LOCAL");
    desk.control("in-process", true).unwrap();
    let mut called = false;
    let tap = json!({"target": "in-process", "x": 3, "y": 4});
    let refused = observe("tap", tap, |_, _| {
        called = true;
        done()
    });
    let message =
        "in-process is under manual control in Studio. Retry after the user hands it back.";
    assert_eq!(
        refused.err().map(|e| e.to_string()).as_deref(),
        Some(message)
    );
    assert!(!called);
    let reply = observe("snapshot", json!({"target": "in-process"}), |name, args| {
        assert_eq!((name, &args["target"]), ("snapshot", &json!("in-process")));
        done()
    });
    assert!(reply.is_ok());
    let events = events(&desk);
    assert_eq!(events.len(), 3);
    assert!(events[1]["actor"].as_str().unwrap().starts_with("mcp"));
    assert_eq!(
        (&events[1]["blocked"], &events[2]["read_only"]),
        (&json!(true), &json!(true))
    );
}

#[test]
fn boot_line_lists_queued_and_running_boots_in_order() {
    let desk = desk_with(&[]);
    let status = || desk.boot_status(2);
    let idle = json!({"limit": 2, "queue_max": BOOT_QUEUE, "running": 0, "running_targets": [], "queued": []});
    assert_eq!(status(), idle);
    let first = desk.enqueue(vec!["pixel-1".into()]);
    let pair = desk.enqueue(vec!["android".into(), "ios".into()]);
    let third = desk.enqueue(vec!["pixel-3".into()]);
    assert_eq!(
        status()["queued"],
        json!(["pixel-1", "android", "ios", "pixel-3"])
    );
    first.start();
    let now = status();
    assert_eq!(
        (&now["running"], &now["running_targets"], &now["queued"]),
        (
            &json!(1),
            &json!(["pixel-1"]),
            &json!(["android", "ios", "pixel-3"])
        )
    );
    // A boot that is refused or abandoned leaves the queue.
    drop(third);
    pair.start();
    pair.start();
    let now = status();
    assert_eq!(
        (&now["running"], &now["running_targets"], &now["queued"]),
        (&json!(2), &json!(["pixel-1", "android", "ios"]), &json!([]))
    );
    drop(first);
    assert_eq!(status()["running_targets"], json!(["android", "ios"]));
    drop(pair);
    assert_eq!(status(), idle);
}
