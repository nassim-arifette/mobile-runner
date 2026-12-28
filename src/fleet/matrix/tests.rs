use super::*;
use crate::fleet::{
    progress::{PROGRESS_LINGER, PROGRESS_STEPS},
    MAX_TARGETS,
};

/// A device whose steps wait for the test: each step announces its tool,
/// then waits for a verdict.
struct ControlledSteps {
    started: std::sync::mpsc::Sender<String>,
    verdicts: std::sync::mpsc::Receiver<Result<(), String>>,
}

impl Steps for ControlledSteps {
    fn apk_matches(&mut self, _: &str, _: &str) -> Result<bool> {
        unreachable!("no conditional install")
    }
    fn step(&mut self, name: &str, _: Value, _: Option<&Snapshot>) -> Result<()> {
        self.started.send(name.to_owned()).unwrap();
        self.verdicts
            .recv()
            .unwrap()
            .map_err(|e| anyhow::anyhow!(e))
    }
    fn snapshot(self, _: &Snapshot) -> Result<Value> {
        Ok(json!({"elements": []}))
    }
}

/// A device whose steps pass at once. Its snapshot checks the phase.
struct Pass<'a>(&'a Fleet, &'a str);

impl Steps for Pass<'_> {
    fn apk_matches(&mut self, _: &str, _: &str) -> Result<bool> {
        unreachable!("no conditional install")
    }
    fn step(&mut self, _: &str, _: Value, _: Option<&Snapshot>) -> Result<()> {
        Ok(())
    }
    fn snapshot(self, _: &Snapshot) -> Result<Value> {
        assert_eq!(
            self.0.matrix_status()["targets"][self.1]["phase"],
            "snapshot"
        );
        Ok(json!({"elements": []}))
    }
}

fn matrix(value: Value) -> Matrix {
    serde_json::from_value(value).unwrap()
}

#[test]
fn live_width_accounts_for_owned_android_launches_only() -> Result<()> {
    let fleet = Fleet::default();
    let names: Vec<_> = (0..=crate::fleet::MAX_PARALLEL)
        .map(|i| format!("测试-{i}"))
        .collect();
    for (i, name) in names.iter().enumerate() {
        fleet.test_runner(
            name,
            Fleet::test_android(&format!("emulator-{}", 5554 + 2 * i), false, true),
        );
    }
    // A gate refusal lets us inspect dispatch without ever running adb.
    let width = |request: Value| -> Result<u64> {
        let reply = fleet.matrix(
            matrix(request),
            Some(&|_, _| anyhow::bail!("blocked before input")),
        )?;
        let Reply::Text(text) = reply else {
            anyhow::bail!("expected a matrix report")
        };
        let report: Value = serde_json::from_str(&text)?;
        assert!(report["results"]
            .as_array()
            .unwrap()
            .iter()
            .all(|r| r["blocked"] == true));
        report["parallelism"].as_u64().context("missing live width")
    };
    let launch = json!({"name":"launch","arguments":{"id":"org.example.demo"}});
    let wait = json!({"name":"wait_for","arguments":{"label":"起動"}});
    let mut batch = json!({"targets":names, "steps":[launch, wait]});
    let default = crate::fleet::MAX_PARALLEL as u64;
    let limit = if cfg!(target_os = "linux") {
        2
    } else {
        default
    };
    assert_eq!(width(batch.clone())?, limit);
    batch["preflight"] = json!(true);
    assert_eq!(width(batch.clone())?, limit);
    batch["parallelism"] = json!(5);
    assert_eq!(width(batch.clone())?, 5);
    batch.as_object_mut().unwrap().remove("parallelism");
    batch["steps"][0]["only"] = json!(&names[..5]);
    assert_eq!(width(batch.clone())?, default);
    batch["steps"] = json!([wait]);
    assert_eq!(width(batch.clone())?, default);
    fleet.test_runner(&names[0], Fleet::test_android("usb", false, false));
    batch["steps"] = json!([launch, launch]);
    assert_eq!(width(batch)?, default);
    assert_eq!(width(json!({"targets":[names[1]],"steps":[wait]}))?, 1);
    Ok(())
}

#[test]
fn matrix_schema_lists_only_steps_that_accept_preflight() {
    let catalog = crate::fleet::catalog();
    let tools = catalog.as_array().unwrap();
    let tool = tools.iter().find(|t| t["name"] == "run_matrix").unwrap();
    let fields = &tool["inputSchema"]["definitions"]["MatrixStep"]["properties"];
    let names = fields["name"]["enum"]
        .as_array()
        .expect("enumerate matrix steps");
    let cases = [
        ("wait_ready", json!({})),
        ("install", json!({"path":"example.apk"})),
        ("launch", json!({"id":"org.example"})),
        ("tap", json!({"x":0,"y":1})),
        ("swipe", json!({"x":0,"y":1,"to_x":2,"to_y":3})),
        ("tap_element", json!({"label":"Café"})),
        ("tap_and_observe", json!({"x":4,"y":4})),
        ("wait_for", json!({"label":"東京"})),
        ("type_text", json!({"text":"test"})),
        ("press_key", json!({"key":"home"})),
    ];
    assert_eq!(names.len(), cases.len());
    assert_eq!(fields["arguments"]["type"], "object");
    for (name, args) in cases {
        assert!(names.contains(&json!(name)), "{name}");
        let mut m = matrix(json!({"targets":["a"], "preflight":true,
            "steps":[{"name":name,"arguments":args}]}));
        m.validate().unwrap();
        m.steps[0].arguments["extra"] = json!(0);
        assert!(m.validate().is_err(), "{name} accepted an unknown argument");
        m.preflight = false;
        m.validate()
            .expect("without preflight the target reports bad arguments");
    }
    for tool in tools {
        let name = &tool["name"];
        let m = matrix(json!({"targets":["a"], "steps":[{"name":name,"arguments":{}}]}));
        assert_eq!(m.validate().is_ok(), names.contains(name), "{name}");
    }
}

/// The `progress` of `target` in `sessions`, with clocks checked and
/// zeroed.
fn progress(fleet: &Fleet, target: &str) -> Value {
    let rows = fleet.sessions();
    let row = rows
        .as_array()
        .unwrap()
        .iter()
        .find(|row| row["target"] == target)
        .unwrap();
    let mut progress = row["progress"].clone();
    for key in ["started_ms", "step_started_ms"] {
        assert!(progress[key].as_u64().unwrap() > 1_700_000_000_000);
        progress[key] = json!(0);
    }
    for done in progress["completed"].as_array_mut().unwrap() {
        assert!(done["duration_ms"].is_u64());
        done["duration_ms"] = json!(0);
    }
    progress
}

#[test]
fn sessions_show_matrix_progress_while_the_runner_is_locked() {
    let fleet = Fleet::default();
    let slot = fleet.test_slot("pixel-1");
    let m = matrix(json!({"targets": ["pixel-1", "ios"], "steps": [
        {"name": "wait_ready", "arguments": {}},
        {"name": "launch", "only": ["ios"], "arguments": {"id": "org.demo"}},
        {"name": "tap_element", "arguments": {"label": "Count 0"}},
        {"name": "type_text", "arguments": {"text": "hunter2"}}
    ]}));
    let (started, announced) = std::sync::mpsc::channel();
    let (verdict, verdicts) = std::sync::mpsc::channel();
    // As in `Fleet::matrix`: the runner stays locked for the whole run.
    let worker = std::thread::spawn({
        let (fleet, slot) = (fleet.clone(), slot.clone());
        move || {
            let _runner = slot.lock().unwrap();
            let tracker = Tracker::start(&fleet.watch, "pixel-1", 7, m.total("pixel-1"));
            let row = m.drive(ControlledSteps { started, verdicts }, "pixel-1", &tracker);
            tracker.finish(row["ok"] == true);
            row
        }
    });
    assert_eq!(announced.recv().unwrap(), "wait_ready");
    assert_eq!(fleet.sessions()[0]["engine"], "Busy");
    assert_eq!(
        progress(&fleet, "pixel-1"),
        json!({"run_id": 7, "request": null, "state": "running", "phase": "step", "step": 1, "index": 1,
               "total": 3, "tool": "wait_ready", "label": "Wait until ready",
               "started_ms": 0, "step_started_ms": 0, "completed": []})
    );
    verdict.send(Ok(())).unwrap();
    // The ios-only step is skipped: step 2 of 3 is request step 3.
    assert_eq!(announced.recv().unwrap(), "tap_element");
    let now = progress(&fleet, "pixel-1");
    assert_eq!(
        (&now["step"], &now["index"], &now["tool"], &now["label"]),
        (
            &json!(2),
            &json!(3),
            &json!("tap_element"),
            &json!("Tap \"Count 0\"")
        )
    );
    assert_eq!(
        now["completed"],
        json!([{"step": 1, "index": 1, "ok": true, "duration_ms": 0}])
    );
    verdict.send(Ok(())).unwrap();
    assert_eq!(announced.recv().unwrap(), "type_text");
    assert_eq!(progress(&fleet, "pixel-1")["label"], "Type 7 characters");
    assert!(!fleet.sessions().to_string().contains("hunter2"));
    verdict.send(Err("typing hunter2 failed".into())).unwrap();
    let row = worker.join().unwrap();
    assert_eq!(
        (&row["ok"], &row["failed_step"]),
        (&json!(false), &json!(4))
    );
    // Finished: the slot has no device, so no row and no progress.
    assert_eq!(fleet.sessions(), json!([]));
    // The final state stays readable for late pollers, without errors.
    let status = fleet.matrix_status();
    assert!(status["now_ms"].as_u64().unwrap() > 0);
    let done = &status["targets"]["pixel-1"];
    assert_eq!(
        (
            &done["state"],
            &done["phase"],
            &done["step"],
            &done["index"]
        ),
        (&json!("failed"), &json!("done"), &json!(3), &json!(4))
    );
    let oks: Vec<&Value> = done["completed"]
        .as_array()
        .unwrap()
        .iter()
        .map(|s| &s["ok"])
        .collect();
    assert_eq!(oks, [&json!(true), &json!(true), &json!(false)]);
    assert!(done["finished_ms"].as_u64() >= done["started_ms"].as_u64());
    assert!(!status.to_string().contains("hunter2"));
    assert_eq!(status["targets"].as_object().unwrap().len(), 1);
}

#[test]
fn matrix_progress_is_bounded_and_lingers_for_a_minute() {
    let fleet = Fleet::default();
    let steps: Vec<Value> = (0..40)
        .map(|x| json!({"name": "tap", "arguments": {"x": x, "y": 1}}))
        .collect();
    let m = matrix(json!({"targets": ["a"], "steps": steps, "snapshot": {}}));
    let tracker = Tracker::start(&fleet.watch, "a", 1, m.total("a"));
    let row = m.drive(Pass(&fleet, "a"), "a", &tracker);
    assert_eq!((&row["ok"], &row["completed"]), (&json!(true), &json!(40)));
    tracker.finish(true);
    // Dropping a finished tracker changes nothing.
    drop(tracker);
    let status = fleet.matrix_status();
    let done = &status["targets"]["a"];
    assert_eq!(
        (
            &done["state"],
            &done["phase"],
            &done["step"],
            &done["label"]
        ),
        (
            &json!("passed"),
            &json!("done"),
            &json!(40),
            &json!("Tap at 39, 1")
        )
    );
    let completed = done["completed"].as_array().unwrap();
    assert_eq!(completed.len(), PROGRESS_STEPS);
    assert_eq!(
        (&completed[0]["index"], &completed[31]["index"]),
        (&json!(9), &json!(40))
    );
    // A run ends for pollers one minute after it finished.
    fleet.watch().prune(Instant::now() + PROGRESS_LINGER);
    assert_eq!(fleet.matrix_status()["targets"], json!({}));
    // A tracker dropped unfinished, as by a panic, fails its run.
    Tracker::start(&fleet.watch, "b", 2, 1).step(1, 1, "tap", &json!({}));
    assert_eq!(fleet.matrix_status()["targets"]["b"]["state"], "failed");
    // A newer run replaces the target's entry. The older tracker then
    // changes nothing.
    let old = Tracker::start(&fleet.watch, "c", 3, 1);
    let new = Tracker::start(&fleet.watch, "c", 4, 1);
    old.finish(true);
    drop(old);
    let c = fleet.matrix_status()["targets"]["c"].clone();
    assert_eq!((&c["run_id"], &c["state"]), (&json!(4), &json!("running")));
    drop(new);
    // The map is bounded. Finished entries are evicted first.
    for i in 0..MAX_TARGETS + 4 {
        Tracker::start(&fleet.watch, &format!("t{i}"), 9, 1).finish(true);
    }
    let running = Tracker::start(&fleet.watch, "last", 10, 1);
    let targets = fleet.matrix_status()["targets"].clone();
    assert_eq!(targets.as_object().unwrap().len(), MAX_TARGETS);
    assert_eq!(targets["last"]["state"], "running");
    drop(running);
}

#[test]
fn run_matrix_publishes_progress_and_clears_the_idle_mark() {
    let fleet = Fleet::default();
    fleet.test_slot("pixel-1");
    fleet.watch().asleep.insert("pixel-1".into());
    let args = json!({"targets": ["pixel-1"], "steps": [
        {"name": "tap", "arguments": {"x": 1, "y": 2}},
        {"name": "wait_ready", "arguments": {}}
    ]});
    for run_id in 1..=2 {
        let Ok(Reply::Text(text)) = fleet.call("run_matrix", args.clone()) else {
            panic!("run_matrix must reply with text");
        };
        // The slot has no device, so the first step fails.
        let reply: Value = serde_json::from_str(&text).unwrap();
        assert_eq!(
            (&reply["ok"], &reply["results"][0]["failed_step"]),
            (&json!(false), &json!(1))
        );
        let status = fleet.matrix_status();
        let done = &status["targets"]["pixel-1"];
        assert_eq!(
            (&done["run_id"], &done["state"], &done["total"]),
            (&json!(run_id), &json!("failed"), &json!(2))
        );
        assert_eq!(
            (&done["tool"], &done["label"]),
            (&json!("tap"), &json!("Tap at 1, 2"))
        );
    }
    assert!(fleet.watch().asleep.is_empty());
}

/// Re-review F01, F02 and F12: `sessions` rows carry the session number,
/// a matrix pinned to an older session of a name runs no step there, and
/// its progress names the request that started it.
#[test]
fn a_matrix_runs_only_on_the_sessions_it_was_set_up_for() {
    let fleet = Fleet::default();
    let slot = fleet.test_slot("pixel-1");
    fleet.watch().begin_session("pixel-1");
    let id = fleet.session_id("pixel-1").unwrap();
    // A busy row (a boot, a matrix) has the number too.
    let busy = slot.lock().unwrap();
    assert_eq!(fleet.sessions()[0]["session"], json!(id));
    drop(busy);
    let steps = json!([{"name": "tap", "arguments": {"x": 1, "y": 2}}]);
    let run = |extra: Value| -> Value {
        let mut args = json!({"targets": ["pixel-1"], "steps": steps});
        args.as_object_mut()
            .unwrap()
            .extend(extra.as_object().unwrap().clone());
        match fleet.call("run_matrix", args) {
            Ok(Reply::Text(text)) => serde_json::from_str(&text).unwrap(),
            Ok(_) => panic!("run_matrix must reply with text"),
            Err(e) => json!({"error": format!("{e:#}")}),
        }
    };
    // The session it was set up for: the steps run (and fail here, as
    // the slot has no device), and progress names the request.
    let reply = run(json!({"sessions": {"pixel-1": id}, "request": "studio-a1.b_2"}));
    assert_eq!(reply["results"][0]["failed_step"], json!(1));
    let done = fleet.matrix_status()["targets"]["pixel-1"].clone();
    assert_eq!(
        (&done["request"], &done["run_id"]),
        (&json!("studio-a1.b_2"), &json!(1))
    );
    // Without a request, progress says null.
    run(json!({}));
    assert_eq!(
        fleet.matrix_status()["targets"]["pixel-1"]["request"],
        Value::Null
    );
    // The name went to another device: no step runs and no progress starts.
    let reply = run(json!({"sessions": {"pixel-1": id + 1}, "request": "studio-b"}));
    let row = &reply["results"][0];
    assert_eq!(row["code"], "SESSION_CHANGED");
    assert_eq!(
        (
            &reply["ok"],
            &row["ok"],
            &row["completed"],
            &row["failed_step"]
        ),
        (&json!(false), &json!(false), &json!(0), &Value::Null)
    );
    assert_eq!(
        row["error"],
        "pixel-1 has a new session since this test was set up, so no step ran. Select it again to test it"
    );
    assert_ne!(
        fleet.matrix_status()["targets"]["pixel-1"]["request"],
        "studio-b"
    );
    // Bad requests and sessions of other targets are refused up front.
    for (extra, error) in [
        (json!({"request": ""}), "request must be 1–64"),
        (json!({"request": "a".repeat(65)}), "request must be 1–64"),
        (json!({"request": "a b"}), "request must be 1–64"),
        (
            json!({"sessions": {"other": 1}}),
            "sessions must name only targets",
        ),
        (
            json!({"sessions": {"pixel-1": 0}}),
            "session numbers must be positive",
        ),
        (
            json!({"steps":[{"name":"tap","arguments":{"session":id,"x":1,"y":2}}]}),
            "put expected session numbers in the matrix sessions map",
        ),
    ] {
        let error_text = run(extra.clone())["error"]
            .as_str()
            .unwrap_or("")
            .to_owned();
        assert!(error_text.starts_with(error), "{extra}: {error_text}");
    }
    // A target with no session at all is not the one the test was set up for.
    fleet.watch().end_session("pixel-1");
    let reply = run(json!({"sessions": {"pixel-1": id}}));
    assert_eq!(reply["results"][0]["code"], "NO_SESSION");
    assert_eq!(reply["results"][0]["completed"], json!(0));
    assert!(reply["results"][0]["error"]
        .as_str()
        .unwrap()
        .contains("has a new session"));
}

#[test]
fn matching_apks_skip_only_install_and_always_check_again() -> Result<()> {
    struct Checker<'a> {
        devices_match: bool,
        calls: &'a mut Vec<String>,
    }
    impl Steps for Checker<'_> {
        fn apk_matches(&mut self, package: &str, digest: &str) -> Result<bool> {
            assert_eq!(package, "org.example.counter");
            assert_eq!(
                digest,
                "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
            );
            self.calls.push("compare".into());
            Ok(self.devices_match)
        }

        fn step(&mut self, name: &str, args: Value, _: Option<&Snapshot>) -> Result<()> {
            if name == "install" {
                assert_eq!(std::fs::read(args["path"].as_str().unwrap())?, b"abc");
            }
            self.calls.push(name.into());
            Ok(())
        }

        fn snapshot(self, _: &Snapshot) -> Result<Value> {
            unreachable!()
        }
    }

    let dir = tempfile::tempdir()?;
    let path = dir.path().join("counter λ.APK");
    std::fs::write(&path, b"abc")?;
    let fleet = Fleet::default();
    let mut m = matrix(json!({"targets":["pixel"],"preflight":true,"steps":[
        {"name":"install","arguments":{"path":path},"skip_matching_apk":"org.example.counter"},
        {"name":"launch","arguments":{"id":"org.example.counter"}}
    ]}));
    m.validate()?;
    m.validate_device("pixel", &Capabilities::for_device("Android", true, false))?;
    assert!(m
        .validate_device("pixel", &Capabilities::for_device("x86Sim", false, false))
        .is_err());
    m.steps[0].stage_install()?;
    std::fs::write(&path, b"changed")?;
    for matches in [true, false, true] {
        let tracker = Tracker::start(&fleet.watch, "pixel", 7, m.total("pixel"));
        let mut calls = Vec::new();
        let row = m.drive(
            Checker {
                devices_match: matches,
                calls: &mut calls,
            },
            "pixel",
            &tracker,
        );
        assert_eq!(row["ok"], true);
        assert_eq!(row["completed"], 2);
        if matches {
            assert_eq!(calls, ["compare", "launch"]);
            assert_eq!(row["unchanged_apk_steps"], json!([1]));
        } else {
            assert_eq!(calls, ["compare", "install", "launch"]);
            assert!(row.get("unchanged_apk_steps").is_none());
        }
    }
    Ok(())
}

#[test]
fn conditional_install_rejects_bad_ids_non_apks_and_forged_receipts() {
    for step in [
        json!({"name":"launch","arguments":{"id":"a"},"skip_matching_apk":"org.example.app"}),
        json!({"name":"install","arguments":{"path":"test.apk"},"skip_matching_apk":"bad; name"}),
        json!({"name":"install","arguments":{"path":"test.ipa"},"skip_matching_apk":"org.example.app"}),
    ] {
        let m = matrix(json!({"targets":["test"],"steps":[step]}));
        assert!(m.validate().is_err());
    }
    assert!(
        serde_json::from_value::<Matrix>(json!({"targets":["test"],"steps":[
            {"name":"install","arguments":{"path":"test.apk"},"skip_matching_apk":"org.example.app",
             "staged":{"receipt":"0".repeat(64)}}
        ]}))
        .is_err()
    );
}
