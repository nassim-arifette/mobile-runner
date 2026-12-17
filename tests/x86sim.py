#!/usr/bin/env python3
"""Exercise mobile-runner mcp against a local x86Sim stdio fixture on Linux.

python3 tests/x86sim.py PATH_TO_BINARY
Wire format from x86sim/x86sim v0.13.2, docs/JSON.md and mcp_parts/mod.rs.
"""
import json
import os
from pathlib import Path
import sys
import tempfile
import time
import unittest


PNG = ("iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mNk"
       "+A8AAQUBAScY42YAAAAASUVORK5CYII=")


def phone(name, state):
    ready = state == "running"
    return dict(name=name, id="device-a64-" + name, model="iPhone 16", os="27.2", installed=True,
                state=state, home=ready, responsive=True if ready else None, hung=False)


def serve():
    assert sys.argv[1:] == ["mcp"]
    state, label, initialized = "off", "Confirm", False
    changing = False
    status_file = Path.home() / "input_status.json"
    status = json.loads(status_file.read_text()) if status_file.exists() else {}
    for line in sys.stdin:
        req = json.loads(line)
        assert req["jsonrpc"] == "2.0"
        method, params = req["method"], req.get("params", {})
        name, args = params.get("name", method), params.get("arguments", {})
        with (Path.home() / "calls.jsonl").open("a") as out:
            print(json.dumps([os.getpid(), name, args]), file=out)
        if method == "initialize":
            result = {"protocolVersion": params["protocolVersion"], "capabilities": {"tools": {}},
                      "serverInfo": {"name": "x86sim", "version": "0.13.2"}}
        elif method == "notifications/initialized":
            assert "id" not in req
            initialized = True
            continue
        else:
            assert initialized and method == "tools/call"
            target = args.get("phone")
            data, text, error = None, "OK", False
            if name == "host_check":
                assert args == {"aot": False}
                data = dict(ready=False, phones=[], text="duplicate report", checks=[
                    dict(name="GPU for phones", level="warn", detail="CPU (lavapipe)"),
                    dict(name="Runtimes", level="fail", detail="none installed",
                         fix="See x86sim runtime list")],
                    limits=dict(can_boot=True, reasons=[], held=[{"pid": 42}]))
            elif name == "sim_devices":
                assert args == {}
                data = {"devices": [dict(name="qa", label="iPhone 16 · qa", installed=True,
                                         path="/private/path", id="device-a64-qa", os="27.2")]}
            elif name == "phones_list":
                assert args == {}
                # The first running device is deliberately not the requested phone.
                data = {"limits": None, "phones": [phone("busy", "running"), phone("qa", state)]}
                for device in data["phones"]:
                    updates = status.get(device["name"])
                    if device["state"] == "running" and updates:
                        device.update(updates.pop(0))
                if state == "starting":
                    state = "running"
            elif name == "sim_start":
                assert target == "qa" and state == "off"
                state = "starting"
                data = dict(phone=target, starting=True, pid=os.getpid())
            elif name == "sim_stop":
                assert target == "qa"
                state = "off"
                data = dict(phone=target, stopped=True)
            elif target != "busy" and not (target == "qa" and state == "running"):
                text, error = "No such running phone", True
            elif name == "app_install":
                path = Path(args["path"])
                assert path.is_absolute() and path.exists()
                if path.name == "broken.zip":
                    text, error = "no .app or .xcarchive in it", True
                else:
                    data = dict(phone=target, installed={"bundle_id": "org.example.demo"})
            elif name == "app_launch":
                assert args.get("after") == "none"
                if args["bundle_id"] == "org.example.crash":
                    text, error = "App exited during launch", True
                elif args["bundle_id"] == "org.example.slow":
                    time.sleep(21)  # Longer than the normal input RPC deadline.
                elif args["bundle_id"] == "org.example.transition":
                    label, changing = "Not Saved", True
            elif name == "app_logs":
                assert args["relaunch"] is False
                assert args["translator"] == min(args["lines"], 20)
                data = dict(phone=target, log=f'old\n{args["bundle_id"]}\nLast line ✓\n')
            elif name == "snapshot":
                assert args.get("json") is True
                app = "org.example.demo"
                data = dict(phone=target, screen=[390, 844], front=[app], overlay=False, ms=4,
                            elements=[dict(role="button", label=label, id="submit", ref="e1",
                                           frame=[10, 20, 20, 20], layer="app", app=app,
                                           pid=19, oid="btn", window="UIWindow")])
                text = f'@e1 button "{label}"'
                if changing:
                    data["elements"].append(dict(role="button", label="Next ✓", ref="e2"))
                    data["truncated"] = True
                    label, changing = "Saved", False
            elif name == "wait_for":
                # The upstream tool accepts prefixes and substrings as well.
                if args["target"].casefold() not in label.casefold():
                    text, error = "Target missing", True
            elif name == "tap":
                if args.get("x") == 42:
                    return  # The gesture was delivered, but its acknowledgement was lost.
                if args.get("x") == 13:
                    text, error = "tap rejected by simulator", True
                else:
                    assert args.get("target") == "@e1"
                    label = "Confirmed ✓"
            elif name == "type":
                assert args["text"] == "Screen ☃"
            elif name == "screenshot":
                assert args.get("format", "png") == "png"
            else:
                text, error = f"Unexpected tool {name}", True
            result = {"content": [{"type": "text", "text": text}]}
            if error:
                result["isError"] = True
            elif data is not None:
                result["structuredContent"] = {"schema": 1, **data}
                if name != "snapshot":
                    result["content"][0]["text"] = json.dumps(result["structuredContent"])
            elif name == "screenshot":
                result["content"].insert(0, {"type": "image", "mimeType": "image/png", "data": PNG})
        print(json.dumps({"jsonrpc": "2.0", "id": req["id"], "result": result}), flush=True)


@unittest.skipUnless(sys.platform == "linux", "uses executable Linux SDK fixtures")
class X86SimTest(unittest.TestCase):
    def setUp(self):
        temp = tempfile.TemporaryDirectory()
        self.addCleanup(temp.cleanup)
        self.root = root = Path(temp.name)
        for path, source in [("mock tools/x86sim", "x86sim.py"), ("emulator/emulator", "android.py"),
                             ("platform-tools/adb", "android.py")]:
            exe = root / path
            exe.parent.mkdir()
            exe.write_text(Path(__file__).with_name(source).read_text())
            exe.chmod(0o700)
        (root / ".emulator_console_auth_token").write_text("demo-token\n")
        self.client = Agent("--studio", dict(
            HOME=temp.name, ANDROID_AVD_HOME=temp.name, ANDROID_HOME=temp.name, MOBILE_IDLE_PAUSE_SECS="0",
            MOBILE_RUNNER_HOME=temp.name, MOBILE_X86SIM_BIN=str(root / "mock tools/x86sim"),
            MOBILE_ANDROID_ADB_DIRECT="0", MOBILE_ANDROID_CONSOLE="1"))
        self.addCleanup(self.client.close)

    def calls(self):
        return [json.loads(line) for line in (self.root / "calls.jsonl").read_text().splitlines()]

    def ok(self, name, **args):
        response = self.client.tool(name, **args)
        self.assertNotIn("isError", response, response)
        return response["content"][0]

    def value(self, name, **args):
        return json.loads(self.ok(name, **args)["text"])

    def test_host_check_reports_missing_runtime_without_starting_a_session(self):
        report = self.value("check_x86sim")
        self.assertIs(report["ready"], False)
        self.assertEqual(report["schema"], 1)
        self.assertEqual(report["checks"][0]["detail"], "CPU (lavapipe)")
        self.assertEqual(report["checks"][1]["fix"], "See x86sim runtime list")
        self.assertEqual(report["phones"], [])
        self.assertEqual(report["limits"], {"can_boot": True, "reasons": []})
        self.assertNotIn("text", report)
        self.assertEqual(self.value("sessions"), [])
        self.assertEqual([name for _, name, _ in self.calls()],
                         ["initialize", "notifications/initialized", "host_check"])

    def test_logs_remember_failed_launch_and_never_relaunch(self):
        self.ok("start_ios", x86sim="busy")
        self.assertTrue(self.client.tool("device_logs", lines=2)["isError"])
        self.ok("launch", id="org.example.demo")
        self.assertEqual(self.value("device_logs", lines=2),
                         {"engine": "x86Sim", "log": "org.example.demo\nLast line ✓"})
        self.assertTrue(self.client.tool("launch", id="org.example.crash")["isError"])
        self.assertEqual(self.value("device_logs", lines=2)["log"], "org.example.crash\nLast line ✓")
        self.ok("stop")
        calls = [(name, args["bundle_id"]) for _, name, args in self.calls() if name.startswith("app_")]
        self.assertEqual(calls, [(name, bundle) for bundle in ("org.example.demo", "org.example.crash")
                                 for name in ("app_launch", "app_logs")])

    def test_discovery_skips_live_cpu_sampling_and_does_not_expose_paths(self):
        phones = self.value("list_x86sim")["phones"]
        self.assertEqual(phones[0]["name"], "qa")
        self.assertEqual(phones[0]["model"], "iPhone 16")
        self.assertNotIn("path", phones[0])
        self.assertEqual([name for _, name, _ in self.calls()],
                         ["initialize", "notifications/initialized", "sim_devices"])
        self.assertTrue(self.client.tool("start_ios", x86sim="qa", path="test")["isError"])
        self.assertTrue(self.client.tool("start_ios", x86sim="qa", device="test")["isError"])
        self.assertEqual(len(self.calls()), 3)

    def test_local_xcode_and_ci_builds_are_forwarded_intact_once(self):
        self.ok("start_ios", x86sim="busy")
        paths = []
        for ext in ("app", "xcarchive", "ipa", "zip", "tar", "tar.gz", "tgz"):
            path = self.root / f"Sam's project λ.{ext}"
            if ext in ("app", "xcarchive"):
                path.mkdir()
            else:
                # This fixture checks the MCP envelope. x86Sim unpacks the real artifact.
                path.write_bytes(b"fixture")
            self.ok("install", path=str(path))
            paths.append(str(path.resolve()))
        bad_folder, bad_file = self.root / "folder.zip", self.root / "file.xcarchive"
        bad_folder.mkdir()
        bad_file.touch()
        for path in (bad_folder, bad_file, self.root / "missing.tar", "https://example.invalid/app.zip"):
            self.assertTrue(self.client.tool("install", path=str(path))["isError"])
        broken = self.root / "broken.zip"
        broken.touch()
        self.assertTrue(self.client.tool("install", path=str(broken))["isError"])
        paths.append(str(broken.resolve()))
        self.ok("stop")
        self.assertEqual([args for _, name, args in self.calls() if name == "app_install"],
                         [{"phone": "busy", "path": path} for path in paths])

    def test_start_waits_for_input_and_display_before_reporting_ready(self):
        (self.root / "input_status.json").write_text(json.dumps({"busy": [
            {"input": "down: no input socket yet"},
            {"input": "socket up, Apple's SimulatorHID not registered (touches are dropped)"},
            {"input": "ready", "backboardd": False},
            {"input": "ready", "backboardd": True, "locked": False},
        ]}))
        self.ok("start_ios", x86sim="busy")
        self.ok("stop")
        names = [name for _, name, _ in self.calls()]
        self.assertEqual(names.count("phones_list"), 4)
        self.assertNotIn("sim_start", names)
        self.assertNotIn("sim_stop", names)

    def test_failed_start_never_unlocks_and_only_stops_owned_phone(self):
        for status, reason in (({"locked": True}, "locked"), ({"input": "none: X86SIM_HID=0"}, "input")):
            for name in ("busy", "qa"):
                (self.root / "input_status.json").write_text(json.dumps({name: [status]}))
                before = len(self.calls()) if (self.root / "calls.jsonl").exists() else 0
                response = self.client.tool("start_ios", x86sim=name)
                self.assertTrue(response["isError"])
                self.assertIn(reason, response["content"][0]["text"])
                self.assertEqual(self.value("sessions"), [])
                actions = [(tool, args.get("phone")) for _, tool, args in self.calls()[before:]
                           if tool not in ("initialize", "notifications/initialized", "phones_list")]
                self.assertEqual(actions, [("sim_start", "qa"), ("sim_stop", "qa")] if name == "qa" else [])

    @unittest.skipUnless(os.environ.get("MOBILE_TEST_SLOW_X86SIM") == "1",
                         "set MOBILE_TEST_SLOW_X86SIM=1 for the 21s launch test")
    def test_slow_launch_keeps_session_alive_without_replay(self):
        self.ok("start_ios", x86sim="busy")
        self.ok("launch", id="org.example.slow")
        self.ok("wait_for", label="Confirm", timeout_ms=0)
        self.ok("stop")
        self.assertEqual([name for _, name, _ in self.calls()].count("app_launch"), 1)

    def test_wait_requires_exact_visible_labels_and_ids(self):
        self.ok("start_ios", x86sim="busy")
        self.ok("wait_for", label="submit", timeout_ms=0)
        self.ok("wait_for", label="Confirm", timeout_ms=0)
        for label in ("Con", "confirm", "onfirm"):
            failed = self.client.tool("wait_for", label=label, timeout_ms=0)
            self.assertTrue(failed["isError"])
            self.assertIn("timed out", failed["content"][0]["text"])
        self.ok("launch", id="org.example.transition")
        self.ok("wait_for", label="Saved", timeout_ms=2000, poll_ms=50)
        self.ok("stop")
        names = [name for _, name, _ in self.calls()]
        self.assertEqual(names.count("snapshot"), 7)  # 5 probes and 2 transition frames.
        self.assertNotIn("wait_for", names)
        self.assertNotIn("tap", names)

    def test_matrix_projects_the_matching_frame_without_another_read(self):
        self.ok("start_ios", x86sim="qa")
        self.ok("launch", id="org.example.transition")
        # The fixture advances immediately after the matching frame.
        start = len(self.calls())
        report = self.value("run_matrix", targets=["main"], snapshot={"offset": 1, "limit": 1},
                            steps=[{"name": "wait_for", "arguments": {"label": "Not Saved"}}])
        self.assertTrue(report["ok"], report)
        page = report["results"][0]["snapshot"]
        self.assertEqual(page["offset"], 1)
        self.assertTrue(page["truncated"])
        self.assertEqual(page["elements"], [{"role": "button", "label": "Next ✓", "action": True}])
        self.assertEqual([name for _, name, _ in self.calls()[start:]], ["snapshot"])
        self.assertEqual(self.value("snapshot")["elements"][0]["label"], "Saved")

    def test_matrix_wait_never_supplies_a_tap_reference_or_survives_an_action(self):
        self.ok("start_ios", x86sim="qa")
        start = len(self.calls())
        report = self.value("run_matrix", targets=["main"], snapshot={}, steps=[
            {"name": "wait_for", "arguments": {"label": "Confirm"}},
            {"name": "tap_element", "arguments": {"label": "Confirm"}},
        ])
        self.assertTrue(report["ok"], report)
        page = report["results"][0]["snapshot"]
        self.assertEqual(page["elements"][0]["label"], "Confirmed ✓")
        self.assertEqual([name for _, name, _ in self.calls()[start:]],
                         ["snapshot", "snapshot", "tap", "snapshot"])
        report = self.value("run_matrix", targets=["main"], snapshot={"previous": page["tag"]},
                            steps=[{"name": "wait_for", "arguments": {"label": "Confirmed ✓"}}])
        self.assertTrue(report["ok"], report)
        self.assertEqual(report["results"][0]["snapshot"], {"tag": page["tag"], "unchanged": True})

    def test_persistent_session_and_exact_tap(self):
        self.ok("start_ios", x86sim="qa", target="phone")
        self.ok("wait_ready", target="phone")
        page = self.value("snapshot", target="phone")
        self.assertEqual(page["elements"][0]["label"], "Confirm")
        self.assertEqual(self.value("snapshot", target="phone", previous=page["tag"]),
                         {"tag": page["tag"], "unchanged": True})
        self.assertTrue(self.client.tool("tap_element", target="phone", label="Con")["isError"])
        self.ok("tap_element", target="phone", label="Confirm")
        self.assertEqual(self.value("snapshot", target="phone")["elements"][0]["label"], "Confirmed ✓")
        self.ok("type_text", target="phone", text="Screen ☃")
        self.assertEqual(self.ok("screenshot", target="phone")["data"], PNG)
        self.ok("stop", target="phone")
        calls = self.calls()
        self.assertEqual(len({pid for pid, _, _ in calls}), 1)
        names = [name for _, name, _ in calls]
        self.assertEqual(names[:2], ["initialize", "notifications/initialized"])
        self.assertEqual(names.count("sim_start"), 1)
        self.assertEqual(names.count("sim_stop"), 1)
        self.assertEqual([args["target"] for _, name, args in calls if name == "tap"], ["@e1"])
        for _, name, args in calls:
            if name not in ("initialize", "notifications/initialized", "phones_list"):
                self.assertEqual(args["phone"], "qa")

    def test_does_not_stop_existing_device_or_fall_back_to_it(self):
        self.assertTrue(self.client.tool("start_ios", x86sim="missing")["isError"])
        self.ok("start_ios", x86sim="busy")
        self.ok("snapshot")
        self.ok("stop")
        self.assertFalse(any(name in ("sim_start", "sim_stop") for _, name, _ in self.calls()))

    def test_no_replay_after_failure(self):
        self.ok("start_ios", x86sim="qa")
        rejected = self.client.tool("tap", x=13, y=8)
        self.assertTrue(rejected["isError"])
        self.assertIn("tap rejected", rejected["content"][0]["text"])
        self.assertTrue(self.client.tool("tap", x=42, y=8)["isError"])
        self.assertEqual([args["x"] for _, name, args in self.calls() if name == "tap"], [13, 42])

    def test_pair_and_matrix(self):
        pair = self.value("start_pair", avd="Template", ios={"x86sim": "qa"})
        self.assertTrue(pair["ok"], pair)
        matrix = self.value("run_matrix", targets=["android", "ios"], snapshot={}, steps=[
            {"name": "wait_ready", "arguments": {}},
            {"name": "tap_element", "only": ["ios"], "arguments": {"label": "submit"}},
        ])
        self.assertTrue(matrix["ok"], matrix)
        android, ios = matrix["results"]
        self.assertEqual([android["completed"], ios["completed"]], [1, 2])
        self.assertEqual(ios["snapshot"]["elements"][0]["label"], "Confirmed ✓")
        for target in ("android", "ios"):
            self.ok("stop", target=target)
        self.assertEqual(self.value("sessions"), [])


if __name__ == "__main__":
    if Path(sys.argv[0]).name == "x86sim":
        serve()
    else:
        from protocol import Agent
        unittest.main()
