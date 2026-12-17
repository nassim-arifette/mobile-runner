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

    def test_requires_persistent_reader_on_disposable_android(self):
        for i, (owned, reader) in enumerate([(False, "instrumentation"), (True, None)], 1):
            self.reply(i, dict(owned=owned, info=dict(ui_reader=reader)))
            with self.assertRaisesRegex(RuntimeError, "UI reader"):
                self.client.call("android", "start_android", avd="test", read_only=True)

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
    @patch.object(bench, "report_host")
    @patch.object(mixed, "check_headroom", side_effect=[None, bench.MemoryAbort("low commit")])
    def test_avoid_android_boot_under_pressure(self, headroom, report_host, emit):
        args = SimpleNamespace(phones=["test"], windows_csv=Path("host.csv"), reserve_mib=1536,
                               start_budget_mib=(3300, 3300), android_budget_mib=(1800, 2200),
                               ipa=Path("counter.ipa"), reclaim_mib=0, admission_wait=0)
        agent = Mock()
        with self.assertRaisesRegex(bench.MemoryAbort, "low commit"):
            mixed.run(agent, args)
        self.assertEqual([c.args[1] for c in agent.call.call_args_list],
                         ["start_ios", "install", "launch", "wait_for"])


if __name__ == "__main__":
    unittest.main()
