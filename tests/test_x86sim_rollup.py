"""Verify WSL measurements against a small synthetic proc filesystem."""
import importlib.util
from pathlib import Path
import tempfile
import unittest
from unittest.mock import patch

SCRIPT = Path(__file__).resolve().parents[1] / "src/profile/x86sim/rollup.py"
SPEC = importlib.util.spec_from_file_location("x86sim_rollup", SCRIPT)
probe = importlib.util.module_from_spec(SPEC)
SPEC.loader.exec_module(probe)


class PhoneMemory(unittest.TestCase):
    def setUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.root = Path(tmp.name)
        self.path = "/cache/Équipe λ"
        self.process(40, "darlingserver", 1)
        self.process(41, "mldr", 40)
        self.process(42, "launchd_sim", 41, self.path)
        self.process(43, "App (λ)", 42)
        self.process(44, "mtlvk", 1)
        self.process(50, "darlingserver", 1)
        self.process(51, "launchd_sim", 50, "/other")

    def process(self, pid, name, parent, phone=None, started=30):
        proc = self.root / str(pid)
        proc.mkdir(exist_ok=True)
        fields = ["S", str(parent)] + ["0"] * 17 + [str(started)]
        (proc / "stat").write_text(f"{pid} ({name}) " + " ".join(fields), encoding="utf-8")
        if phone:
            arg = f"/Volumes/SystemRoot{phone}/data/var/run/launchd_bootstrap.plist"
            (proc / "cmdline").write_bytes(f"launchd_sim\0{arg}\0".encode())
        (proc / "smaps_rollup").write_text(
            "Pss: 40 kB\nPrivate_Clean: 8 kB\nPrivate_Dirty: 16 kB\n"
            "Shared_Clean: 28 kB\nShared_Dirty: 4 kB\n", encoding="ascii")

    def mapped(self, pid, filename, flags, offset=0, inode=710):
        proc = self.root / str(pid)
        start = 0x3000 if pid < 50 else 0x9000
        end = start + len(flags) * 4096
        line = f"{start:x}-{end:x} r--p {offset:x} 01:0a {inode} {filename}\n"
        (proc / "maps").write_bytes(line.encode())
        records = b"".join(bytes(7) + bytes([value]) for value in flags)
        (proc / "pagemap").write_bytes(bytes((start // 4096) * 8) + records)

    def test_only_shared_resident_offsets_in_the_same_translation_count_once(self):
        for pid in (40, 41, 42, 43, 50, 51):
            (self.root / str(pid) / "maps").write_bytes(b"")
        cache = "/cache/Équipe 東京/jc-build/runtime.aot.map"
        # Flags are present and file backed, exclusive, swapped, anonymous,
        # missing or present and shared at another offset.
        flags = [0xA0, 0xA1, 0xE0, 0x80, 0, 0xA0]
        self.mapped(42, cache, flags)
        self.mapped(43, cache, flags)
        self.mapped(51, cache, [0xA0] * 6)
        with patch.object(probe.os, "sysconf", return_value=4096, create=True):
            def sample():
                return probe.measure([self.path, "/other"], self.root)
            def values():
                return [r.get("translated_overlap_kib") for r in sample()]
            self.assertEqual(values(), [8, 8])
            self.assertNotIn("translated_overlap_kib", probe.measure([self.path], self.root)[0])
            self.mapped(51, cache, [0xA0], offset=4096)
            self.assertEqual(values(), [0, 0])
            self.mapped(51, cache, [0xA0], inode=711)
            self.assertEqual(values(), [None, None])
            self.mapped(51, "/app/data.aot.map", [0xA0])
            self.assertEqual(values(), [None, None])
            self.mapped(51, cache, [0xA0])
            (self.root / "51/pagemap").write_bytes(b"")
            self.assertEqual(values(), [None, None])
            self.assertEqual(sample()[0]["pss"], 160)

    def test_exact_unicode_marker_multiple_guests_no_helper_or_path_disclosure(self):
        self.assertEqual(probe.measure(["/other", self.path, "/cache"], self.root), [
            dict(processes=2, pss=80, private=48, shared=64),
            dict(processes=4, pss=160, private=96, shared=128),
            None,
        ])

    def test_optional_metrics_are_complete_per_process_tree(self):
        for pid in (40, 41, 42, 43):
            with (self.root / str(pid) / "smaps_rollup").open("a") as out:
                out.write("KSM: 4 kB\n")
                if pid != 43:
                    out.write("SwapPss: 8 kB\n")
        first, other = probe.measure([self.path, "/other"], self.root)
        self.assertEqual(first["ksm"], 16)
        self.assertNotIn("swap_pss", first)
        self.assertNotIn("ksm", other)
        with (self.root / "43/smaps_rollup").open("a") as out:
            out.write("SwapPss: 0 kB\n")
        first, = probe.measure([self.path], self.root)
        self.assertEqual(first["swap_pss"], 24)
        self.assertEqual(first["pss"], 160)

    def test_whole_process_opt_in_requires_every_flag_and_keeps_real_zero(self):
        for pid in (40, 41, 42, 43):
            (self.root / str(pid) / "ksm_stat").write_text("ksm_merge_any: no\nksm_mergeable: yes\n")
        first, other = probe.measure([self.path, "/other"], self.root)
        self.assertEqual(first["merge_any"], 0)
        self.assertNotIn("merge_any", other)
        flag = self.root / "43/ksm_stat"
        flag.write_text("ksm_merge_any: yes\n")
        self.assertEqual(probe.measure([self.path], self.root)[0]["merge_any"], 1)
        for value in ("ksm_merge_any: unknown", "ksm_mergeable: yes"):
            flag.write_text(value)
            reading, = probe.measure([self.path], self.root)
            self.assertNotIn("merge_any", reading)
            self.assertEqual(reading["pss"], 160)

    def test_no_partial_sample_or_unselected_rollup(self):
        (self.root / "43/smaps_rollup").unlink()
        with patch.object(probe, "rollup", wraps=probe.rollup) as rollup:
            self.assertEqual(probe.measure([self.path], self.root), [None])
            self.assertEqual(rollup.call_count, 1)
            self.assertEqual(rollup.call_args.args[1], 40)

    def test_ambiguous_marker_or_shared_server_is_refused(self):
        for other in (self.path, "/extra"):
            self.process(45, "launchd_sim", 40, other)
            self.assertEqual(probe.measure([self.path], self.root), [None])

    def test_server_replaced_during_measurement(self):
        original = probe.rollup

        def replace(*args):
            result = original(*args)
            self.process(40, "darlingserver", 1, started=99)
            return result

        with patch.object(probe, "rollup", replace):
            self.assertEqual(probe.measure([self.path], self.root), [None])

    def test_parent_must_be_a_known_bridge(self):
        self.process(41, "something else", 40)
        self.assertEqual(probe.measure([self.path], self.root), [None])
