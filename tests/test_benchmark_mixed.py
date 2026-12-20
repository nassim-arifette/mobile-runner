"""Check paired scheduling, UI confirmation and startup budgets without a device."""
import io
import json
from pathlib import Path
import queue
import time
from types import SimpleNamespace
import unittest
from unittest.mock import Mock, patch

import benchmark_mixed as mixed
import benchmark_x86sim as bench


class MixedTest(unittest.TestCase):
    def setUp(self):
        self.client = object.__new__(bench.Counter)
        self.client.seq = 0
        self.client.replies = queue.Queue()
        self.client.proc = SimpleNamespace(stdin=io.BytesIO())

    def reply(self, seq, result):
        packet = dict(id=seq, result=dict(content=[dict(type="text", text=json.dumps(result))]))
        self.client.replies.put((time.perf_counter(), json.dumps(packet)))

    @patch.object(mixed, "emit")
    @patch.object(bench, "reclaim_cache")
    @patch.object(bench, "slice_stats")
    def test_idle_reclaim_preserves_cache_and_respects_budget(self, stats, reclaim, emit):
        for size, requested in [(799, 0), (870, 70), (1450, 512)]:
            stats.return_value = dict(file_mib=size, events=["oom_kill 0"])
            mixed.reclaim_idle("slice", 512, "idle_refill")
            if requested:
                reclaim.assert_called_once_with("slice", requested, "idle_refill")
            else:
                reclaim.assert_not_called()
            reclaim.reset_mock()
        stats.return_value = dict(file_mib=1400, events=["oom_kill 1"])
        mixed.reclaim_idle("slice", 512, "idle_refill")
        reclaim.assert_not_called()

    @patch.object(mixed, "emit")
    @patch.object(mixed.subprocess, "check_output")
    @patch.object(mixed.shutil, "which", return_value="adb")
    def test_diagnostics_only_report_guest_health(self, which, read, emit):
        mixed.android_diagnostics(SimpleNamespace(android_serial="usb-device"))
        read.assert_not_called()
        read.return_value = "MemTotal: 1245488 kB\nmWakefulness=Awake\ncounter_alive\nprivate output"
        mixed.android_diagnostics(SimpleNamespace(android_serial="emulator-5554"))
        emit.assert_called_once_with("android_diagnostics", memory_kib={"MemTotal": 1245488},
                                     awake=True, counter_alive=True, reader_alive=False)

    def test_requires_persistent_reader_on_disposable_android(self):
        for i, (owned, reader) in enumerate([(False, "instrumentation"), (True, None)], 1):
            self.reply(i, dict(owned=owned, info=dict(ui_reader=reader)))
            with self.assertRaisesRegex(RuntimeError, "UI reader"):
                self.client.call("android", "start_android", avd="test", read_only=True)

    @patch.dict(bench.os.environ, {"MOBILE_ANDROID_UI_TAP": "1"})
    def test_confirm_requested_input_path(self):
        self.reply(1, dict(owned=True, info=dict(ui_reader="instrumentation")))
        with self.assertRaisesRegex(RuntimeError, "tap backend"):
            self.client.call("android", "start_android", avd="test", read_only=True)

    @patch.object(mixed, "emit")
    def test_parallel_install_only_observes_ios_and_accepts_reversed_responses(self, emit):
        self.reply(2, "visible")
        self.reply(1, "installed")
        mixed.install_and_observe(self.client, Path("counter.apk"), 7)
        android, ios = [json.loads(line)["params"] for line in self.client.proc.stdin.getvalue().splitlines()]
        self.assertEqual((android["name"], android["arguments"]["target"]), ("install", "android"))
        self.assertEqual(ios, dict(name="wait_for", arguments=dict(target="ios", label="Count 7", timeout_ms=30000)))
        self.assertEqual(set(emit.call_args.kwargs["ms"]), {"ios", "android"})

    def test_reject_stale_snapshot_even_on_success(self):
        counts = {"ios": 1}
        row = dict(target="ios", ok=True, completed=2, snapshot=dict(elements=[{"label": "Count 20"}]))
        self.reply(1, dict(ok=True, results=[row]))
        with self.assertRaisesRegex(RuntimeError, "Missing Count 2"):
            self.client.increment(counts, counts, observe=True)
        self.assertEqual(counts, {"ios": 1})
        request, = self.client.proc.stdin.getvalue().splitlines()
        self.assertIn("snapshot", json.loads(request)["params"]["arguments"])

    @patch.object(mixed, "emit")
    @patch.object(mixed, "windows_snapshot", return_value={})
    def test_sequential_and_parallel_preserve_both_counts(self, snapshot, emit):
        counts = {"ios": 2, "android": 1}
        agent = Mock()
        groups = []

        def tap(state, targets, *, observe):
            self.assertTrue(observe)
            groups.append(targets)
            for name in targets:
                state[name] += 1
            return {name: 10 for name in targets}

        agent.increment.side_effect = tap
        mixed.measure_pair(agent, counts, 4, Path("host.csv"))
        self.assertEqual(counts, {"ios": 10, "android": 9})
        agent.verify.assert_called_once_with(counts)
        self.assertEqual(groups[:6], [("ios",), ("android",), mixed.TARGETS,
                                      mixed.TARGETS, ("ios",), ("android",)])
        self.assertEqual(groups[6:9], [("android",), ("ios",), mixed.TARGETS[::-1]])
        for result in emit.call_args.kwargs["modes"].values():
            self.assertEqual([result[t]["n"] for t in ("android", "ios", "both")], [4, 4, 4])

    @patch.object(mixed, "emit")
    @patch("linux_host_stats.LinuxStats")
    def test_native_pair_validates_android_then_starts_ios_once(self, stats, emit):
        stats.available_mib.return_value = 13000
        stats.return_value.__enter__.return_value.summary.return_value = {}
        args = SimpleNamespace(phones=["test"], windows_csv=None, reserve_mib=1536,
                               ios_budget_mib=None, android_budget_mib=None, linux_ram_mib=(4096, 8192),
                               linux_ios_first=False,
                               ipa=Path("counter.ipa"), apk=Path("counter.apk"), avd="Test", rounds=2,
                               reclaim_mib=0, idle_reclaim_mib=0, admission_wait=0)
        agent = Mock()

        def tap(counts, targets, *, observe):
            self.assertTrue(observe)
            for name in targets:
                counts[name] += 1
            return {name: 10 for name in targets}

        agent.increment.side_effect = tap
        mixed.run(agent, args)
        calls = [c.args for c in agent.call.call_args_list]
        self.assertEqual([x for x in calls if x[1].startswith("start")],
                         [("android", "start_android"), ("ios", "start_ios")])
        self.assertEqual(calls[-2:], [("ios", "stop"), ("android", "stop")])
        self.assertEqual(agent.verify.call_args.args[0], {"ios": 6, "android": 9})
        agent.batch_calls.assert_not_called()
        self.assertEqual(stats.available_mib.call_count, 2)

        args.linux_ios_first = True
        args.start_budget_mib = None
        agent.reset_mock()
        agent.batch_calls.return_value = {"android": 30, "ios": 12}
        mixed.run(agent, args)
        calls = [c.args for c in agent.call.call_args_list]
        self.assertEqual([x for x in calls if x[1].startswith("start")],
                         [("ios", "start_ios"), ("android", "start_android")])
        self.assertEqual(calls[-2:], [("android", "stop"), ("ios", "stop")])
        self.assertEqual(agent.verify.call_args.args[0], {"ios": 6, "android": 5})
        self.assertEqual(agent.batch_calls.call_args.args[0]["ios"][1]["label"], "Count 1")
        self.assertEqual(stats.available_mib.call_count, 4)

    @patch.object(mixed, "emit")
    @patch("linux_host_stats.LinuxStats")
    def test_native_ios_first_defers_android_until_a_verified_gesture(self, stats, emit):
        stats.available_mib.return_value = 13000
        stats.return_value.__enter__.return_value.summary.return_value = {}
        args = SimpleNamespace(phones=["test"], windows_csv=None, reserve_mib=1536,
                               ios_budget_mib=None, android_budget_mib=None, linux_ram_mib=(4096, 8192),
                               linux_ios_first=True, start_budget_mib=None,
                               ipa=Path("counter.ipa"), apk=Path("counter.apk"), avd="Test", rounds=2,
                               reclaim_mib=0, idle_reclaim_mib=0, admission_wait=0)
        agent = Mock()
        agent.increment.side_effect = RuntimeError("unverified iOS warmup")
        with self.assertRaisesRegex(RuntimeError, "unverified iOS warmup"):
            mixed.run(agent, args)
        self.assertEqual([c.args[1] for c in agent.call.call_args_list],
                         ["start_ios", "install", "launch", "wait_for"])
        self.assertEqual(stats.available_mib.call_count, 1)

    @patch.object(mixed, "emit")
    @patch("linux_host_stats.LinuxStats.available_mib", return_value=6500)
    def test_native_admission_reserves_memory_for_the_host(self, available, emit):
        args = SimpleNamespace(windows_csv=None, reserve_mib=2000, linux_ram_mib=(3000, 5000))
        mixed.check_admission(args, "android", None)
        with self.assertRaises(bench.MemoryAbort):
            mixed.check_admission(args, "ios", None)

    @patch.object(mixed, "emit")
    @patch.object(bench, "report_host")
    @patch.object(mixed, "check_headroom", side_effect=[None, bench.MemoryAbort("low commit")])
    def test_avoid_android_boot_under_pressure(self, headroom, report_host, emit):
        args = SimpleNamespace(phones=["test"], windows_csv=Path("host.csv"), reserve_mib=1536,
                               start_budget_mib=(3300, 3300), android_budget_mib=(1800, 2200),
                               ipa=Path("counter.ipa"), reclaim_mib=0, idle_reclaim_mib=0, admission_wait=0,
                               ios_budget_mib=None)
        agent = Mock()
        with self.assertRaisesRegex(bench.MemoryAbort, "low commit"):
            mixed.run(agent, args)
        self.assertEqual([c.args[1] for c in agent.call.call_args_list],
                         ["start_ios", "install", "launch", "wait_for"])


if __name__ == "__main__":
    unittest.main()
