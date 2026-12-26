"""Profile-cache selection and isolation, without an Apple runtime."""
import json
from pathlib import Path
import tempfile
import unittest
from unittest.mock import patch

import benchmark_x86sim_cache as cache


def plan(hot="Framework 🧪", cold="Unopened app"):
    return dict(training_files=3, total=2, scope="hot", hot_blocks=8,
                chunks=[dict(name=hot, hot_blocks=8), dict(name=cold, hot_blocks=0)],
                image="a" * 32 + "-" + "b" * 16 + ".aot", cache_uuid="a" * 32)


class TranslationPlan(unittest.TestCase):
    def test_select_whole_trained_names_and_keep_unicode(self):
        self.assertEqual(cache.components(plan()), ("Framework 🧪", 1))
        status = plan("a/b", "App 🚀")
        status["chunks"][1]["hot_blocks"] = 1
        self.assertEqual(cache.components(status), ("a/b,App 🚀", 2))

    def test_incomplete_or_ambiguous_plan_cannot_widen_selection(self):
        for status in [
            dict(plan(), total=3), dict(plan(), scope="all"), dict(plan(), training_files=0),
            plan("App", "App Store"), plan("A,B"), plan(" x"), plan("x\n"), plan(""),
            plan("🔥" * 32000),
        ]:
            with self.assertRaises(ValueError):
                cache.components(status)
        for blocks in [0, -1, True, 2.5]:
            status = plan()
            status["chunks"][0]["hot_blocks"] = blocks
            with self.assertRaises(ValueError):
                cache.components(status)


class OfflineCache(unittest.TestCase):
    def setUp(self):
        temp = tempfile.TemporaryDirectory()
        self.addCleanup(temp.cleanup)
        self.root = Path(temp.name).resolve()
        self.source = self.root / "jc-24C64"
        self.source.mkdir()
        (self.source / "placement.txt").write_text("test data", encoding="utf-8")
        (self.source / "recording.bin").write_bytes(b"sample")
        self.output = self.root / "observed"
        self.phone = "Phone 你好 🧪"
        (self.root / "sim.env").write_text("SIMULATOR_RUNTIME_BUILD_VERSION=24C64\n")
        self.row = dict(name=self.phone, state="off", kind="simulator", installed=True,
                        id="device-a64-preview", path=str(self.root))

    def test_only_new_destination_and_private_placement(self):
        with self.assertRaises(ValueError):
            cache.stage(self.source, self.source / "trial")
        self.output.mkdir()
        with self.assertRaises(FileExistsError):
            cache.stage(self.source, self.output)
        d = cache.stage(self.source, self.root / "second")
        self.assertFalse((d / "placement.txt").samefile(self.source / "placement.txt"))
        self.assertFalse((d / "recording.bin").exists())
        self.assertEqual(json.loads((d / "aot/config.json").read_bytes()),
                         {"training": [str(self.source)]})

    def test_reject_live_ambiguous_or_mismatched_runtime(self):
        for phones in ([self.row, self.row], [dict(self.row, state="running")],
                       [self.row, dict(self.row, name="Other", state="starting")],
                       [dict(self.row, installed=False)], [dict(self.row, kind="retail")]):
            with patch.object(cache.subprocess, "check_output", return_value=json.dumps({"phones": phones})):
                with self.assertRaises(ValueError):
                    cache.profile("launcher", self.phone, self.source)
        with patch.object(cache.subprocess, "check_output", return_value=json.dumps({"phones": [self.row]})):
            with self.assertRaises(ValueError):
                cache.profile("launcher", self.phone, self.root / "jc-24C63")

    def test_plan_never_invokes_compiler(self):
        responses = ["x86Sim 0.21.0", json.dumps({"phones": [self.row]}), json.dumps(plan())]
        with patch.object(cache.subprocess, "check_output", side_effect=responses), \
                patch.object(cache.subprocess, "run") as build:
            data = cache.measure("launcher", self.phone, self.source, self.output, False)
            build.assert_not_called()
        self.assertEqual(data, dict(training_files=3, hot_blocks=8, selected=1, excluded=1, built=False))

    def test_check_result_before_publishing_an_isolated_cache(self):
        for bad in [True, False]:
            work = self.root / ("bad" if bad else "good")
            phones = json.dumps({"phones": [self.row]})
            responses = ["x86Sim 0.21.0", phones, json.dumps(plan()), phones]

            def compile_image(cmd, **kwargs):
                self.assertEqual(cmd[-6:], ["update", "--only", "Framework 🧪", "--workers", "1", "--json"])
                directory = work / "local-training" / "aot"
                progress = dict(state="done", failed=[], chunks_done=1, chunks_total=1)
                name = "Unopened app" if bad else "Framework 🧪"
                manifest = dict(cache_uuid=plan()["cache_uuid"], chunks={name: {}})
                for file, value in [("progress", progress), ("manifest", manifest)]:
                    (directory / (file + ".json")).write_text(json.dumps(value))

            with patch.object(cache.subprocess, "check_output", side_effect=responses), \
                    patch.object(cache.subprocess, "run", side_effect=compile_image), \
                    patch.object(cache, "footprint", return_value={"image_bytes": 100}):
                if bad:
                    with self.assertRaises(RuntimeError):
                        cache.measure("launcher", self.phone, self.source, work, True)
                else:
                    result = cache.measure("launcher", self.phone, self.source, work, True)
                    self.assertTrue(result["built"])
            self.assertEqual((work / self.source.name).exists(), not bad)
        self.assertEqual((self.source / "placement.txt").read_bytes(), b"test data")
        self.assertFalse((self.source / "aot").exists())

    def test_check_current_device_again_before_build(self):
        phones = json.dumps({"phones": [self.row]})
        live = json.dumps({"phones": [dict(self.row, state="running")]})
        responses = ["x86Sim 0.21.0", phones, json.dumps(plan()), live]
        with patch.object(cache.subprocess, "check_output", side_effect=responses), \
                patch.object(cache.subprocess, "run") as build, self.assertRaises(ValueError):
            cache.measure("launcher", self.phone, self.source, self.output, True)
        build.assert_not_called()
