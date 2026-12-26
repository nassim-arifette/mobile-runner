"""Verify paired memory measurements without launching devices or waiting."""
import ctypes
import json
import unittest
from unittest.mock import Mock, patch

import farm_pair as pair


class PairTests(unittest.TestCase):
    def setUp(self):
        self.names = ["phone-β", "測定"]
        self.now = 0.0
        self.batch_starts = []
        self.room = self.replace(pair, "headroom", return_value=(2000, 4000))
        self.replace(pair.time, "perf_counter", side_effect=lambda: self.now)
        self.replace(pair.time, "sleep", side_effect=self.advance)
        self.processes = Mock(return_value=("654327", "654328"))
        self.trim = Mock(return_value=.12)
        self.values = [(110, 100), (40, 100), (60, 110)]

    def replace(self, module, name, **kwargs):
        handle = patch.object(module, name, **kwargs)
        self.addCleanup(handle.stop)
        return handle.start()

    def advance(self, seconds):
        self.assertGreater(seconds, 0)
        self.assertLessEqual(seconds, 2)
        self.now += seconds

    def batch(self, number):
        self.assertEqual(number, len(self.batch_starts) + 1)
        self.batch_starts.append(self.now)
        self.now += .25
        return .25

    def sample(self):
        values = self.values[len(self.batch_starts)]
        return {k: {"resident": {"private_mib": value}, "private_commit_mib": 1000, "state": "ready"}
                for k, value in zip(self.names, values)}

    def compare(self, interval=30000):
        return pair.compare(self.names, 3, interval, 768, measure=self.sample,
                            processes=self.processes, trim_first=self.trim, run_batch=self.batch)

    def test_schedule_and_gap_relative_to_an_uneven_baseline(self):
        trace = self.compare()
        self.trim.assert_called_once_with()
        self.assertEqual([trace["trimmed"], trace["control"]], self.names)
        self.assertEqual(trace["before"]["private_gap_mib"], -10)
        self.assertEqual([s["count"] for s in trace["samples"]], [21, 31])
        self.assertEqual([s["gap_change_mib"] for s in trace["samples"]], [70, 60])
        self.assertEqual([s["batch_start_s"] for s in trace["samples"]], [0, 30])
        self.assertEqual([s["batch_seconds"] for s in trace["samples"]], [.25, .25])
        self.assertNotIn("654327", json.dumps(trace))

    def test_zero_spacing_still_requires_fresh_readings(self):
        self.compare(0)
        self.assertAlmostEqual(self.batch_starts[1] - self.batch_starts[0], 1.1)

    def test_a_slow_batch_delays_the_next_one_without_skipping_input(self):
        def slow_batch(number):
            self.batch(number)
            self.now += 3
            return 3.25

        trace = pair.compare(self.names, 3, 1500, 768, measure=self.sample,
                             processes=self.processes, trim_first=self.trim, run_batch=slow_batch)
        self.assertEqual([s["batch_start_s"] for s in trace["samples"]], [0, 3.25])
        self.assertEqual([s["count"] for s in trace["samples"]], [21, 31])

    def test_stop_before_trim_on_incomplete_or_invalid_memory(self):
        for missing in (None, float("nan"), -1):
            self.values[0] = (100, missing)
            with self.subTest(missing=missing), self.assertRaisesRegex(RuntimeError, "Incomplete"):
                self.compare()
        self.trim.assert_not_called()
        self.assertFalse(self.batch_starts)

    def test_stop_during_interval_instead_of_waiting_under_pressure(self):
        for low in ((650, 4000), (2000, 650)):
            self.now = 0
            self.batch_starts.clear()
            self.room.side_effect = lambda: low if self.now >= 5 else (2000, 4000)
            with self.subTest(low=low), self.assertRaisesRegex(RuntimeError, "reserve"):
                self.compare()
            self.assertLess(self.now, 8)
            self.assertEqual(len(self.batch_starts), 1)

    def test_check_host_reserve_after_the_last_process_query(self):
        def read_processes():
            if len(self.batch_starts) == 2:
                self.room.return_value = (800, 700)
            return ("1", "2")

        self.processes.side_effect = read_processes
        with self.assertRaisesRegex(RuntimeError, "reserve"):
            self.compare()
        self.assertEqual(len(self.batch_starts), 2)

    def test_stop_on_process_replacement_without_replaying_the_batch(self):
        self.processes.side_effect = [("1", "2"), ("1", "2"), ("1", "3")]
        with self.assertRaisesRegex(RuntimeError, "processes changed"):
            self.compare()
        self.assertEqual(len(self.batch_starts), 1)
        self.trim.assert_called_once_with()


class WindowsAccountingTests(unittest.TestCase):
    def test_use_free_physical_and_remaining_commit_in_mib(self):
        def query(pointer, size):
            self.assertEqual(size, ctypes.sizeof(pair.PerformanceInfo))
            info = ctypes.cast(pointer, ctypes.POINTER(pair.PerformanceInfo)).contents
            info.available = 512
            info.commit_total, info.commit_limit = 2048, 2816
            info.page_size = 4096
            return 1

        with patch.object(ctypes, "windll", create=True) as dll:
            dll.psapi.GetPerformanceInfo.side_effect = [0]
            with self.assertRaisesRegex(RuntimeError, "Cannot check"):
                pair.headroom()
            dll.psapi.GetPerformanceInfo.side_effect = query
            self.assertEqual(pair.headroom(), (2, 3))
