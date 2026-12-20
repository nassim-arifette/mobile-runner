"""Verify Linux resource accounting without a live device or Linux host."""
from pathlib import Path
from tempfile import TemporaryDirectory
import unittest

from linux_host_stats import LinuxStats


class LinuxStatsTest(unittest.TestCase):
    def setUp(self):
        directory = TemporaryDirectory()
        self.addCleanup(directory.cleanup)
        self.root = Path(directory.name)
        self.stats = LinuxStats(self.root, self.root / "groups")
        (self.root / "meminfo").write_text("MemAvailable: 8192 kB\nSwapTotal: 4096 kB\nSwapFree: 4096 kB\n")
        (self.root / "stat").write_text("cpu  50 0 50 300 30 0 0 0 10 0\n")

    def test_endpoints_and_parent_limit(self):
        (self.root / "self").mkdir()
        (self.root / "self/cgroup").write_text("0::/parent/worker\n")
        parent = self.root / "groups/parent"
        (parent / "worker").mkdir(parents=True)
        (parent / "worker/memory.max").write_text("max\n")
        (parent / "memory.max").write_text(str(8 << 20))
        (parent / "memory.current").write_text(str(5 << 20))
        with self.stats as stats:
            (parent / "memory.current").write_text(str(7 << 20))
            (self.root / "stat").write_text("cpu  70 0 50 370 40 0 0 0 20 0\n")
            (self.root / "meminfo").write_text("MemAvailable: 6144 kB\nSwapTotal: 4096 kB\nSwapFree: 2048 kB\n")
        report = stats.summary()
        self.assertGreaterEqual(report.pop("count"), 2)
        self.assertEqual(report, dict(min_available_mib=6, peak_swap_mib=2, cpu_busy_pct=20.0,
                                      min_cgroup_headroom_mib=1))

    def test_no_cgroup_and_no_clock_ticks(self):
        with self.stats as stats:
            self.assertNotIn("min_cgroup_headroom_mib", stats.summary())
        self.assertIsNone(stats.summary()["cpu_busy_pct"])
