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

    def test_plan_and_update_use_the_same_table_without_changing_training(self):
        # iOS 27.2 ships application rows even when no app is installed.
        system = "2be500000 2c000 171248 10 System/Containers/🧪 Suite\n".encode()
        app = b"2be540000 3c000 241344 10 Containers/Bundle/Application/A/Test App.app/Test App\n"
        original = self.source / "placement.txt"
        original.write_bytes(system + app)
        for mode, expected in [("", system), ("0", system),
                               ("1", system + app), ("sync", system + app)]:
            with self.subTest(mode=mode), patch.dict(cache.os.environ, X86SIM_APP_AOT=mode):
                work = self.root / ("trial-" + mode)

                def launcher(cmd, **kwargs):
                    if "--version" in cmd:
                        return "x86Sim 0.21.0"
                    if "list" in cmd:
                        return json.dumps({"phones": [self.row]})
                    staged = work / "local-training" / "placement.txt"
                    self.assertEqual(staged.read_bytes(), expected)
                    return json.dumps(plan())

                with patch.object(cache.subprocess, "check_output", side_effect=launcher):
                    cache.measure("launcher", self.phone, self.source, work, False)
                self.assertEqual(original.read_bytes(), system + app)

    def test_abort_if_either_placement_changes_while_planning(self):
        for source_changed in (True, False):
            work = self.root / str(source_changed)
            source = self.source / "placement.txt"
            source.write_bytes(b"100 100 50 42 System/file\n")

            def launcher(cmd, **kwargs):
                if "--version" in cmd:
                    return "x86Sim 0.21.0"
                if "list" in cmd:
                    return json.dumps({"phones": [self.row]})
                path = source if source_changed else work / "local-training" / "placement.txt"
                with path.open("ab") as stream:
                    stream.write(b"200 100 50 42 Containers/Bundle/Application/Changed\n")
                return json.dumps(plan())

            with patch.object(cache.subprocess, "check_output", side_effect=launcher), \
                    patch.object(cache.subprocess, "run") as build, \
                    self.assertRaisesRegex(ValueError, "Placement changed during planning"):
                cache.measure("launcher", self.phone, self.source, work, True)
            build.assert_not_called()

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

    def test_only_reviewed_releases_can_plan_a_trained_cache(self):
        for version in ("0.22.0", "0.22.1", "0.23.0", "0.22.2", "0.23.1", "0.23.0-dev"):
            target = self.root / ("plan-" + version)
            replies = ["x86Sim " + version + " (Darling)", json.dumps({"phones": [self.row]}), json.dumps(plan())]
            with self.subTest(version=version), patch.object(cache.subprocess, "check_output", side_effect=replies) as run:
                if version in ("0.22.0", "0.22.1", "0.23.0"):
                    self.assertFalse(cache.measure("launcher", self.phone, self.source, target, False)["built"])
                else:
                    with self.assertRaises(ValueError):
                        cache.measure("launcher", self.phone, self.source, target, False)
                    self.assertEqual(run.call_count, 1)
                    self.assertFalse(target.exists())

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
