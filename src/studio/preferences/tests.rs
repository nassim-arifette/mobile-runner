use super::*;

/// The session token of the Studio that `call_prefs` stands for.
const PREFS_TOKEN: &str = "0123456789abcdef0123456789abcdef0123456789abcdef";

fn call_prefs(method: Method, body: &[u8], path: &Path) -> (u16, &'static str, String) {
    let (status, mime, bytes) = prefs_response(&method, body, path, PREFS_TOKEN);
    (status, mime, String::from_utf8(bytes).unwrap())
}

fn stored(path: &Path) -> Value {
    let (status, mime, body) = call_prefs(Method::Get, b"", path);
    assert_eq!((status, mime), (200, "application/json"));
    serde_json::from_str(&body).unwrap()
}

#[test]
fn prefs_round_trip_and_replace_the_whole_object() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("new home").join("studio-prefs.json");
    let first = json!({
        "names": {
            "avd:Pixel_8": "Téléphone de test 📱",
            "vphone:VM 1": "<img src=x onerror=alert(1)> & \"co\""
        },
        "theme": "dark",
        "previewRate": 2
    });
    let (status, mime, body) = call_prefs(Method::Put, first.to_string().as_bytes(), &path);
    assert_eq!((status, mime), (200, "application/json"));
    assert_eq!(body, r#"{"ok":true}"#);
    assert_eq!(stored(&path), first);
    // POST is accepted too. An update replaces the object, it never merges.
    let second = json!({"layout": "dense"});
    let (status, _, _) = call_prefs(Method::Post, second.to_string().as_bytes(), &path);
    assert_eq!(status, 200);
    assert_eq!(stored(&path), second);
    assert_eq!(call_prefs(Method::Delete, b"", &path).0, 405);
    assert_eq!(stored(&path), second);
}

#[test]
fn missing_prefs_read_as_an_empty_object() {
    let dir = tempfile::tempdir().unwrap();
    assert_eq!(stored(&dir.path().join("studio-prefs.json")), json!({}));
    assert_eq!(
        stored(&dir.path().join("absent").join("studio-prefs.json")),
        json!({})
    );
    // A store that cannot be created reads as empty and fails to save.
    let blocker = dir.path().join("blocker");
    std::fs::write(&blocker, b"").unwrap();
    let path = blocker.join("studio-prefs.json");
    assert_eq!(stored(&path), json!({}));
    let (status, _, message) = call_prefs(Method::Put, b"{}", &path);
    assert_eq!(status, 500, "{message}");
    assert!(message.starts_with("could not save Studio preferences"));
}

#[test]
fn corrupt_prefs_read_as_an_empty_object() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("studio-prefs.json");
    let oversized = format!(r#"{{"k":"{}"}}"#, "a".repeat(PREFS_MAX));
    let cases: [&[u8]; 11] = [
        b"",
        b"{",
        b"not json",
        b"[1,2]",
        b"\"theme\"",
        b"null",
        b"{} {}",
        b"\xEF\xBB\xBF{}",
        b"{\"k\":\"\xff\"}",
        b"\0\0\0\0",
        oversized.as_bytes(),
    ];
    for bytes in cases {
        std::fs::write(&path, bytes).unwrap();
        let shown = String::from_utf8_lossy(&bytes[..bytes.len().min(16)]);
        assert_eq!(stored(&path), json!({}), "{shown:?}");
    }
    // A directory in place of the file is unusable as well.
    std::fs::remove_file(&path).unwrap();
    std::fs::create_dir(&path).unwrap();
    assert_eq!(stored(&path), json!({}));
}

#[test]
fn prefs_updates_must_be_one_json_object() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("studio-prefs.json");
    let cases: [&[u8]; 10] = [
        b"",
        b"{",
        b"[]",
        b"\"names\"",
        b"null",
        b"42",
        b"true",
        b"{} {}",
        b"\xEF\xBB\xBF{}",
        b"{\"k\":\"\xff\"}",
    ];
    for body in cases {
        let (status, mime, message) = call_prefs(Method::Put, body, &path);
        assert_eq!((status, mime), (400, "text/plain; charset=utf-8"));
        assert!(message.starts_with("preferences must be"), "{message}");
    }
    assert!(
        !path.exists(),
        "a rejected update must not create the store"
    );
    let valid = br#"{"theme":"light"}"#;
    assert_eq!(call_prefs(Method::Put, valid, &path).0, 200);
    assert_eq!(call_prefs(Method::Put, b"[\"x\"]", &path).0, 400);
    assert_eq!(
        std::fs::read(&path).unwrap(),
        valid,
        "a rejected update keeps the store"
    );
}

#[test]
fn prefs_updates_are_limited_to_64_kib() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("studio-prefs.json");
    // `{"k":""}` takes 8 bytes and "é" takes 2, so this is exactly 64 KiB.
    let fits = format!(r#"{{"k":"{}"}}"#, "é".repeat((PREFS_MAX - 8) / 2));
    assert_eq!(fits.len(), PREFS_MAX);
    assert_eq!(call_prefs(Method::Put, fits.as_bytes(), &path).0, 200);
    assert_eq!(stored(&path), serde_json::from_str::<Value>(&fits).unwrap());
    let over = format!(r#"{{"k":"{}"}}"#, "a".repeat(PREFS_MAX - 7));
    assert_eq!(over.len(), PREFS_MAX + 1);
    let (status, _, message) = call_prefs(Method::Put, over.as_bytes(), &path);
    assert_eq!(
        (status, message.as_str()),
        (400, "preferences exceed 64 KiB")
    );
    assert_eq!(std::fs::read(&path).unwrap(), fits.as_bytes());
}

#[test]
fn prefs_replace_atomically_without_leftovers() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("studio-prefs.json");
    std::fs::write(&path, br#"{"theme":"light"}"#).unwrap();
    let next = json!({"theme": "dark"}).to_string();
    assert_eq!(call_prefs(Method::Put, next.as_bytes(), &path).0, 200);
    assert_eq!(std::fs::read_to_string(&path).unwrap(), next);
    // Concurrent writers and readers: each read sees one whole document.
    thread::scope(|s| {
        for writer in 0..8 {
            let path = &path;
            s.spawn(move || {
                for round in 0..25 {
                    let doc = json!({"writer": writer, "round": round, "pad": "x".repeat(4096)});
                    let (status, _, message) =
                        call_prefs(Method::Put, doc.to_string().as_bytes(), path);
                    assert_eq!(status, 200, "{message}");
                }
            });
        }
        for _ in 0..4 {
            s.spawn(|| {
                for _ in 0..100 {
                    let doc = stored(&path);
                    let whole = doc["pad"].as_str().is_some_and(|pad| pad.len() == 4096);
                    assert!(doc == json!({"theme": "dark"}) || whole, "{doc}");
                }
            });
        }
    });
    let last = stored(&path);
    assert!(last["writer"].is_u64() && last["round"] == 24, "{last}");
    let mut names: Vec<String> = std::fs::read_dir(dir.path())
        .unwrap()
        .map(|entry| entry.unwrap().file_name().into_string().unwrap())
        .collect();
    names.sort();
    assert_eq!(
        names,
        ["studio-prefs.json", "studio-prefs.json.lock"],
        "no temporary file is left behind"
    );
}

fn patch(path: &Path, update: Value) -> Value {
    let body = update.to_string();
    let (status, mime, reply) = call_prefs(Method::Patch, body.as_bytes(), path);
    assert_eq!((status, mime), (200, "application/json"), "{reply}");
    let reply: Value = serde_json::from_str(&reply).unwrap();
    assert_eq!(reply["ok"], true);
    assert_eq!(
        reply["prefs"],
        stored(path),
        "the reply is the stored object"
    );
    reply["prefs"].clone()
}

#[test]
fn prefs_patch_merges_one_level_and_null_deletes() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("new home").join("studio-prefs.json");
    // A missing store reads as {}.
    let first = json!({"theme": "dark", "names": {"avd:Pixel_8": "Pixel ✓"}});
    assert_eq!(patch(&path, first.clone()), first);
    // Top-level keys merge, names merge key by key, and null deletes.
    let merged = patch(
        &path,
        json!({
            "layout": "grid",
            "names": {"vphone:VM 1": "<img src=x> & \"co\"", "avd:Pixel_8": null, "absent": null},
            "theme": null,
            "missing": null
        }),
    );
    let names = json!({"vphone:VM 1": "<img src=x> & \"co\""});
    assert_eq!(merged, json!({"layout": "grid", "names": names}));
    // Any object value merges one level deep. Deeper values, arrays and
    // scalars replace the stored value, and nested nulls are kept there.
    patch(
        &path,
        json!({"lastApp": {"avd:Pixel_8": {"path": "C:/a.apk", "id": "org.a"}}, "pins": ["a", "b"]}),
    );
    let merged = patch(
        &path,
        json!({"lastApp": {"avd:Pixel_8": {"id": "org.b", "path": null}, "adb:x": {"id": "c"}}, "pins": ["c"]}),
    );
    assert_eq!(
        merged["lastApp"],
        json!({"avd:Pixel_8": {"id": "org.b", "path": null}, "adb:x": {"id": "c"}})
    );
    assert_eq!(merged["pins"], json!(["c"]));
    // An object replaces a scalar, and a scalar replaces an object.
    patch(&path, json!({"layout": {"mode": "focus", "gone": null}}));
    let merged = patch(&path, json!({"lastApp": 1, "names": {}}));
    assert_eq!(
        merged,
        json!({"layout": {"mode": "focus"}, "names": names, "lastApp": 1, "pins": ["c"]})
    );
    // An empty update changes nothing, and PUT still replaces everything.
    assert_eq!(patch(&path, json!({})), merged);
    assert_eq!(
        call_prefs(Method::Put, br#"{"theme":"light"}"#, &path).0,
        200
    );
    assert_eq!(
        patch(&path, json!({"names": {"a": "b"}})),
        json!({"theme": "light", "names": {"a": "b"}})
    );
}

#[test]
fn prefs_patch_checks_updates_and_the_merged_size() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("studio-prefs.json");
    let cases: [&[u8]; 8] = [
        b"",
        b"{",
        b"[]",
        b"null",
        b"42",
        b"{} {}",
        b"\xEF\xBB\xBF{}",
        b"{\"k\":\"\xff\"}",
    ];
    for body in cases {
        let (status, mime, message) = call_prefs(Method::Patch, body, &path);
        assert_eq!((status, mime), (400, "text/plain; charset=utf-8"));
        assert!(message.starts_with("preferences must be"), "{message}");
    }
    let over = format!(r#"{{"k":"{}"}}"#, "a".repeat(PREFS_MAX - 7));
    let (status, _, message) = call_prefs(Method::Patch, over.as_bytes(), &path);
    assert_eq!(
        (status, message.as_str()),
        (400, "preferences exceed 64 KiB")
    );
    assert!(
        !path.exists(),
        "a rejected update must not create the store"
    );
    // `{"a":"x","k":""}` takes 16 bytes, so this merge is exactly 64 KiB.
    patch(&path, json!({"a": "x"}));
    let fits = json!({"k": "é".repeat((PREFS_MAX - 16) / 2)});
    patch(&path, fits);
    assert_eq!(std::fs::metadata(&path).unwrap().len(), PREFS_MAX as u64);
    let before = std::fs::read(&path).unwrap();
    let (status, _, message) = call_prefs(Method::Patch, br#"{"b":"y"}"#, &path);
    assert_eq!(
        (status, message.as_str()),
        (400, "merged preferences exceed 64 KiB")
    );
    assert_eq!(std::fs::read(&path).unwrap(), before, "the store is kept");
    // Deleting a key in the same update makes room.
    let merged = patch(&path, json!({"a": null, "b": "y"}));
    assert!(merged.get("a").is_none() && merged["b"] == "y");
}

#[test]
fn prefs_patch_replaces_unusable_stores_but_keeps_unreadable_ones() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("studio-prefs.json");
    let oversized = format!(r#"{{"k":"{}"}}"#, "a".repeat(PREFS_MAX));
    let cases: [&[u8]; 4] = [b"not json", b"[1,2]", b"null", oversized.as_bytes()];
    for corrupt in cases {
        std::fs::write(&path, corrupt).unwrap();
        assert_eq!(
            patch(&path, json!({"theme": "dark"})),
            json!({"theme": "dark"})
        );
    }
    // A store that exists but cannot be read is never replaced.
    std::fs::remove_file(&path).unwrap();
    std::fs::create_dir(&path).unwrap();
    let (status, _, message) = call_prefs(Method::Patch, br#"{"theme":"dark"}"#, &path);
    assert_eq!(status, 500, "{message}");
    assert!(
        message.starts_with(
            "could not save Studio preferences: could not read the current preferences"
        ),
        "{message}"
    );
    assert!(path.is_dir());
}

#[test]
fn prefs_patches_from_concurrent_tabs_all_survive() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("studio-prefs.json");
    let start = json!({"theme": "dark", "names": {"keep": "✓"}}).to_string();
    assert_eq!(call_prefs(Method::Put, start.as_bytes(), &path).0, 200);
    thread::scope(|s| {
        for tab in 0..8 {
            let path = &path;
            s.spawn(move || {
                for round in 0..25 {
                    let update = json!({
                        "names": {format!("tab{tab}-{round}"): round},
                        format!("tab{tab}"): round
                    });
                    let body = update.to_string();
                    let (status, _, message) = call_prefs(Method::Patch, body.as_bytes(), path);
                    assert_eq!(status, 200, "{message}");
                }
            });
        }
        for _ in 0..4 {
            s.spawn(|| {
                for _ in 0..100 {
                    let doc = stored(&path);
                    assert!(doc["names"]["keep"] == "✓", "{doc}");
                }
            });
        }
    });
    let last = stored(&path);
    assert_eq!(last["names"].as_object().unwrap().len(), 1 + 8 * 25);
    assert_eq!(last["theme"], "dark");
    for tab in 0..8 {
        assert_eq!(last[format!("tab{tab}")], 24);
        assert_eq!(last["names"][format!("tab{tab}-7")], 7);
    }
    let mut names: Vec<String> = std::fs::read_dir(dir.path())
        .unwrap()
        .map(|entry| entry.unwrap().file_name().into_string().unwrap())
        .collect();
    names.sort();
    assert_eq!(
        names,
        ["studio-prefs.json", "studio-prefs.json.lock"],
        "no temporary file is left"
    );
}

#[test]
fn prefs_limits_apply_to_the_document_as_get_returns_it() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("studio-prefs.json");
    // 13,000 exponent literals fit as sent, but not as GET returns them.
    let bloated = format!(r#"{{"a":[{}]}}"#, vec!["1e15"; 13_000].join(","));
    assert!(bloated.len() <= PREFS_MAX);
    for method in [Method::Put, Method::Post] {
        let (status, _, message) = call_prefs(method, bloated.as_bytes(), &path);
        assert_eq!(
            (status, message.as_str()),
            (400, "preferences exceed 64 KiB")
        );
    }
    assert!(
        !path.exists(),
        "a rejected update must not create the store"
    );
    // PUT stores the document as GET returns it, byte for byte.
    let doc = r#"{ "theme": "dark",
                       "n": 1e15, "m": [1E2, 2.50], "names": {"avd:Pixel_8": "Pixel ✓"} }"#;
    assert_eq!(call_prefs(Method::Put, doc.as_bytes(), &path).0, 200);
    let saved = std::fs::read_to_string(&path).unwrap();
    assert_eq!(
        saved,
        r#"{"m":[100.0,2.5],"n":1000000000000000.0,"names":{"avd:Pixel_8":"Pixel ✓"},"theme":"dark"}"#
    );
    assert_eq!(call_prefs(Method::Get, b"", &path).2, saved);
    // A store an older binary wrote as sent is unusable, and PATCH
    // replaces it, so PATCH never fails on a store that PUT accepted.
    std::fs::write(&path, &bloated).unwrap();
    assert_eq!(stored(&path), json!({}));
    assert_eq!(
        patch(&path, json!({"theme": "dark"})),
        json!({"theme": "dark"})
    );
}

#[test]
fn prefs_never_store_the_session_token() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("studio-prefs.json");
    let doc = json!({"theme": "dark", "names": {"adb:emulator-5554": "Pixel"}});
    let body = doc.to_string();
    assert_eq!(call_prefs(Method::Put, body.as_bytes(), &path).0, 200);
    let url = format!("http://127.0.0.1:4100/#{PREFS_TOKEN}");
    let steps = json!([{"name": "type_text", "arguments": {"text": PREFS_TOKEN}}]);
    for update in [
        json!({"test": {"steps": steps}}),
        json!({"names": {PREFS_TOKEN: "x"}}),
        json!({"agent": url}),
        json!({"note": format!("see {}", PREFS_TOKEN.to_ascii_uppercase())}),
    ] {
        for method in [Method::Put, Method::Post, Method::Patch] {
            let body = update.to_string();
            let (status, mime, message) = call_prefs(method, body.as_bytes(), &path);
            assert_eq!(
                (status, mime, message.as_str()),
                (400, TEXT, "preferences must not contain the session token"),
                "{update}"
            );
        }
    }
    assert_eq!(stored(&path), doc, "the store is unchanged");
    // Other long hex text, such as a udid, is kept.
    let other = json!({"names": {"udid:00008110": "A"}, "hash": "f".repeat(48)});
    assert_eq!(patch(&path, other)["hash"], "f".repeat(48));
    assert!(!holds_token(&json!({"a": ""}), ""));
    // Re-review F03: part of the token is refused too. A Studio URL cut
    // to a 60-character device name keeps 36 of its 48 characters.
    let clipped: String = url.chars().take(60).collect();
    let piece = &PREFS_TOKEN[20..36];
    for update in [
        json!({"names": {"adb:emulator-5556": clipped}}),
        json!({"names": {"x": format!("pre {} post", piece.to_ascii_uppercase())}}),
        json!({"names": {piece: "x"}}),
    ] {
        let (status, _, message) = call_prefs(Method::Patch, update.to_string().as_bytes(), &path);
        assert_eq!(
            (status, message.as_str()),
            (400, "preferences must not contain the session token"),
            "{update}"
        );
    }
    // 15 characters of it are ordinary text.
    let short = json!({"names": {"y": &PREFS_TOKEN[20..35]}});
    assert_eq!(patch(&path, short)["names"]["y"], &PREFS_TOKEN[20..35]);
}

#[test]
fn prefs_patches_wait_for_other_studio_processes() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("studio-prefs.json");
    assert_eq!(
        call_prefs(Method::Put, br#"{"theme":"dark"}"#, &path).0,
        200
    );
    // Another Studio process on the same home holds the lock file, which
    // the lock of this process does not cover.
    let other = std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .open(lock_path(&path))
        .unwrap();
    other.lock().unwrap();
    let (finished, done) = mpsc::channel();
    let patcher = thread::spawn({
        let path = path.clone();
        move || {
            let reply = call_prefs(Method::Patch, br#"{"layout":"grid"}"#, &path);
            finished.send(()).unwrap();
            reply
        }
    });
    assert!(
        done.recv_timeout(Duration::from_millis(300)).is_err(),
        "the patch waits for the other process"
    );
    // The other process replaces the store meanwhile, then unlocks.
    write_store(&path, br#"{"theme":"dark","names":{"a":"b"}}"#).unwrap();
    other.unlock().unwrap();
    let (status, _, message) = patcher.join().unwrap();
    assert_eq!(status, 200, "{message}");
    assert_eq!(
        stored(&path),
        json!({"theme": "dark", "names": {"a": "b"}, "layout": "grid"})
    );
}

#[test]
fn prefs_requests_never_wait_long_for_a_stalled_process() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("studio-prefs.json");
    assert_eq!(
        call_prefs(Method::Put, br#"{"theme":"dark"}"#, &path).0,
        200
    );
    // Another Studio process holds the lock file and stalls.
    let other = std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .open(lock_path(&path))
        .unwrap();
    other.lock().unwrap();
    let timed = |method: Method, body: &[u8]| {
        let started = Instant::now();
        let reply = call_prefs(method, body, &path);
        let waited = started.elapsed();
        assert!(
            waited >= PREFS_WAIT && waited < PREFS_WAIT * 3,
            "{waited:?}"
        );
        reply
    };
    let busy = (503, TEXT, PREFS_BUSY.to_owned());
    thread::scope(|scope| {
        let waiting = scope.spawn(|| timed(Method::Patch, br#"{"layout":"grid"}"#));
        // The wait holds no lock of this process: another store is free.
        thread::sleep(Duration::from_millis(200));
        let elsewhere = dir.path().join("other-prefs.json");
        let started = Instant::now();
        assert_eq!(patch(&elsewhere, json!({"a": 1})), json!({"a": 1}));
        assert!(started.elapsed() < PREFS_WAIT / 2);
        assert_eq!(waiting.join().unwrap(), busy);
    });
    assert_eq!(timed(Method::Put, br#"{"layout":"grid"}"#), busy);
    // A read gets the store as it is: it is replaced by a rename.
    let read = timed(Method::Get, b"");
    assert_eq!((read.0, read.2.as_str()), (200, r#"{"theme":"dark"}"#));
    other.unlock().unwrap();
    assert_eq!(
        patch(&path, json!({"layout": "grid"})),
        json!({"theme": "dark", "layout": "grid"})
    );
}

#[test]
fn prefs_fall_back_to_the_process_lock_where_files_cannot_be_locked() {
    static WAITERS: AtomicUsize = AtomicUsize::new(0);
    let soon = || Instant::now() + Duration::from_millis(100);
    // ENOLCK on NFS without a lock daemon, or a file system that rejects
    // flock or LockFileEx: saves go on under this process's lock alone.
    for error in [
        std::io::Error::from(ErrorKind::Unsupported),
        std::io::Error::other("no locks available"),
    ] {
        let held = lock_within(soon(), &WAITERS, move || Err::<(), _>(error));
        assert!(matches!(held, Ok(None)));
    }
    assert!(matches!(
        lock_within(soon(), &WAITERS, || Ok(7)),
        Ok(Some(7))
    ));
    // A lock that comes too late is released as soon as it is taken.
    let (taken, released) = mpsc::channel();
    struct Held(mpsc::Sender<()>);
    impl Drop for Held {
        fn drop(&mut self) {
            let _ = self.0.send(());
        }
    }
    let started = Instant::now();
    let late = lock_within(soon(), &WAITERS, move || {
        thread::sleep(Duration::from_millis(400));
        Ok(Held(taken))
    });
    assert!(matches!(late, Err(Busy)));
    let waited = started.elapsed();
    assert!(waited >= Duration::from_millis(100) && waited < Duration::from_millis(400));
    released.recv_timeout(Duration::from_secs(5)).unwrap();
    // A process that never releases the lock cannot pile up threads: with
    // `PREFS_STALLED_MAX` waits that gave up still hanging, the next
    // request is busy at once and nothing more is started.
    static STALLED: AtomicUsize = AtomicUsize::new(0);
    let (release, stalled) = mpsc::channel::<()>();
    let stalled = Arc::new(Mutex::new(stalled));
    for _ in 0..PREFS_STALLED_MAX {
        let stalled = Arc::clone(&stalled);
        let wait = lock_within(soon(), &STALLED, move || {
            let _ = stalled.lock().unwrap().recv();
            Ok(())
        });
        assert!(matches!(wait, Err(Busy)));
    }
    let started = Instant::now();
    let ran = Arc::new(AtomicUsize::new(0));
    let counted = Arc::clone(&ran);
    let refused = lock_within(soon(), &STALLED, move || {
        counted.fetch_add(1, Ordering::SeqCst);
        Ok(())
    });
    assert!(matches!(refused, Err(Busy)));
    assert!(started.elapsed() < Duration::from_millis(50));
    // Once the other process lets go, the waits end and locking works again.
    drop(release);
    let deadline = Instant::now() + Duration::from_secs(5);
    while STALLED.load(Ordering::SeqCst) > 0 && Instant::now() < deadline {
        thread::sleep(Duration::from_millis(10));
    }
    assert_eq!(STALLED.load(Ordering::SeqCst), 0);
    assert!(matches!(
        lock_within(soon(), &STALLED, || Ok(1)),
        Ok(Some(1))
    ));
    assert_eq!(ran.load(Ordering::SeqCst), 0);
    // The real thing: a full patch where locking works is covered by
    // every other prefs test.
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("studio-prefs.json");
    let lock = lock_store(&path, false).unwrap();
    assert!(lock._file.is_some(), "this file system locks files");
}
