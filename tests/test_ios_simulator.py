"""Exercise the hosted iPhone boot sequence without requiring Xcode."""
import os
import unittest
from subprocess import CompletedProcess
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
              patch.object(ios_simulator, "choose_phone", return_value=phone),
              patch.object(ios_simulator, "exercise", side_effect=lambda *args: events.append("matrix")),
              patch.object(ios_simulator.subprocess, "run", side_effect=simctl)):
            if fail_at:
                with self.assertRaises(TimeoutError):
                    ios_simulator.main("runner", "counter.app", "counter.apk")
            else:
                ios_simulator.main("runner", "counter.app", "counter.apk" if pair else None)
        return events

    def test_only_migrated_iphone_first_pair_reboots_before_the_matrix(self):
        self.assertEqual(self.commands(), ["bootstatus", "shutdown", "bootstatus", "matrix", "shutdown"])
        self.assertEqual(self.commands(reboot=False), ["bootstatus", "matrix", "shutdown"])
        self.assertEqual(self.commands(pair=False), ["bootstatus", "matrix", "shutdown"])
        self.assertEqual(self.commands(first=False), ["bootstatus", "shutdown", "matrix", "shutdown"])

    def test_failed_warm_boot_still_shuts_down_the_selected_phone(self):
        self.assertEqual(self.commands(fail_at=3), ["bootstatus", "shutdown", "bootstatus", "shutdown"])
