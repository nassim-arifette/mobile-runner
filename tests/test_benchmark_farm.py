"""Exercise the repeat-install checks without an emulator."""
import json
from pathlib import Path
import sys
import tempfile
from types import SimpleNamespace
import unittest
from unittest.mock import patch

# protocol.py consumes the executable argument on import. Do not change
# unittest's arguments or the binary used by other protocol tests.
with patch.dict(sys.modules), patch.object(sys, "argv", ["test", __file__]):
    import benchmark_farm as bench


class RepeatInstallTests(unittest.TestCase):
    def setUp(self):
        folder = tempfile.TemporaryDirectory()
        self.addCleanup(folder.cleanup)
        self.build = Path(folder.name) / "Counter λ.apk"
        self.build.write_bytes(b"fixture")
        self.args = SimpleNamespace(adb="adb", apk=self.build)
        self.live = [{"target": name, "session": session, "serial": f"emulator-{5554 + i * 2}"}
                     for i, (name, session) in enumerate([("first λ", 5), ("control", 7), ("last", 42)])]
        self.pins = {"first λ": 5, "last": 42}
        self.waited = []
        self.rows = [{"target": name, "ok": True, "unchanged_apk_steps": [1]} for name in self.pins]
        self.reply = {"apk_sha256": bench.file_digest(self.build), "results": self.rows}

    def call(self, agent, name, **request):
        if name == "run_matrix":
            self.assertEqual(request["sessions"], self.pins)
            self.assertEqual(request["targets"], list(self.pins))
            self.assertEqual(request["steps"], [{"name": "install",
                                                 "arguments": {"path": str(self.build.resolve())},
                                                 "skip_matching_apk": bench.PACKAGE}])
            return self.reply
        self.assertEqual(request["session"], {**self.pins, "control": 7}[request["target"]])
        if name == "app_status":
            self.assertEqual(request["verify_apk_sha256"], bench.file_digest(self.build))
            if request["target"] == "control":
                return {"installed": False}
            return {"installed": True, "apk_matches": True}
        self.assertEqual(name, "wait_for")
        self.assertEqual(request["label"], "Count 51")
        self.waited.append(request["target"])

    def upload(self, url, path, stream, **headers):
        self.assertEqual(path, "/upload-group")
        self.assertEqual(json.loads(headers["X-Mobile-Sessions"]), [5, 42])
        self.assertEqual(headers["X-Mobile-Skip-Matching-Apk"], bench.PACKAGE)
        self.assertEqual(stream.read(), self.build.read_bytes())
        return self.reply

    def repeat(self, changed=False, pids=None):
        def query(adb, row, command, *args):
            if command == "pidof":
                return next(pids) if pids else row["serial"].split("-")[1]
            return "" if row["target"] == "control" else "package:" + bench.PACKAGE
        with patch.object(bench, "tool", self.call), patch.object(bench, "post", self.upload), \
                patch.object(bench, "emulator_query", query):
            return bench.verify_repeat(None, "local", self.live, self.args, 51, changed=changed)

    def test_skip_both_then_only_the_first_when_the_last_build_changes(self):
        receipt = self.repeat()
        self.assertEqual(receipt["unchanged"], list(self.pins))
        self.assertEqual(receipt["installed"], [])
        self.assertEqual(self.waited, list(self.pins))
        self.waited.clear()
        del self.rows[-1]["unchanged_apk_steps"]
        receipt = self.repeat(changed=True)
        self.assertEqual(receipt["installed"], ["last"])
        self.assertEqual(self.waited, ["first λ"])

    def test_reject_stale_decisions_process_restarts_and_wrong_files(self):
        with self.assertRaisesRegex(RuntimeError, "decision"):
            self.repeat(changed=True)
        with self.assertRaisesRegex(RuntimeError, "process changed"):
            self.repeat(pids=iter(["100", "200", "101"]))
        self.reply["apk_sha256"] = "0" * 64
        with self.assertRaisesRegex(RuntimeError, "receipt"):
            self.repeat()

    def test_never_query_a_physical_device(self):
        with self.assertRaisesRegex(RuntimeError, "physical device"):
            bench.counter_pid("adb", {"serial": "usb-λ"})


if __name__ == "__main__":
    unittest.main()
