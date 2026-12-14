"""Check paired-test control flow without a phone, Pillow or an Android SDK."""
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


class Fixture(Trial):
    def __init__(self, path):
        super().__init__(None, path)
        self.calls = []
        self.count = 0
        self.fail_resume_check = False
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
        if name == "wait_ready" and ("resume_device", "ios") in self.calls and self.fail_resume_check:
            raise TimeoutError("guest still suspended")
        if name == "sessions":
            if ("stop", "ios") in self.calls:
                return []
            return [{"target": "android", "engine": "Android", "paused": False},
                    {"target": "ios", "engine": "vphone", "paused": False, "disposable": True}]
        if name == "screenshot":
            width = 432 if target == "android" or self.duplicate else 860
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
        clock.start()
        self.addCleanup(clock.stop)

    def test_guest_must_answer_after_resuming_and_before_tapping(self):
        self.trial.run(self.args)
        calls = self.trial.calls
        start = calls.index(("resume_device", "ios"))
        self.assertEqual(calls[start+1:start+6], [
            ("wait_ready", "ios"), ("sessions", None), ("screenshot", "android"),
            ("screenshot", "ios"), ("run_matrix", None)])
        self.assertEqual(calls.count(("run_matrix", None)), 1)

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
