use super::*;
use crate::fleet::Fleet;

fn args(count: usize) -> Value {
    let names = (0..count)
        .map(|i| format!("worker-{i}"))
        .collect::<Vec<_>>();
    let devices = names
        .iter()
        .map(|name| (name.clone(), json!({"avd":"FixturePixel"})))
        .collect::<BTreeMap<_, _>>();
    json!({"targets":names,"steps":[], "farm":{"plan_only":true,"devices":devices}})
}

fn matrix(fleet: &Fleet, args: Value) -> Result<Value> {
    let Reply::Text(text) = fleet.call("run_matrix", args)? else {
        anyhow::bail!("unexpected non-JSON matrix reply");
    };
    Ok(serde_json::from_str(&text)?)
}

#[test]
fn planning_a_full_farm_is_read_only_and_preserves_input_order() -> Result<()> {
    let fleet = Fleet::default();
    let mut args = args(64);
    args["farm"]["devices"]["worker-0"] = json!({"x86sim":"Test phone λ"});
    let result = matrix(&fleet, args.clone())?;
    assert_eq!(result["ok"], true);
    assert_eq!(result["farm"]["parallelism"], 1);
    assert_eq!(result["farm"]["reserve_mib"], 768);
    let rows = result["results"].as_array().unwrap();
    assert_eq!(rows.len(), 64);
    assert_eq!(rows[0]["engine"], "x86Sim");
    assert_eq!(rows[0]["estimated_mib"], 4352);
    assert_eq!(rows[1]["estimated_mib"], 1792);
    for (row, name) in rows.iter().zip(args["targets"].as_array().unwrap()) {
        assert_eq!(&row["target"], name);
        assert!(row.get("fits_now").is_some());
        assert!(row.get("fits_live_group").is_some());
        assert!(row["retained_mib"].as_u64().unwrap() <= row["estimated_mib"].as_u64().unwrap());
    }
    assert!(fleet.slots.lock().unwrap().is_empty());
    assert!(fleet.watch().farm.is_empty());
    assert!(fleet.watch().progress.is_empty());
    Ok(())
}

#[test]
fn bad_recipes_and_invalid_late_steps_cannot_start_the_first_worker() {
    let fleet = Fleet::default();
    let errors = |input: Value| {
        assert!(matrix(&fleet, input.clone()).is_err(), "{input}");
        assert!(fleet.slots.lock().unwrap().is_empty());
        assert!(fleet.watch().progress.is_empty());
    };
    errors(args(65));
    errors(args(0));
    for field in [
        json!({"reserve_mib":1048577}),
        json!({"devices":{}}),
        json!({"bogus":true}),
    ] {
        let mut input = args(2);
        input["farm"]
            .as_object_mut()
            .unwrap()
            .extend(field.as_object().unwrap().clone());
        errors(input);
    }
    for field in [
        json!({"parallelism":0}),
        json!({"parallelism":9}),
        json!({"sessions":{}}),
        json!({"targets":["worker-0","missing"]}),
    ] {
        let mut input = args(2);
        input
            .as_object_mut()
            .unwrap()
            .extend(field.as_object().unwrap().clone());
        errors(input);
    }
    for last in [
        json!({"avd":"."}),
        json!({"x86sim":"../name"}),
        json!({"x86sim":"Phone","avd":"Pixel"}),
        json!({"avd":"Pixel","options":{"memory_mb":128}}),
        json!({"avd":"Pixel","options":{"gpu":"unknown"}}),
        json!({"avd":"Pixel","read_only":false}),
        json!({"x86sim":"iphone a"}),
    ] {
        let mut input = args(2);
        input["farm"]["devices"]["worker-0"] = json!({"x86sim":"iPhone A"});
        input["farm"]["devices"]["worker-1"] = last;
        errors(input);
    }
    let mut input = args(2);
    input["farm"]["plan_only"] = json!(false);
    errors(input.clone());
    input["farm"]["devices"]["worker-1"] = json!({"x86sim":"iPhone A"});
    for args in [
        json!({"label":"x","stable_ms":200}),
        json!({"nonexistent":true}),
    ] {
        input["steps"] = json!([
            {"name":"wait_for","arguments":{"label":"A"}},
            {"name":"wait_for","only":["worker-1"],"arguments":args}]);
        input["preflight"] = json!(false);
        errors(input.clone());
    }
}

#[test]
fn admission_rejection_has_no_side_effect_and_releases_every_name() -> Result<()> {
    if !headroom(None).is_some_and(|available| available < 1_048_576) {
        return Ok(());
    }
    let fleet = Fleet::default();
    let mut input = args(9);
    input["farm"]["plan_only"] = json!(false);
    input["farm"]["reserve_mib"] = json!(1_048_576);
    input["parallelism"] = json!(3);
    input["steps"] = json!([{"name":"wait_for","arguments":{"label":"Ready"}}]);
    let result = matrix(&fleet, input)?;
    assert_eq!(result["ok"], false);
    assert_eq!(result["farm"]["peak_active"], 0);
    for row in result["results"].as_array().unwrap() {
        assert_eq!(row["phase"], "admission");
        assert_eq!(row["code"], "FARM_LOW_MEMORY");
        assert!(row.get("boot_ms").is_none());
    }
    assert!(fleet.slots.lock().unwrap().is_empty());
    assert!(fleet.watch().farm.is_empty());
    assert!(fleet.sessions().as_array().unwrap().is_empty());
    assert_eq!(matrix(&fleet, args(9))?["ok"], true);
    Ok(())
}

#[test]
fn farm_slots_are_exclusive_and_never_steal_an_existing_target() -> Result<()> {
    let fleet = Fleet::default();
    let names = ["one".to_owned(), "two".to_owned()];
    let borrowed = fleet.slot_for("two", true)?;
    assert!(Lease::acquire(&fleet, &names, false).is_err());
    assert!(fleet.slot_for("one", false).is_err());
    assert!(Arc::ptr_eq(&borrowed, &fleet.slot_for("two", false)?));
    drop(borrowed);
    let owned = Lease::acquire(&fleet, &names, false)?.unwrap();
    assert!(Lease::acquire(&fleet, &["another".into()], false).is_err());
    assert!(fleet.slot_for("two", true).is_err());
    assert!(fleet.keep_awake("one", true).is_err());
    assert!(fleet.matrix_targets(&names).is_err());
    drop(owned);
    assert!(fleet.watch().farm.is_empty());
    assert!(fleet.slots.lock().unwrap().is_empty());
    Ok(())
}

#[test]
fn a_group_with_an_idle_delay_is_handed_over_without_keep_awake() -> Result<()> {
    let fleet = Fleet::default();
    let names = ["awake".to_owned(), "failed".to_owned(), "idle".to_owned()];
    let mut lease = Lease::acquire(&fleet, &names, false)?.unwrap();
    lease.publish("awake", true);
    lease.publish("idle", false);
    drop(lease);
    let watch = fleet.watch();
    assert!(watch.awake.iter().eq(["awake"]));
    assert!(watch.farm.is_empty());
    assert!(fleet.slots.lock().unwrap().keys().eq(["awake", "idle"]));
    Ok(())
}

#[test]
fn live_group_starts_accept_only_an_explicit_boot_only_request() -> Result<()> {
    let fleet = Fleet::default();
    let mut input = args(2);
    input["farm"]["keep_running"] = json!(true);
    let plan = matrix(&fleet, input.clone())?;
    assert_eq!(plan["farm"]["keep_running"], true);
    assert_eq!(plan["farm"]["pressure_wait_ms"], 4000);
    for ms in [0, 60_000] {
        let mut configured = input.clone();
        configured["farm"]["pressure_wait_ms"] = json!(ms);
        assert_eq!(
            matrix(&fleet, configured.clone())?["farm"]["pressure_wait_ms"],
            ms
        );
        configured["farm"]["keep_running"] = json!(false);
        assert!(matrix(&fleet, configured).is_err());
    }
    let mut invalid = input.clone();
    invalid["farm"]["pressure_wait_ms"] = json!(60_001);
    assert!(matrix(&fleet, invalid).is_err());
    // Without a delay, or with 0, the group stays awake.
    assert_eq!(plan["farm"].get("idle_pause_secs"), None);
    for secs in [0, 1, 86_400] {
        let mut configured = input.clone();
        configured["farm"]["idle_pause_secs"] = json!(secs);
        let shown = matrix(&fleet, configured.clone())?["farm"]["idle_pause_secs"].clone();
        assert_eq!(shown, if secs == 0 { Value::Null } else { json!(secs) });
        configured["farm"]["keep_running"] = json!(false);
        assert!(matrix(&fleet, configured).is_err());
    }
    for secs in [json!(86_401), json!(-1), json!("20")] {
        let mut invalid = input.clone();
        invalid["farm"]["idle_pause_secs"] = secs;
        assert!(matrix(&fleet, invalid).is_err());
    }
    for (field, value) in [
        ("snapshot", json!({})),
        ("evidence", json!({"when":"always"})),
        ("parallelism", json!(2)),
        ("steps", json!([{"name":"tap","arguments":{"x":1,"y":1}}])),
    ] {
        let mut bad = input.clone();
        bad[field] = value;
        assert!(matrix(&fleet, bad).is_err());
    }
    assert!(fleet.slots.lock().unwrap().is_empty());
    assert!(fleet.watch().farm.is_empty());
    Ok(())
}

#[test]
fn paging_out_earlier_guests_does_not_create_new_live_capacity() {
    // At 512 MiB per guest, an idle device on this host could shrink to
    // 190 MiB and then need more than 650 MiB again during a parallel run.
    let gate = Admission::new(768, Some(4634));
    for _ in 0..5 {
        gate.enter(1152, || Some(2580)).unwrap().keep(640, false);
    }
    let (code, message) = gate.enter(1152, || Some(2545)).err().unwrap();
    assert_eq!(code, "FARM_LOW_MEMORY");
    assert!(message.contains("Group budget"));
    assert_eq!(gate.kept(), 5);
    // New capacity on the host still allows another guest.
    gate.enter(1152, || Some(5200)).unwrap().keep(640, false);
    assert_eq!(gate.kept(), 6);
}

#[test]
fn live_admission_accounts_for_completed_guests_once_and_fails_closed_without_metrics() {
    let gate = Admission::new(768, Some(3600));
    gate.enter(1280, || Some(3600)).unwrap().keep(768, false);
    gate.enter(1280, || Some(2210)).unwrap().keep(768, false);
    assert_eq!(
        gate.enter(1280, || Some(1800)).err().unwrap().0,
        "FARM_LOW_MEMORY"
    );
    assert_eq!(
        gate.enter(1280, || None).err().unwrap().0,
        "FARM_MEMORY_UNKNOWN"
    );
    assert_eq!(gate.kept(), 2);
    assert_eq!(gate.peak(), 2);
    let gate = Admission::new(768, None);
    gate.enter(1280, || None).unwrap().keep(768, false);
    assert!(gate.enter(1280, || None).is_err());
    assert_eq!(gate.kept(), 1);
}

#[test]
fn a_control_gate_can_veto_the_first_and_last_boot_without_leaking_a_session() -> Result<()> {
    let fleet = Fleet::default();
    let mut input = args(2);
    input["farm"]["plan_only"] = json!(false);
    input["farm"]["keep_running"] = json!(true);
    input["farm"]["reserve_mib"] = json!(0);
    let result = context::gated(Some(Arc::new(|_, _| Ok(Access::Watch))), || {
        matrix(&fleet, input)
    })?;
    assert_eq!(result["farm"]["started"], 0);
    for row in result["results"].as_array().unwrap() {
        assert!(
            row["error"]
                .as_str()
                .is_some_and(|s| s.contains("manual control"))
                || row["code"] == "FARM_LOW_MEMORY",
            "{row}"
        );
    }
    assert!(fleet.slots.lock().unwrap().is_empty());
    let watch = fleet.watch();
    assert!(watch.devices.is_empty() && watch.farm.is_empty() && watch.sessions.is_empty());
    Ok(())
}

#[test]
fn shared_budget_must_be_explicit_and_match_a_live_linux_template() -> Result<()> {
    let fleet = Fleet::default();
    let mut m = args(3);
    m["farm"]["budget_shared_ram"] = json!(true);
    assert!(matrix(&fleet, m.clone()).is_err());
    m["parallelism"] = json!(1);
    m["farm"]["keep_running"] = json!(true);
    assert!(matrix(&fleet, m.clone()).is_err());
    m["farm"]["trim_after_boot"] = json!(true);
    assert!(matrix(&fleet, m.clone()).is_err());
    m["farm"]["trim_after_boot"] = json!(false);
    m["farm"]["devices"]["worker-1"] = json!({"x86sim": "Test phone λ"});
    assert!(matrix(&fleet, m.clone()).is_err());
    m["farm"]["budget_shared_ram"] = json!(false);
    let response = matrix(&fleet, m)?;
    assert!(response["farm"].get("budget_shared_ram").is_none());
    assert!(fleet.slots.lock().unwrap().is_empty());
    Ok(())
}

#[test]
fn automatic_trim_rejects_unrelated_or_temporary_work_before_launch() -> Result<()> {
    let fleet = Fleet::default();
    let mut m = args(2);
    m["farm"]["trim_after_boot"] = json!(true);
    assert!(matrix(&fleet, m.clone()).is_err());
    m["parallelism"] = json!(1);
    m["farm"]["keep_running"] = json!(true);
    assert!(matrix(&fleet, m.clone()).is_err());
    m["farm"]["devices"]["worker-1"] = json!({"x86sim": "Test phone λ"});
    assert!(matrix(&fleet, m.clone()).is_err());
    assert!(fleet.slots.lock().unwrap().is_empty());
    m["farm"]["trim_after_boot"] = json!(false);
    let response = matrix(&fleet, m)?;
    assert!(response["farm"].get("trim_after_boot").is_none());
    assert!(response["farm"].get("trimmed").is_none());
    assert!(fleet.slots.lock().unwrap().is_empty());
    Ok(())
}
