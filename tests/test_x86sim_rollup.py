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
