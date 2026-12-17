"""Verify benchmark accounting without an Apple runtime."""
import io
import json
import queue
import time
import unittest
from types import SimpleNamespace
from unittest.mock import Mock, patch
from pathlib import Path
from tempfile import TemporaryDirectory

import benchmark_x86sim as bench


class BenchmarkTest(unittest.TestCase):
    def setUp(self):
        self.client = object.__new__(bench.Counter)
        self.client.seq = 0
        self.client.replies = queue.Queue()
        self.client.proc = SimpleNamespace(stdin=io.BytesIO())

    def reply(self, seq, target, ok=True):
        row = dict(target=target, completed=2 if ok else 1, ok=ok)
        report = dict(ok=ok, results=[row])
        content = [dict(type="text", text=json.dumps(report))]
        self.client.replies.put((time.monotonic(), json.dumps(dict(id=seq, result=dict(content=content)))))

    def test_out_of_order_targets_have_independent_labels(self):
        counts = {"a": 21, "b": 0}
        self.reply(2, "b")
        self.reply(1, "a")
        self.client.increment(counts, counts)
        self.assertEqual(counts, {"a": 22, "b": 1})
        requests = [json.loads(line) for line in self.client.proc.stdin.getvalue().splitlines()]
        for request, (name, value) in zip(requests, counts.items(), strict=True):
            args = request["params"]["arguments"]
            self.assertEqual(args["targets"], [name])
            self.assertEqual([s["arguments"]["label"] for s in args["steps"]],
                             [f"Count {value - 1}", f"Count {value}"])

    def test_unverified_tap_is_never_retried(self):
        counts = {"a": 1}
        self.reply(1, "a", False)
        with self.assertRaises(RuntimeError):
            self.client.increment(counts, counts)
        self.assertEqual(len(self.client.proc.stdin.getvalue().splitlines()), 1)
        self.assertEqual(counts, {"a": 1})

    def test_reject_misrouted_reply(self):
        self.reply(1, "b")
        with self.assertRaises(RuntimeError):
            self.client.increment({"a": 1}, ["a"])

    @patch.object(bench, "cli")
    def test_refuse_a_running_device_before_setup(self, cli):
        cli.return_value = json.dumps(dict(phones=[dict(name="qa", state="running", installed=True)]))
        with self.assertRaises(RuntimeError):
            bench.check_off(["qa"])

    def test_p95_nearest_rank(self):
        self.assertEqual(bench.timings(range(1, 21)), dict(n=20, median_ms=10.5, p95_ms=19))

    @patch.object(bench, "emit")
    @patch.object(time, "sleep")
    def test_only_initial_catalog_read_is_repeated(self, sleep, emit):
        agent = Mock()
        agent.call.side_effect = [RuntimeError("x86Sim snapshot: a: no app answers"), None]
        bench.wait_for_catalog(agent, "a")
        self.assertEqual(len(agent.call.call_args_list), 2)
        for request in agent.call.call_args_list:
            self.assertEqual(request.args, ("a", "wait_for"))
            self.assertEqual(request.kwargs["label"], "Sauce Labs Backpack - Black")
            self.assertTrue(0 < request.kwargs["timeout_ms"] <= 60000)
        sleep.assert_called_once()
        emit.assert_called_once_with("catalog_pending", target="a")

    @patch.object(time, "monotonic", side_effect=[0, 0, 61])
    @patch.object(time, "sleep")
    @patch.object(bench, "emit")
    def test_catalog_wait_is_bounded(self, emit, sleep, clock):
        agent = Mock()
        agent.call.side_effect = RuntimeError("x86Sim snapshot: a: no app answers")
        with self.assertRaises(TimeoutError):
            bench.wait_for_catalog(agent, "a")
        agent.call.assert_called_once()

    def test_catalog_errors_are_visible(self):
        agent = Mock()
        agent.call.side_effect = RuntimeError("unrecognized label")
        with self.assertRaisesRegex(RuntimeError, "unrecognized label"):
            bench.wait_for_catalog(agent, "a")
        agent.call.assert_called_once()

    @patch.object(time, "time_ns", return_value=6500 * 1_000_000)
    def test_pair_requires_fresh_samples_above_floor_when_enabled(self, clock):
        bench.check_headroom(None, 0)
        with TemporaryDirectory() as directory:
            path = Path(directory) / "host.csv"
            header = "unix_ms,available_mib,commit_free_mib,wsl_working_set_mib\n"
            path.write_text(header + "2000,2400,2900,1000\n")
            with self.assertRaisesRegex(RuntimeError, "stale"):
                bench.check_headroom(path, 1536)
            path.write_text(header + "3000,1500,2900,1000\n5000,2400,2700,1100\n")
            with self.assertRaisesRegex(RuntimeError, "below"):
                bench.check_headroom(path, 1536)
            bench.check_headroom(path, 1500)

    @patch.object(time, "time_ns", return_value=6500 * 1_000_000)
    def test_memory_window_excludes_old_and_incomplete_rows(self, clock):
        with TemporaryDirectory() as directory:
            path = Path(directory) / "host.csv"
            path.write_bytes(b"unix_ms,available_mib,commit_free_mib,wsl_working_set_mib\r\n"
                             b"500,400,300,1200\r\n2000,2400,2900,\r\n"
                             b"6000,2100,3000,3500\r\n6500,100,100,1")
            self.assertEqual(bench.windows_snapshot(path, 1000), dict(
                samples=2, min_available_mib=2100, min_commit_free_mib=2900, max_gap_ms=4000))
            self.assertIsNone(bench.windows_snapshot(path, 6200))


if __name__ == "__main__":
    unittest.main()
