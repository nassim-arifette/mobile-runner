"""Check paired-test control flow without a phone, Pillow or an Android SDK."""
import io
import json
import struct
import sys
import tempfile
import types
import unittest
from pathlib import Path
from unittest.mock import patch

# These are synthetic frames. Actual PNG recognition is tested with the demo apps.
reader = types.ModuleType("counter_frame")
reader.read_count = lambda frame, target: frame[-1]
with patch.dict(sys.modules, counter_frame=reader):
    from pair_vphone import APP, Trial


class TimelineTests(unittest.TestCase):
    def matrix_event(self, result):
        response = {"jsonrpc": "2.0", "id": 1, "result": {
            "isError": False, "content": [{"type": "text", "text": json.dumps(result)}]}}
        process = types.SimpleNamespace(stdin=io.BytesIO(),
                                        stdout=io.BytesIO(json.dumps(response).encode() + b"\n"))
        steps = [{"name": "tap", "only": [target], "arguments": {"x": 11, "y": 42}}
                 for target in ("android", "ios")]
        with tempfile.TemporaryDirectory() as folder, patch("sys.stdout", new_callable=io.StringIO) as log:
            trial = Trial(process, Path(folder))
            actual = trial.call("run_matrix", targets=["android", "ios"], steps=steps)
            self.assertEqual(actual, result)
            timeline = (Path(folder) / "timeline.jsonl").read_text(encoding="utf-8")
            self.assertEqual(log.getvalue(), timeline)
        event = json.loads(timeline)
        self.assertGreaterEqual(event.pop("seconds"), 0)
        self.assertGreaterEqual(event.pop("duration"), 0)
        return event

    def test_failed_matrix_over_successful_mcp_has_only_safe_diagnostics(self):
        event = self.matrix_event({"ok": False, "report": "private path", "results": [
            {"target": "android", "ok": True, "completed": 1},
            {"target": "ios", "ok": False, "failed_step": 2, "error": "private error",
             "evidence": {"tree": "private screen text"}}]})
        self.assertEqual(event, {"event": "run_matrix", "target": None, "ok": False,
                                 "failures": [{"target": "ios", "failed_step": 2}]})

    def test_successful_matrix_omits_raw_results(self):
        event = self.matrix_event({"ok": True, "results": [
            {"target": target, "ok": True, "completed": 1, "snapshot": "private frame"}
            for target in ("android", "ios")]})
        self.assertEqual(event, {"event": "run_matrix", "target": None, "ok": True})

    def test_untrusted_labels_and_steps_are_redacted(self):
        event = self.matrix_event({"ok": False, "results": [
            {"target": "private device", "ok": False, "failed_step": 1},
            {"target": "ios", "ok": False, "failed_step": "private value"}]})
        self.assertEqual(event, {"event": "run_matrix", "target": None, "ok": False,
                                 "failures": [{"target": "ios"}]})


class Fixture(Trial):
    def __init__(self, path):
        super().__init__(None, path)
        self.calls = []
        self.count = 0
        self.fail_resume_check = False
        self.fail_android_check = False
        self.stale_frames = {}
        self.duplicate = False
        self.resize = False

    def log(self, *args, **kwargs):
        pass

    def call(self, name, target=None, **args):
        self.calls.append((name, target))
        if name == "boot_vphone":
            assert args["disposable"]
            return {"engine": "vphone", "disposable": True}
        if name == "start_android":
            assert args["read_only"]
            return {"owned": True}
        if name == "vphone_apps":
            return {"apps": [{"bundle_id": APP}]}
        if name == "wait_ready" and target == "android":
            assert args == {"android": "package_manager", "timeout_ms": 60_000}
            if self.fail_android_check:
                raise TimeoutError("Android package manager unavailable")
        if name == "wait_ready" and ("resume_device", "ios") in self.calls and self.fail_resume_check:
            raise TimeoutError("guest still suspended")
        if name == "sessions":
            if ("stop", "ios") in self.calls:
                return []
            return [{"target": "android", "engine": "Android", "paused": False},
                    {"target": "ios", "engine": "vphone", "paused": False, "disposable": True}]
        if name == "screenshot":
            width = 432 if target == "android" or self.duplicate else 860
            if self.count and self.stale_frames.get(target, 0):
                self.stale_frames[target] -= 1
                return bytes(16) + struct.pack(">IIB", width, 768, 0)
            if self.resize and self.count:
                width += 1
            return bytes(16) + struct.pack(">IIB", width, 768, self.count)
        if name == "run_matrix":
            assert not self.count
            assert [s["only"] for s in args["steps"]] == [["android"], ["ios"]]
            assert all(s["name"] == "tap" for s in args["steps"])
            self.count += 1
            return {"ok": True, "results": [{"target": t, "ok": True, "completed": 1}
                                           for t in args["targets"]]}
        if name not in ("wait_ready", "install", "launch", "pause_device", "resume_device", "stop"):
            raise AssertionError(name)


class PairTests(unittest.TestCase):
    def setUp(self):
        folder = tempfile.TemporaryDirectory()
        self.addCleanup(folder.cleanup)
        path = Path(folder.name)
        self.trial = Fixture(path)
        self.args = types.SimpleNamespace(ipa=path, apk=path, phone=path, avd="fixture")
        clock = patch("time.sleep")
        self.sleep = clock.start()
        self.addCleanup(clock.stop)

    def test_guest_must_answer_after_resuming_and_before_tapping(self):
        self.trial.run(self.args)
        calls = self.trial.calls
        start = calls.index(("start_android", "android"))
        self.assertEqual(calls[start+1:start+3], [
            ("wait_ready", "android"), ("install", "android")])
        start = calls.index(("resume_device", "ios"))
        self.assertEqual(calls[start+1:start+6], [
            ("wait_ready", "ios"), ("sessions", None), ("screenshot", "android"),
            ("screenshot", "ios"), ("run_matrix", None)])
        self.assertEqual(calls.count(("run_matrix", None)), 1)
        self.sleep.assert_not_called()

    def test_slow_redraw_backs_off_without_repeating_the_input(self):
        self.trial.stale_frames = {"android": 2, "ios": 5}
        self.trial.run(self.args)
        self.assertEqual(self.trial.calls.count(("run_matrix", None)), 1)
        self.assertEqual([call.args[0] for call in self.sleep.call_args_list],
                         [0.15, 0.3, 0.3, 0.6, 1.2, 2, 2])

    def test_android_check_must_succeed_before_install_or_input(self):
        self.trial.fail_android_check = True
        with self.assertRaisesRegex(TimeoutError, "package manager"):
            self.trial.run(self.args)
        self.assertNotIn(("install", "android"), self.trial.calls)
        self.assertNotIn(("run_matrix", None), self.trial.calls)

    def test_no_tap_on_stale_frame(self):
        self.trial.fail_resume_check = True
        with self.assertRaises(TimeoutError):
            self.trial.run(self.args)
        self.assertEqual(self.trial.count, 0)

    def test_reject_same_frame_on_both_targets(self):
        self.trial.duplicate = True
        with self.assertRaisesRegex(RuntimeError, "identical PNGs"):
            self.trial.run(self.args)
        self.assertEqual(self.trial.count, 0)

    def test_resize_after_input_never_replays_tap(self):
        self.trial.resize = True
        with self.assertRaisesRegex(RuntimeError, "size changed"):
            self.trial.run(self.args)
        self.assertEqual(self.trial.count, 1)


if __name__ == "__main__":
    unittest.main(argv=[sys.argv[0]])
