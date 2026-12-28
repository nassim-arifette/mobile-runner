use super::*;
use crate::studio::preferences::PREFS_MAX;

#[test]
fn native_x86sim_requests_require_the_local_panel() {
    let dir = tempfile::tempdir().unwrap();
    let (host, token) = serve_routes(&dir.path().join("prefs.json"), dir.path());
    let origin = format!("http://{host}");
    let auth = ("X-Mobile-Token", token.as_str());
    let json = ("Content-Type", "application/json");
    let local = ("Origin", origin.as_str());
    let post = |headers: &[(&str, &str)]| http(&host, "POST", "/x86sim", headers, "{}").0;
    assert_eq!(post(&[local, json]), 403);
    assert_eq!(post(&[auth, json]), 403);
    assert_eq!(post(&[auth, local]), 403);
    assert_eq!(post(&[auth, json, ("Origin", "http://example.test")]), 403);
    assert_eq!(post(&[auth, json, local, ("X-Mobile-Actor", "agent")]), 403);
    // The local panel reaches validation. An empty object cannot start a backend.
    assert_eq!(post(&[auth, json, local]), 400);
}

#[test]
fn preview_requests_validate_input_and_respect_the_background_limit() {
    let dir = tempfile::tempdir().unwrap();
    let desk = desk_with(&[]);
    let (host, token) = serve_with(&dir.path().join("prefs.json"), dir.path(), desk.clone());
    let post = |body: &str| {
        http(
            &host,
            "POST",
            "/preview",
            &[("X-Mobile-Token", &token)],
            body,
        )
        .0
    };
    assert_eq!(post(r#"{"target":"未接続","max_width":0}"#), 400);
    assert_eq!(post(r#"{"target":"未接続","max_width":8193}"#), 400);
    assert_eq!(post(r#"{"target":"未接続","thumbnail":true}"#), 400);
    assert_eq!(
        post(r#"{"target":"未接続","thumbnail":true,"max_width":193}"#),
        400
    );
    assert_eq!(
        post(r#"{"target":"未接続","thumbnail":true,"max_width":192}"#),
        204
    );
    // The client can finish reading a 204 before the worker drops its job.
    // Wait for that permit before trying to occupy the entire pool.
    let wait_for_idle = || {
        eventually("preview slot returned", || {
            desk.calls.load(Ordering::Acquire) == 0
        });
    };
    wait_for_idle();
    let body = r#"{"target":"未接続","max_width":512}"#;
    let running: Vec<_> = (0..CALLS_MAX)
        .map(|_| CallSlot::take(&desk).unwrap())
        .collect();
    assert_eq!(post(body), 503);
    drop(running);
    assert_eq!(post(body), 204);
    wait_for_idle();
}

#[test]
fn prefs_route_keeps_host_and_token_checks() {
    let dir = tempfile::tempdir().unwrap();
    let prefs = dir.path().join("studio-prefs.json");
    let (host, token) = serve_routes(&prefs, &dir.path().join("reports"));
    let url = format!("http://{host}/prefs");
    let agent = ureq::AgentBuilder::new().redirects(0).build();
    let call = |method: &str, headers: &[(&str, &str)], body: &str| {
        let mut req = agent.request(method, &url);
        for (k, v) in headers {
            req = req.set(k, v);
        }
        let res = match req.send_string(body) {
            Ok(res) | Err(ureq::Error::Status(_, res)) => res,
            Err(e) => panic!("{e}"),
        };
        let status = res.status();
        let mime = res.content_type().to_owned();
        let nosniff = res.header("X-Content-Type-Options") == Some("nosniff");
        let no_store = res.header("Cache-Control") == Some("no-store");
        assert!(nosniff && no_store, "security headers on {method} {status}");
        (status, mime, res.into_string().unwrap())
    };
    let auth = [("X-Mobile-Token", token.as_str())];
    let stored = || {
        let (status, mime, body) = call("GET", &auth, "");
        assert_eq!((status, mime.as_str()), (200, "application/json"));
        serde_json::from_str::<Value>(&body).unwrap()
    };
    let doc = r#"{"names":{"adb:emulator-5554":"Pixel 🧪"}}"#;
    assert_eq!(call("GET", &[], "").0, 403);
    assert_eq!(call("PUT", &[], doc).0, 403);
    let zeros = "0".repeat(48);
    assert_eq!(
        call("PUT", &[("X-Mobile-Token", zeros.as_str())], doc).0,
        403
    );
    let rebound = [auth[0], ("Host", "attacker.example")];
    assert_eq!(call("PUT", &rebound, doc).0, 403);
    assert!(!prefs.exists(), "refused requests must not write");
    assert_eq!(
        call("GET", &auth, ""),
        (200, "application/json".into(), "{}".into())
    );
    assert_eq!(
        call("PUT", &auth, doc),
        (200, "application/json".into(), r#"{"ok":true}"#.into())
    );
    assert_eq!(stored(), serde_json::from_str::<Value>(doc).unwrap());
    assert_eq!(call("POST", &auth, "[]").0, 400);
    assert_eq!(call("PUT", &auth, &"x".repeat(PREFS_MAX + 1)).0, 400);
    assert_eq!(call("DELETE", &auth, "").0, 405);
    // The route checks updates against its own session token.
    let leak = format!(r#"{{"agent":"http://{host}/#{token}"}}"#);
    for method in ["PUT", "PATCH"] {
        let (status, _, message) = call(method, &auth, &leak);
        assert_eq!(
            (status, message.as_str()),
            (400, "preferences must not contain the session token")
        );
    }
    assert_eq!(stored(), serde_json::from_str::<Value>(doc).unwrap());
    // PATCH has the same checks and merges.
    let update = r#"{"names":{"avd:Pixel_8":"Pixel 8"},"theme":"dark"}"#;
    assert_eq!(call("PATCH", &[], update).0, 403);
    assert_eq!(call("PATCH", &rebound, update).0, 403);
    let (status, mime, body) = call("PATCH", &auth, update);
    assert_eq!((status, mime.as_str()), (200, "application/json"));
    let merged =
        json!({"names":{"adb:emulator-5554":"Pixel 🧪","avd:Pixel_8":"Pixel 8"},"theme":"dark"});
    assert_eq!(
        serde_json::from_str::<Value>(&body).unwrap(),
        json!({"ok": true, "prefs": merged})
    );
    assert_eq!(stored(), merged);
    assert_eq!(call("PATCH", &auth, "[]").0, 400);
}

#[test]
fn profile_requires_a_live_target_and_never_takes_the_runner_lock() {
    let dir = tempfile::tempdir().unwrap();
    let fleet = Fleet::default();
    let runner = fleet.test_runner("pixel-λ", Fleet::test_android("usb", true, false));
    let guard = runner.lock().unwrap();
    let (host, token) = serve_fleet(
        &dir.path().join("prefs.json"),
        dir.path(),
        desk_with(&[]),
        fleet.clone(),
    );
    let headers = [("X-Mobile-Token", token.as_str())];
    let body = r#"{"target":"pixel-λ"}"#;
    let post = |body: &str| http(&host, "POST", "/profile", &headers, body);
    assert_eq!(http(&host, "POST", "/profile", &[], body).0, 403);
    assert_eq!(http(&host, "GET", "/profile", &headers, "").0, 405);
    assert_eq!(post(r#"{"target":"pixel-λ","pid":1}"#).0, 400);
    assert_eq!(post(&" ".repeat(1025)).0, 400);
    assert_eq!(post(r#"{"target":"unknown"}"#).0, 404);
    let (status, data) = post(body);
    assert_eq!(status, 200);
    let result: Value = serde_json::from_str(&data).unwrap();
    assert_eq!(result["session"], fleet.session_id("pixel-λ").unwrap());
    assert_eq!(result["target"], "pixel-λ");
    assert_eq!(result["state"], "unavailable");
    assert!(result["memory_mib"].is_null());
    assert!(result["cpu_pct"].is_null());
    assert!(guard.is_paused());
    drop(guard);
    fleet.close_all();
    assert_eq!(post(body).0, 404);
}

#[test]
fn host_matrix_status_and_keep_awake_routes() {
    let dir = tempfile::tempdir().unwrap();
    let fleet = Fleet::default();
    let held = fleet.test_slot("pixel-1");
    let busy = held.lock().unwrap();
    let desk = desk_with(&[]);
    let (host, token) = serve_fleet(&dir.path().join("prefs.json"), dir.path(), desk, fleet);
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
        let secure = res.header("X-Content-Type-Options") == Some("nosniff")
            && res.header("Cache-Control") == Some("no-store")
            && res.header("X-Frame-Options") == Some("DENY")
            && res.header("Content-Security-Policy") == Some(studio_csp());
        assert!(secure, "security headers on {method} {path}");
        (status, mime, res.into_string().unwrap())
    };
    let json_of = |body: &str| serde_json::from_str::<Value>(body).unwrap();
    let auth = ("X-Mobile-Token", token.as_str());
    let awake = r#"{"target":"pixel-1","on":true}"#;
    for (method, path) in [
        ("GET", "/host"),
        ("GET", "/matrix-status"),
        ("POST", "/keep-awake"),
    ] {
        let body = if method == "POST" { awake } else { "" };
        assert_eq!(call(method, path, &[], body).0, 403, "{method} {path}");
        let rebound = [auth, ("Host", "attacker.example")];
        assert_eq!(call(method, path, &rebound, body).0, 403, "{method} {path}");
    }
    // GET /host
    let (status, mime, body) = call("GET", "/host", &[auth], "");
    assert_eq!((status, mime.as_str()), (200, "application/json"));
    assert!(!body.contains(&token), "{body}");
    let hostinfo = json_of(&body);
    assert_eq!(hostinfo["os"], std::env::consts::OS);
    assert_eq!(
        hostinfo["boot"],
        json!({"limit": boot_workers(), "queue_max": BOOT_QUEUE, "running": 0,
               "running_targets": [], "queued": []})
    );
    assert_eq!(hostinfo["idle_pause_secs"], crate::fleet::idle_pause_secs());
    for key in [
        "total_mib",
        "available_mib",
        "commit_limit_mib",
        "commit_available_mib",
    ] {
        let value = &hostinfo[key];
        assert!(value.is_u64() || value.is_null(), "{key}: {value}");
    }
    assert_eq!(hostinfo.as_object().unwrap().len(), 7);
    assert_eq!(
        call("POST", "/host", &[auth], ""),
        (405, TEXT.into(), "Use GET for /host".into())
    );
    // GET /matrix-status
    let (status, mime, body) = call("GET", "/matrix-status", &[auth], "");
    assert_eq!((status, mime.as_str()), (200, "application/json"));
    let matrices = json_of(&body);
    assert_eq!(matrices["targets"], json!({}));
    assert!(matrices["now_ms"].as_u64().unwrap() > 1_700_000_000_000);
    assert_eq!(
        call("POST", "/matrix-status", &[auth], ""),
        (405, TEXT.into(), "Use GET for /matrix-status".into())
    );
    // POST /keep-awake
    let (status, mime, body) = call("POST", "/keep-awake", &[auth], awake);
    assert_eq!((status, mime.as_str()), (200, "application/json"));
    assert_eq!(
        json_of(&body),
        json!({"ok": true, "target": "pixel-1", "on": true, "keep_awake": ["pixel-1"]})
    );
    let usage = r#"send {"target":"<target>","on":true} or "on":false"#;
    let oversized = format!(r#"{{"target":"{}","on":true}}"#, "x".repeat(1024));
    for (body, message) in [
        (r#"{"target":"ghost","on":true}"#, "ghost has no session"),
        (r#"{"target":"","on":false}"#, "invalid target name"),
        (r#"{"target":"a\nb","on":true}"#, "invalid target name"),
        (r#"{"target":"pixel-1"}"#, usage),
        (r#"{"target":"pixel-1","on":"yes"}"#, usage),
        (r#"{"target":"pixel-1","on":true,"extra":1}"#, usage),
        ("[]", usage),
        ("", usage),
        (
            oversized.as_str(),
            "keep-awake requests are limited to 1 KiB",
        ),
    ] {
        let (status, mime, text) = call("POST", "/keep-awake", &[auth], body);
        assert_eq!(
            (status, mime.as_str(), text.as_str()),
            (400, TEXT, message),
            "{body}"
        );
    }
    assert_eq!(
        call("GET", "/keep-awake", &[auth], ""),
        (405, TEXT.into(), "Use POST for /keep-awake".into())
    );
    // `sessions` shows the flag on the busy device.
    let sessions = r#"{"name":"sessions"}"#;
    let rows = json_of(&call("POST", "/call", &[auth], sessions).2);
    assert_eq!(
        (
            &rows[0]["engine"],
            &rows[0]["keep_awake"],
            &rows[0]["sleeping"]
        ),
        (&json!("Busy"), &json!(true), &json!(false))
    );
    let off = r#"{"target":"pixel-1","on":false}"#;
    let (status, _, body) = call("POST", "/keep-awake", &[auth], off);
    assert_eq!(
        (status, json_of(&body)["keep_awake"].clone()),
        (200, json!([]))
    );
    drop(busy);
    // A boot waits in the queue, which nobody reads in this test, until
    // its client gives up. /host lists it.
    let waiting = thread::spawn({
        let (host, token) = (host.clone(), token.clone());
        move || {
            let start =
                r#"{"name":"start_android","arguments":{"target":"pixel-2","avd":"Pixel"}}"#;
            let _ = ureq::post(&format!("http://{host}/call"))
                .timeout(Duration::from_secs(1))
                .set("X-Mobile-Token", &token)
                .send_string(start);
        }
    });
    let deadline = Instant::now() + Duration::from_secs(10);
    let queued = loop {
        let boot = json_of(&call("GET", "/host", &[auth], "").2)["boot"].clone();
        if boot["queued"] != json!([]) || Instant::now() > deadline {
            break boot["queued"].clone();
        }
        thread::sleep(Duration::from_millis(20));
    };
    assert_eq!(queued, json!(["pixel-2"]));
    // The queue holds one boot here, so the next is refused and not listed.
    let next = r#"{"name":"start_pair","arguments":{"android_target":"a","ios_target":"b"}}"#;
    let (status, _, body) = call("POST", "/call", &[auth], next);
    assert_eq!(
        (status, body.as_str()),
        (503, "Android boot queue full, retry later")
    );
    let boot = json_of(&call("GET", "/host", &[auth], "").2)["boot"].clone();
    assert_eq!(
        (&boot["queued"], &boot["running"]),
        (&json!(["pixel-2"]), &json!(0))
    );
    waiting.join().unwrap();
}

#[test]
fn every_reply_carries_the_page_policy_and_frame_ancestors() {
    let page = std::str::from_utf8(PAGE).unwrap();
    let meta = meta_csp(page).expect("the page has a CSP meta tag");
    assert!(meta.starts_with("default-src 'none'"), "{meta}");
    assert!(!meta.ends_with(';') && meta.is_ascii());
    assert_eq!(studio_csp(), format!("{meta}; frame-ancestors 'none'"));
    // A header value is printable ASCII: no CR or LF can split the reply.
    let printable = |text: &str| text.bytes().all(|b| (0x20..=0x7e).contains(&b));
    assert!(printable(studio_csp()), "{}", studio_csp());
    let tag = r#"<meta charset="utf-8"><META HTTP-EQUIV="Content-Security-Policy" CONTENT=" default-src 'none'; img-src data:; ">"#;
    assert_eq!(meta_csp(tag), Some("default-src 'none'; img-src data:"));
    assert_eq!(meta_csp(r#"<meta name="viewport" content="x">"#), None);
    assert_eq!(meta_csp("<meta"), None);
    // A policy wrapped over several lines is sent on one line.
    let wrapped = "<meta http-equiv=\"Content-Security-Policy\" content=\"default-src 'none';\r\n  img-src data:;\n\tfont-src data:\">";
    let header = header_policy(meta_csp(wrapped));
    assert_eq!(
        header,
        "default-src 'none'; img-src data:; font-src data:; frame-ancestors 'none'"
    );
    // Anything else that is not printable ASCII falls back to nothing.
    let none = "default-src 'none'; frame-ancestors 'none'";
    for bad in [
        "default-src 'none'; img-src d\u{e4}ta:",
        "default-src\u{7} 'none'",
        "",
    ] {
        assert_eq!(header_policy(Some(bad)), none, "{bad:?}");
        assert!(printable(&header_policy(Some(bad))));
    }
    assert_eq!(header_policy(None), none);
    let dir = tempfile::tempdir().unwrap();
    let (host, token) = serve_routes(&dir.path().join("p.json"), &dir.path().join("r"));
    let auth = ("X-Mobile-Token", token.as_str());
    for (path, headers) in [
        ("/", vec![]),
        ("/activity", vec![auth]),
        ("/prefs", vec![]),
        ("/nothing", vec![auth]),
    ] {
        let mut req = ureq::get(&format!("http://{host}{path}"));
        for (k, v) in headers {
            req = req.set(k, v);
        }
        let res = match req.call() {
            Ok(res) | Err(ureq::Error::Status(_, res)) => res,
            Err(e) => panic!("{e}"),
        };
        assert_eq!(
            res.header("Content-Security-Policy"),
            Some(studio_csp()),
            "{path}"
        );
    }
}

#[test]
fn upload_targets_are_decoded_exactly() {
    let decode = |encoded: &str| upload_target(Some(encoded), Some("main"));
    assert_eq!(decode("%20pixel-1"), Ok(" pixel-1".into()));
    assert_eq!(decode("Pixel%20%E2%9C%93"), Ok("Pixel ✓".into()));
    assert_eq!(decode("a+b%2fc"), Ok("a+b/c".into()));
    assert_eq!(decode(""), Ok(String::new()));
    for bad in ["%G1", "%FF", "%2", "%", "%%41", "%e2%9c"] {
        assert_eq!(decode(bad), Err("invalid X-Mobile-Target-Uri"), "{bad}");
    }
    // Clients that only send the plain header keep working.
    assert_eq!(upload_target(None, Some(" raw ")), Ok(" raw ".into()));
    assert_eq!(upload_target(None, None), Ok("main".into()));
}

#[test]
fn group_upload_never_falls_back_to_main() {
    let dir = tempfile::tempdir().unwrap();
    let (host, token) = serve_routes(dir.path(), dir.path());
    let auth = ("X-Mobile-Token", token.as_str());
    let selection = ("X-Mobile-Sessions", "[3]");
    let send = |url, headers: &[(&str, &str)]| http(&host, "POST", url, headers, "PK");
    assert_eq!(send("/upload-group", &[]).0, 403);
    let conditional = ("X-Mobile-Skip-Matching-Apk", "org.example.app");
    assert_eq!(send("/upload", &[auth, conditional]).0, 400);
    for invalid in [
        vec![auth, selection, ("X-Mobile-Skip-Matching-Apk", "bad name")],
        vec![auth, selection, ("X-Mobile-Ext", "ipa"), conditional],
    ] {
        let reply = send("/upload-group", &invalid);
        assert_eq!(reply.0, 400);
        assert!(reply.1.contains("conditional installation"));
    }
    assert_eq!(send("/upload-group", &[auth]).0, 400);
    assert_eq!(send("/upload-group", &[auth, selection]).0, 400);
    assert_eq!(
        send(
            "/upload-group",
            &[auth, selection, ("X-Mobile-Target", "main")]
        )
        .0,
        400
    );
    assert_eq!(send("/upload", &[auth, selection]).0, 400);
    for id in ["0", "-1", "unknown"] {
        assert_eq!(send("/upload", &[auth, ("X-Mobile-Session", id)]).0, 400);
    }
    assert_eq!(
        send(
            "/upload-group",
            &[auth, selection, ("X-Mobile-Session", "3")]
        )
        .0,
        400
    );
}

#[test]
fn uploads_go_to_the_target_named_exactly() {
    let dir = tempfile::tempdir().unwrap();
    let fleet = Fleet::default();
    let _slot = fleet.test_slot("pixel-1");
    let desk = Arc::new(Desk::new(fleet.clone()));
    let (host, token) = serve_studio(dir.path(), desk.clone(), fleet);
    let upload = |headers: &[(&str, &str)]| {
        let mut all = vec![("X-Mobile-Token", token.as_str())];
        all.extend_from_slice(headers);
        http(&host, "POST", "/upload", &all, "PK")
    };
    // A name with a leading space never reaches pixel-1.
    let spaced = [
        ("X-Mobile-Target-Uri", "%20pixel-1"),
        ("X-Mobile-Target", "pixel-1"),
    ];
    assert_eq!(
        upload(&spaced),
        (400, r#"target " pixel-1" has no session"#.into())
    );
    assert_eq!(
        upload(&[("X-Mobile-Target-Uri", "Pixel%20%E2%9C%93")]),
        (400, r#"target "Pixel ✓" has no session"#.into())
    );
    assert_eq!(
        upload(&[("X-Mobile-Target-Uri", "pixel%2")]),
        (400, "invalid X-Mobile-Target-Uri".into())
    );
    // Reject malformed names before accepting a file or recording its target.
    for bad in ["%0A", &"a".repeat(81)] {
        assert_eq!(
            upload(&[("X-Mobile-Target-Uri", bad)]),
            (400, "invalid target name".into())
        );
    }
    // Without the encoded header, the plain one applies as before.
    assert_eq!(
        upload(&[("X-Mobile-Target", "pixel-1")]),
        (400, "start or attach a device first".into())
    );
    let targets: Vec<Value> = events(&desk).iter().map(|e| e["target"].clone()).collect();
    assert_eq!(
        targets,
        [json!(" pixel-1"), json!("Pixel ✓"), json!("pixel-1")]
    );
}

#[test]
fn activity_query_defaults_and_rejects_bad_limits() {
    assert_eq!(page("/activity"), Ok((0, ACTIVITY_PAGE)));
    assert_eq!(page("/activity?"), Ok((0, ACTIVITY_PAGE)));
    assert_eq!(page("/activity?since=7&limit=200&x=1"), Ok((7, 200)));
    assert_eq!(page("/activity?limit=1&since=0"), Ok((0, 1)));
    for bad in [
        "/activity?limit=0",
        "/activity?limit=201",
        "/activity?limit=",
        "/activity?limit=ten",
        "/activity?since=-1",
        "/activity?since=abc",
        "/activity?since",
    ] {
        assert!(page(bad).is_err(), "{bad}");
    }
}
