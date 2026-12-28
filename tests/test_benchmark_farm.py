"""Exercise device group selection, memory trims and repeat installs without an emulator."""
import json
from pathlib import Path
import sys
import tempfile
from types import SimpleNamespace
import unittest
from unittest.mock import patch
from zipfile import ZipFile

# protocol.py consumes the executable argument on import. Do not change
# unittest's arguments or the binary used by other protocol tests.
with patch.dict(sys.modules), patch.object(sys, "argv", ["test", __file__]):
    import benchmark_farm as bench


class AdbObservationTests(unittest.TestCase):
    def setUp(self):
        self.row = {"serial": "emulator-5554", "target": "client λ"}

    @staticmethod
    def failure(error, stdout=""):
        return bench.subprocess.CalledProcessError(1, ["adb"], output=stdout, stderr=error)

    def test_graphics_probe_returns_only_the_emulator_renderer(self):
        renderer = "GLES: Google (NVIDIA), Android Emulator OpenGL ES Translator (T4 λ), ES 3.2"
        for trace, expected in [(f"Display 1\r\n{renderer}\r\nLayer names", renderer),
                                ("Layer GLES: name", None), ("", None), (f"{renderer}\n{renderer}", None)]:
            with self.subTest(trace=trace), patch.object(bench.subprocess, "check_output", return_value=trace) as adb:
                self.assertEqual(bench.renderer("adb", self.row), expected)
                self.assertEqual(adb.call_args.args[0], ["adb", "-s", "emulator-5554", "shell",
                                                         "dumpsys", "SurfaceFlinger"])
                with self.assertRaisesRegex(RuntimeError, "physical device"):
                    bench.renderer("adb", {"serial": "phone-λ"})
                with self.assertRaisesRegex(RuntimeError, "observations"):
                    bench.emulator_query("adb", self.row, "dumpsys", "activity")
                self.assertEqual(adb.call_count, 1)

    def test_read_only_commands_can_wait_for_the_same_device(self):
        absent = self.failure("adb.exe: device 'emulator-5554' not found\r\n")
        offline = self.failure("error: device offline")
        with patch.object(bench.subprocess, "check_output", side_effect=[
                absent, "package:" + bench.PACKAGE, offline, "713\n"]) as adb, \
                patch.object(bench.time, "sleep") as pause:
            self.assertTrue(bench.installed("adb", self.row))
            self.assertEqual(bench.counter_pid("adb", self.row), "713")
            self.assertEqual(pause.call_count, 2)
            self.assertEqual(self.row["adb_read_retries"], 2)
            for i in [0, 2]:
                first, second = adb.call_args_list[i:i+2]
                self.assertEqual(first.args, second.args)
                self.assertEqual(first.args[0][:4], ["adb", "-s", self.row["serial"], "shell"])
                self.assertLessEqual(second.kwargs["timeout"], first.kwargs["timeout"])
                self.assertLessEqual(first.kwargs["timeout"], 35)
            with self.assertRaisesRegex(RuntimeError, "observations"):
                bench.emulator_query("adb", self.row, "input", "tap", "4", "5")
            for serial in ("USB-λ", "emulator-", "emulator-工", "emulator-0", "emulator-65536"):
                with self.assertRaisesRegex(RuntimeError, "physical device"):
                    bench.installed("adb", {"serial": serial})
            self.assertEqual(adb.call_count, 4)

    def test_do_not_retry_another_serial_partial_output_or_missing_counter(self):
        for exc in (self.failure("adb: device 'emulator-5556' not found"),
                    self.failure("adb: device offline", "partial"),
                    self.failure("permission denied"), self.failure("")):
            with patch.object(bench.subprocess, "check_output", side_effect=exc) as adb:
                with self.assertRaisesRegex(RuntimeError, "No counter process"):
                    bench.counter_pid("adb", self.row)
                self.assertEqual(adb.call_count, 1)

    def test_ongoing_adb_loss_has_an_attempt_and_a_time_limit(self):
        problem = self.failure("adb: error: device offline")
        with patch.object(bench.subprocess, "check_output", side_effect=problem) as adb, \
                patch.object(bench.time, "sleep") as pause:
            with self.assertRaises(bench.subprocess.CalledProcessError):
                bench.installed("adb", self.row)
            self.assertEqual(adb.call_count, 6)
            self.assertEqual(pause.call_count, 5)
            with patch.object(bench.time, "monotonic", side_effect=[100, 100, 134.9]):
                with self.assertRaises(bench.subprocess.CalledProcessError):
                    bench.installed("adb", self.row)
            self.assertEqual(adb.call_count, 7)
            self.assertEqual(pause.call_count, 5)


class SelectionTests(unittest.TestCase):
    def setUp(self):
        self.live = [
            {"target": f"copy-{i}", "session": 70 + i, "can_trim_memory": True, "paused": False}
            for i in range(1, 5)
        ]
        self.names = [row["target"] for row in self.live]

    def reading(self, timestamp, overlap=None):
        rows = [dict(row, performance={"state": "ready", "sampled_at_ms": timestamp,
                                       "memory_kind": "pss", "memory_mib": 12.5})
                for row in self.live[:2]]
        summary = {"selected": 2, "measured": 2, "missing": [], "proportional_mib": 25}
        if overlap is not None:
            summary["snapshot_overlap_mib"] = overlap
            for row in rows:
                row["performance"]["snapshot_overlap_mib"] = overlap
        return {"sessions": rows, "accounting": summary}

    def test_idle_check_keeps_both_pins_and_counts_one_more_input(self):
        for row in self.live[:2]:
            row["keep_awake"] = True
        reply = {"results": [{"target": t, "ok": True} for t in self.names[:2]]}
        with patch.object(bench, "tool", side_effect=[self.reading(100), reply, self.reading(1300)]) as call, \
                patch.object(bench.time, "sleep") as pause, \
                patch.object(bench.time, "perf_counter", side_effect=[0, .1, 1, 1.75, 3, 3.1]), \
                patch.object(bench, "counter_pid", side_effect=["7011", "7012"] * 2):
            data = bench.verify_after_idle(None, self.live[:2], "adb", 101, 90, input_workers=1)
        self.assertEqual((data["count_before"], data["count_after"]), (101, 102))
        self.assertEqual([p.args for p in pause.call_args_list], [(90,), (1.1,)])
        self.assertNotIn("7011", json.dumps(data))
        self.assertEqual(data["input_seconds"], .75)
        pins = {"copy-1": 71, "copy-2": 72}
        self.assertEqual([c.args[1] for c in call.call_args_list], ["sessions", "run_matrix", "sessions"])
        resume = call.call_args_list[1].kwargs
        self.assertTrue(resume["preflight"])
        self.assertEqual(resume["parallelism"], 1)
        self.assertEqual(resume["sessions"], pins)
        self.assertEqual(resume["targets"], self.names[:2])
        self.assertEqual(resume["steps"], [bench.counter(101), bench.step("tap_element", label="Count 101"),
                                          bench.counter(102)])
        for k, stage in ((0, "resting"), (2, "resumed")):
            self.assertEqual(call.call_args_list[k].kwargs, {"measure": pins})
            self.assertEqual(set(data[stage]), set(pins))
            for sample in data[stage].values():
                self.assertNotIn("session", sample)

    def test_idle_check_rejects_restarts_stale_samples_and_failed_taps(self):
        for row in self.live[:2]:
            row["keep_awake"] = True
        for reason in ("restarted", "stale", "failed", "replaced"):
            first = self.reading(100)
            if reason == "replaced":
                first["sessions"][0]["session"] += 1
            reply = {"results": [{"target": t, "ok": reason != "failed"} for t in self.names[:2]]}
            after = self.reading(100 if reason == "stale" else 1210)
            pids = ["7011", "7012", "8100" if reason == "restarted" else "7011", "7012"]
            with self.subTest(reason=reason), patch.object(bench.time, "sleep"), \
                    patch.object(bench, "counter_pid", side_effect=pids), \
                    patch.object(bench, "tool", side_effect=[first, reply, after]) as call, \
                    self.assertRaises(RuntimeError):
                bench.verify_after_idle(None, self.live[:2], "adb", 101, 90)
            if reason == "replaced":
                self.assertEqual(call.call_count, 1)

    def test_validate_idle_check_before_boot(self):
        for seconds in (-1, 1, 1.5, 601):
            args = SimpleNamespace(copies=3, recipients=None, select=None, rounds=1,
                                   compare_trim_ms=None, idle_seconds=seconds)
            with self.subTest(seconds=seconds), patch.object(bench, "Agent") as agent, \
                    self.assertRaisesRegex(RuntimeError, "idle"):
                bench.benchmark(args)
            agent.assert_not_called()

    def test_separate_fresh_counter_timing_from_overlap_coverage(self):
        output = {}
        reads = [self.reading(100, 4), self.reading(1200), self.reading(2300, 0)]
        with patch.object(bench, "tool", side_effect=reads) as call, \
                patch.object(bench.time, "sleep") as pause, \
                patch.object(bench.time, "perf_counter", side_effect=[0, .25, 3, 3.5, 6, 6.125]):
            bench.record_group(output, "before_install", None, self.live[:2], 3)
        self.assertEqual(call.call_count, 3)
        for args in call.call_args_list:
            self.assertEqual(args.args, (None, "sessions"))
            self.assertEqual(args.kwargs, {"measure": {"copy-1": 71, "copy-2": 72}})
        self.assertEqual([p.args for p in pause.call_args_list], [(1.1,)] * 3)
        times = output["profile_timings"]["before_install"]
        self.assertEqual(times["seconds"], [.25, .5, .125])
        self.assertEqual(times["median_seconds"], .25)
        self.assertEqual(times["snapshot_overlap_mib"], [4, None, 0])
        self.assertEqual(times["complete_overlap"], 2)
        readings = times["readings"]
        self.assertEqual(readings[-1], output["before_install"])
        self.assertEqual([r["copy-2"].get("snapshot_overlap_mib") for r in readings], [4, None, 0])
        for reading in readings:
            self.assertEqual(set(reading), {"copy-1", "copy-2"})
            for sample in reading.values():
                self.assertEqual(sample["memory_mib"], 12.5)
                self.assertNotIn("sampled_at_ms", sample)
                self.assertNotIn("session", sample)

    def test_repeated_read_rejects_stale_replaced_or_duplicate_targets(self):
        for fault in ("stale", "replaced", "duplicate"):
            report = self.reading(1200)
            last = report["sessions"][-1]
            if fault == "stale":
                last["performance"]["sampled_at_ms"] = 100
            elif fault == "replaced":
                last["session"] += 1
            else:
                report["sessions"].append(last.copy())
            with self.subTest(fault=fault), patch.object(bench.time, "sleep"), \
                    patch.object(bench, "tool", side_effect=[self.reading(100), report]), \
                    self.assertRaises(RuntimeError):
                bench.record_group({}, "measured", None, self.live[:2], 2)

    def test_benchmark_renderer_and_guest_memory_are_explicit_and_optional(self):
        args = SimpleNamespace(quick_boot=False, trim_after_boot=False, avd="Lab λ",
                               reserve=4096, pressure_wait_ms=None)
        recipe = bench.live_recipe(self.names, args)
        defaults = {"compact": True, "quick_boot": False}
        for entry in recipe["devices"].values():
            self.assertEqual(entry["options"], defaults)
        for driver, size in (("host", 1024), ("software", 768), ("auto", 2048)):
            args.gpu, args.memory_mb = driver, size
            for entry in bench.live_recipe(self.names, args)["devices"].values():
                self.assertEqual(entry["options"], dict(defaults, gpu=driver, memory_mb=size))
        for driver, size in (("custom", 1024), ("host", 511), ("host", 32769), (None, True)):
            args.gpu, args.memory_mb = driver, size
            with self.assertRaisesRegex(RuntimeError, "Invalid"):
                bench.live_recipe(self.names, args)

    def test_live_wait_and_reserve_are_independent_and_checked_before_boot(self):
        args = SimpleNamespace(quick_boot=True, trim_after_boot=True, avd="ATD λ",
                               reserve=768, pressure_wait_ms=None)
        recipe = bench.live_recipe(self.names, args)
        self.assertNotIn("pressure_wait_ms", recipe)
        self.assertTrue(recipe["trim_after_boot"])
        for wait in (0, 15000, 60000):
            args.pressure_wait_ms = wait
            self.assertEqual(bench.live_recipe(self.names, args), {**recipe, "pressure_wait_ms": wait})
        for reserve, wait in ((768, -1), (768, 60001), (-1, 0), (1048577, 0)):
            args.reserve, args.pressure_wait_ms = reserve, wait
            with self.assertRaisesRegex(RuntimeError, "Invalid"):
                bench.live_recipe(self.names, args)

    def test_shared_budget_is_explicit_and_needs_three_quick_boot_copies(self):
        args = SimpleNamespace(quick_boot=True, trim_after_boot=False, avd="Lab λ",
                               reserve=5120, pressure_wait_ms=None)
        self.assertNotIn("budget_shared_ram", bench.live_recipe(self.names, args))
        args.budget_shared_ram = True
        self.assertTrue(bench.live_recipe(self.names, args)["budget_shared_ram"])
        for count, quick, trim in [(2, True, False), (3, False, False), (3, True, True)]:
            args.quick_boot, args.trim_after_boot = quick, trim
            with self.assertRaisesRegex(RuntimeError, "shared"):
                bench.live_recipe(self.names[:count], args)

    def test_validate_fixture_builds_before_starting_any_emulator(self):
        with tempfile.TemporaryDirectory() as folder:
            path = Path(folder)
            original = path / "A λ.apk"
            changed = path / "B λ.apk"

            def fixture(name, manifest, payload):
                with ZipFile(name, "w") as archive:
                    archive.writestr("AndroidManifest.xml", manifest)
                    archive.writestr("classes.dex", payload)

            fixture(original, b"counter", b"v1")
            fixture(changed, b"another", b"v2")
            args = SimpleNamespace(copies=3, recipients=2, select=None, apk=original,
                                   variant=changed, compare_trim_ms=None)
            with patch.object(bench, "Agent") as agent, self.assertRaisesRegex(RuntimeError, "manifests"):
                bench.benchmark(args)
            agent.assert_not_called()
            with self.assertRaisesRegex(RuntimeError, "must differ"):
                bench.validate_builds(original, original)
            fixture(changed, b"counter", b"v2")
            with patch.object(bench.apk_signers, "compare") as check:
                self.assertEqual(bench.validate_builds(original, changed),
                                 (bench.file_digest(original), bench.file_digest(changed)))
                check.assert_called_once_with(original, changed)

    def test_variant_signer_is_checked_before_creating_an_agent(self):
        with tempfile.TemporaryDirectory() as folder:
            original, changed = (Path(folder) / f"{n} 東京.apk" for n in ("A", "B"))
            for apk in (original, changed):
                with ZipFile(apk, "w") as archive:
                    archive.writestr("AndroidManifest.xml", b"fixture")
                    archive.writestr("classes.dex", apk.stem.encode())
            args = SimpleNamespace(copies=3, recipients=2, select=None, apk=original,
                                   variant=changed, compare_trim_ms=None)
            with patch.object(bench, "Agent") as agent, \
                    patch.object(bench.apk_signers, "verifier", return_value=["apksigner"]), \
                    patch.object(bench.apk_signers.subprocess, "run", side_effect=[
                        SimpleNamespace(returncode=0, stdout=f"Signer #1 certificate SHA-256 digest: {'a'*64}\n"),
                        SimpleNamespace(returncode=0, stdout=f"Signer #1 certificate SHA-256 digest: {'b'*64}\n"),
                    ]) as run, self.assertRaisesRegex(RuntimeError, "Different APK signing certificates"):
                bench.benchmark(args)
            agent.assert_not_called()
            self.assertEqual([call.args[0][-1] for call in run.call_args_list], [str(original.resolve()), str(changed.resolve())])

    def test_counter_signer_verification_rejects_missing_or_incomplete_results(self):
        valid = f"Signer #1 certificate SHA-256 digest: {'a' * 64}\n"
        for status, output in [(1, valid), (0, "Signed"), (0, "Signer #1 certificate SHA-256 digest: ff"),
                               (0, valid * 2), (0, valid.replace("#1", "#2")),
                               (0, valid + "Signer #2 certificate SHA-256 digest: ff")]:
            with self.subTest(output=output), patch.object(bench.apk_signers, "verifier", return_value=["apksigner"]), \
                    patch.object(bench.apk_signers.subprocess, "run", return_value=SimpleNamespace(returncode=status, stdout=output)), \
                    self.assertRaisesRegex(RuntimeError, "Could not verify"):
                bench.apk_signers.compare(Path("a.apk"), Path("b.apk"))

    def test_multi_signer_order_and_fingerprint_case_do_not_change_the_result(self):
        def summary(first, second):
            return SimpleNamespace(returncode=0, stdout=(
                f"Signer #1 certificate SHA-256 digest: {first * 64}\n"
                "Signer #1 public key SHA-256 digest: ignored\n"
                f"Signer #2 certificate SHA-256 digest: {second * 64}\n"))
        with patch.object(bench.apk_signers, "verifier", return_value=["apksigner"]), \
                patch.object(bench.apk_signers.subprocess, "run", side_effect=[summary("a", "b"), summary("B", "A")]):
            bench.apk_signers.compare(Path("a.apk"), Path("b.apk"))

    def test_android_verifier_selects_latest_stable_build_tools_and_handles_timeouts(self):
        with tempfile.TemporaryDirectory() as folder:
            root = Path(folder)
            for version in ("9.0.0", "35.0.1", "36.0.0-rc1"):
                jar = root / "build-tools" / version / "lib" / "apksigner.jar"
                jar.parent.mkdir(parents=True)
                jar.touch()
            with patch.dict(bench.apk_signers.os.environ, {"ANDROID_HOME": str(root)}, clear=True), \
                    patch.object(bench.apk_signers.shutil, "which", side_effect=lambda name: None if name == "apksigner" else name):
                command = bench.apk_signers.verifier()
            self.assertEqual(Path(command[-1]), root / "build-tools" / "35.0.1" / "lib" / "apksigner.jar")
            for error in (OSError("test"), bench.subprocess.TimeoutExpired(command, 30)):
                with self.subTest(error=error), patch.object(bench.subprocess, "run", side_effect=error), \
                        self.assertRaisesRegex(RuntimeError, "Could not verify counter APK"):
                    bench.apk_signers.fingerprints(command, Path("fixture.apk"))

    def test_missing_verifier_keeps_the_existing_android_installation_check(self):
        with patch.object(bench.apk_signers, "verifier", return_value=None), patch.object(bench.subprocess, "run") as run, \
                patch("sys.stderr") as warning:
            bench.apk_signers.compare(Path("a.apk"), Path("b.apk"))
            run.assert_not_called()
            self.assertIn("apksigner", str(warning.write.call_args_list))

    def test_launch_timeout_does_not_expose_the_activity_command(self):
        result = {"results": [{"target": "farm-1", "ok": False, "tool": "launch",
                               "error": "launch failed: Starting: Intent /private/path\nStatus: timeout\n"}]}
        with self.assertRaisesRegex(RuntimeError, "Android launch timeout") as failure:
            bench.check_rows(result, ["farm-1"])
        self.assertNotIn("/private", str(failure.exception))

    def test_wait_failure_reports_step_and_category_without_device_output(self):
        for message, reason in [
            ('timed out waiting for "Count 4"', "counter timeout"),
            ('event-driven wait_for response interrupted', "reader interrupted"),
            ('connection failed', "unknown"),
        ]:
            with self.subTest(message=message):
                row = {"target": "farm-18", "ok": False, "tool": "wait_for", "failed_step": 6,
                       "error": message + " /private/écran 東京"}
                with self.assertRaises(RuntimeError) as failure:
                    bench.check_rows({"results": [row]}, ["farm-18"])
                self.assertEqual(str(failure.exception), f"farm-18 failed at wait_for step 6 ({reason})")

    def test_reported_failure_code_takes_priority_over_wait_text(self):
        row = {"target": "farm-3", "tool": "wait_for", "ok": False, "failed_step": 2,
               "error": 'timed out waiting for "Count 2"', "code": "NO_SESSION"}
        with self.assertRaises(RuntimeError) as error:
            bench.check_rows({"results": [row]}, ["farm-3"])
        self.assertEqual(str(error.exception), "farm-3 failed at wait_for step 2 (NO_SESSION)")

    def test_android_install_failure_keeps_the_code_and_omits_raw_paths(self):
        result = {"results": [{"target": "farm-3", "ok": False,
                               "error": "Failure [INSTALL_FAILED_UPDATE_INCOMPATIBLE: /private/test.apk]"}]}
        with self.assertRaisesRegex(RuntimeError, "INSTALL_FAILED_UPDATE_INCOMPATIBLE") as error:
            bench.check_rows(result, ["farm-3"])
        self.assertNotIn("/private/", str(error.exception))

    def test_variant_goes_to_last_explicit_position_only(self):
        chosen = [self.live[i] for i in (3, 0, 2)]
        args = SimpleNamespace(variant=Path("v2.apk"), adb="adb")
        receipt = {"apk_sha256": "b", "results": [{"target": "copy-3", "ok": True}]}

        def status(agent, name, **request):
            self.assertEqual(name, "app_status")
            row = self.live[self.names.index(request["target"])]
            self.assertEqual(row["session"], request["session"])
            if row not in chosen:
                return {"installed": False}
            digest = "b" if row == chosen[-1] else "a"
            return {"installed": True, "apk_matches": request["verify_apk_sha256"] == digest}

        with patch.object(bench, "tool", status), patch.object(bench, "send_apk", return_value=receipt) as send, \
                patch.object(bench, "file_digest", return_value="b"), \
                patch.object(bench, "installed", lambda adb, row: row in chosen):
            builds = bench.verify_variant(None, "local", self.live, args, selected=chosen, digests=("a", "b"))
        send.assert_called_once_with("local", args.variant, [self.live[2]])
        self.assertEqual(list(builds.values()), ["A", "absent", "B", "A"])

    def test_limit_input_workers_without_changing_the_number_of_recipients(self):
        chosen = self.live[:3]
        names = self.names[:3]
        calls = []

        def run(agent, name, **request):
            self.assertEqual(name, "run_matrix")
            self.assertEqual(request["targets"], names)
            calls.append(request["parallelism"])
            return {"parallelism": 2, "results": [{"target": t, "ok": True,
                                 "snapshot": {"elements": [{"label": "Count 11"}]}} for t in names]}

        with patch.object(bench, "tool", run):
            checks = bench.exercise(None, self.live, 1, selected=chosen, input_workers=2)
        self.assertEqual(calls, [2] * 4)
        self.assertEqual(checks["launch_workers"], 2)
        self.assertEqual(checks["batch_workers"], [2])
        self.assertEqual(checks["isolated_counts"], [1, 0, 0])
        self.assertEqual(checks["verified_per_selection"], 11)

    def test_invalid_input_width_stops_before_starting_any_emulator(self):
        for width in (-1, 0, 2.5, True, 9):
            args = SimpleNamespace(copies=3, recipients=None, select=None, rounds=1,
                                   compare_trim_ms=None, input_workers=width)
            with self.subTest(width=width), patch.object(bench, "Agent") as agent, \
                    self.assertRaisesRegex(RuntimeError, "input workers"):
                bench.benchmark(args)
            agent.assert_not_called()

    def test_one_recipient_uses_no_empty_step_filters(self):
        chosen = self.live[2:3]

        def run(agent, name, **request):
            self.assertEqual(name, "run_matrix")
            self.assertEqual(request["sessions"], {"copy-3": 73})
            self.assertNotIn("parallelism", request)
            for step in request["steps"]:
                self.assertNotEqual(step.get("only"), [])
            return {"results": [{"target": "copy-3", "ok": True,
                                 "snapshot": {"elements": [{"label": "Count 11"}]}}]}

        with patch.object(bench, "tool", run):
            checks = bench.exercise(None, self.live, 1, selected=chosen)
        self.assertEqual(checks["isolated_counts"], [1])
        self.assertIsNone(checks["launch_workers"])
        self.assertEqual(checks["batch_workers"], [None])
        self.assertEqual(checks["verified_per_selection"], 11)

    def test_choice_before_boot_preserves_order_and_never_promotes_a_control(self):
        self.assertEqual(bench.recipients(self.live), [self.live[0], self.live[-1]])
        for count in (1, len(self.names)):
            all_requested = bench.requested_recipients(self.names[:count], first=count)
            self.assertEqual(bench.recipients(self.live[:count], all_requested), self.live[:count])
        requested = bench.requested_recipients(self.names, first=3)
        self.assertEqual(bench.recipients(self.live, requested), self.live[:3])
        requested = bench.requested_recipients(self.names, positions=[3, 1, 4])
        self.assertEqual(bench.recipients(self.live, requested), [self.live[i] for i in (2, 0, 3)])
        with self.assertRaisesRegex(RuntimeError, "No APK was sent"):
            bench.recipients([self.live[i] for i in (0, 1, 3)], requested)

    def test_missing_recipient_reports_only_relevant_start_failure(self):
        report = {"farm": {"available_mib": 30457, "reserve_mib": 5120}, "results": [
            {"target": "farm-1", "ok": True},
            {"target": "farm-2", "ok": False, "code": "FARM_LOW_MEMORY", "error": "/private/東京"},
            {"target": "farm-3", "ok": False, "code": "UNRELATED"},
        ]}
        live = [{"target": "farm-1"}]
        with self.assertRaises(RuntimeError) as failure:
            bench.recipients(live, ["farm-1", "farm-2"], report=report)
        self.assertEqual(str(failure.exception),
                         "Started 1 of 2 requested devices (FARM_LOW_MEMORY, "
                         "30457 MiB initially available, 5120 MiB reserved). No APK was sent")
        self.assertEqual(bench.recipients(live, ["farm-1"], report=report), live)
        self.assertEqual(bench.admission_detail(report, {"farm-2", "farm-3"}), "")
        del report["farm"]["available_mib"]
        self.assertEqual(bench.admission_detail(report, {"farm-2"}), " (FARM_LOW_MEMORY)")

    def test_missing_recipient_does_not_guess_at_memory_pressure(self):
        report = {"farm": {}, "results": [{"target": "farm-2", "ok": False, "error": "log • α"}]}
        with self.assertRaises(RuntimeError) as failure:
            bench.recipients([], ["farm-2"], report=report)
        self.assertEqual(str(failure.exception), "Started 0 of 1 requested devices. No APK was sent")

    def test_invalid_requests_are_rejected_before_launch(self):
        for first, positions in ((0, None), (5, None), (1, [1]), (None, []),
                                 (None, [1, 1]), (None, [0]), (None, [5])):
            with self.subTest(first=first, positions=positions), self.assertRaises(RuntimeError):
                bench.requested_recipients(self.names, first, positions)

    def test_paired_comparison_rejects_bad_options_before_launch(self):
        for selected, rounds, interval in ((None, 2, 0), ([1], 2, 0), ([1, 2, 3], 2, 0),
                                           ([1, 2], 1, 0), ([1, 2], 2, -1), ([1, 2], 2, 60001)):
            args = SimpleNamespace(copies=3, recipients=None, select=selected, rounds=rounds,
                                   compare_trim_ms=interval)
            with self.subTest(args=args), patch.object(bench, "Agent") as agent, self.assertRaises(RuntimeError):
                bench.benchmark(args)
            agent.assert_not_called()

    def test_pair_on_unsupported_host_fails_before_launch(self):
        args = SimpleNamespace(copies=2, recipients=2, select=None, rounds=2, compare_trim_ms=0)
        with patch.object(bench.sys, "platform", "linux"), patch.object(bench, "Agent") as agent, \
                self.assertRaisesRegex(RuntimeError, "Windows"):
            bench.benchmark(args)
        agent.assert_not_called()

    def run_counter_steps(self, name, args, pins, counts):
        self.assertEqual(name, "run_matrix")
        self.assertEqual(args["sessions"], pins)
        self.assertEqual(args["targets"], list(pins))
        for step in args["steps"]:
            for target in step.get("only", pins):
                if step["name"] != "launch":
                    self.assertEqual(step["arguments"]["label"], f"Count {counts[target]}")
                if step["name"] == "tap_element":
                    counts[target] += 1
        return {"results": [{"target": t, "ok": True,
                             "snapshot": {"elements": [{"label": f"Count {counts[t]}"}]}} for t in pins]}

    def test_pair_keeps_exact_placement_and_excludes_unselected_devices(self):
        selected = self.live[1::-1]
        pins = {r["target"]: r["session"] for r in selected}
        counts = dict.fromkeys(pins, 0)
        trim = []

        def simulate(agent, name, **args):
            if name == "sessions":
                self.assertEqual(args["measure"], pins)
                reply = self.reading(counts["copy-2"])
                for row in reply["sessions"]:
                    row["keep_awake"] = True
                    row["performance"].update(private_commit_mib=25,
                                              resident={"private_mib": 10, "proportional_mib": 12.5})
                reply["accounting"]["private_commit_mib"] = 50
                return reply
            if name == "android_action":
                self.assertEqual(counts, dict.fromkeys(pins, 11))
                trim.append(args)
                return {"action": "trim_memory"}
            return self.run_counter_steps(name, args, pins, counts)

        baseline = {"copy-2": {"state": "ready", "private_commit_mib": 25}}
        with patch.object(bench, "tool", simulate), patch.object(bench, "measure_group", return_value=baseline), \
                patch.object(bench, "counter_pid", side_effect=lambda adb, row: str(row["session"])), \
                patch.object(bench.farm_pair, "headroom", return_value=(2000, 4000)), \
                patch.object(bench.time, "sleep"), \
                patch.object(bench.time, "perf_counter", side_effect=range(200)):
            checks = bench.exercise(None, self.live, 3, selected=selected, compare_trim_ms=0)
        self.assertEqual(trim, [{"target": "copy-2", "session": 72, "action": "trim_memory"}])
        self.assertEqual(checks["verified_per_selection"], 31)
        self.assertEqual(checks["paired_trim"]["control"], "copy-1")
        self.assertEqual([s["count"] for s in checks["paired_trim"]["samples"]], [21, 31])
        self.assertEqual(counts, dict.fromkeys(pins, 31))

    def test_reject_paused_or_sleeping_comparison_member(self):
        for flag, value in (("paused", True), ("keep_awake", False)):
            report = self.reading(100)
            for row in report["sessions"]:
                row["keep_awake"] = True
            report["sessions"][0][flag] = value
            with self.subTest(flag=flag), patch.object(bench, "tool", return_value=report), \
                    self.assertRaisesRegex(RuntimeError, "no longer active"):
                bench.fresh_group(None, {"copy-1": 71, "copy-2": 72}, {}, active=True)

    def test_trim_requires_an_active_job_and_complete_memory_readings(self):
        group = self.live[:2]
        with patch.object(bench, "tool") as call, patch.object(bench, "measure_group") as measure:
            group[-1]["paused"] = True
            with self.assertRaisesRegex(RuntimeError, "active Windows"):
                bench.trim_selected(None, group)
            measure.assert_not_called()
            group[-1]["paused"] = False
            measure.return_value = {"copy-1": {"state": "ready", "private_commit_mib": 100},
                                    "copy-2": {"state": "ready"}}
            with self.assertRaisesRegex(RuntimeError, "Missing Windows"):
                bench.trim_selected(None, group)
            call.assert_not_called()

    def test_trim_follows_one_warm_round_and_skips_the_control(self):
        selected = [self.live[i] for i in (1, 3, 0)]
        pins = {row["target"]: row["session"] for row in selected}
        counters = dict.fromkeys(pins, 0)
        trimmed = []

        def simulate(agent, name, **args):
            if name == "android_action":
                target = args["target"]
                self.assertEqual(args, {"target": target, "session": pins[target], "action": "trim_memory"})
                self.assertEqual(counters, dict.fromkeys(pins, 11))
                trimmed.append(target)
                return {"action": "trim_memory"}
            return self.run_counter_steps(name, args, pins, counters)

        baseline = {t: {"state": "ready", "private_commit_mib": 700} for t in pins}
        with patch.object(bench, "tool", simulate), patch.object(bench, "measure_group", return_value=baseline):
            result = bench.exercise(None, self.live, 2, selected=selected, trim_after_warmup=True)
        self.assertEqual(result["isolated_counts"], [1, 0, 0])
        self.assertEqual(trimmed, list(pins))
        self.assertEqual(counters, dict.fromkeys(pins, 21))
        self.assertEqual(result["trim_after_warmup"]["before"], baseline)


class RepeatInstallTests(unittest.TestCase):
    def setUp(self):
        folder = tempfile.TemporaryDirectory()
        self.addCleanup(folder.cleanup)
        self.build = Path(folder.name) / "Counter λ.apk"
        self.build.write_bytes(b"fixture")
        self.args = SimpleNamespace(adb="adb", apk=self.build)
        self.live = [{"target": name, "session": session, "serial": f"emulator-{5554 + i * 2}"}
                     for i, (name, session) in enumerate([("first λ", 5), ("control", 7), ("last", 42)])]
        self.pins = {"first λ": 5, "last": 42}
        self.waited = []
        self.rows = [{"target": name, "ok": True, "unchanged_apk_steps": [1]} for name in self.pins]
        self.digest = bench.file_digest(self.build)
        self.reply = {"apk_sha256": self.digest, "results": self.rows}

    def call(self, agent, name, **request):
        if name == "run_matrix":
            self.assertEqual(request["sessions"], self.pins)
            self.assertEqual(request["targets"], list(self.pins))
            self.assertEqual(request["steps"], [{"name": "install",
                                                 "arguments": {"path": str(self.build.resolve())},
                                                 "skip_matching_apk": bench.PACKAGE}])
            return self.reply
        self.assertEqual(request["session"], {**self.pins, "control": 7}[request["target"]])
        if name == "app_status":
            self.assertEqual(request["verify_apk_sha256"], bench.file_digest(self.build))
            if request["target"] == "control":
                return {"installed": False}
            return {"installed": True, "apk_matches": True}
        self.assertEqual(name, "wait_for")
        self.assertEqual(request["label"], "Count 51")
        self.waited.append(request["target"])

    def upload(self, url, path, stream, **headers):
        self.assertEqual(path, "/upload-group")
        self.assertEqual(json.loads(headers["X-Mobile-Sessions"]), [5, 42])
        self.assertEqual(headers["X-Mobile-Skip-Matching-Apk"], bench.PACKAGE)
        self.assertEqual(stream.read(), self.build.read_bytes())
        return self.reply

    def repeat(self, changed=False, pids=None):
        def query(adb, row, command, *args):
            if command == "pidof":
                return next(pids) if pids else row["serial"].split("-")[1]
            return "" if row["target"] == "control" else "package:" + bench.PACKAGE
        with patch.object(bench, "tool", self.call), patch.object(bench, "post", self.upload), \
                patch.object(bench, "emulator_query", query):
            return bench.verify_repeat(None, "local", self.live, self.args, 51, digest=self.digest, changed=changed)

    def test_reject_replaced_source_before_sending_to_a_device(self):
        self.build.write_bytes(b"updated")
        self.args.variant = self.build
        with patch.object(bench, "tool") as call, patch.object(bench, "send_apk") as send, \
                patch.object(bench, "emulator_query") as query:
            for changed in (False, True):
                with self.subTest(changed=changed), self.assertRaisesRegex(RuntimeError, "changed on disk"):
                    bench.verify_repeat(None, "local", self.live, self.args, 51,
                                        digest=self.digest, changed=changed)
            with self.assertRaisesRegex(RuntimeError, "changed on disk"):
                bench.verify_variant(None, "local", self.live, self.args, digests=("a", self.digest))
            send.assert_not_called()
            call.assert_not_called()
            query.assert_not_called()

    def test_skip_both_then_only_the_first_when_the_last_build_changes(self):
        receipt = self.repeat()
        self.assertEqual(receipt["unchanged"], list(self.pins))
        self.assertEqual(receipt["installed"], [])
        self.assertEqual(self.waited, list(self.pins))
        self.waited.clear()
        del self.rows[-1]["unchanged_apk_steps"]
        receipt = self.repeat(changed=True)
        self.assertEqual(receipt["installed"], ["last"])
        self.assertEqual(self.waited, ["first λ"])

    def test_reject_stale_decisions_process_restarts_and_wrong_files(self):
        with self.assertRaisesRegex(RuntimeError, "decision"):
            self.repeat(changed=True)
        with self.assertRaisesRegex(RuntimeError, "process changed"):
            self.repeat(pids=iter(["100", "200", "101"]))
        self.reply["apk_sha256"] = "0" * 64
        with self.assertRaisesRegex(RuntimeError, "receipt"):
            self.repeat()

    def test_never_query_a_physical_device(self):
        with self.assertRaisesRegex(RuntimeError, "physical device"):
            bench.counter_pid("adb", {"serial": "usb-λ"})


if __name__ == "__main__":
    unittest.main()
