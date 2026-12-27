"""Verify WSL measurements against a small synthetic proc filesystem."""
import importlib.util
import io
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

    def test_exact_prelude_and_index_in_a_runtime_cache(self):
        for pid in (40, 41, 42, 43, 50, 51):
            (self.root / str(pid) / "maps").write_bytes(b"")
        with patch.object(probe.os, "sysconf", return_value=4096, create=True):
            for suffix in ("", ".map", ".map.idx", ".0e6d1d70790d1601.map",
                           ".0e6d1d70790d1601.map.idx", ".prelude.bbdf99c2d8a3e4fc"):
                with self.subTest(suffix=suffix):
                    path = "/data/Équipe 東京/jc-24C64/code.aot" + suffix
                    self.mapped(43, path, [0xA0, 0xA1, 0x80, 0xA0])
                    self.mapped(51, path, [0xA0] * 4)
                    rows = probe.measure([self.path, "/other"], self.root)
                    self.assertEqual([row["translated_overlap_kib"] for row in rows], [8, 8])
        for suffix in ("x.map", ".map.tmp", ".prelude", ".prelude.zzzzzzzzzzzzzzzz",
                       ".prelude.a1", ".prelude.1234567890abcdef (deleted)"):
            with self.subTest(suffix=suffix):
                self.mapped(43, "/data/jitcache/runtime.aot" + suffix, [0xA0])
                self.assertEqual(probe.translated_regions(self.root / "43"), [])

    def test_all_page_flags_and_unaligned_blocks_match_an_offset_set(self):
        # A mapping can start midway through a file, cross blocks and
        # overlap another reader. Large file offsets must stay sparse.
        base = (1 << 30) - 7
        cache = "/data/jc-build/host.aot.09876543210abcde.map"
        readers = [
            [(42, base, list(range(256)) * 37), (43, base + 497, [0xA0] * 4097)],
            [(51, base + 5, [0xA0, 0x80, 0xA1] * 3166)],
            [(61, base + 19, [0xA0, 0xE0] * 2235)],
        ]
        groups, identities, expected = [], {}, []
        self.process(61, "App (λ)", 1)
        for group in readers:
            groups.append([])
            pages = set()
            for pid, start, flags in group:
                groups[-1].append(pid)
                self.mapped(pid, cache, flags, offset=start * 4096)
                identities[pid] = probe.identity(self.root / str(pid))
                pages.update(i + start for i, flag in enumerate(flags) if flag & 0xE1 == 0xA0)
            expected.append(pages)
        with patch.object(probe.os, "sysconf", return_value=4096, create=True):
            for count in (2, 3):
                common = set.intersection(*expected[:count])
                self.assertGreater(len(common), 0)
                for order in (groups[:count], groups[:count][::-1]):
                    self.assertEqual(probe.translated_overlap(self.root, identities, order), len(common) * 4)

    def test_skip_resolved_blocks_and_resume_at_the_next_file_offset(self):
        cache = "/data/jitcache/runtime.aot"
        block = probe.BLOCK
        # The second phone resolves only the middle block in its first
        # reader. The next reader must skip that block and seek past it.
        self.process(52, "App (λ)", 51)
        self.process(53, "App (東京)", 51)
        ids = {pid: probe.identity(self.root / str(pid)) for pid in (42, 51, 52, 53)}
        flags = [0] * (2 * block + 5)
        for i in (0, block + 1, 2 * block + 4):
            flags[i] = 0xA0
        self.mapped(42, cache, flags)
        self.mapped(51, cache, [0xA0], offset=(block + 1) * 4096)
        self.mapped(52, cache, flags)
        self.mapped(53, cache, flags)
        groups = [[42], [51, 52, 53]]
        reads = []
        original = Path.open

        class TrackReads(io.BytesIO):
            def read(self, size):
                reads.append((self.tell(), size))
                return super().read(size)

        def tracked(path, *args, **kwargs):
            if path.name == "pagemap" and path.parent.name in {"52", "53"}:
                with original(path, *args, **kwargs) as src:
                    return TrackReads(src.read())
            return original(path, *args, **kwargs)

        with patch.object(probe.os, "sysconf", return_value=4096, create=True):
            with patch.object(Path, "open", tracked):
                self.assertEqual(probe.translated_overlap(self.root, ids, groups), 12)
            self.assertEqual(reads, [(9 * 8, block * 8), ((9 + 2 * block) * 8, 5 * 8)])
            # A failed read of a required block must still omit the metric.
            with (self.root / "52" / "pagemap").open("r+b") as table:
                table.truncate((9 + 2 * block + 4) * 8)
            self.assertIsNone(probe.translated_overlap(self.root, ids, groups))

    def test_overlap_limits_do_not_return_partial_results(self):
        cache = "/data/jitcache/code.aot.map"
        ids = {pid: probe.identity(self.root / str(pid)) for pid in (42, 51)}
        self.mapped(51, cache, [0xA0])
        self.mapped(42, cache, [0xA0] * 131073)
        groups = [[42], [51]]
        with patch.object(probe.os, "sysconf", return_value=4096, create=True):
            self.assertIsNone(probe.translated_overlap(self.root, ids, groups))
            self.mapped(42, cache, [0xA0] * 131072)
            self.assertEqual(probe.translated_overlap(self.root, ids, groups), 4)
            with patch.object(probe.time, "monotonic", side_effect=[0, 0, 0, 3]):
                self.assertIsNone(probe.translated_overlap(self.root, ids, groups))
            with patch.object(probe.os, "sysconf", return_value=16384):
                self.assertIsNone(probe.translated_overlap(self.root, ids, groups))

    def test_skip_comparison_and_omit_it_if_a_reader_restarts(self):
        for pid in (40, 41, 42, 43, 50, 51):
            (self.root / str(pid) / "maps").write_bytes(b"")
        for pid in (42, 51):
            self.mapped(pid, "/data/jitcache/runtime.aot", [0xA0])
        paths = [self.path, "/other"]
        with patch.object(probe, "translated_overlap", wraps=probe.translated_overlap) as compare:
            rows = probe.measure(paths, self.root, compare=False)
            self.assertEqual([row["pss"] for row in rows], [160, 80])
            self.assertNotIn("translated_overlap_kib", rows[0])
            compare.assert_not_called()

        original = probe.resident_offsets

        def restart(proc, *args):
            original(proc, *args)
            if proc.name == "51":
                self.process(43, "App (λ)", 42, started=31)

        with patch.object(probe.os, "sysconf", return_value=4096, create=True), \
                patch.object(probe, "resident_offsets", restart):
            rows = probe.measure(paths, self.root)
            self.assertEqual([row["pss"] for row in rows], [160, 80])
            self.assertTrue(all("translated_overlap_kib" not in row for row in rows))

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
