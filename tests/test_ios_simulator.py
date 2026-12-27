"""Exercise the hosted iPhone boot sequence without requiring Xcode."""
import io
import json
import os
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

    def test_failed_warm_boot_still_shuts_down_the_selected_phone(self):
        self.assertEqual(self.commands(fail_at=3), ["bootstatus", "shutdown", "bootstatus", "shutdown"])
