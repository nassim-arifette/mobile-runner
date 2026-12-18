"""Drive an Android device and a vphone from the same Studio with two agents.

python -B tests/agents.py PATH_TO_BINARY
The SDK, QMP and guest endpoints below are local protocol fixtures.
"""
import contextlib
import json
import os
from pathlib import Path
import sys
import tempfile
import unittest
from unittest.mock import patch

from android_adb import Adb
from protocol import Agent, redact
from vphone import Guest, Qmp, serve


class SharedFleet(unittest.TestCase):
    def call(self, client, name, **args):
        response = client.tool(name, **args)
        self.assertNotIn("isError", response, redact(response))
        return json.loads(response["content"][0]["text"])

    def test_one_host_two_platforms(self):
        with contextlib.ExitStack() as stack:
            adb, qmp, guest = (stack.enter_context(serve(handler)) for handler in (Adb, Qmp, Guest))
            qmp.delay = 0
            stack.enter_context(patch.dict(os.environ))
            os.environ.pop("ANDROID_ADB_SERVER_ADDRESS", None)
            owner = Agent("--studio", {
                "ADB_SERVER_SOCKET": adb.endpoint, "MOBILE_ANDROID_ADB_DIRECT": "1",
                "MOBILE_IDLE_PAUSE_SECS": "0", "MOBILE_APPIUM_URL": "http://127.0.0.1:1",
            })
            stack.callback(owner.close)
            url = owner.studio_url()
            peer = Agent("--join", {"MOBILE_STUDIO_URL": url})
            stack.callback(peer.close)
            self.call(owner, "attach_android", serial="Confirm", target="android")
            self.call(peer, "attach_vphone", endpoint=qmp.endpoint, control=guest.endpoint, target="ios")
            pair = ["android", "ios"]
            steps = [
                {"name": "wait_ready", "arguments": {}},
                {"name": "wait_for", "arguments": {"label": "Confirm"}},
                {"name": "tap_element", "arguments": {"label": "Confirm"}},
                {"name": "type_text", "only": ["ios"], "arguments": {"text": "Screen ✓"}},
            ]
            for bad in ({"snapshot": {"limit": 0}}, {"steps": steps + [
                {"name": "tap", "arguments": {"x": 1, "y": 2}, "only": ["missing"]}]}):
                result = peer.tool("run_matrix", **{"targets": pair, "steps": steps, **bad})
                self.assertTrue(result["isError"])
            self.assertFalse(guest.calls)
            scoped = [
                {"name": "wait_for", "only": ["android"], "arguments": {"label": "Confirm"}},
                {"name": "tap_element", "only": ["ios"], "arguments": {"label": "submit"}},
            ]
            before = list(adb.calls)
            for step, missed in [(scoped[0], "ios"), (scoped[1], "android")]:
                result = peer.tool("run_matrix", targets=pair, steps=[step], snapshot={})
                self.assertTrue(result["isError"])
                self.assertIn(f'no steps apply to target "{missed}"', result["content"][0]["text"])
                self.assertEqual(adb.calls, before)
                self.assertFalse(guest.calls)
                self.assertFalse(qmp.calls)
            covered = self.call(peer, "run_matrix", targets=pair, steps=scoped)
            self.assertTrue(covered["ok"], redact(covered))
            self.assertEqual([r["completed"] for r in covered["results"]], [1, 1])
            self.assertEqual([c[0] for c in guest.calls], ["ui.tap_element"])
            guest.calls.clear()
            result = self.call(peer, "run_matrix", targets=pair, steps=steps, snapshot={})
            self.assertTrue(result["ok"], redact(result))
            android, ios = result["results"]
            self.assertEqual([android["completed"], ios["completed"]], [3, 4])
            self.assertEqual(android["snapshot"]["elements"][0]["x"], 20)
            self.assertEqual(ios["snapshot"]["elements"][0]["id"], "submit")
            self.assertEqual([c[0] for c in guest.calls],
                             ["apps.list", "ui.wait", "ui.tap_element", "input.paste", "ui.tree"])
            self.assertEqual([cmd for _,cmd in adb.calls if cmd.startswith("input")], ["input tap 20 30"])
            tag = ios["snapshot"]["tag"]
            self.assertEqual(self.call(owner, "snapshot", target="ios", previous=tag),
                             {"tag":tag, "unchanged":True})
            guest.calls.clear()
            for bad in ({"x": 4}, {"label": "submit", "y": 3, "x": 4},
                        {"label": "commit", "snapshot": {"previous": "not-a-tag"}},
                        {"label": "commit", "timeout_ms": 15001}):
                self.assertTrue(owner.tool("tap_and_observe", target="ios", **bad)["isError"])
            self.assertFalse(guest.calls)
            changed = self.call(peer, "tap_and_observe", target="ios", label="commit",
                                snapshot={"previous":tag})
            self.assertTrue(changed["tapped"] and changed["changed"])
            self.assertEqual(changed["snapshot"]["elements"][0]["label"], "Confirmed ✓")
            self.assertEqual([c[0] for c in guest.calls], ["ui.tap_element", "ui.tree", "ui.tree"])
            unchanged = self.call(owner, "tap_and_observe", target="android", x=1, y=2, timeout_ms=0)
            self.assertEqual(unchanged, {"tapped":True, "changed":False,
                "snapshot":{"tag":android["snapshot"]["tag"], "unchanged":True}})
            guest.disconnected = True
            guest.calls.clear()
            failed = self.call(peer, "tap_and_observe", target="ios", label="submit",
                               snapshot={"previous":changed["snapshot"]["tag"]})
            self.assertTrue(failed["tapped"] and failed["observation_error"])
            self.assertEqual([c[0] for c in guest.calls], ["ui.tap_element", "ui.tree"])
            self.assertFalse(qmp.calls)
            for key in pair:
                self.call(peer, "stop", target=key)
            self.assertEqual(self.call(owner, "sessions"), [])

    @unittest.skipUnless(sys.platform == "linux", "fake executable Android SDK")
    def test_pair_boot_and_detach(self):
        with tempfile.TemporaryDirectory() as folder:
            root = Path(folder)
            for relative in ("emulator/emulator", "platform-tools/adb"):
                exe = root / relative
                exe.parent.mkdir()
                exe.write_text(Path(__file__).with_name("android.py").read_text())
                exe.chmod(0o700)
            (root / ".emulator_console_auth_token").write_text("demo-token\n")
            (root / "Disk.img").touch()
            launcher = root / "launcher.sh"
            launcher.write_text('exec python3 "$TEST_QMP" "$CID"\n')
            child = root / "qmp.py"
            child.write_text(
                "import sys, socketserver\n"
                f"sys.path.insert(0, {str(Path(__file__).resolve().parent)!r})\n"
                "from vphone import Qmp\n"
                "with socketserver.TCPServer(('127.0.0.1', int(sys.argv[1])), Qmp) as server:\n"
                "    server.timeout = 12\n"
                "    server.handle_request()\n")
            env = dict(HOME=folder, ANDROID_AVD_HOME=folder, ANDROID_HOME=folder,
                       MOBILE_RUNNER_HOME=folder, MOBILE_ANDROID_ADB_DIRECT="0", TEST_QMP=str(child),
                       MOBILE_VPHONE_LAUNCHER=str(launcher), MOBILE_IDLE_PAUSE_SECS="0")
            owner = Agent("--studio", env)
            try:
                self.assertTrue(owner.tool("start_pair", android_target="a", ios_target="a")["isError"])
                response = self.call(owner, "start_pair", avd="Template", ios={"path":folder})
                self.assertTrue(response["ok"], redact(response))
                self.assertEqual([s["engine"] for s in self.call(owner, "sessions")], ["Android", "vphone"])
                for target in ["android","ios"]:
                    self.call(owner, "stop", target=target)
                self.assertEqual(self.call(owner, "sessions"), [])
                for marker in root.glob("emulator-*.stop"):
                    marker.unlink()
                response = self.call(owner, "start_pair", avd="Template", stagger_boot=True,
                                     ios={"path":str(root / "absent")})
                self.assertFalse(response["ok"], redact(response))
                self.assertTrue(response["results"][0]["ok"], redact(response))
                self.assertFalse(response["results"][1]["ok"], redact(response))
                self.call(owner, "stop", target="android")
            finally:
                owner.close()


if __name__ == "__main__":
    unittest.main()
