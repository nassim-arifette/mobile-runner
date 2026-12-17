"""Offline tests for the WSL sampler. No simulator or Linux host required."""
import io
import json
import subprocess
import sys
import unittest
from unittest.mock import patch

import x86sim_metrics as metrics


def inventory(name, pids):
    rows = [{"host_pid": pid, "pss_mb": 7.5} for pid in pids]
    return json.dumps(dict(schema=1, phone=name, total=len(rows), processes=rows))


def read_proc(path):
    if path.name == "meminfo":
        return "MemAvailable: 8192 kB\nSwapTotal: 3072 kB\nSwapFree: 1024 kB"
    if path.name == "stat":
        return "cpu 10 5 4 20 1 1 1 2 3 4\ncpu0 123"
    if path.name == "comm":
        return "SpringBoard\n" if path.parent.name == "1" else "lsd\n"
    if path.name == "maps":
        return "\n".join([
            "1-2 r--p 0000 08:02 11 /iOS 27.2/dyld_shared_cache_arm64",
            "2-3 r-xp 1000 08:02 11 /iOS 27.2/dyld_shared_cache_arm64",
            "3-4 r-xp 0000 08:02 12 /cache/code.aot",
            "4-5 r--p 0000 08:02 13 /other/file",
            "5-6 rw-p 0000 00:00 0",
            "6-7 r--p 0000 08:02 14 /iOS 27.2/dyld_sim_shared_cache_arm64.01",
            "7-8 r--p 0000 08:02 15 /cache/code.aot.abc.map.idx",
        ])
    if path.parent.name == "11":
        raise FileNotFoundError
    if path.parent.name == "12":
        raise PermissionError
    return "Pss: 2048 kB\nPss_Anon: 1024 kB\nPrivate_Dirty: 512 kB\nShared_Clean: 1536 kB"


@patch("pathlib.Path.read_text", read_proc)
@patch("subprocess.check_output")
class MetricsTest(unittest.TestCase):
    def test_inactive_second_phone_invalidates_only_the_total(self, ps):
        phones = [{"name": "a", "state": "starting"}, {"name": "b", "state": "off"}]
        ps.side_effect = [json.dumps({"phones": phones}), inventory("a", [1])]
        with patch("sys.argv", ["metrics", "a", "b"]), patch("builtins.print") as output:
            metrics.main()
        row = json.loads(output.call_args.args[0])
        self.assertIsNone(row["pss_mib"])
        self.assertEqual(row["phones"]["a"]["pss_mib"], 2)
        self.assertEqual(row["states"]["b"]["state"], "off")
        self.assertEqual(ps.call_count, 2)

    def test_backing_files_are_unique_and_not_summed_as_memory(self, ps):
        ps.side_effect = [inventory("a", [1]), inventory("b", [2])]
        data = metrics.sample(["a", "b"], mappings=True)
        self.assertEqual(data["phones"]["a"]["springboard_files"], [
            ("08:02", "11", "dyld_shared_cache_arm64"), ("08:02", "12", "code.aot"),
            ("08:02", "14", "dyld_sim_shared_cache_arm64.01"),
            ("08:02", "15", "code.aot.abc.map.idx"),
        ])
        self.assertIsNone(data["phones"]["b"]["springboard_files"])
        self.assertIsNone(data["springboard_overlap"])
        self.assertEqual(data["pss_mib"], 4)

    def test_compare_offsets_and_residency_without_counting_aliases(self, ps):
        ps.side_effect = [inventory("a", [1]), inventory("b", [2])]
        maps = {
            "1": """1000-5000 r--p 0000 08:02 11 /A/dyld_sim_shared_cache_arm64
5000-7000 r-xp 1000 08:02 11 /A/dyld_sim_shared_cache_arm64
7000-8000 r--p 0000 08:02 12 /A/dyld_sim_shared_cache_arm64.aot.map
8000-9000 r--p 0000 08:02 13 /A/cache.aot
9000-a000 r--p 0000 08:02 14 /A/other.aot""",
            "2": """4000-5000 r-xp 1000 08:02 11 /B/dyld_sim_shared_cache_arm64
6000-9000 r--p 2000 08:02 11 /B/dyld_sim_shared_cache_arm64
9000-a000 r--p 0000 08:02 12 /B/renamed.aot
a000-b000 r--p 0000 08:03 13 /B/cache.aot
b000-c000 r--p 1000 08:02 14 /B/other.aot""",
        }

        def read(path):
            if path.name == "comm":
                return "SpringBoard\n"
            if path.name == "maps":
                return maps[path.parent.name]
            return read_proc(path)

        def pagemap(path, mode, buffering):
            # File offsets 1, 2 and 3 coincide. B has one private copy
            # and one nonresident page. A duplicate mapping must count once.
            entries = bytearray(12 * 8)
            for page in range(12):
                bits = (1 << 63) | (1 << 61)
                if path.parent.name == "2":
                    bits = {6: 1 << 63, 7: 1 << 61}.get(page, bits)
                entries[page * 8:page * 8 + 8] = bits.to_bytes(8, sys.byteorder)
            return io.BytesIO(entries)

        with patch("pathlib.Path.read_text", read), patch("pathlib.Path.open", pagemap), \
                patch.object(metrics, "PAGE", 4096):
            data = metrics.sample(["a", "b"], mappings=True)
        overlap = data["springboard_overlap"]
        self.assertEqual(overlap["dyld"], dict(common_files=1, common_mapped_pages=3,
                                               sampled_pages=3, both_file_resident_pages=1))
        self.assertEqual(overlap["aot"], dict(common_files=2, common_mapped_pages=1,
                                              sampled_pages=1, both_file_resident_pages=1))
        self.assertEqual(data["pss_mib"], 4)

    def test_missing_pagemap_does_not_imply_zero_residency(self, ps):
        files = {("08:02", "1"): [(0, 5, 0)]}
        for error in [PermissionError, [io.BytesIO(), io.BytesIO()]]:
            with patch("pathlib.Path.open", side_effect=error):
                value = metrics._compare_files(files, files, 1, 2)
            self.assertEqual(value, dict(common_files=1, common_mapped_pages=5,
                                         sampled_pages=0, both_file_resident_pages=None))

    def test_remapping_during_probe_invalidates_overlap_only(self, ps):
        ps.side_effect = [inventory("a", [1]), inventory("b", [2])]
        first = {"aot": {}, "dyld": {}}
        changed = {"aot": {}, "dyld": {("08:02", "1"): [(0, 5, 0)]}}
        with patch.object(metrics, "_springboard", side_effect=[
                (1, [], first), (2, [], first), (1, [], changed)]):
            data = metrics.sample(["a", "b"], mappings=True)
        self.assertIsNone(data["springboard_overlap"])
        self.assertEqual(data["pss_mib"], 4)

    def test_residency_sample_is_bounded_even_for_large_maps(self, ps):
        files = {("08:02", "1"): [(0, 10000000, 0)]}
        with patch("pathlib.Path.open"), patch.object(metrics, "_file_resident", return_value=True) as read:
            value = metrics._compare_files(files, files, 1, 2)
        self.assertEqual(value["common_mapped_pages"], 10000000)
        self.assertEqual(value["sampled_pages"], metrics.PROBES)
        self.assertEqual(read.call_count, 2 * metrics.PROBES)

    def test_idle(self, ps):
        data = metrics.sample([])
        self.assertEqual((data["available_mib"], data["swap_used_mib"]), (8, 2))
        self.assertEqual((data["cpu_ticks"], data["idle_ticks"]), (44, 21))
        self.assertIsNone(data["pss_mib"])
        ps.assert_not_called()

    def test_unique_processes(self, ps):
        ps.side_effect = [inventory("a", [1, 1, 2]), inventory("b", [2, 3])]
        data = metrics.sample(["a", "a", "b"], "/bin/x86sim")
        self.assertEqual(ps.call_args_list[0].args[0], ["/bin/x86sim", "--phone", "a", "ps", "--json"])
        self.assertEqual(data["pss_mib"], 6)
        self.assertEqual(data["phones"]["a"], dict(processes=2, pss_mib=4,
                                                   shared_clean_mib=3, private_dirty_mib=1))

    def test_fallback_is_only_for_measured_pss(self, ps):
        ps.return_value = inventory("a", [12])
        data = metrics.sample(["a"])
        self.assertEqual(data["pss_mib"], 7.5)
        self.assertIsNone(data["phones"]["a"]["shared_clean_mib"])
        ps.return_value = inventory("a", [12]).replace("7.5", "0.0")
        self.assertIsNone(metrics.sample(["a"])["pss_mib"])

    def test_missing_or_incomplete_phone_invalidates_total(self, ps):
        for reply in [inventory("b", []), inventory("b", [2, 11]), inventory("other", [2]),
                      inventory("b", [2]).replace('"total": 1', '"total": 2'),
                      subprocess.TimeoutExpired("ps", 15), "broken"]:
            with self.subTest(reply=reply):
                ps.side_effect = [inventory("a", [1]), reply]
                data = metrics.sample(["a", "b"])
                self.assertEqual(data["phones"]["a"]["pss_mib"], 2)
                self.assertIsNone(data["phones"]["b"]["pss_mib"])
                self.assertIsNone(data["pss_mib"])


if __name__ == "__main__":
    unittest.main()
