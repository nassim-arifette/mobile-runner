use super::*;
use super::{
    context::reserving,
    devices::{started_devices, vphoned_key},
    sessions::sweep,
};
use anyhow::bail;
use std::time::{Duration, Instant};

const IDLE: Option<Duration> = Some(Duration::from_secs(20));

impl Fleet {
    /// Adds an empty slot, which a test can lock to stand for a busy device.
    pub(crate) fn test_slot(&self, target: &str) -> Arc<Mutex<Runner>> {
        let slot: Arc<Mutex<Runner>> = Arc::default();
        self.slots
            .lock()
            .unwrap()
            .insert(target.into(), slot.clone());
        slot
    }

    /// Records a device a test slot stands for, as a start or attach would.
    pub(crate) fn test_device(&self, target: &str, device: &str) {
        let mut watch = self.watch();
        watch
            .devices
            .entry(target.into())
            .or_default()
            .push(device.into());
    }

    /// An Android device without adb: attached, or started with an emulator
    /// process that has already exited, so neither `stop` nor a drop runs adb.
    pub(crate) fn test_android(serial: &str, paused: bool, started: bool) -> Runner {
        let owned = started.then(|| {
            let mut command = if cfg!(windows) {
                let mut command = std::process::Command::new("cmd");
                command.args(["/C", "exit 0"]);
                command
            } else {
                std::process::Command::new("true")
            };
            let mut child = command.spawn().unwrap();
            child.wait().unwrap();
            crate::proc::OwnedChild::from_child(child)
        });
        Runner::test_android(crate::android::Android::test(serial, paused, owned))
    }

    /// Reserves `device` for `target` as its start would from inside the call.
    pub(crate) fn test_reserve(&self, target: &str, device: &str) -> Result<()> {
        reserving(self, target, || reserve(device))
    }

    /// Puts `runner` in a slot, as a start or attach that succeeded would.
    pub(crate) fn test_runner(&self, target: &str, runner: Runner) -> Arc<Mutex<Runner>> {
        let profile = runner.profile_source();
        let slot = Arc::new(Mutex::new(runner));
        self.slots
            .lock()
            .unwrap()
            .insert(target.into(), slot.clone());
        let mut watch = self.watch();
        watch.begin_session(target);
        watch.sessions.get_mut(target).unwrap().profile = Arc::new(profile);
        slot
    }
}

#[test]
fn has_session_matches_the_sessions_list() {
    let fleet = Fleet::default();
    assert!(!fleet.has_session("pixel-1"));
    let slot: Arc<Mutex<Runner>> = Arc::default();
    fleet
        .slots
        .lock()
        .unwrap()
        .insert("pixel-1".into(), slot.clone());
    // An idle slot without a device is not a session.
    assert!(!fleet.has_session("pixel-1"));
    assert_eq!(fleet.sessions(), json!([]));
    // A slot held by a call (a boot, for example) is listed as Busy.
    let busy = slot.lock().unwrap();
    assert!(fleet.has_session("pixel-1"));
    assert_eq!(fleet.sessions()[0]["engine"], "Busy");
    assert!(!fleet.has_session("pixel-2"));
    drop(busy);
    assert!(!fleet.has_session("pixel-1"));
}

#[test]
fn keep_awake_needs_a_session_and_ends_with_it() {
    let fleet = Fleet::default();
    let slot = fleet.test_slot("pixel-1");
    let awake = |target: &str, on: bool| fleet.keep_awake(target, on);
    assert_eq!(awake("pixel-1", true), Err("pixel-1 has no session".into()));
    assert_eq!(awake("", true), Err("invalid target name".into()));
    assert_eq!(awake("a\nb", false), Err("invalid target name".into()));
    assert_eq!(
        awake(&"x".repeat(81), false),
        Err("invalid target name".into())
    );
    assert_eq!(awake("ghost", false), Ok(vec![]));
    // A busy slot is a session, as `sessions` lists it.
    let busy = slot.lock().unwrap();
    assert_eq!(awake("pixel-1", true), Ok(vec!["pixel-1".to_owned()]));
    assert_eq!(awake("pixel-1", true), Ok(vec!["pixel-1".to_owned()]));
    let row = fleet.sessions()[0].clone();
    assert_eq!(
        (&row["keep_awake"], &row["sleeping"], row.get("progress")),
        (&json!(true), &json!(false), None)
    );
    drop(busy);
    // The slot has no device, so the session and the flag are gone.
    assert_eq!(fleet.sessions(), json!([]));
    assert!(fleet.watch().awake.is_empty());
    // A call that leaves the target without a device ends the flag too.
    fleet.watch().awake.insert("pixel-1".into());
    assert!(fleet
        .call("tap", json!({"target": "pixel-1", "x": 1, "y": 1}))
        .is_err());
    assert!(fleet.watch().awake.is_empty());
    // The set is bounded.
    let slot = fleet.test_slot("pixel-1");
    let busy = slot.lock().unwrap();
    fleet
        .watch()
        .awake
        .extend((0..MAX_TARGETS).map(|i| format!("t{i}")));
    assert_eq!(
        awake("pixel-1", true),
        Err("too many devices are kept awake".into())
    );
    assert_eq!(awake("t0", false).unwrap().len(), MAX_TARGETS - 1);
    assert!(awake("pixel-1", true)
        .unwrap()
        .contains(&"pixel-1".to_owned()));
    drop(busy);
}

#[test]
fn idle_monitor_skips_kept_awake_targets_and_marks_its_pauses() {
    let fleet = Fleet::default();
    for target in ["a", "b"] {
        fleet.test_slot(target);
    }
    let held = fleet.test_slot("c");
    let busy = held.lock().unwrap();
    fleet.watch().awake.insert("a".into());
    let mut asked = Vec::new();
    sweep(
        &fleet.slots,
        &fleet.watch,
        IDLE,
        |name, _, _| {
            asked.push(name.to_owned());
            Ok(true)
        },
        |_| panic!("nothing is kept awake during the pause"),
    );
    // "a" is kept awake and "c" is busy.
    assert_eq!(asked, ["b"]);
    assert_eq!(fleet.watch().asleep, BTreeSet::from(["b".to_owned()]));
    // A pause that does not happen leaves no mark.
    fleet.watch().asleep.clear();
    sweep(
        &fleet.slots,
        &fleet.watch,
        IDLE,
        |_, _, _| Ok(false),
        |_| {},
    );
    assert!(fleet.watch().asleep.is_empty());
    drop(busy);
    // Sleeping needs both the monitor's mark and a paused device.
    fleet.watch().asleep.insert("b".into());
    let watch = fleet.watch();
    let row = |target: &str, paused: bool| {
        let mut row = json!({});
        watch.annotate(&mut row, target, paused);
        row
    };
    assert_eq!(
        row("b", true),
        json!({"keep_awake": false, "sleeping": true})
    );
    assert_eq!(
        row("b", false),
        json!({"keep_awake": false, "sleeping": false})
    );
    assert_eq!(
        row("a", true),
        json!({"keep_awake": true, "sleeping": false})
    );
    drop(watch);
    // The next call on the target resumes the device (here it fails, with
    // no device), so the monitor's mark ends.
    assert!(fleet
        .call("tap", json!({"target": "b", "x": 1, "y": 1}))
        .is_err());
    assert!(fleet.watch().asleep.is_empty());
    // Every flag ends when the fleet closes.
    fleet.watch().awake.insert("c".into());
    fleet.test_device("c", "adb:emulator-5554");
    fleet.close_all();
    assert!(fleet.watch().awake.is_empty());
    assert!(fleet.watch().devices.is_empty());
}

#[test]
fn a_device_stopped_during_a_monitor_pass_frees_its_name_at_once() {
    let fleet = Fleet::default();
    for name in ["a", "b"] {
        fleet.test_runner(name, android("emulator-5554", false, false));
    }
    let named = |name: &str| fleet.slots.lock().unwrap().contains_key(name);
    sweep(
        &fleet.slots,
        &fleet.watch,
        IDLE,
        |name, _, _| {
            assert_eq!(name, "a", "b has stopped");
            fleet.call("stop", json!({"target": "b"})).unwrap();
            assert!(!named("b"));
            Ok(false)
        },
        |_| {},
    );
    assert!(named("a"));
}

#[test]
fn a_call_that_wakes_a_device_shows_it_awake_meanwhile() {
    let fleet = Fleet::default();
    let slot = fleet.test_runner("a", android("emulator-5554", true, false));
    fleet.watch().asleep.insert("a".into());
    let row = || {
        let row = &fleet.sessions()[0];
        (row["engine"] == "Busy", row["sleeping"] == true)
    };
    assert_eq!(row(), (false, true));
    let mut runner = slot.lock().unwrap();
    assert_eq!(row(), (true, true));
    // This call fails before it resumes the device.
    fleet.waking("a", &mut runner, |_| assert_eq!(row(), (true, false)));
    assert_eq!(row(), (true, true));
    fleet.waking("a", &mut runner, |runner| runner.close().unwrap());
    assert_eq!(row(), (true, false));
}

#[test]
fn devices_are_named_the_same_for_every_target() {
    let wanted = |name: &str, args: Value| requested_devices(name, &args);
    let none: Vec<String> = vec![];
    let serial = json!({"serial": "emulator-5554"});
    assert_eq!(
        wanted("attach_android", serial.clone()),
        ["adb:emulator-5554"]
    );
    assert_eq!(wanted("tap", serial), none);
    assert_eq!(wanted("attach_android", json!({"serial": " "})), none);
    assert_eq!(wanted("attach_android", json!({"serial": 5554})), none);
    let long = "x".repeat(513);
    assert_eq!(wanted("attach_android", json!({"serial": long})), none);
    // QMP endpoints compare as socket addresses.
    for endpoint in [
        "tcp:[::1]:4444",
        "tcp:[0:0:0:0:0:0:0:1]:4444",
        " tcp:[::1]:4444",
    ] {
        assert_eq!(
            wanted("attach_vphone", json!({"endpoint": endpoint})),
            ["qmp:tcp:[::1]:4444"],
            "{endpoint}"
        );
    }
    let unix = json!({"endpoint": "unix:/run/vphone/qmp.sock"});
    assert_eq!(
        wanted("attach_vphone", unix),
        ["qmp:unix:/run/vphone/qmp.sock"]
    );
    // The guest channel is a device too. TCP specs compare as socket
    // addresses, as the vphoned client resolves them.
    let both = json!({"endpoint": "tcp:127.0.0.1:4444", "control": " tcp:127.0.0.1:05555"});
    assert_eq!(
        wanted("attach_vphone", both),
        ["qmp:tcp:127.0.0.1:4444", "vphoned:tcp:127.0.0.1:5555"]
    );
    let blank = json!({"endpoint": "tcp:127.0.0.1:4444", "control": " "});
    assert_eq!(wanted("attach_vphone", blank), ["qmp:tcp:127.0.0.1:4444"]);
    let bad = json!({"endpoint": "tcp:127.0.0.1:4444", "control": "nonsense"});
    assert_eq!(
        wanted("attach_vphone", bad),
        ["qmp:tcp:127.0.0.1:4444", "vphoned:nonsense"]
    );
    let udid = json!({"device": "iPhone 16", "udid": "00008110-001A2B3C"});
    assert_eq!(wanted("connect_ios", udid), ["udid:00008110-001a2b3c"]);
    assert_eq!(wanted("connect_ios", json!({"device": "iPhone"})), none);
    // What a start or attach leaves on a runner without an adb serial.
    let empty = Runner::default();
    let reply = |text: &str| Reply::Text(text.into());
    let booted = reply(r#"{"engine":"vphone","endpoint":"tcp:127.0.0.1:5000","control":"5001"}"#);
    assert_eq!(
        started_devices(&empty, &[], &booted),
        ["qmp:tcp:127.0.0.1:5000".to_owned(), vphoned_key("5001")]
    );
    let simulator = reply(r#"{"engine":"appium","udid":"ABC-1"}"#);
    assert_eq!(started_devices(&empty, &[], &simulator), ["udid:abc-1"]);
    let asked = ["qmp:tcp:127.0.0.1:1".to_owned()];
    assert_eq!(started_devices(&empty, &asked, &booted), asked);
    let isim = reply(r#"{"engine":"isim"}"#);
    assert_eq!(started_devices(&empty, &[], &isim), none);
    assert_eq!(started_devices(&empty, &[], &Reply::Image(vec![])), none);
    // An attached Android device is its serial.
    let android = Runner::test_android(crate::android::Android::test("emulator-5556", false, None));
    assert_eq!(
        started_devices(&android, &[], &booted),
        ["adb:emulator-5556"]
    );
}

#[test]
fn attach_refuses_a_device_that_another_target_drives() {
    let fleet = Fleet::default();
    // Kept, so that allocating a new slot does not prune these.
    let kept: Vec<_> = ["pixel-1", "ios", "iphone"]
        .map(|target| fleet.test_slot(target))
        .into();
    fleet.test_device("pixel-1", "adb:emulator-5554");
    fleet.test_device("ios", "qmp:tcp:[::1]:4444");
    fleet.test_device("iphone", "udid:abc-1");
    for (name, args, message) in [
        (
            "attach_android",
            json!({"target": "pixel-1b", "serial": "emulator-5554"}),
            "emulator-5554 is already attached as pixel-1. Use that target or stop it first",
        ),
        (
            "attach_vphone",
            json!({"target": "ios-2", "endpoint": "tcp:[0:0:0:0:0:0:0:1]:4444"}),
            "tcp:[::1]:4444 is already attached as ios. Use that target or stop it first",
        ),
        (
            "connect_ios",
            json!({"target": "iphone-2", "device": "iPhone", "udid": "ABC-1"}),
            "abc-1 is already attached as iphone. Use that target or stop it first",
        ),
    ] {
        let target = args["target"].as_str().unwrap().to_owned();
        assert_eq!(failure(fleet.call(name, args)), message, "{name}");
        // The refused attach leaves no slot and no claim.
        assert!(!fleet.slots.lock().unwrap().contains_key(&target), "{name}");
        assert!(fleet.devices(&target).is_empty(), "{name}");
    }
    // An attach that fails drops its claim. The arguments are invalid, so
    // nothing reaches adb.
    let bad = json!({"target": "pixel-2", "serial": "emulator-5556", "extra": 1});
    let error = failure(fleet.call("attach_android", bad));
    assert!(error.contains("invalid tool arguments"), "{error}");
    assert!(fleet.devices("pixel-2").is_empty());
    assert_eq!(fleet.devices("pixel-1"), ["adb:emulator-5554"]);
    // A call that leaves the target without a device ends its entry.
    assert!(fleet
        .call("tap", json!({"target": "pixel-1", "x": 1, "y": 1}))
        .is_err());
    assert!(fleet.devices("pixel-1").is_empty());
    // `sessions` drops entries of targets without a slot, and so does
    // allocating a slot, which prunes empty slots.
    fleet.test_device("gone", "adb:emulator-5560");
    fleet.sessions();
    assert!(fleet.devices("gone").is_empty());
    fleet.test_device("gone", "adb:emulator-5560");
    drop(kept);
    let error = failure(fleet.call("attach_android", json!({"target": "x", "extra": 1})));
    assert!(error.contains("invalid tool arguments"), "{error}");
    assert!(fleet.watch().devices.is_empty());
}

/// The error of a call that must fail.
fn failure(result: Result<Reply>) -> String {
    match result {
        Err(e) => format!("{e:#}"),
        Ok(_) => panic!("the call must fail"),
    }
}

/// A gate that records what it was asked and refuses `refused`.
fn refusing(refused: &'static [&'static str]) -> (Arc<super::Gate>, Arc<Mutex<Vec<String>>>) {
    let asked = Arc::new(Mutex::new(Vec::new()));
    let gate: Arc<super::Gate> = Arc::new({
        let asked = asked.clone();
        move |target: &str, paused: bool| {
            asked.lock().unwrap().push(format!("{target} {paused}"));
            if refused.contains(&target) {
                bail!("refused {target}");
            }
            Ok(Access::Act)
        }
    });
    (gate, asked)
}

#[test]
fn gates_run_once_the_call_holds_the_runner() {
    let fleet = Fleet::default();
    let slot = fleet.test_slot("pixel-1");
    let busy = slot.lock().unwrap();
    let (gate, asked) = refusing(&["pixel-1"]);
    let tap = json!({"target": "pixel-1", "x": 1, "y": 2});
    let waiting = std::thread::spawn({
        let (fleet, gate, tap) = (fleet.clone(), gate.clone(), tap.clone());
        move || gated(Some(gate), || fleet.call("tap", tap))
    });
    std::thread::sleep(Duration::from_millis(100));
    assert!(
        asked.lock().unwrap().is_empty(),
        "the gate waits for the runner"
    );
    drop(busy);
    assert_eq!(failure(waiting.join().unwrap()), "refused pixel-1");
    assert_eq!(*asked.lock().unwrap(), ["pixel-1 false"]);
    // The gate ends with `gated`, also on this thread.
    let unknown = "start or attach a device first";
    assert_eq!(failure(fleet.call("tap", tap.clone())), unknown);
    let (pass, _) = refusing(&[]);
    let inner = gated(Some(pass), || {
        let refused = gated(Some(gate.clone()), || fleet.call("tap", tap.clone()));
        assert_eq!(failure(refused), "refused pixel-1");
        fleet.call("tap", tap.clone())
    });
    assert_eq!(failure(inner), unknown);
    assert_eq!(asked.lock().unwrap().len(), 2);
    // Tools without a target never reach a gate.
    gated(Some(gate.clone()), || fleet.call("sessions", json!({}))).unwrap();
    assert_eq!(asked.lock().unwrap().len(), 2);
}

#[test]
fn gates_reach_every_target_of_a_matrix_or_pair() {
    let fleet = Fleet::default();
    for target in ["pixel-1", "pixel-2"] {
        fleet.test_slot(target);
    }
    let (gate, asked) = refusing(&["pixel-2", "android", "ios"]);
    let args = json!({"targets": ["pixel-1", "pixel-2"], "steps": [
        {"name": "tap", "arguments": {"x": 1, "y": 2}}
    ]});
    let Ok(Reply::Text(text)) = gated(Some(gate.clone()), || fleet.call("run_matrix", args)) else {
        panic!("run_matrix must reply with text");
    };
    let reply: Value = serde_json::from_str(&text).unwrap();
    assert_eq!(reply["ok"], false);
    // pixel-1 ran and failed without a device. pixel-2 never ran.
    assert_eq!(reply["results"][0]["failed_step"], 1);
    assert_eq!(
        reply["results"][1],
        json!({"target": "pixel-2", "ok": false, "completed": 0, "blocked": true,
               "error": "refused pixel-2"})
    );
    let status = fleet.matrix_status();
    assert_eq!(status["targets"]["pixel-1"]["state"], "failed");
    assert!(status["targets"].get("pixel-2").is_none());
    // A refused pair starts nothing and leaves no slot.
    let pair = json!({"android_target": "android", "ios_target": "ios"});
    let Ok(Reply::Text(text)) = gated(Some(gate), || fleet.call("start_pair", pair)) else {
        panic!("start_pair must reply with text");
    };
    let reply: Value = serde_json::from_str(&text).unwrap();
    assert_eq!(
        reply,
        json!({"ok": false, "results": [
            {"target": "android", "ok": false, "error": "refused android"},
            {"target": "ios", "ok": false, "error": "refused ios"}
        ]})
    );
    let mut asked = asked.lock().unwrap().clone();
    asked.sort();
    assert_eq!(
        asked,
        [
            "android false",
            "ios false",
            "pixel-1 false",
            "pixel-2 false"
        ]
    );
    let slots = fleet.slots.lock().unwrap();
    assert!(!slots.contains_key("android") && !slots.contains_key("ios"));
}

/// See `Fleet::test_android`.
fn android(serial: &str, paused: bool, started: bool) -> Runner {
    Fleet::test_android(serial, paused, started)
}

#[test]
fn an_android_start_reserves_the_emulator_it_launched_by_its_port() {
    let fleet = Fleet::default();
    let slot = fleet.test_slot("b");
    let booting = slot.lock().unwrap();
    // `Android::start` takes its serial from this as soon as the emulator
    // reports its console port.
    let serial = reserving(&fleet, "b", || crate::android::reserve_emulator(5556)).unwrap();
    assert_eq!(serial, "emulator-5556");
    assert_eq!(fleet.devices("b"), ["adb:emulator-5556"]);
    // An attach of that emulator under another name, during the boot.
    let attach = json!({"target": "a", "serial": "emulator-5556"});
    assert_eq!(
        failure(fleet.call("attach_android", attach)),
        "emulator-5556 is already attached as b. Use that target or stop it first"
    );
    // Another start whose emulator reports the same port stops it again.
    let error = reserving(&fleet, "c", || crate::android::reserve_emulator(5556));
    assert_eq!(
        format!("{:#}", error.unwrap_err()),
        "emulator-5556 is already attached as b. Use that target or stop it first"
    );
    assert!(fleet.devices("c").is_empty());
    // Outside a start, as for the CLI, the serial is all it gives.
    assert_eq!(
        crate::android::reserve_emulator(5558).unwrap(),
        "emulator-5558"
    );
    assert!(fleet.devices("main").is_empty());
    drop(booting);
}

#[test]
fn a_start_takes_the_port_of_an_emulator_that_exited() {
    let fleet = Fleet::default();
    // pixel-1 started an emulator on console port 5554, which then exited.
    fleet.test_runner("pixel-1", android("emulator-5554", false, true));
    fleet.test_device("pixel-1", "adb:emulator-5554");
    assert!(fleet.has_session("pixel-1"));
    // The next emulator takes the free port 5554. pixel-2's start reserves
    // it, which ends pixel-1's dead session instead of failing.
    let slot = fleet.test_slot("pixel-2");
    let booting = slot.lock().unwrap();
    let serial = reserving(&fleet, "pixel-2", || crate::android::reserve_emulator(5554));
    assert_eq!(serial.unwrap(), "emulator-5554");
    assert_eq!(fleet.devices("pixel-2"), ["adb:emulator-5554"]);
    assert!(!fleet.has_session("pixel-1"));
    assert!(!fleet.slots.lock().unwrap().contains_key("pixel-1"));
    assert!(fleet.devices("pixel-1").is_empty());
    assert_eq!(fleet.session_id("pixel-1"), None);
    assert!(fleet
        .sessions()
        .as_array()
        .unwrap()
        .iter()
        .all(|r| r["target"] != "pixel-1"));
    // Studio reads it once, for its feed.
    assert_eq!(fleet.take_ended(), ["pixel-1"]);
    assert!(fleet.take_ended().is_empty());
    drop(booting);
    // An attach takes a dead session's device the same way.
    fleet.test_runner("pixel-3", android("emulator-5560", false, true));
    fleet.test_device("pixel-3", "adb:emulator-5560");
    fleet.claim("usb-1", &["adb:emulator-5560".into()]).unwrap();
    assert_eq!(fleet.take_ended(), ["pixel-3"]);
    // A live device keeps its claim: an attached one, whose emulator this
    // runner never owned, and a busy runner, which is never waited for.
    fleet.test_runner("usb", android("R5CT1234", false, false));
    fleet.test_device("usb", "adb:R5CT1234");
    let busy = fleet.test_slot("busy");
    let held = busy.lock().unwrap();
    fleet.test_device("busy", "adb:emulator-5562");
    for (device, owner) in [("adb:R5CT1234", "usb"), ("adb:emulator-5562", "busy")] {
        let error = reserving(&fleet, "pixel-4", || reserve(device)).unwrap_err();
        let message = format!("is already attached as {owner}. Use that target or stop it first");
        assert!(error.to_string().ends_with(&message), "{error}");
    }
    assert!(fleet.has_session("usb") && fleet.has_session("busy"));
    assert!(fleet.take_ended().is_empty());
    drop(held);
}

#[test]
fn a_start_reserves_its_device_before_it_boots() {
    let fleet = Fleet::default();
    let slot = fleet.test_slot("b");
    // b's start holds its runner while the emulator boots. adb already
    // lists the emulator as a device.
    let booting = slot.lock().unwrap();
    reserving(&fleet, "b", || reserve("adb:emulator-5556")).unwrap();
    assert!(fleet.has_session("b"));
    assert_eq!(fleet.devices("b"), ["adb:emulator-5556"]);
    // Another target cannot attach it. The refusal comes before adb.
    let attach = json!({"target": "a", "serial": "emulator-5556"});
    assert_eq!(
        failure(fleet.call("attach_android", attach)),
        "emulator-5556 is already attached as b. Use that target or stop it first"
    );
    assert!(fleet.devices("a").is_empty());
    // Nor can another start reserve it.
    let error = reserving(&fleet, "c", || reserve("adb:emulator-5556")).unwrap_err();
    assert!(
        error.to_string().contains("already attached as b"),
        "{error}"
    );
    // Outside a start, as for the CLI, reserving does nothing.
    reserve("adb:emulator-5558").unwrap();
    assert!(fleet.devices("main").is_empty());
    // A start that fails leaves the target without a device, which drops
    // the reservation.
    drop(booting);
    assert!(fleet
        .call("tap", json!({"target": "b", "x": 1, "y": 1}))
        .is_err());
    assert!(fleet.devices("b").is_empty());
    assert!(fleet.watch().devices.is_empty());
}

/// A QMP server for one `attach_vphone`. It runs `during` with its
/// endpoint while the attach is under way.
fn fake_qmp(during: impl FnOnce(&str) + Send + 'static) -> (String, std::thread::JoinHandle<()>) {
    use std::io::{BufRead, Write};
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let endpoint = format!("tcp:{}", listener.local_addr().unwrap());
    let server = std::thread::spawn({
        let endpoint = endpoint.clone();
        move || {
            let (socket, _) = listener.accept().unwrap();
            socket
                .set_read_timeout(Some(Duration::from_secs(10)))
                .unwrap();
            let mut socket = std::io::BufReader::new(socket);
            writeln!(socket.get_mut(), "{}", json!({"QMP": {}})).unwrap();
            let mut during = Some(during);
            for name in ["qmp_capabilities", "query-status", "screendump"] {
                let mut line = String::new();
                socket.read_line(&mut line).unwrap();
                let packet: Value = serde_json::from_str(&line).unwrap();
                assert_eq!(packet["execute"], name);
                if name == "screendump" {
                    let path = packet["arguments"]["filename"].as_str().unwrap();
                    std::fs::write(path, b"P6\n2 1\n255\n123456").unwrap();
                    (during.take().unwrap())(&endpoint);
                }
                let reply = json!({"return": {"status": "running"}});
                writeln!(socket.get_mut(), "{reply}").unwrap();
            }
        }
    });
    (endpoint, server)
}

#[test]
fn a_start_whose_device_has_another_owner_is_rolled_back() {
    let fleet = Fleet::default();
    // An attach registers its device once it succeeds.
    let (endpoint, server) = fake_qmp(|_| {});
    let attach = json!({"target": "vp-1", "endpoint": endpoint});
    fleet.call("attach_vphone", attach).unwrap();
    server.join().unwrap();
    assert_eq!(fleet.devices("vp-1"), [format!("qmp:{endpoint}")]);
    assert!(fleet.session_id("vp-1").is_some());
    // A path without an early claim: while the call runs, another target
    // comes to drive the same VM. The new session is detached again and
    // leaves no slot, claim or session number.
    let kept = fleet.test_slot("a");
    let (endpoint, server) = fake_qmp({
        let fleet = fleet.clone();
        move |endpoint| fleet.test_device("a", &format!("qmp:{endpoint}"))
    });
    let attach = json!({"target": "vp-2", "endpoint": endpoint});
    let error = failure(fleet.call("attach_vphone", attach));
    server.join().unwrap();
    assert_eq!(
        error,
        format!("{endpoint} is already attached as a. Use that target or stop it first")
    );
    assert!(!fleet.has_session("vp-2"));
    assert!(!fleet.slots.lock().unwrap().contains_key("vp-2"));
    assert!(fleet.devices("vp-2").is_empty());
    assert!(fleet.session_id("vp-2").is_none());
    assert_eq!(fleet.devices("a"), [format!("qmp:{endpoint}")]);
    drop(kept);
}

#[test]
fn a_vphone_guest_channel_belongs_to_one_target() {
    let fleet = Fleet::default();
    let kept = fleet.test_slot("vp-a");
    fleet.test_device("vp-a", "qmp:tcp:127.0.0.1:4444");
    fleet.test_device("vp-a", &vphoned_key("tcp:127.0.0.1:5555"));
    // Another QMP endpoint with vp-a's guest channel would install, launch
    // and type on vp-a's guest. The refusal comes before QMP.
    let attach = json!({"target": "vp-b", "endpoint": "tcp:127.0.0.1:4446",
                        "control": "tcp:127.0.0.1:5555"});
    assert_eq!(
        failure(fleet.call("attach_vphone", attach)),
        "tcp:127.0.0.1:5555 is already attached as vp-a. Use that target or stop it first"
    );
    // Nothing of the refused attach is reserved, its endpoint included.
    assert!(fleet.devices("vp-b").is_empty());
    assert!(!fleet.slots.lock().unwrap().contains_key("vp-b"));
    // A claim takes every key or none.
    let both = [
        "qmp:tcp:127.0.0.1:4446".to_owned(),
        vphoned_key("tcp:127.0.0.1:5555"),
    ];
    assert!(fleet.claim("vp-b", &both).is_err());
    assert!(fleet.devices("vp-b").is_empty());
    let free = [
        "qmp:tcp:127.0.0.1:4446".to_owned(),
        vphoned_key("tcp:127.0.0.1:5557"),
    ];
    fleet.claim("vp-b", &free).unwrap();
    assert_eq!(fleet.devices("vp-b"), free);
    drop(kept);
}

#[test]
fn discovery_retires_exited_emulators_once_and_keeps_busy_or_attached_devices() -> Result<()> {
    let fleet = Fleet::default();
    let slot = fleet.test_runner("pixel-1", android("emulator-5554", false, true));
    fleet.test_device("pixel-1", "adb:emulator-5554");
    fleet.test_runner("external", android("emulator-5556", false, false));
    fleet.test_device("external", "adb:emulator-5556");
    let id = fleet.session_id("pixel-1").unwrap();
    let held = slot.lock().unwrap();
    assert_eq!(fleet.sessions()[1]["engine"], "Busy");
    assert!(fleet.take_ended().is_empty());
    drop(held);
    drop(slot);

    // A device group owns its cleanup until it releases the target.
    fleet.watch().farm.insert("pixel-1".into());
    assert_eq!(fleet.sessions()[1]["farm_reserved"], true);
    fleet.watch().farm.clear();
    let Reply::Text(text) = fleet.call("sessions", json!({}))? else {
        panic!("expected metadata")
    };
    let rows: Vec<Value> = serde_json::from_str(&text)?;
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0]["target"], "external");
    assert_eq!(rows[0]["attached"], true);
    assert_eq!(fleet.take_ended(), ["pixel-1"]);
    assert!(!fleet.slots.lock().unwrap().contains_key("pixel-1"));
    assert!(fleet.devices("pixel-1").is_empty());
    assert_eq!(fleet.session_id("pixel-1"), None);
    let stale = fleet
        .call("sessions", json!({"measure":{"pixel-1":id}}))
        .err()
        .unwrap();
    assert_eq!(crate::tool_error::code(&stale), Some("SESSION_CHANGED"));
    fleet.test_reserve("new", "adb:emulator-5554")?;
    assert!(fleet.test_reserve("new", "adb:emulator-5556").is_err());
    assert!(fleet.take_ended().is_empty());
    Ok(())
}

#[test]
fn sessions_tell_attached_android_devices_from_started_ones() {
    let fleet = Fleet::default();
    fleet.test_runner("usb", android("R5CT1234", false, false));
    fleet.test_runner("pixel-1", android("emulator-5554", false, true));
    let rows = fleet.sessions();
    let row = |target: &str| {
        let rows = rows.as_array().unwrap();
        rows.iter().find(|r| r["target"] == target).unwrap().clone()
    };
    assert_eq!(
        (&row("usb")["engine"], &row("usb")["attached"]),
        (&json!("Android"), &json!(true))
    );
    assert_eq!(row("pixel-1")["engine"], "Android");
    assert!(row("pixel-1").get("attached").is_none());
    // A busy row has no field either.
    let busy = fleet.test_slot("busy");
    let lock = busy.lock().unwrap();
    let rows = fleet.sessions();
    let busy_row = rows
        .as_array()
        .unwrap()
        .iter()
        .find(|r| r["target"] == "busy");
    assert!(busy_row.unwrap().get("attached").is_none());
    drop(lock);
}

#[test]
fn performance_is_opt_in_pinned_and_excludes_other_sessions() -> Result<()> {
    let fleet = Fleet::default();
    let first = fleet.test_runner("A λ", android("R5CT1234", false, false));
    fleet.test_runner("B", android("R5CT8888", false, false));
    let session = fleet.session_id("A λ").unwrap();
    let request = json!({"measure":{"A λ":session}});
    let held = first.lock().unwrap();
    assert!(fleet.sessions()[0].get("performance").is_none());
    let Reply::Text(text) = fleet.call("sessions", request.clone())? else {
        panic!("expected metadata")
    };
    let rows: Value = serde_json::from_str(&text)?;
    assert_eq!(rows[0]["engine"], "Busy");
    assert_eq!(rows[0]["performance"]["state"], "unavailable");
    assert!(rows[1].get("performance").is_none());
    drop(held);
    fleet.test_runner("A λ", android("R5CT0000", false, false));
    let stale = fleet.call("sessions", request).err().unwrap();
    assert_eq!(crate::tool_error::code(&stale), Some("SESSION_CHANGED"));
    for invalid in [
        json!({}),
        json!({"B":0}),
        json!({"unknown":1}),
        json!({"B":"1"}),
    ] {
        assert!(fleet.call("sessions", json!({"measure":invalid})).is_err());
    }
    Ok(())
}

#[test]
fn session_capabilities_are_optional_and_do_not_probe_devices() {
    let fleet = Fleet::default();
    let emulator = fleet.test_runner("a", android("emulator-5554", true, false));
    fleet.test_runner("b", android("R5CT1234", false, false));
    assert!(fleet.sessions()[0].get("capabilities").is_none());
    let list = || {
        let Ok(Reply::Text(text)) = fleet.call("sessions", json!({"capabilities":true})) else {
            panic!("expected session metadata")
        };
        serde_json::from_str::<Value>(&text).unwrap()
    };
    let rows = list();
    for (i, is_emulator) in [(0, true), (1, false)] {
        let caps = &rows[i]["capabilities"];
        assert_eq!(caps["available"], true);
        assert_eq!(caps["android_action"]["emulator"], is_emulator);
        assert_eq!(caps["android_action"]["discover"]["action"], "list");
        let names = caps["tools"].as_array().unwrap();
        assert_eq!(names.contains(&json!("pause_device")), is_emulator);
        assert!(!names.contains(&json!("x86sim_action")));
        assert!(names.contains(&json!("snapshot")));
    }
    let locked = emulator.lock().unwrap();
    assert!(locked.is_paused());
    let busy = list();
    assert_eq!(busy[0]["session"], rows[0]["session"]);
    assert_eq!(busy[0]["capabilities"]["available"], false);
    assert_eq!(busy[0]["capabilities"]["tools"], json!([]));
    drop(locked);
    for args in [
        json!({"capabilities":1}),
        json!({"unsupported":true}),
        json!([true]),
    ] {
        let err = fleet.call("sessions", args).err().unwrap();
        assert_eq!(tool_error::code(&err), Some("INVALID_ARGUMENT"));
    }
}

#[test]
fn engine_capabilities_do_not_promise_tools_without_a_guest_channel() {
    let catalog = catalog();
    for (engine, guest) in [
        ("vphone", false),
        ("vphone", true),
        ("x86Sim", false),
        ("Android", false),
        ("Appium", false),
        ("isim", false),
    ] {
        let caps = Capabilities::new(engine, None, guest).describe();
        let tools = caps["tools"].as_array().unwrap();
        for name in tools {
            let tool = catalog
                .as_array()
                .unwrap()
                .iter()
                .find(|t| t["name"] == *name)
                .unwrap();
            assert_eq!(
                tool["inputSchema"]["properties"]["session"]["minimum"], 1,
                "{name}"
            );
        }
        assert_eq!(tools.contains(&json!("vphone_apps")), guest);
        assert_eq!(
            tools.contains(&json!("snapshot")),
            engine != "vphone" || guest
        );
        assert_eq!(
            tools.contains(&json!("source")),
            matches!(engine, "Android" | "Appium")
        );
        assert_eq!(tools.contains(&json!("x86sim_action")), engine == "x86Sim");
    }
    let props = |name| {
        &catalog
            .as_array()
            .unwrap()
            .iter()
            .find(|t| t["name"] == name)
            .unwrap()["inputSchema"]["properties"]
    };
    assert_eq!(props("sessions")["capabilities"]["type"], "boolean");
    assert!(props("run_matrix").get("sessions").is_some());
    assert_eq!(props("run_matrix")["preflight"]["type"], "boolean");
    for name in [
        "devices",
        "sessions",
        "start_android",
        "attach_android",
        "start_pair",
        "run_matrix",
    ] {
        assert!(props(name).get("session").is_none());
    }
}

#[test]
fn a_stale_session_cannot_resume_inspect_or_stop_the_replacement() {
    let fleet = Fleet::default();
    fleet.test_runner("main", android("R5CT1234", false, false));
    let old = fleet.session_id("main").unwrap();
    fleet.call("stop", json!({"session": old})).unwrap();
    let error = fleet.call("stop", json!({"session": old})).err().unwrap();
    assert_eq!(tool_error::code(&error), Some("NO_SESSION"));
    let slot = fleet.test_runner("main", android("emulator-5554", true, false));
    let current = fleet.session_id("main").unwrap();
    let guard = |_: &str, _: bool| -> Result<Access> {
        panic!("the call reached the gate before checking its session")
    };
    for name in ["stop", "tap", "snapshot", "android_action", "resume_device"] {
        let e = fleet
            .dispatch(name, json!({"session": old}), Some(&guard))
            .err()
            .unwrap();
        assert_eq!(tool_error::code(&e), Some("SESSION_CHANGED"));
    }
    for id in [json!(null), json!("1"), json!(-1), json!(0), json!(1.5)] {
        let e = fleet
            .dispatch("stop", json!({"session": id}), Some(&guard))
            .err()
            .unwrap();
        assert_eq!(tool_error::code(&e), Some("INVALID_ARGUMENT"));
    }
    assert!(slot.lock().unwrap().is_paused());
    assert_eq!(fleet.session_id("main"), Some(current));
    fleet.call("stop", json!({"session": current})).unwrap();
    assert!(!fleet.has_session("main"));
}

#[test]
fn a_queued_call_checks_the_session_after_acquiring_the_target_lock() {
    let fleet = Fleet::default();
    let slot = fleet.test_runner("main", android("USB1", false, false));
    let id = fleet.session_id("main").unwrap();
    let mut current = slot.lock().unwrap();
    let waiting = std::thread::spawn({
        let fleet = fleet.clone();
        move || fleet.call("stop", json!({"session":id}))
    });
    // The worker has obtained the same slot and is blocked on its runner.
    let deadline = Instant::now() + Duration::from_secs(5);
    while Arc::strong_count(&slot) < 3 && Instant::now() < deadline {
        std::thread::yield_now();
    }
    assert_eq!(Arc::strong_count(&slot), 3);
    *current = android("USB2", false, false);
    fleet.watch().begin_session("main");
    drop(current);
    let e = waiting.join().unwrap().err().unwrap();
    assert_eq!(tool_error::code(&e), Some("SESSION_CHANGED"));
    assert_eq!(fleet.sessions()[0]["serial"], "USB2");
}

#[test]
fn matrix_preflight_checks_every_target_before_the_first_step() {
    let fleet = Fleet::default();
    fleet.test_runner("a", android("emulator-5554", true, false));
    fleet.test_runner("b", android("USB2", false, false));
    let reject = |step: Value, sessions: Value| {
        let args = json!({
            "targets":["a","b"], "preflight":true, "sessions":sessions,
            "steps":[{"name":"tap_and_observe", "arguments":{"label":"Next"}, "only":["a"]},step]
        });
        let e = fleet
            .dispatch(
                "run_matrix",
                args,
                Some(&|_, _| panic!("matrix preflight must finish before the first gate")),
            )
            .err()
            .unwrap();
        assert_eq!(fleet.matrix_status()["targets"], json!({}));
        assert_eq!(fleet.sessions()[0]["paused"], true);
        e
    };
    for (tool, args) in [
        ("tap", json!({"x":1})),
        (
            "swipe",
            json!({"x":0,"y":0,"to_x":2,"to_y":3,"duration_ms":19}),
        ),
        ("type_text", json!({"text":"東京"})),
        ("press_key", json!({"key":"lock"})),
    ] {
        let e = reject(
            json!({"name":tool, "arguments":args, "only":["b"]}),
            json!({}),
        );
        assert_eq!(tool_error::code(&e), Some("INVALID_ARGUMENT"));
        assert!(e.to_string().contains("step 2"), "{e}");
    }
    let err = reject(
        json!({"name":"tap", "arguments":{"x":1,"y":1}}),
        json!({"b":9999}),
    );
    assert_eq!(tool_error::code(&err), Some("SESSION_CHANGED"));
}

#[test]
fn a_session_number_changes_when_the_target_gets_a_new_device() {
    let fleet = Fleet::default();
    assert_eq!(fleet.session_id("pixel-1"), None);
    fleet.test_runner("pixel-1", android("emulator-5554", false, false));
    let first = fleet.session_id("pixel-1").unwrap();
    // Calls on the same device keep the number.
    assert!(fleet
        .call("pause_vphone", json!({"target": "pixel-1"}))
        .is_err());
    assert_eq!(fleet.session_id("pixel-1"), Some(first));
    fleet.call("stop", json!({"target": "pixel-1"})).unwrap();
    assert_eq!(fleet.session_id("pixel-1"), None);
    fleet.test_runner("pixel-1", android("emulator-5554", false, false));
    assert!(fleet.session_id("pixel-1").unwrap() > first);
    fleet.close_all();
    assert_eq!(fleet.session_id("pixel-1"), None);
}

#[test]
fn keep_awake_during_an_idle_pause_wins() {
    let fleet = Fleet::default();
    fleet.test_runner("b", android("emulator-5556", false, false));
    let mut woke = 0;
    sweep(
        &fleet.slots,
        &fleet.watch,
        IDLE,
        |name, _, _| {
            // The person turns Keep awake on while the pause is under way.
            assert_eq!(fleet.keep_awake(name, true), Ok(vec!["b".to_owned()]));
            Ok(true)
        },
        |_| woke += 1,
    );
    assert_eq!(woke, 1, "the pause is undone");
    assert!(fleet.watch().asleep.is_empty());
    assert!(fleet.watch().awake.contains("b"));
    // A flag set before the monitor holds the runner prevents the pause.
    sweep(
        &fleet.slots,
        &fleet.watch,
        IDLE,
        |_, _, _| panic!("kept awake"),
        |_| panic!("nothing to undo"),
    );
}

/// Lets the session of `target` stand for one with the x86Sim device `phone`.
fn as_phone(fleet: &Fleet, target: &str, phone: &str) {
    fleet.test_device(target, &phone_key(phone));
}

#[test]
fn a_phone_in_use_elsewhere_stays_awake_and_its_idle_time_starts_again() {
    let fleet = Fleet::default();
    fleet.test_runner("b", android("emulator-5556", false, false));
    as_phone(&fleet, "b", "qa λ");
    let asked = |limit: Duration| {
        let mut asked = 0;
        let ask = |_: &str, _: &mut Runner, _| {
            asked += 1;
            Ok(false)
        };
        sweep(&fleet.slots, &fleet.watch, Some(limit), ask, |_| {});
        asked
    };
    let soon = Duration::from_nanos(1);
    assert!(fleet.use_phone(Some("b")).is_none(), "a device name");
    assert_eq!(asked(soon), 1);
    // Two tools can run at once. The idle time starts after the last one.
    // Like x86Sim, each finds the device without regard to case.
    let first = fleet.use_phone(Some("qa λ")).unwrap();
    let second = fleet.use_phone(Some("QA λ")).unwrap();
    drop(first);
    assert_eq!(asked(soon), 0);
    drop(second);
    assert_eq!((asked(IDLE.unwrap()), asked(soon)), (0, 1));
    // A use that outlives its session leaves the next one alone.
    let old = fleet.use_phone(Some("qa λ")).unwrap();
    fleet.test_runner("b", android("emulator-5556", false, false));
    as_phone(&fleet, "b", "qa λ");
    let new = fleet.use_phone(Some("qa λ")).unwrap();
    drop(old);
    assert_eq!(asked(soon), 0);
    drop(new);
    assert_eq!(asked(soon), 1);
}

#[test]
fn a_tool_finds_its_phone_during_the_boot_and_without_a_name() {
    let fleet = Fleet::default();
    fleet.test_runner("pixel", android("emulator-5554", false, false));
    fleet.test_device("pixel", "adb:emulator-5554");
    let used = |phone| fleet.use_phone(phone).map(|used| used.target.clone());
    assert_eq!(used(None), None);
    let slot = fleet.test_slot("a");
    fleet.watch().begin_session("a");
    fleet.test_reserve("a", &phone_key("QA")).unwrap();
    let booting = slot.lock().unwrap();
    for phone in [Some("qa"), None] {
        assert_eq!(used(phone).as_deref(), Some("a"));
    }
    drop(booting);
    // Another target cannot start the same device.
    let error = fleet.test_reserve("b", &phone_key("qa")).unwrap_err();
    assert!(error.to_string().contains("already attached as a"));
    // x86Sim cannot choose between two devices either.
    fleet.test_runner("b", android("emulator-5556", false, false));
    as_phone(&fleet, "b", "other");
    assert_eq!((used(None), used(Some("other"))), (None, Some("b".into())));
}

#[test]
fn a_use_that_begins_during_an_idle_pause_undoes_it() {
    let fleet = Fleet::default();
    fleet.test_runner("b", android("emulator-5556", false, false));
    as_phone(&fleet, "b", "qa");
    let (mut in_use, mut woke) = (None, 0);
    sweep(
        &fleet.slots,
        &fleet.watch,
        IDLE,
        |_, _, _| {
            // The monitor holds the device, so this neither waits nor wakes.
            in_use = fleet.use_phone(Some("qa"));
            Ok(true)
        },
        |_| woke += 1,
    );
    assert!(in_use.is_some());
    assert_eq!(woke, 1, "the pause is undone");
    assert!(fleet.watch().asleep.is_empty());
}

#[test]
fn a_use_wakes_a_sleeping_phone_but_not_one_paused_on_purpose() {
    let fleet = Fleet::default();
    let slot = fleet.test_runner("b", android("emulator-5556", false, false));
    as_phone(&fleet, "b", "qa");
    fleet.watch().asleep.insert("b".into());
    // Studio reads the last screen of a sleeping device for a moment.
    let reading = slot.lock().unwrap();
    std::thread::scope(|scope| {
        let using = scope.spawn(|| fleet.use_phone(Some("qa")).is_some());
        while fleet.watch().sessions["b"].uses == 0 {
            std::thread::sleep(Duration::from_millis(1));
        }
        assert!(fleet.watch().asleep.contains("b"));
        drop(reading);
        assert!(using.join().unwrap());
    });
    assert!(fleet.watch().asleep.is_empty());
    // Resuming this device fails, because it does not exist. x86Sim can tell
    // the reason, so the use goes on.
    fleet.test_runner("b", android("emulator-5556", true, false));
    as_phone(&fleet, "b", "qa");
    assert!(fleet.use_phone(Some("qa")).is_some());
    fleet.watch().asleep.insert("b".into());
    assert!(fleet.use_phone(Some("qa")).is_some());
    let watch = fleet.watch();
    assert!(watch.asleep.contains("b") && watch.sessions["b"].uses == 0);
}

#[test]
fn a_second_shutdown_waits_for_the_first() {
    let fleet = Fleet::default();
    let slot = fleet.test_runner("a", android("emulator-5554", false, false));
    let closed = std::sync::atomic::AtomicUsize::new(0);
    let close = || {
        fleet.close_all();
        closed.fetch_add(1, Ordering::SeqCst);
    };
    // The first one has to wait for the device of this session.
    let busy = slot.lock().unwrap();
    std::thread::scope(|scope| {
        scope.spawn(close);
        while !fleet.slots.lock().unwrap().is_empty() {
            std::thread::sleep(Duration::from_millis(1));
        }
        scope.spawn(close);
        std::thread::sleep(Duration::from_millis(50));
        assert_eq!(closed.load(Ordering::SeqCst), 0);
        drop(busy);
    });
    assert_eq!(closed.load(Ordering::SeqCst), 2);
}

#[test]
fn a_group_delay_replaces_the_default_and_covers_members_that_wait_for_the_rest() {
    let fleet = Fleet::default();
    let own = Duration::from_secs(5);
    for name in ["kept", "own", "plain", "ready", "reserved"] {
        fleet.test_runner(name, android("emulator-5554", false, false));
        if matches!(name, "kept" | "own" | "ready") {
            fleet.watch().sessions.get_mut(name).unwrap().idle_pause = Some(own);
        }
    }
    {
        let mut watch = fleet.watch();
        watch.awake.insert("kept".into());
        watch
            .farm
            .extend(["ready".to_owned(), "reserved".to_owned()]);
    }
    let asked = |default: Option<Duration>| {
        let mut asked = Vec::new();
        let ask = |name: &str, _: &mut Runner, limit: Duration| {
            asked.push((name.to_owned(), limit));
            Ok(false)
        };
        sweep(&fleet.slots, &fleet.watch, default, ask, |_| {});
        asked
    };
    let limit = |name: &str, limit: Duration| (name.to_owned(), limit);
    assert_eq!(
        asked(IDLE),
        [
            limit("own", own),
            limit("plain", IDLE.unwrap()),
            limit("ready", own)
        ]
    );
    // MOBILE_IDLE_PAUSE_SECS=0 leaves only the delays a group asked for.
    assert_eq!(asked(None), [limit("own", own), limit("ready", own)]);
    // The delay belongs to one session, not to the name.
    fleet.watch().begin_session("own");
    assert_eq!(asked(None), [limit("ready", own)]);
}

#[test]
fn a_refused_group_pause_says_why_until_it_works() {
    let fleet = Fleet::default();
    for name in ["group", "single"] {
        fleet.test_runner(name, android("emulator-5554", false, false));
    }
    fleet.watch().sessions.get_mut("group").unwrap().idle_pause = Some(Duration::from_secs(5));
    let pass = |outcome: fn() -> Result<bool>| {
        sweep(
            &fleet.slots,
            &fleet.watch,
            IDLE,
            |_, _, _| outcome(),
            |_| {},
        );
        fleet.sessions()
    };
    let rows = pass(|| bail!("no own scope λ {}", "x".repeat(400)));
    let why = rows[0]["idle_pause_error"].as_str().unwrap();
    assert!(why.starts_with("no own scope λ x") && why.chars().count() == 300);
    assert_eq!(rows[0]["idle_pause_secs"], 5);
    assert_eq!(rows[0]["sleeping"], false);
    // A default delay nobody asked for stays quiet.
    assert_eq!(rows[1].get("idle_pause_error"), None);
    assert_eq!(rows[1].get("idle_pause_secs"), None);
    assert!(fleet.watch().asleep.is_empty());
    // Waiting for another idle window keeps the reason.
    assert_eq!(pass(|| Ok(false))[0]["idle_pause_error"], why);
    let rows = pass(|| Ok(true));
    assert_eq!(rows[0].get("idle_pause_error"), None);
    assert!(fleet.watch().asleep.contains("group"));
}

#[test]
fn a_new_session_starts_without_flags() {
    let fleet = Fleet::default();
    {
        let mut watch = fleet.watch();
        watch.awake.insert("b".into());
        watch.asleep.insert("b".into());
    }
    // The gate runs once the start holds the runner, before the device
    // is touched. The refusal keeps adb out of the test.
    let gate: Arc<super::Gate> = Arc::new({
        let fleet = fleet.clone();
        move |target: &str, _| {
            let watch = fleet.watch();
            assert!(!watch.awake.contains(target) && !watch.asleep.contains(target));
            assert!(watch.sessions.contains_key(target));
            bail!("refused {target}")
        }
    });
    let attach = json!({"target": "b", "serial": "emulator-5556"});
    let result = gated(Some(gate), || fleet.call("attach_android", attach));
    assert_eq!(failure(result), "refused b");
    let watch = fleet.watch();
    assert!(watch.awake.is_empty() && watch.asleep.is_empty() && watch.sessions.is_empty());
}

#[test]
fn a_failed_explicit_pause_keeps_sleeping() {
    let fleet = Fleet::default();
    fleet.test_runner("pixel-1", android("emulator-5554", true, false));
    fleet.watch().asleep.insert("pixel-1".into());
    let sleeping = || fleet.sessions()[0]["sleeping"].clone();
    assert_eq!(sleeping(), json!(true));
    let pause = |name: &str| fleet.call(name, json!({"target": "pixel-1"}));
    assert_eq!(
        failure(pause("pause_vphone")),
        "pause_vphone requires a vphone target"
    );
    assert_eq!(sleeping(), json!(true));
    // A pause that succeeds turns the idle pause into a pause on purpose.
    pause("pause_device").unwrap();
    let row = fleet.sessions()[0].clone();
    assert_eq!(
        (&row["paused"], &row["sleeping"]),
        (&json!(true), &json!(false))
    );
}
