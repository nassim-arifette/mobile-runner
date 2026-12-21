"""Verify live benchmark correctness without booting a device."""
import json
from pathlib import Path
import struct
import tempfile
import unittest
from unittest.mock import Mock, patch

import live_counter as live


class LiveCounterTest(unittest.TestCase):
    def setUp(self):
        self.ref = {"target": "pixel", "session": 14}
        self.page = {"elements": [{"label": "Count 4"}]}
        self.row = {"ok": True, "completed": 2, "snapshot": self.page}
        self.report = {"ok": True, "results": [self.row]}

    def test_confirmed_increment_checks_the_independent_page(self):
        call = Mock(side_effect=[self.report, {"elements": [{"label": "Count 40"}]}])
        with self.assertRaisesRegex(RuntimeError, "Count 4"):
            live.increment(call, self.ref, "unused", 3)
        self.assertEqual(call.call_count, 2)
        args = call.call_args_list[0].kwargs
        self.assertEqual(args["sessions"], {"pixel": 14})
        self.assertEqual([s["name"] for s in args["steps"]], ["tap_element", "wait_for"])
        self.assertTrue(args["preflight"])
        call.assert_called_with("snapshot", **self.ref, limit=40)

    def test_incomplete_matrix_cannot_be_replayed_or_timed_as_success(self):
        self.row["completed"] = 1
        call = Mock(return_value=self.report)
        with self.assertRaisesRegex(RuntimeError, "No replay"):
            live.increment(call, self.ref, "unused", 3)
        call.assert_called_once()

    def test_expectation_is_a_separate_read_only_probe(self):
        self.row["completed"] = 1
        call = Mock(return_value=self.report)
        self.assertGreaterEqual(live.expectation(call, self.ref, 4), 0)
        step, = call.call_args.kwargs["steps"]
        self.assertEqual(step["name"], "wait_for")
        self.assertEqual(step["arguments"]["expect"], {"visible": {"label": "Count 4"}})

    @patch("live_counter.studio")
    def test_preview_requires_live_request_and_bounded_dimensions(self, studio):
        prefix = b"\x89PNG\r\n\x1a\n\0\0\0\rIHDR"
        suffix = b"\0\0\0\0IEND\xaeB\x60\x82"
        for bad in (b"", prefix, prefix + struct.pack(">II", 385, 600) + bytes(12) + suffix):
            studio.return_value = bad
            with self.assertRaises(RuntimeError):
                live.preview("unused", "pixel")
        studio.assert_called_with("unused", "/preview", {"target": "pixel", "live": True, "max_width": 384})

    def test_frozen_preview_fails_and_p95_uses_nearest_rank(self):
        rows = [dict(frame="unchanged", matrix_ms=i, preview_ms=i, snapshot_ms=i, loop_ms=i * 3)
                for i in range(1, 21)]
        with self.assertRaisesRegex(RuntimeError, "never changed"):
            live.summarize(rows, [9])
        rows[-1]["frame"] = "changed"
        result = live.summarize(rows, [4, 6])
        self.assertEqual(result["loop_ms"], {"median": 31.5, "p95": 57})
        self.assertEqual(result["expect_ms"], {"median": 5, "p95": 6})

    @patch("live_counter.time.sleep")
    @patch("live_counter.studio")
    def test_device_report_uses_text_sessions_and_checks_each_gesture(self, studio, _sleep):
        count = 0

        def request(name, **args):
            nonlocal count
            if name == "start_android":
                self.assertTrue(args["read_only"])
                return {"owned": True, "info": {"ui_reader": "instrumentation"}}
            if name == "sessions":
                return [self.ref]
            if name == "run_matrix":
                self.assertEqual(args["sessions"], {"pixel": 14})
                steps = args["steps"]
                if steps[0]["name"] == "tap_element":
                    self.assertEqual(steps[0]["arguments"]["label"], f"Count {count}")
                    count += 1
                else:
                    self.assertEqual(steps[0]["arguments"]["expect"]["visible"]["label"], "Count 23")
                return dict(ok=True, results=[dict(ok=True, completed=len(steps), snapshot=request("snapshot"))])
            if name == "snapshot":
                return dict(elements=[{"label": f"Count {count}"}])
            self.assertIn(name, {"install", "launch", "wait_for", "stop"})
            return {}

        def respond(url, path, data):
            if path == "/profile":
                return b'{"session":14,"state":"ready","memory_kind":"pss","memory_mib":1024}'
            return (b"\x89PNG\r\n\x1a\n\0\0\0\rIHDR" + struct.pack(">II", 384, 683)
                    + bytes(12) + bytes([count]) + b"\0\0\0\0IEND\xaeB\x60\x82")

        studio.side_effect = respond
        with tempfile.TemporaryDirectory() as output:
            report = Path(output) / "reports" / "android.json"
            with patch("builtins.print"):
                live.measure_live(request, "unused", "Pixel", Path(__file__), report)
            rows = json.loads(report.read_text(encoding="utf-8"))
            self.assertEqual([r["count"] for r in rows["samples"]], list(range(4, 24)))
            self.assertEqual(len(rows["expect_ms"]), 10)
            self.assertEqual(rows["memory_mib"], 1024)
