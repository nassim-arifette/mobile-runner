"""Verify the paired CI gate and its workload without a runner or SDK."""
from pathlib import Path
import tempfile
import unittest
from unittest.mock import Mock

import benchmark_regression as bench


def trials(metric, before, after):
    rows = []
    for i, variant in enumerate(bench.ORDER):
        sample = dict(variant=variant, matrix_ms=100, snapshot_ms=50, runner_pss_mib=4, backend_reads=24)
        sample[metric] = before if variant == "A" else after[i // 2]
        rows.append(sample)
    return rows


class BenchmarkRegressionTest(unittest.TestCase):
    def test_comparison_respects_pair_direction_and_tolerates_two_outliers(self):
        for values, expected in (([150, 100, 100, 200], False), ([150, 136, 100, 200], True)):
            rows = trials("matrix_ms", 100, values)
            result = bench.compare("android", rows)["matrix_ms"]
            self.assertEqual(result["before"], 100)
            self.assertEqual(result["pairs_over_budget"], 2 + int(expected))
            self.assertIs(result["regression"], expected)

    def test_relative_and_absolute_tolerances_must_both_be_exceeded(self):
        for platform, metric, before, after, regressed in (
            ("android", "snapshot_ms", 1, 8, False),
            ("x86sim", "snapshot_ms", 1, 8, True),
            ("x86sim", "snapshot_ms", 10, 13, False),
            ("x86sim", "runner_pss_mib", 3, 4, False),
            ("android", "runner_pss_mib", 10, 12.1, True),
            ("android", "backend_reads", 24, 16, False),
            ("x86sim", "backend_reads", 16, 17, True),
        ):
            with self.subTest(platform=platform, metric=metric, after=after):
                result = bench.compare(platform, trials(metric, before, [after] * 4))
                self.assertIs(result[metric]["regression"], regressed)

    def test_incomplete_or_reordered_pairs_are_invalid(self):
        rows = trials("backend_reads", 24, [16] * 4)
        for bad in (rows[:-1], sorted(rows, key=lambda x: x["variant"])):
            with self.assertRaises(ValueError):
                bench.compare("android", bad)

    def test_only_ui_reads_count(self):
        fixture = Mock()
        fixture.calls.return_value = [(7, "phones_list", {}), (7, "snapshot", {})]
        self.assertEqual(bench.read_count(fixture, "x86sim"), 1)
        with tempfile.TemporaryDirectory() as home:
            fixture.root = Path(home)
            (fixture.root / "events").write_text(
                '["ready","serial"]\n["adb","serial",["shell","getprop","sys.boot_completed"]]\n'
                '["adb","serial",["shell","uiautomator dump /tmp/file.xml"]]\n'
            )
            self.assertEqual(bench.read_count(fixture, "android"), 1)

    def test_verified_page_requires_two_independent_reads(self):
        fixture = Mock()
        page = {"elements": [{"label": "Saved ✓ 東京"}]}
        row = dict(ok=True, completed=1, snapshot=page)
        matrix = dict(ok=True, results=[row])
        fixture.value.side_effect = [matrix, page]
        bench.iteration(fixture, "Saved ✓ 東京", Mock(side_effect=[0, 1, 2]))
        for reads in ([0, 0], [0, 1, 1]):
            fixture.value.side_effect = [matrix, page]
            with self.assertRaisesRegex(RuntimeError, "skipped"):
                bench.iteration(fixture, "Saved ✓ 東京", Mock(side_effect=reads))
        fixture.value.side_effect = [matrix, {"elements": []}]
        with self.assertRaisesRegex(RuntimeError, "verified label"):
            bench.iteration(fixture, "Saved ✓ 東京", Mock(side_effect=[0, 1, 2]))


if __name__ == "__main__":
    unittest.main()
