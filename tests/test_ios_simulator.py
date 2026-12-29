"""Exercise the hosted iPhone boot sequence without requiring Xcode."""
import io
import json
import os
from pathlib import Path
import tempfile
from types import SimpleNamespace
import unittest
from subprocess import CompletedProcess, TimeoutExpired
from unittest.mock import patch

import ios_simulator


class SimulatorStartup(unittest.TestCase):
    def commands(self, *, pair=True, first=True, reboot=True, fail_at=None):
        phone = dict(device="iPhone λ", udid="temporary-simulator", version="18.5")
        env = dict(IOS_TEST_FIRST=str(int(first)), IOS_TEST_REBOOT=str(int(reboot)),
                   IOS_TEST_PREBOOT="1")
        events = []

        def simctl(argv, **kwargs):
            self.assertEqual(argv[:2], ["xcrun", "simctl"])
            self.assertEqual(argv[3], phone["udid"])
            events.append(argv[2])
            if len(events) == fail_at:
                raise TimeoutError("simulator did not start")
            return CompletedProcess(argv, 0)

        with (patch.dict(os.environ, env, clear=True), patch.object(ios_simulator.sys, "platform", "darwin"),
              patch.object(ios_simulator.sys, "stdout", new_callable=io.StringIO) as log,
              patch.object(ios_simulator, "choose_phone", return_value=phone),
              patch.object(ios_simulator, "exercise", side_effect=lambda *args: events.append("matrix")),
              patch.object(ios_simulator.subprocess, "run", side_effect=simctl)):
            if fail_at:
                with self.assertRaises(TimeoutError):
                    ios_simulator.main("runner", "counter.app", "counter.apk")
            else:
                ios_simulator.main("runner", "counter.app", "counter.apk" if pair else None)
        self.assertIn("iPhone λ", log.getvalue())
        return events

    def test_slow_shutdown_needs_proof_that_only_the_requested_phone_stopped(self):
        expired = TimeoutExpired(["xcrun", "simctl", "shutdown", "selected"], 360)
        for states, ok in [(["Shutdown"], True), (["Booted"], False), ([], False),
                           (["Shutdown", "Booted"], False)]:
            phones = [{"udid": "other", "state": "Shutdown"}]
            phones.extend({"udid": "selected", "state": state} for state in states)
            listing = json.dumps({"devices": {"runtime": phones}}).encode()
            with (self.subTest(states=states), patch.object(ios_simulator.subprocess, "run",
                                                          side_effect=expired) as stop,
                  patch.object(ios_simulator.subprocess, "check_output", return_value=listing) as query):
                if ok:
                    ios_simulator.shutdown_simulator("selected")
                else:
                    with self.assertRaises(TimeoutExpired):
                        ios_simulator.shutdown_simulator("selected")
                stop.assert_called_once_with(["xcrun", "simctl", "shutdown", "selected"],
                                             capture_output=True, text=True, timeout=360)
                query.assert_called_once_with(["xcrun", "simctl", "list", "devices", "--json"], timeout=45)

    def test_shutdown_only_accepts_success_or_an_already_stopped_simulator(self):
        for rc, detail in [(0, ""), (1, "current state: Shutdown"), (1, "service unavailable")]:
            with (self.subTest(detail=detail), patch.object(ios_simulator.subprocess, "run",
                                                           return_value=CompletedProcess([], rc, stderr=detail)),
                  patch.object(ios_simulator.subprocess, "check_output") as query):
                if detail == "service unavailable":
                    with self.assertRaisesRegex(RuntimeError, detail):
                        ios_simulator.shutdown_simulator("selected")
                else:
                    ios_simulator.shutdown_simulator("selected")
                query.assert_not_called()

    def test_only_migrated_iphone_first_pair_reboots_before_the_matrix(self):
        self.assertEqual(self.commands(), ["bootstatus", "shutdown", "bootstatus", "matrix", "shutdown"])
        self.assertEqual(self.commands(reboot=False), ["bootstatus", "matrix", "shutdown"])
        self.assertEqual(self.commands(pair=False), ["bootstatus", "matrix", "shutdown"])
        self.assertEqual(self.commands(first=False), ["bootstatus", "shutdown", "matrix", "shutdown"])

    def test_prepared_android_pair_restores_the_same_compact_snapshot(self):
        for first in (True, False):
            with self.subTest(ios_first=first):
                steps = ios_simulator.counter_steps("counter.app", "artifacts/counter.apk", "sim", first, True)
                start, = (args for name, args in steps if name == "start_android")
                self.assertEqual(start["target"], "android")
                self.assertIs(start["read_only"], True)
                self.assertEqual(start["avd"], "MobileRunner")
                self.assertEqual(start["options"], {
                    "compact": True, "quick_boot": True, "memory_mb": 1024, "gpu": "swiftshader",
                    "cores": 2, "scale": 0.3, "vulkan": "0",
                })
                seed = ios_simulator.android_template()
                self.assertEqual(seed, {"avd": start["avd"], "read_only": False, "options": start["options"]})
                matrix, = (args for name, args in steps if name == "run_matrix")
                self.assertEqual(matrix["targets"], ["android", "ios"])
                self.assertIn("tap_element", [step["name"] for step in matrix["steps"]])
                self.assertEqual([args["target"] for name, args in steps if name == "screenshot"],
                                 ["android", "ios"])

    def test_unprepared_pair_keeps_the_callers_android_configuration(self):
        steps = ios_simulator.counter_steps("counter.app", "artifacts/counter.apk", "sim", True, False)
        start, = (args for name, args in steps if name == "start_android")
        self.assertNotIn("options", start)
        self.assertTrue(start["read_only"])

    def test_only_the_initial_explicit_wda_build_failure_can_be_reconsidered(self):
        message = "Appium 500: Unable to launch WebDriverAgent. Original error: xcodebuild failed with code 65."
        for call, first, text, retry in [
            ("start_ios", True, message, True),
            ("start_ios", False, message, False),
            ("run_matrix", True, message, False),
            ("start_ios", True, "Appium 500: xcodebuild failed with code 65.", False),
            ("start_ios", True, "Unable to launch WebDriverAgent. Connection closed", False),
        ]:
            with self.subTest(call=call, first=first, text=text):
                steps = [] if first else [("sessions", {})]
                rows = [] if first else [{"id": 0, "result": {"content": [{"text": "[]"}]}}]
                steps.append((call, {"udid": "test-λ"}))
                rows.append({"id": len(rows), "result": {"isError": True, "content": [{"text": text}]}})
                child = SimpleNamespace(stdin=io.BytesIO(), stdout=io.BytesIO(
                    b"\n".join(json.dumps(r).encode() for r in rows)))
                with self.assertRaises(RuntimeError) as failure:
                    ios_simulator.exchange(child, steps)
                self.assertEqual(isinstance(failure.exception, ios_simulator.WdaLaunchFailed), retry)

    def test_cold_accessibility_retry_is_scoped_and_bounded(self):
        steps = ios_simulator.counter_steps("counter.app", "artifacts/counter.apk", "sim", True, True)
        with tempfile.TemporaryDirectory() as home:
            log = Path(home) / "appium.log"
            env = dict(IOS_TEST_RETRY_AX="1", MOBILE_APPIUM_LOG=str(log))
            timeout = "The test runner failed to initialize for UI testing. Timed out while loading Accessibility."
            notice = ("Failed to initialize for UI testing: Error Domain=XCTDaemonErrorDomain Code=18 "
                      '"Timed out waiting for AX loaded notification"')
            for detail, enabled, attempts in [(timeout, "1", 2), (timeout, "0", 1),
                                               (notice, "1", 2), (notice, "0", 1),
                                               ("Build failed", "1", 1), ("", "1", 1),
                                               (timeout.replace(". Timed", ".\nTimed"), "1", 1)]:
                with self.subTest(detail=detail, enabled=enabled):
                    log.write_text(detail, encoding="utf-8")
                    env["IOS_TEST_RETRY_AX"] = enabled
                    with (patch.object(ios_simulator, "run_mcp", side_effect=ios_simulator.WdaLaunchFailed) as call,
                          patch.object(ios_simulator.sys, "stdout", new_callable=io.StringIO)):
                        with self.assertRaises(ios_simulator.WdaLaunchFailed):
                            ios_simulator.run_checked_pair("runner", env, steps)
                    self.assertEqual(call.call_count, attempts)
                    for args, kwargs in call.call_args_list:
                        self.assertEqual(args, ("runner", env, steps))
                        self.assertGreater(kwargs["timeout"], 0)
                        self.assertLessEqual(kwargs["timeout"], 1800)

    def test_successful_accessibility_handshake_uses_the_remaining_budget(self):
        steps = ios_simulator.counter_steps("counter.app", "artifacts/counter.apk", "sim", True, True)
        with tempfile.TemporaryDirectory() as home:
            log = Path(home) / "appium.log"
            log.write_text("Failed to initialize for UI testing. Timed out while loading Accessibility.")
            env = dict(IOS_TEST_RETRY_AX="1", MOBILE_APPIUM_LOG=str(log))
            with (patch.object(ios_simulator, "run_mcp", side_effect=[ios_simulator.WdaLaunchFailed, "ok"]) as call,
                  patch.object(ios_simulator.sys, "stdout", new_callable=io.StringIO),
                  patch.object(ios_simulator.time, "monotonic", side_effect=[100, 510])):
                self.assertEqual(ios_simulator.run_checked_pair("runner", env, steps), "ok")
            self.assertEqual([item.kwargs["timeout"] for item in call.call_args_list], [1800, 1390])

    def test_failed_warm_boot_still_shuts_down_the_selected_phone(self):
        self.assertEqual(self.commands(fail_at=3), ["bootstatus", "shutdown", "bootstatus", "shutdown"])
