#!/usr/bin/env python3
"""Exercise mobile-runner mcp against a local x86Sim stdio fixture on Linux.

python3 tests/x86sim.py PATH_TO_BINARY
Wire format from x86sim/x86sim v0.13.2, v0.18.0, v0.21.0, v0.22.0, v0.22.1 and v0.23.0, docs/JSON.md and mcp_parts/mod.rs.
"""
import base64
import contextlib
import hashlib
import json
import os
from pathlib import Path
import signal
import subprocess
import sys
import tempfile
import time
import unittest
import urllib.error
import urllib.request


PNG = ("iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mNk"
       "+A8AAQUBAScY42YAAAAASUVORK5CYII=")


def phone(name, state):
    ready = state == "running"
    return dict(name=name, id="device-a64-" + name, model="iPhone 16", os="27.2", installed=True,
                state=state, home=ready, responsive=True if ready else None, hung=False)


FIRMWARE = "iPhone14-7_27.3.1_24C101"


def serve():
    modern = Path.home() / "stock-022"
    stock = modern.exists() or (Path.home() / "stock-021").exists()
    installed = Path.home() / "firmware-installed"
    retail = Path.home() / "firmware-device"
    if sys.argv[1:2] == ["example"]:
        print(json.dumps(sys.argv[2:]))
        sys.stdout.flush()
        sys.stdout.buffer.write(sys.stdin.buffer.read())
        sys.stderr.write("Example diagnostic\n")
        sys.exit(7)
    if sys.argv[1:] == ["device", "list", "--json"]:
        assert stock
        row = dict(phone("busy", "running"), processes=13, gpu_shared_by=2,
                   memory_mb=520, gpu_memory_mb=120, gpu_buffers="Copied (driver at /private/λ)")
        print(json.dumps({"schema": 1, "phones": [row]}))
        return
    if sys.argv[1:] == ["device", "models"]:
        print("Apple Watch Ultra 3 (49mm)      Watch7,12    422x514 @2x  watchOS")
        print("Apple Vision Pro (at 1080p)     RealityDevice14,1  1920x1080 @1x  visionOS")
        if stock:
            print("iPhone 14 (retail)    iPhone14,7   1170x2532 @3x  retail (experimental)")
        return
    if sys.argv[1:] == ["firmware", "list", "--json"]:
        assert stock
        row = dict(id=FIRMWARE, model_id="iPhone14,7", model="iPhone 14", os="iOS 27.3.1", build="24C101",
                   installed=installed.exists(), devices=["private"], url="private", offered=True,
                   download_bytes=10947959290, disk_gb=22)
        print(json.dumps({"schema": 1, "firmwares": [row, dict(row, id="hidden", offered=False)]}))
        return
    if sys.argv[1:3] == ["firmware", "fetch"]:
        assert stock and sys.argv[3:] == [FIRMWARE] and not installed.exists()
        installed.touch()
        return
    if sys.argv[1:3] == ["device", "create"]:
        assert stock and installed.exists() and not retail.exists()
        assert sys.argv[3:-1] == ["--retail", "--model", FIRMWARE, "--"]
        retail.write_text(sys.argv[-1])
        return
    if sys.argv[1:] == ["serve", "status"]:
        print("x86sim serve: not running")
        sys.exit(1)
    if sys.argv[1:] == ["runtime", "list", "all", "--json"]:
        print(json.dumps({"schema": 1, "runtimes": [{"build": "24R99", "platform": "watchos"}]}))
        return
    assert sys.argv[1:] == ["mcp"]
    created = []
    state, label, initialized = "off", "Confirm", False
    interrupted = Path.home() / "interrupted-boot"
    active = Path.home() / "qa-started"
    if interrupted.exists() and active.exists():
        state = "running"
    changing = False
    status_file = Path.home() / "input_status.json"
    status = json.loads(status_file.read_text()) if status_file.exists() else {}
    m2 = Path.home() / "single-phone-status"
    wave2 = (Path.home() / "wave2").is_file() or m2.exists()
    options = Path.home() / "status-options"
    taken_over = Path.home() / "taken-over"
    exact_tap = wave2 or (Path.home() / "exact-tap").is_file()
    resize = (Path.home() / "conditional-previews").is_file()
    reverse_installs = (Path.home() / "reverse-installs").is_file()
    held = None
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
            if stock:
                result["serverInfo"]["version"] = modern.read_text() if modern.exists() else "0.21.0"
                result["capabilities"].update(prompts={}, resources={})
            if exact_tap:
                result["capabilities"]["experimental"] = {"mobileRunnerExactTap": True}
            if wave2:
                result["capabilities"]["experimental"]["mobileRunnerWave2"] = True
            if m2.exists():
                result["capabilities"]["experimental"]["mobileRunnerM2"] = True
        elif method == "notifications/initialized":
            assert "id" not in req
            initialized = True
            continue
        elif method == "tools/list" and (Path.home() / "tools-error").exists():
            error = {"code": -32603, "message": "tool list unavailable"}
            print(json.dumps({"jsonrpc": "2.0", "id": req["id"], "error": error}), flush=True)
            continue
        elif method == "tools/list":
            props = {"phone": {"type": "string"}, "device": {"type": "string"},
                     "delta": {"type": "number"}}
            result = {"tools": [{"name": "sim_crown", "inputSchema": {"properties": props, "required": ["phone", "delta"]}},
                                {"name": "future_tool", "inputSchema": {"properties": {}}}]}
            if stock or (Path.home() / "linked-boot").exists():
                result["tools"].append({"name": "sim_pairs", "inputSchema": {"properties": {}}})
            if stock or options.exists():
                # Official launchers up to 0.23.0 offer the list without options.
                props = {"phone": {"type": "string"}, "cpu": {"type": "boolean"}} if options.exists() else {}
                result["tools"].append({"name": "phones_list", "inputSchema": {"properties": props}})
            if wave2:
                props = {"settle": {"type": "boolean"}, "format": {"type": "string"}}
                if resize:
                    props.update(max_width={"type": "integer"}, if_none_match={"type": "integer"})
                result["tools"].append({"name": "screenshot", "inputSchema": {"properties": props}})
                props = {k: {"type": "string"} for k in ("phone", "tap_label", "wait_label")}
                result["tools"].append({"name": "exact_tap_and_wait", "inputSchema": {
                    "properties": props, "required": ["tap_label", "wait_label"]}})
        else:
            assert initialized and method == "tools/call"
            target = args.get("phone")
            data, text, error = None, "OK", False
            if name == "future_tool":
                time.sleep(args.get("seconds", 0))
                data = {"pid": os.getpid(), "args": args}
            elif name == "host_check":
                assert args == {"aot": False}
                data = dict(ready=False, phones=[], text="duplicate report", checks=[
                    dict(name="GPU for phones", level="warn", detail="CPU (VROOOM)"),
                    dict(name="Runtimes", level="fail", detail="none installed",
                         fix="See x86sim runtime list")],
                    limits=dict(can_boot=True, reasons=[], held=[{"pid": 42}]))
                if "busy" in status:
                    data.update(ready=True, checks=data["checks"][:1], phones=[
                        dict(name="busy", model="iPhone 16", os="27.2", home=True,
                             state="running", responsive=True, level="ok", detail="running")])
            elif name == "sim_devices":
                assert args == {}
                data = {"devices": [dict(name="qa", label="iPhone 16 · qa", installed=True,
                                         path="/private/path", id="device-a64-qa", os="27.2"), *created],
                        "models": ["iPhone 16", "iPad mini", "Apple TV 4K", "Apple Vision Pro (at 1080p)",
                                   "Apple Watch Ultra 3 (49mm)"],
                        "runtimes": ["watchOS 27.1 (24R99)"]}
                if retail.exists():
                    saved = retail.read_text()
                    data["devices"].append(dict(name=saved, label="iPhone 14 (retail) · " + saved,
                                                installed=True, id="device-a64-retail", os="iOS 27.3.1"))
            elif name == "aot_status":
                assert args == {"phone": "qa"}
                data = {"phone": "qa", "image": "/private/code.img", "image_mb": 216, "image_current": True,
                        "codegen": "0x12", "room_low": False, "need_rebuild": [{"path": "/private/file"}]}
            elif name == "sim_clone":
                assert stock and state == "off" and args == {"phone": "qa", "name": args["name"]}
                if not (Path.home() / "missing-copy").exists():
                    created.append(dict(name=args["name"], id="device-a64-copy", installed=True,
                                        label="iPhone 16 · " + args["name"], os="27.2"))
                data = {"phone": "qa", "name": args["name"], "clone": "/private/copy"}
            elif name == "sim_add_device":
                created.append(dict(name=args["name"], id="device-a64-watch", installed=True,
                                    label=args["model"] + " · " + args["name"], os="watchOS 27.1"))
                data = {"device": "/private/path"}
            elif name == "sim_pairs":
                data = {"pairs": [dict(active=True, together=True, phone={"name": "qa"},
                                       watch={"name": "Watch λ"})] if (Path.home() / "linked-boot").exists() else []}
                if (Path.home() / "bad-pairs").exists():
                    data = {}
            elif name == "phone_status":
                assert m2.exists() and args == {"phone": "qa", "sample_cpu": False}
                if m2.read_text() == "unsupported":
                    text, error = "tool unavailable", True
                elif m2.read_text() == "wrong":
                    data = {"phones": [phone("busy", "running")]}
                else:
                    data = {"phones": [phone("qa", state)]}
                    if state == "starting":
                        state = "running"
            elif name == "phones_list" and not target and taken_over.exists():
                # Said once, even to a caller that only wants the list.
                if not taken_over.read_text():
                    taken_over.unlink()
                text, error = "busy is no longer this session's: its room went to one that waited", True
            elif name == "phones_list" and target and options.read_text():
                assert args == {"phone": "qa", "cpu": False}
                if options.read_text() == "wrong":
                    data = {"phones": [phone("busy", "running")]}
                else:
                    text, error = "status unavailable", True
            elif name == "phones_list":
                quick = {"cpu": False} if options.exists() else {"sample_cpu": False} if wave2 else {}
                assert args in ({}, quick) or (options.exists() and args == dict(quick, phone="qa"))
                if state == "starting" and interrupted.exists():
                    active.touch()
                    return  # Drop a status reply after acknowledging sim_start.
                # The first running device is deliberately not the requested phone.
                evicted = (Path.home() / "busy-evicted").exists()
                data = {"limits": None, "phones": [phone("busy", "off" if evicted else "running"), phone("qa", state)]}
                if (Path.home() / "busy-host").exists():
                    data["phones"][0] = phone("busy", "off")
                    data["limits"] = dict(can_boot=False, reasons=["load"], limits={"max_load": 16},
                                          usage={"load1": 17.1})
                if stock:
                    for device in data["phones"]:
                        device["kind"] = "simulator"
                    if (Path.home() / "retail").exists():
                        data["phones"][1]["kind"] = "retail"
                    if (Path.home() / "unknown-kind").exists():
                        del data["phones"][1]["kind"]
                if active.exists() and interrupted.read_text() == "replacement":
                    data["phones"][1]["id"] = "replacement-id"
                for device in data["phones"]:
                    updates = status.get(device["name"])
                    if device["state"] == "running" and updates:
                        device.update(updates.pop(0))
                stalled = Path.home() / "stalled-boot"
                given_up = stalled.exists() and stalled.read_text() == "now"
                if state == "starting" and stalled.exists():
                    # Only a guest that runs has an uptime.
                    data["phones"][1].update(stalled="no frame λ", uptime_ms=190000 if given_up else None)
                if target:
                    data["phones"] = [device for device in data["phones"] if device["name"] == target]
                if state == "starting" and not given_up and not (Path.home() / "endless-boot").exists():
                    state = "running"
            elif name == "sim_start" and target == "busy" and (Path.home() / "busy-host").exists():
                text, error = "not starting busy: host limit reached: load 17.1, a boot needs it under 16.0", True
            elif name == "sim_start" and (Path.home() / "no-room").exists() and args.get("priority") == "background":
                text, error = ("not starting qa: host limit reached: 2.0 GB of memory available, "
                               "a boot needs 3.0 GB free (X86SIM_MIN_FREE_MEM)"), True
            elif name == "sim_start":
                assert target == "qa" and state == "off"
                # Without room, any other priority stops phones left alone for 30 minutes.
                if (Path.home() / "no-room").exists():
                    (Path.home() / "busy-evicted").touch()
                state = "starting"
                data = dict(phone=target, starting=True, pid=os.getpid())
            elif name == "sim_stop":
                assert target == "qa"
                if (Path.home() / "lost-stop").exists():
                    return
                active.unlink(missing_ok=True)
                state = "off"
                data = dict(phone=target, stopped=True)
            elif target != "busy" and not (target == "qa" and state == "running"):
                text, error = "No such running phone", True
            elif name == "sim_pause" and (Path.home() / "no-scope").exists():
                text, error = (f"{target} runs without its own systemd scope (no systemd user manager, "
                               "or X86SIM_IO_MAX=0): it cannot be paused"), True
            elif name == "sim_resume" and (Path.home() / "no-resume").exists():
                text, error = f"{target} is off (start it: sim_start)", True
            elif name in ("sim_pause", "sim_resume"):
                data = dict(phone=target, paused=name == "sim_pause")
            elif name == "sim_crown":
                data = dict(phone=target, delta=args["delta"])
            elif name == "sim_button":
                data = dict(phone=target, name=args["name"])
            elif name == "exact_tap_and_wait":
                assert wave2 and args["tap_label"] == label
                label = "Confirmed ✓"
                assert args["wait_label"] == label
                data = dict(phone=target, elements=[dict(role="button", label=label)])
            elif name == "app_install":
                path = Path(args["path"])
                assert path.is_absolute() and path.exists()
                if path.name == "broken.zip":
                    text, error = "no .app or .xcarchive in it", True
                else:
                    data = dict(phone=target, installed={"bundle_id": "org.example.demo"})
            elif name == "app_state":
                busy = Path.home() / "after-install"
                assert busy.exists() and args["bundle_id"] == "org.example.demo"
                data = dict(phone=target, apps=[dict(bundle_id=args["bundle_id"], installed=True,
                                                     running=busy.read_text() == "running")])
            elif name == "app_launch":
                assert args.get("after") == "none"
                busy = Path.home() / "after-install"
                denied = Path.home() / "denied"
                if busy.exists() and not denied.exists():
                    denied.touch()
                    text = ("launch org.example.demo: An error was encountered processing the command "
                            "(domain=FBSOpenApplicationServiceErrorDomain, code=1): "
                            "The request was denied by service delegate (SBMainWorkspace) for reason: "
                            'Busy ("Application "org.example.demo" is installing or uninstalling, '
                            'and cannot be launched").')
                    error = True
                elif args["bundle_id"] == "org.example.crash":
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
                if (Path.home() / "truncated").is_file():
                    data["truncated"] = True
                if changing:
                    data["elements"].append(dict(role="button", label="Next ✓", ref="e2"))
                    data["truncated"] = True
                    label, changing = "Saved", False
            elif name == "wait_for":
                # The upstream tool accepts prefixes and substrings as well.
                if wave2 and args.get("exact"):
                    assert args.get("json") is True
                    if args["target"] not in (label, "submit"):
                        text, error = "No exact match", True
                    else:
                        data = dict(phone=target, elements=[dict(role="button", label=label, id="submit", ref="e1")])
                elif args["target"].casefold() not in label.casefold():
                    text, error = "Target missing", True
            elif name == "tap":
                if args.get("x") == 42:
                    return  # The gesture was delivered, but its acknowledgement was lost.
                if "exact_label" in args:
                    assert exact_tap and args.get("after") == "none"
                    assert args.get("hold_ms") == (35 if wave2 else 40)
                    assert "target" not in args and "x" not in args and "y" not in args
                    if args["exact_label"] != label:
                        text, error = "no visible exact label", True
                    elif (Path.home() / "delayed-transition").is_file():
                        label, changing = "Not Saved", True
                    else:
                        label = "Confirmed ✓"
                elif args.get("x") == 20 and args.get("y") == 30:
                    label = "Confirmed ✓"
                elif args.get("x") == 13:
                    text, error = "tap rejected by simulator", True
                else:
                    assert args.get("target") == "@e1"
                    label = "Confirmed ✓"
            elif name == "type":
                assert args["text"] == "Screen ☃"
            elif name == "screenshot":
                assert args.get("format", "png") == "png"
                if resize:
                    data = dict(phone=target, seq=7, native_width=390, native_height=844,
                                unchanged=args.get("if_none_match") == 7)
                else:
                    assert "max_width" not in args and "if_none_match" not in args
            else:
                text, error = f"Unexpected tool {name}", True
            result = {"content": [{"type": "text", "text": text}]}
            if error:
                result["isError"] = True
            elif data is not None:
                result["structuredContent"] = {"schema": 1, **data}
                if name != "snapshot":
                    result["content"][0]["text"] = json.dumps(result["structuredContent"])
            if name == "screenshot" and not (data or {}).get("unchanged"):
                result["content"].insert(0, {"type": "image", "mimeType": "image/png", "data": PNG})
        reply = json.dumps({"jsonrpc": "2.0", "id": req["id"], "result": result})
        if reverse_installs and name == "app_install":
            if held is None:
                held = reply
                continue
            print(reply, flush=True)
            print(held, flush=True)
            held = None
        else:
            print(reply, flush=True)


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
        self.env = dict(
            HOME=temp.name, ANDROID_AVD_HOME=temp.name, ANDROID_HOME=temp.name, MOBILE_IDLE_PAUSE_SECS="0",
            MOBILE_RUNNER_HOME=temp.name, MOBILE_X86SIM_BIN=str(root / "mock tools/x86sim"),
            MOBILE_X86SIM_SHARED_MCP="1",
            MOBILE_ANDROID_UI_APK="0", MOBILE_ANDROID_UI_TAP="0",
            MOBILE_ANDROID_ADB_DIRECT="0", MOBILE_ANDROID_CONSOLE="1")
        self.client = Agent("--studio", self.env)
        self.addCleanup(self.client.close)
        self.native_url = None

    def calls(self):
        return [json.loads(line) for line in (self.root / "calls.jsonl").read_text().splitlines()]

    def test_optimized_profile_is_limited_to_the_registered_launcher(self):
        config = self.root / "fork profile"
        launcher = self.root / "mock tools" / "optimized launcher"
        launcher.write_text('#!/bin/sh\nprintenv X86SIM_MOBILE_RUNNER || echo unset\n')
        launcher.chmod(0o700)
        env = dict(os.environ, HOME=str(self.root), MOBILE_RUNNER_HOME=str(config))
        for key in ("MOBILE_X86SIM_BIN", "MOBILE_X86SIM_DISTRO", "X86SIM_MOBILE_RUNNER"):
            env.pop(key, None)

        def run(*args, **changes):
            return subprocess.check_output([BINARY, *args], env={**env, **changes}, text=True,
                                           timeout=10).strip()

        setup = ("setup", "x86sim", "--use", str(launcher))
        run(*setup, "--optimized")
        self.assertEqual(run("x86sim", "version"), "1")
        self.assertEqual(run("x86sim", "version", X86SIM_MOBILE_RUNNER="0"), "0")
        alternate = launcher.with_name("another launcher")
        alternate.symlink_to(launcher)
        self.assertEqual(run("x86sim", "version", MOBILE_X86SIM_BIN=str(alternate)), "unset")
        run(*setup)
        self.assertEqual(run("x86sim", "version"), "unset")

    def test_native_cli_passes_arguments_streams_and_status_through(self):
        args = ["Apple TV 4K", "QA λ", "--option", "", "$(echo hello)"]
        result = subprocess.run([BINARY, "x86sim", "example", *args], input=b"\0\xff",
                                env=dict(os.environ, MOBILE_X86SIM_BIN=str(self.root / "mock tools/x86sim")),
                                capture_output=True, timeout=10)
        self.assertEqual(result.returncode, 7)
        line, binary = result.stdout.split(b"\n", 1)
        self.assertEqual(json.loads(line), args)
        self.assertEqual(binary, b"\0\xff")
        self.assertEqual(result.stderr, b"Example diagnostic\n")

    def ok(self, name, /, **args):
        response = self.client.tool(name, **args)
        self.assertNotIn("isError", response, response)
        return response["content"][0]

    def value(self, name, /, **args):
        return json.loads(self.ok(name, **args)["text"])

    def test_host_check_reports_missing_runtime_without_starting_a_session(self):
        report = self.value("check_x86sim")
        self.assertIs(report["ready"], False)
        self.assertEqual(report["schema"], 1)
        self.assertEqual(report["checks"][0]["detail"], "CPU (VROOOM)")
        self.assertIn("mobile-runner setup x86sim --gpu", report["checks"][0]["fix"])
        self.assertEqual(report["checks"][1]["fix"], "See x86sim runtime list")
        self.assertEqual(report["diagnosis"]["phase"], "missing_runtime")
        self.assertEqual(report["diagnosis"]["warnings"], ["GPU for phones"])
        self.assertEqual(report["phones"], [])
        self.assertEqual(report["limits"], {"can_boot": True, "reasons": []})
        self.assertNotIn("text", report)
        self.assertEqual(self.value("sessions"), [])
        self.assertEqual([name for _, name, _ in self.calls()],
                         ["initialize", "notifications/initialized", "host_check"])

    def test_check_diagnoses_input_without_booting_or_resuming(self):
        (self.root / "input_status.json").write_text(json.dumps({"busy": [
            {"input": "down: /private/socket", "backboardd": True, "locked": False}]}))
        report = self.value("check_x86sim")
        self.assertTrue(report["ready"])
        diagnosis = report["phones"][0]["diagnosis"]
        self.assertEqual(diagnosis["phase"], "input_unavailable")
        self.assertEqual(diagnosis["last_successful_phase"], "springboard")
        self.assertFalse(diagnosis["interactive"])
        self.assertNotIn("/private/socket", json.dumps(report))
        self.assertEqual([name for _, name, _ in self.calls()],
                         ["initialize", "notifications/initialized", "host_check", "phones_list"])
        self.assertEqual(self.value("sessions"), [])

    def test_app_status_pins_a_live_session_without_launch_or_resume(self):
        self.ok("start_ios", x86sim="busy")
        (self.root / "after-install").write_text("running")
        before = len(self.calls())
        self.assertEqual(self.value("app_status", id="org.example.demo"),
                         dict(id="org.example.demo", installed=True, running=True, paused=False))
        self.assertEqual([name for _, name, _ in self.calls()[before:]], ["app_state"])
        self.assertTrue(self.client.tool("app_status", id="").get("isError"))
        self.assertTrue(self.client.tool("app_status", id="org.example.demo",
                                         verify_apk_sha256="ab" * 32).get("isError"))
        self.assertEqual(len(self.calls()), before + 1)
        self.ok("pause_device")
        before = len(self.calls())
        self.assertEqual(self.value("app_status", id="org.example.demo"),
                         dict(id="org.example.demo", paused=True))
        self.assertEqual(len(self.calls()), before)
        self.ok("stop")

    def test_explicit_install_denial_requires_a_fresh_stopped_app_before_launch(self):
        path = self.root / "example.ipa"
        path.write_bytes(b"fixture")
        self.ok("start_ios", x86sim="busy")
        for status in ("stopped", "running", "no-install"):
            (self.root / "after-install").write_text(status)
            (self.root / "denied").unlink(missing_ok=True)
            index = len(self.calls())
            if status != "no-install":
                self.ok("install", path=str(path))
            response = self.client.tool("launch", id="org.example.demo")
            self.assertEqual(bool(response.get("isError")), status != "stopped", response)
            expected = ["app_launch"] if status == "no-install" else [
                "app_install", "app_launch", "app_state"]
            if status == "stopped":
                expected.append("app_launch")
            self.assertEqual([name for _, name, _ in self.calls()[index:]], expected)
        self.ok("stop")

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

    def test_farm_inventory_checks_power_only_on_request(self):
        phones = self.value("list_x86sim", live=True)["phones"]
        self.assertEqual(phones[0]["state"], "off")
        self.assertNotIn("path", phones[0])
        self.assertEqual([name for _, name, _ in self.calls()][-2:],
                         ["sim_devices", "phones_list"])

    def test_cache_check_is_explicit_and_does_not_expose_paths_or_boot(self):
        info = self.value("list_x86sim", cache_for=["qa"])
        self.assertEqual(info["code_groups"], [
            dict(profiles=["qa"], code_mib=216, current_profiles=1, room_low=False)])
        self.assertNotIn("/private", json.dumps(info))
        self.assertEqual([n for _, n, _ in self.calls() if n.startswith(("sim_", "aot_"))],
                         ["sim_devices", "aot_status"])

    def test_cache_selection_preflight_never_starts_an_engine(self):
        for names in ([], ["qa", "qa"], ["../test"], [" qa"], ["Profile λ"] * 65):
            with self.subTest(names=names[:2]):
                result = self.client.tool("list_x86sim", live=True, cache_for=names,
                                          include_firmware=True)
                self.assertTrue(result["isError"])
                self.assertFalse((self.root / "calls.jsonl").exists())

    def test_live_inventory_cli_checks_profiles_without_booting_them(self):
        (self.root / "stock-022").write_text("0.23.0")
        env = dict(os.environ, HOME=str(self.root), MOBILE_RUNNER_HOME=str(self.root),
                   MOBILE_X86SIM_BIN=str(self.root / "mock tools/x86sim"))
        result = subprocess.run([BINARY, "list-x86sim", "--cache-for", "qa", "--live", "--firmware"],
                                env=env, capture_output=True, timeout=16, text=True)
        self.assertEqual(result.returncode, 0, result.stderr)
        view = json.loads(result.stdout)
        self.assertTrue(view["firmwares"] and view["supports_clone"])
        self.assertEqual(view["phones"][0]["state"], "off")
        self.assertEqual(view["code_groups"], [
            dict(profiles=["qa"], code_mib=216, current_profiles=1, room_low=False)])
        self.assertNotIn("/private", result.stdout)
        self.assertFalse(any(tool in ("sim_start", "sim_stop") for _, tool, _ in self.calls()))

    def test_create_and_catalog_keep_platforms_and_never_boot(self):
        catalog = self.value("list_x86sim")
        self.assertEqual(len(catalog["models"]), 5)
        watch = "Apple Watch Ultra 3 (49mm)"
        self.assertEqual(catalog["specs"][watch]["width"], 422)
        self.assertEqual(catalog["specs"]["Apple Vision Pro (at 1080p)"]["platform"], "visionOS")
        self.assertEqual(catalog["runtimes"], ["watchOS 27.1 (24R99)"])
        for model, device in [(watch, "Qa"), (watch, "../test"), ("unknown", "Watch")]:
            self.assertTrue(self.client.request("tools/call", {"name":"create_x86sim", "arguments":
                            {"model":model, "name":device}})["isError"])
        result = self.client.request("tools/call", {"name":"create_x86sim", "arguments":
                    {"model":watch, "name":"Test watch λ", "runtime":"24R99"}})
        row = json.loads(result["content"][0]["text"])
        self.assertEqual(row["name"], "Test watch λ")
        self.assertNotIn("path", row)
        self.assertEqual([args for _, name, args in self.calls() if name == "sim_add_device"],
                         [{"name":"Test watch λ", "model":watch, "ios":"24R99"}])
        self.assertNotIn("sim_start", [name for _, name, _ in self.calls()])

    def test_reviewed_022_inventory_supports_copy_and_firmware_without_a_boot(self):
        self.check_stock_inventory("0.22.0")

    def test_reviewed_0221_inventory_supports_copy_and_firmware_without_a_boot(self):
        self.check_stock_inventory("0.22.1")

    def test_reviewed_023_inventory_supports_copy_and_firmware_without_a_boot(self):
        self.check_stock_inventory("0.23.0")

    def check_stock_inventory(self, version):
        (self.root / "stock-022").write_text(version)
        inventory = self.value("list_x86sim", live=True, include_firmware=True)
        self.assertEqual(inventory["version"], version)
        self.assertTrue(inventory["supports_clone"] and inventory["supports_firmware"])
        self.assertTrue(inventory["firmwares"])
        self.assertFalse(any(tool in ("sim_start", "sim_stop") for _, tool, _ in self.calls()))

    def test_status_options_skip_the_cpu_sample_and_read_only_the_started_phone(self):
        (self.root / "stock-022").write_text("0.23.0")
        (self.root / "status-options").touch()
        inventory = self.value("list_x86sim", live=True, include_firmware=True)
        self.assertTrue(inventory["supports_clone"] and inventory["supports_firmware"])
        for name in ("qa", "busy"):
            self.ok("start_ios", target=name, x86sim=name)
        calls = self.calls()
        every, one = {"cpu": False}, {"cpu": False, "phone": "qa"}
        # Discovery, then admission and boot of "qa". "busy" already runs.
        self.assertEqual([args for _, op, args in calls if op == "phones_list"],
                         [every, every, one, one, every])
        # Discovery has its own connection. Both sessions share the other one.
        for method in ("initialize", "tools/list"):
            self.assertEqual([op for _, op, _ in calls].count(method), 2)
        self.ok("stop", target="qa")
        self.ok("stop", target="busy")

    def test_later_launchers_use_their_status_options_before_a_review(self):
        (self.root / "status-options").touch()
        for version in ("0.23.0-53-g39bb5474 (checkout)", "0.24.0"):
            with self.subTest(version=version):
                (self.root / "stock-022").write_text(version)
                before = len(self.calls()) if (self.root / "calls.jsonl").exists() else 0
                self.ok("start_ios", x86sim="qa")
                self.ok("stop")
                self.assertEqual([args for _, op, args in self.calls()[before:] if op == "phones_list"],
                                 [{"cpu": False}, *[{"cpu": False, "phone": "qa"}] * 2])

    def test_a_failed_tool_list_is_reported_before_anything_starts(self):
        (self.root / "stock-022").write_text("0.23.0")
        (self.root / "tools-error").touch()
        result = self.client.tool("start_ios", x86sim="qa")
        self.assertTrue(result["isError"])
        self.assertIn("tool list unavailable", result["content"][0]["text"])
        self.assertNotIn("sim_start", [op for _, op, _ in self.calls()])

    def test_a_list_refused_over_another_phone_is_read_once_more(self):
        (self.root / "taken-over").touch()
        self.ok("start_ios", x86sim="qa")
        self.ok("stop")
        calls = [op for _, op, _ in self.calls()]
        self.assertEqual([op for op in calls if op.startswith("sim_")], ["sim_start", "sim_stop"])
        # A launcher that keeps refusing is reported and nothing starts.
        (self.root / "taken-over").write_text("always")
        result = self.client.tool("start_ios", x86sim="qa")
        self.assertTrue(result["isError"])
        self.assertIn("no longer this session's", result["content"][0]["text"])
        self.assertEqual([op for _, op, _ in self.calls()[len(calls):]],
                         ["initialize", "notifications/initialized", "phones_list", "phones_list"])

    def test_unusable_status_options_fall_back_to_the_full_list(self):
        (self.root / "stock-022").write_text("0.23.0")
        for response in ("refused", "wrong"):
            with self.subTest(response=response):
                (self.root / "status-options").write_text(response)
                before = len(self.calls()) if (self.root / "calls.jsonl").exists() else 0
                self.ok("start_ios", x86sim="qa")
                self.ok("stop")
                calls = self.calls()[before:]
                self.assertEqual([args for _, op, args in calls if op == "phones_list"],
                                 [{"cpu": False}, {"cpu": False, "phone": "qa"}, {}, {}])
                self.assertEqual([op for _, op, _ in calls if op.startswith("sim_")],
                                 ["sim_start", "sim_stop"])

    def test_clone_stopped_simulator_checks_inventory_and_hides_paths(self):
        (self.root / "stock-021").touch()
        self.assertTrue(self.value("list_x86sim", live=True)["supports_clone"])
        name = "Test copy 東京 λ"
        result = self.value("clone_x86sim", source="qa", name=name)
        self.assertEqual(result["name"], name)
        self.assertEqual(result["id"], "device-a64-copy")
        self.assertEqual(result["model"], "iPhone 16")
        self.assertEqual(result["os"], "27.2")
        self.assertTrue(result["installed"])
        self.assertNotIn("/private/", json.dumps(result))
        clones = [args for _, tool, args in self.calls() if tool == "sim_clone"]
        self.assertEqual(clones, [{"phone": "qa", "name": name}])
        self.assertFalse(any(tool in ("sim_start", "sim_stop", "sim_add_device") for _, tool, _ in self.calls()))

    def test_clone_only_targets_an_exact_offline_independent_simulator(self):
        def refused(source="qa", name="copy", **extra):
            self.assertTrue(self.client.tool("clone_x86sim", source=source, name=name, **extra)["isError"])

        self.assertFalse(self.value("list_x86sim", live=True).get("supports_clone"))
        refused()
        (self.root / "stock-021").touch()
        for source in ["QA", "busy", "device-a64-qa", "unknown", "qa ", "../other"]:
            refused(source)
        for name in ["qa", "Qa", "device-a64-qa", "busy", "a/b", " copy", "copy\n", ""]:
            refused(name=name)
        refused(phone="qa")
        for marker in ["linked-boot", "retail", "unknown-kind", "bad-pairs"]:
            (self.root / marker).touch()
            refused()
            (self.root / marker).unlink()
        self.assertFalse(any(tool in ("sim_clone", "sim_add_device", "sim_stop") for _, tool, _ in self.calls()))

    def test_clone_never_retries_an_unverified_copy(self):
        (self.root / "stock-021").touch()
        (self.root / "missing-copy").touch()
        result = self.client.tool("clone_x86sim", source="qa", name="copy")
        self.assertTrue(result["isError"])
        self.assertIn("catalog", result["content"][0]["text"].lower())
        self.assertEqual([tool for _, tool, _ in self.calls() if tool == "sim_clone"], ["sim_clone"])

    def test_managed_actions_bind_to_target_and_restore_an_attached_device(self):
        self.ok("start_ios", x86sim="busy", target="watch")
        tools = self.value("x86sim_action", target="watch", tool="list")["tools"]
        self.assertEqual([t["name"] for t in tools], ["sim_crown"])
        self.assertNotIn("phone", tools[0]["inputSchema"]["properties"])
        self.assertNotIn("device", tools[0]["inputSchema"]["properties"])
        self.assertEqual(tools[0]["inputSchema"]["required"], ["delta"])
        for tool, args in [("sim_crown", {"phone":"qa"}), ("sim_crown", {"device":"qa"}),
                           ("sim_delete", {}), ("future_tool", {})]:
            self.assertTrue(self.client.tool("x86sim_action", target="watch", tool=tool, arguments=args)["isError"])
        result = self.value("x86sim_action", target="watch", tool="sim_crown", arguments={"delta":-12})
        self.assertEqual(result["structuredContent"]["delta"], -12)
        self.ok("pause_device", target="watch")
        self.assertTrue(self.value("sessions")[0]["paused"])
        self.ok("stop", target="watch")
        self.assertEqual([(n,a) for _,n,a in self.calls() if n.startswith("sim_")],
                         [("sim_crown",{"delta":-12,"phone":"busy"}), ("sim_pause",{"phone":"busy"}),
                          ("sim_resume",{"phone":"busy"})])

    def test_m2_routes_reversed_installs_through_one_bridge_and_releases_it(self):
        (self.root / "single-phone-status").touch()
        self.check_shared_installs()

    def test_stock_session_separates_shared_gpu_cost_and_buffer_copies(self):
        (self.root / "stock-021").touch()
        self.ok("start_ios", target="left", x86sim="busy")
        row, = self.value("sessions")
        reply = self.client.tool("sessions", measure={"left": row["session"]})
        self.assertNotIn("isError", reply, reply)
        data = reply["structuredContent"]
        perf = data["sessions"][0]["performance"]
        self.assertEqual(perf["gpu_buffers"], "copied")
        self.assertEqual(perf["gpu_shared_by"], 2)
        self.assertEqual(perf["gpu_helper_mib"], 120)
        self.assertEqual(data["accounting"]["gpu_helper_share_mib"], 60)
        self.assertNotIn("/private/", json.dumps(reply))
        self.ok("stop", target="left")

    def test_stock_routes_reversed_installs_without_fork_extensions(self):
        (self.root / "stock-021").touch()
        self.check_shared_installs()
        calls = self.calls()
        self.assertNotIn("phone_status", [name for _, name, _ in calls])
        self.assertTrue(all(not args for _, name, args in calls if name == "phones_list"))

    def check_shared_installs(self):
        (self.root / "reverse-installs").touch()
        self.ok("start_ios", target="left", x86sim="busy")
        self.ok("start_ios", target="right", x86sim="qa")
        starts = [pid for pid, name, _ in self.calls() if name == "initialize"]
        self.assertEqual(len(starts), 1)
        ids = {r["target"]: r["session"] for r in self.value("sessions")}
        base, token = self.client.studio_url().split("/#")
        request = urllib.request.Request(base + "/upload-group", b"fixture", headers={
            "X-Mobile-Token": token, "Content-Type": "application/octet-stream",
            "X-Mobile-Ext": "ipa", "X-Mobile-Sessions": json.dumps([ids["left"], ids["right"]])})
        with urllib.request.urlopen(request, timeout=10) as response:
            result = json.load(response)
        self.assertEqual(result["ipa_sha256"], hashlib.sha256(b"fixture").hexdigest())
        self.assertNotIn("apk_sha256", result)
        rows = result["results"]
        self.assertEqual([(r["target"], r["ok"]) for r in rows], [("left", True), ("right", True)])
        self.assertCountEqual([(pid, args["phone"]) for pid, name, args in self.calls()
                               if name == "app_install"], [(starts[0], "qa"), (starts[0], "busy")])
        self.ok("stop", target="left")
        self.ok("stop", target="right")
        self.assertEqual([pid for pid, name, _ in self.calls() if name == "sim_stop"], starts)
        self.ok("start_ios", target="third", x86sim="busy")
        self.assertEqual(len([pid for pid, name, _ in self.calls() if name == "initialize"]), 2)
        self.ok("stop", target="third")

    def test_m2_never_mixes_low_memory_with_regular_sessions(self):
        (self.root / "single-phone-status").touch()
        self.ok("start_ios", target="left", x86sim="busy", x86sim_low_ram=False)
        self.ok("start_ios", target="right", x86sim="qa", x86sim_low_ram=True)
        self.assertEqual(len({pid for pid, name, _ in self.calls() if name == "initialize"}), 2)
        self.ok("stop", target="right")
        self.ok("stop", target="left")

    def test_one_ipa_file_serves_only_the_selected_sessions(self):
        base, token = self.client.studio_url().split("/#")

        def upload(ids):
            request = urllib.request.Request(base + "/upload-group", b"fixture", headers={
                "X-Mobile-Token": token, "Content-Type": "application/octet-stream",
                "X-Mobile-Ext": "ipa", "X-Mobile-Sessions": json.dumps(ids)})
            with urllib.request.urlopen(request, timeout=10) as response:
                return json.load(response)["results"]

        def installs():
            return [args for _, method, args in self.calls() if method == "app_install"]

        self.ok("start_ios", target="left", x86sim="busy")
        self.ok("start_ios", target="right", x86sim="qa")
        ids = {row["target"]: row["session"] for row in self.value("sessions")}
        self.assertEqual(len({pid for pid, name, _ in self.calls() if name == "initialize"}), 2)
        rows = upload([ids["right"]])
        self.assertEqual([(r["target"], r["ok"]) for r in rows], [("right", True)])
        self.assertEqual([i["phone"] for i in installs()], ["qa"])
        self.assertFalse(Path(installs()[0]["path"]).exists())
        rows = upload([ids["right"], ids["left"]])
        self.assertEqual([(r["target"], r["ok"]) for r in rows], [("right", True), ("left", True)])
        batch = installs()[1:]
        self.assertCountEqual([row["phone"] for row in batch], ["busy", "qa"])
        self.assertEqual(len({row["path"] for row in batch}), 1)
        self.assertFalse(Path(batch[0]["path"]).exists())

        self.ok("stop", target="right")
        self.ok("start_ios", target="right", x86sim="qa")
        with self.assertRaises(urllib.error.HTTPError):
            upload([ids["left"], ids["right"]])
        request = urllib.request.Request(base + "/upload", b"fixture", headers={
            "X-Mobile-Token": token, "X-Mobile-Ext": "ipa", "X-Mobile-Target-Uri": "right",
            "X-Mobile-Session": str(ids["right"])})
        with self.assertRaises(urllib.error.HTTPError):
            urllib.request.urlopen(request, timeout=10)
        self.assertEqual(len(installs()), 3)
        self.ok("stop", target="right")
        self.ok("stop", target="left")

    def native_post(self, data, **headers):
        if self.native_url is None:
            self.native_url = self.client.studio_url()
        base, token = self.native_url.split("/#")
        req = urllib.request.Request(base + "/x86sim", json.dumps(data).encode(), headers={
            "X-Mobile-Token": token, "Content-Type":"application/json","Origin":base, **headers})
        with urllib.request.urlopen(req, timeout=10) as res:
            return json.load(res)

    def test_stock_firmware_uses_only_an_explicit_offered_installed_id(self):
        (self.root / "stock-021").touch()
        initial = self.value("list_x86sim")
        self.assertTrue(initial["supports_firmware"])
        self.assertNotIn("firmwares", initial)
        catalog = self.value("list_x86sim", include_firmware=True)
        self.assertEqual([r["id"] for r in catalog["firmwares"]], [FIRMWARE])
        self.assertNotIn("private", json.dumps(catalog))
        self.assertFalse(catalog["firmwares"][0]["installed"])
        def create(**change):
            args = dict(name="Retail λ", model="iPhone 14", firmware=FIRMWARE)
            return self.client.request("tools/call", {"name": "create_x86sim", "arguments": {**args, **change}})

        self.assertTrue(create()["isError"])
        self.assertFalse((self.root / "firmware-installed").exists())
        for invalid in ("--help", "hidden", "24C101", "../test"):
            with self.assertRaises(urllib.error.HTTPError):
                self.native_post({"op": "fetch_firmware", "id": invalid})
        fetch = {"op": "fetch_firmware", "id": FIRMWARE}
        self.assertEqual(self.native_post(fetch), {"id": FIRMWARE})
        with self.assertRaises(urllib.error.HTTPError):
            self.native_post(fetch)
        self.assertTrue(self.value("list_x86sim", include_firmware=True)["firmwares"][0]["installed"])
        for change in (dict(runtime="24C64"), dict(firmware="hidden"), dict(model="Other"), dict(name="qa")):
            self.assertTrue(create(**change)["isError"])
        self.assertFalse((self.root / "firmware-device").exists())
        reply = create()
        self.assertNotIn("isError", reply, reply)
        row = json.loads(reply["content"][0]["text"])
        self.assertEqual((row["kind"], row["name"]), ("retail", "Retail λ"))
        self.assertFalse(any(n in ("sim_add_device", "sim_start") for _, n, _ in self.calls()))

    def test_legacy_firmware_requests_are_rejected_without_fetching(self):
        self.assertFalse(self.value("list_x86sim").get("supports_firmware"))
        self.assertTrue(self.client.tool("list_x86sim", include_firmware=True)["isError"])
        with self.assertRaises(urllib.error.HTTPError):
            self.native_post({"op": "fetch_firmware", "id": FIRMWARE})
        self.assertFalse((self.root / "firmware-installed").exists())

    def test_native_studio_api_checks_origin_and_keeps_one_connection(self):
        post = self.native_post
        for headers in [{"Origin":"https://example.test"}, {"X-Mobile-Token":"wrong"},
                        {"X-Mobile-Actor":"mcp:guest"}, {"Content-Type":"text/plain"}]:
            with self.assertRaises(urllib.error.HTTPError) as caught:
                post({"op":"tools"}, **headers)
            self.assertEqual(caught.exception.code, 403)
        self.assertFalse((self.root / "calls.jsonl").exists())
        self.assertEqual(post({"op":"runtimes"})["runtimes"][0]["platform"], "watchos")
        self.assertEqual(post({"op":"tools"})["tools"][-1]["name"], "future_tool")
        with self.assertRaises(urllib.error.HTTPError):
            post({"op":"call", "name":"unlisted", "arguments":{}})
        action = {"op":"call", "name":"future_tool", "arguments":{"text":"Hello 🎛"}}
        first = post(action)["structuredContent"]
        self.assertEqual(first["args"], action["arguments"])
        self.assertEqual(first["pid"], post(action)["structuredContent"]["pid"])
        self.assertNotIn("unlisted", [n for _,n,_ in self.calls()])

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

    def test_owned_boot_admits_by_inventory_then_reads_only_its_phone(self):
        (self.root / "single-phone-status").touch()
        self.ok("start_ios", x86sim="qa")
        self.ok("stop")
        self.assertEqual([name for _, name, _ in self.calls()][2:],
                         ["phones_list", "sim_start", "phone_status", "phone_status", "sim_stop"])

    def test_incompatible_single_phone_reads_fall_back_once_without_restarting(self):
        for response in ("unsupported", "wrong"):
            (self.root / "single-phone-status").write_text(response)
            before = len(self.calls()) if (self.root / "calls.jsonl").exists() else 0
            self.ok("start_ios", x86sim="qa")
            self.ok("stop")
            self.assertEqual([name for _, name, _ in self.calls()[before + 2:]],
                             ["phones_list", "sim_start", "phone_status", "phones_list",
                              "phones_list", "sim_stop"])

    def test_bootwatch_can_reregister_once_with_no_extra_start(self):
        (self.root / "input_status.json").write_text(json.dumps({"qa": [
            {"state": "off"}, {"state": "off"}, {"state": "starting", "home": False},
        ]}))
        self.ok("start_ios", x86sim="qa")
        self.ok("stop")
        self.assertEqual([name for _, name, _ in self.calls() if name.startswith("sim_")],
                         ["sim_start", "sim_stop"])

    def test_disconnected_boot_recovers_only_the_owned_stop(self):
        (self.root / "interrupted-boot").touch()
        for version in (None, "0.23.0"):
            with self.subTest(version=version):
                if version:
                    (self.root / "stock-022").write_text(version)
                before = len(self.calls()) if (self.root / "calls.jsonl").exists() else 0
                self.assertTrue(self.client.tool("start_ios", x86sim="qa")["isError"])
                calls = self.calls()[before:]
                actions = [(pid, action) for pid, action, _ in calls if action in ("sim_start", "sim_stop")]
                self.assertEqual([action for _, action in actions], ["sim_start", "sim_stop"])
                self.assertNotEqual(actions[0][0], actions[1][0])
                # The second connection asks only for what the stop needs.
                self.assertEqual([action for pid, action, _ in calls if pid == actions[1][0]],
                                 ["initialize", "notifications/initialized", "phones_list", "sim_stop"])
                self.assertFalse((self.root / "qa-started").exists())
                self.assertEqual(self.value("sessions"), [])

    def test_replaced_profile_on_a_healthy_channel_is_not_adopted_or_stopped(self):
        replaced = {"id": "different-profile"}
        (self.root / "input_status.json").write_text(json.dumps({"qa": [replaced, replaced]}))
        self.assertTrue(self.client.tool("start_ios", x86sim="qa")["isError"])
        self.assertEqual(self.value("sessions"), [])
        self.assertFalse(any(action == "sim_stop" for _, action, _ in self.calls()))

    def test_disconnected_boot_never_stops_a_replacement(self):
        (self.root / "interrupted-boot").write_text("replacement")
        self.assertTrue(self.client.tool("start_ios", x86sim="qa")["isError"])
        self.assertFalse(any(action == "sim_stop" for _, action, _ in self.calls()))

    def test_missing_shutdown_acknowledgement_is_never_replayed(self):
        (self.root / "lost-stop").touch()
        self.ok("start_ios", x86sim="qa")
        self.assertTrue(self.client.tool("stop")["isError"])
        self.assertEqual([action for _, action, _ in self.calls()].count("sim_stop"), 1)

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

    def test_guarded_tap_matrix_checks_truncation_and_refuses_a_second_gesture(self):
        self.ok("start_ios", x86sim="qa")
        session = self.value("sessions")[0]["session"]
        runs = dict(targets=["main"], sessions={"main": session}, snapshot={})
        for truncated in (True, False):
            marker = self.root / "truncated"
            if truncated:
                marker.touch()
            else:
                marker.unlink()
            page = self.value("snapshot", session=session)
            self.assertEqual(bool(page.get("truncated")), truncated)
            args = dict(if_tag=page["tag"], selector={"id": "submit", "occurrence": 0},
                        expect={"visible": {"label": "Confirmed ✓"}}, timeout_ms=0)
            step = dict(name="tap_and_observe", arguments=args)
            start = len(self.calls())
            report = self.value("run_matrix", steps=[step], **runs)
            if truncated:
                self.assertEqual(report["results"][0]["code"], "INCOMPLETE_SNAPSHOT", report)
                self.assertEqual([name for _, name, _ in self.calls()[start:]], ["snapshot"])
                continue
            self.assertTrue(report["ok"], report)
            self.assertEqual(report["results"][0]["snapshot"]["elements"][0]["label"], "Confirmed ✓")
            stale = self.value("run_matrix", steps=[step], **runs)
            self.assertEqual(stale["results"][0]["code"], "SNAPSHOT_CHANGED", stale)
            self.assertEqual([name for _, name, _ in self.calls()[start:]],
                             ["snapshot", "tap", "snapshot", "snapshot"])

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

    def test_negotiated_tap_never_falls_back_to_a_second_gesture(self):
        (self.root / "exact-tap").touch()
        self.ok("start_ios", x86sim="qa")
        self.assertTrue(self.client.tool("tap_element", label="Con")["isError"])
        self.ok("tap_element", label="Confirm")
        self.ok("wait_for", label="Confirmed ✓", timeout_ms=0)
        self.ok("stop")
        self.assertEqual([(n, a.get("exact_label")) for _, n, a in self.calls()
                          if n in ("tap", "snapshot")],
                         [("tap", "Con"), ("tap", "Confirm"), ("snapshot", None)])

    def test_wave2_wait_and_tap_are_native_and_reuse_the_returned_screen(self):
        (self.root / "wave2").touch()
        self.ok("start_ios", x86sim="busy")
        self.ok("tap_element", label="Confirm")
        matrix = self.value("run_matrix", targets=["main"], snapshot={}, steps=[
            {"name": "wait_for", "arguments": {"label": "Confirmed ✓", "poll_ms": 50}}])
        self.assertTrue(matrix["ok"], matrix)
        self.assertEqual(matrix["results"][0]["snapshot"]["elements"][0]["label"], "Confirmed ✓")
        self.ok("stop")
        calls = [(n, a) for _, n, a in self.calls() if n not in ("initialize", "notifications/initialized")]
        self.assertEqual([n for n, _ in calls], ["phones_list", "tap", "wait_for"])
        self.assertEqual(calls[0][1], {"sample_cpu": False})
        self.assertEqual(calls[1][1]["exact_label"], "Confirm")
        self.assertEqual(calls[2][1]["poll_ms"], 50)

    def test_wave2_post_tap_uses_one_fresh_screen_then_reads_again(self):
        (self.root / "wave2").touch()
        self.ok("start_ios", x86sim="busy")
        matrix = self.value("run_matrix", targets=["main"], snapshot={}, steps=[
            {"name": "tap_element", "arguments": {"label": "Confirm"}},
            {"name": "wait_for", "arguments": {"label": "Confirmed ✓"}}])
        self.assertTrue(matrix["ok"], matrix)
        page = matrix["results"][0]["snapshot"]
        self.assertEqual(page["elements"][0]["label"], "Confirmed ✓")
        self.ok("snapshot")
        self.ok("wait_for", label="Confirmed ✓")
        self.assertEqual([n for _, n, _ in self.calls() if n in ("tap", "snapshot", "wait_for")],
                         ["tap", "snapshot", "snapshot", "wait_for"])

    def test_wave2_post_tap_miss_spends_only_remaining_time_on_native_wait(self):
        (self.root / "wave2").touch()
        (self.root / "delayed-transition").touch()
        self.ok("start_ios", x86sim="busy")
        matrix = self.value("run_matrix", targets=["main"], snapshot={}, steps=[
            {"name": "tap_element", "arguments": {"label": "Confirm"}},
            {"name": "wait_for", "arguments": {"label": "Saved", "timeout_ms": 5000}}])
        self.assertTrue(matrix["ok"], matrix)
        self.assertEqual(matrix["results"][0]["snapshot"]["elements"][0]["label"], "Saved")
        calls = [(n, a) for _, n, a in self.calls() if n in ("tap", "snapshot", "wait_for")]
        self.assertEqual([n for n, _ in calls], ["tap", "snapshot", "wait_for"])
        self.assertTrue(0 < calls[-1][1]["timeout"] < 5)

    def test_wave2_compound_action_uses_only_the_managed_phone(self):
        (self.root / "wave2").touch()
        self.ok("start_ios", x86sim="busy")
        tools = self.value("x86sim_action", tool="list")["tools"]
        self.assertIn("exact_tap_and_wait", [t["name"] for t in tools])
        args = dict(tap_label="Confirm", wait_label="Confirmed ✓", json=True)
        reply = self.value("x86sim_action", tool="exact_tap_and_wait", arguments=args)
        self.assertEqual(reply["structuredContent"]["elements"][0]["label"], "Confirmed ✓")
        self.ok("stop")
        self.assertEqual([a for _, n, a in self.calls() if n == "exact_tap_and_wait"],
                         [dict(args, phone="busy")])

    def test_wave2_uses_standard_reference_taps_on_non_ios_devices(self):
        (self.root / "wave2").touch()
        (self.root / "input_status.json").write_text(json.dumps({"busy": [{"model": "Apple TV 4K"}]}))
        self.ok("start_ios", x86sim="busy")
        tools = self.value("x86sim_action", tool="list")["tools"]
        self.assertNotIn("exact_tap_and_wait", [t["name"] for t in tools])
        self.assertTrue(self.client.tool("x86sim_action", tool="exact_tap_and_wait")["isError"])
        for key in ("home", "back", "enter"):
            self.ok("press_key", key=key)
        self.ok("tap_element", label="Confirm")
        self.ok("wait_for", label="Confirmed ✓")
        self.ok("stop")
        self.assertEqual([a["name"] for _, n, a in self.calls() if n == "sim_button"],
                         ["tv", "menu", "select"])
        self.assertEqual([(n, a.get("target")) for _, n, a in self.calls()
                          if n in ("tap", "snapshot", "wait_for")],
                         [("snapshot", None), ("tap", "@e1"), ("snapshot", None)])

    def test_attached_standby_device_returns_to_standby_on_detach(self):
        (self.root / "input_status.json").write_text(json.dumps({"busy": [
            {"paused": True}, {"paused": True}, {"paused": False}]}))
        self.ok("start_ios", x86sim="busy")
        self.assertFalse(self.value("sessions")[0]["paused"])
        self.ok("stop")
        self.assertEqual([n for _, n, _ in self.calls() if n.startswith("sim_")],
                         ["sim_resume", "sim_pause"])

    def test_read_only_discovery_reuses_one_mcp_process(self):
        self.ok("list_x86sim")
        self.ok("check_x86sim")
        self.ok("list_x86sim")
        self.assertEqual(len({pid for pid, _, _ in self.calls()}), 1)

    def test_stock_preview_skips_settling_but_explicit_screenshots_keep_defaults(self):
        (self.root / "stock-021").touch()
        self.ok("start_ios", x86sim="busy")
        base, token = self.client.studio_url().split("/#")
        payload = dict(target="main", live=True, max_width=256, previous="x86-7-256")
        req = urllib.request.Request(base + "/preview", json.dumps(payload).encode(),
                                     headers={"X-Mobile-Token": token, "Content-Type": "application/json",
                                              "Origin": base})
        with urllib.request.urlopen(req, timeout=10) as res:
            self.assertEqual(res.status, 200)
            self.assertTrue(res.read().startswith(b"\x89PNG"))
        self.ok("screenshot")
        self.ok("stop")
        self.assertEqual([args for _, n, args in self.calls() if n == "screenshot"],
                         [{"phone": "busy", "format": "png", "settle": False},
                          {"phone": "busy", "format": "png"}])
        self.assertNotIn("tools/list", [name for _, name, _ in self.calls()])

    def test_wave2_preview_negotiates_resize_and_conditional_capture_separately(self):
        base, token = self.client.studio_url().split("/#")
        (self.root / "wave2").touch()

        def frame(width, previous=None):
            payload = dict(target="main", live=True, max_width=width, previous=previous)
            req = urllib.request.Request(base + "/preview", json.dumps(payload).encode(),
                                         headers={"X-Mobile-Token": token, "Content-Type": "application/json",
                                                  "Origin": base})
            with urllib.request.urlopen(req, timeout=10) as res:
                return res.status, res.headers, res.read()

        self.ok("start_ios", x86sim="busy")
        self.assertEqual(frame(256)[0], 200)
        self.ok("stop")
        # The pinned fork offers settle=false, but no max_width or if_none_match.
        self.assertEqual([args for _, n, args in self.calls() if n == "screenshot"],
                         [{"phone": "busy", "format": "png", "settle": False}])
        (self.root / "conditional-previews").touch()
        self.ok("start_ios", x86sim="busy")
        status, headers, image = frame(256)
        self.assertEqual(status, 200)
        self.assertTrue(image.startswith(b"\x89PNG"))
        tag = headers["X-Mobile-Frame"]
        self.assertEqual(tag, "x86-7-256")
        self.assertEqual(headers["X-Mobile-Width"], "390")
        self.assertEqual(frame(256, tag)[0], 204)
        self.assertEqual(frame(512, tag)[0], 200)
        self.ok("stop")
        self.assertEqual([a.get("if_none_match") for _, n, a in self.calls() if n == "screenshot"],
                         [None, None, 7, None])
        self.assertEqual([n for _, n, _ in self.calls()].count("tools/list"), 2)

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

    def test_a_start_without_room_is_refused_and_never_stops_an_open_phone(self):
        for version in ("0.13.2", "0.23.0"):
            with self.subTest(version=version):
                if version != "0.13.2":
                    (self.root / "stock-022").write_text(version)
                (self.root / "no-room").touch()
                before = len(self.calls()) if (self.root / "calls.jsonl").exists() else 0
                result = self.client.tool("start_ios", x86sim="qa")
                self.assertTrue(result.get("isError"), result)
                self.assertIn("X86SIM_MIN_FREE_MEM", result["content"][0]["text"])
                calls = self.calls()[before:]
                self.assertEqual([args for _, op, args in calls if op == "sim_start"],
                                 [{"phone": "qa", "priority": "background"}])
                self.assertNotIn("sim_stop", [op for _, op, _ in calls])
                self.assertFalse((self.root / "busy-evicted").exists())
                # Once there is room, the same request starts the phone.
                (self.root / "no-room").unlink()
                self.ok("start_ios", x86sim="qa")
                self.ok("stop")

    def test_no_replay_after_failure(self):
        self.ok("start_ios", x86sim="qa")
        rejected = self.client.tool("tap", x=13, y=8)
        self.assertTrue(rejected["isError"])
        self.assertIn("tap rejected", rejected["content"][0]["text"])
        self.assertTrue(self.client.tool("tap", x=42, y=8)["isError"])
        self.assertEqual([args["x"] for _, name, args in self.calls() if name == "tap"], [13, 42])

    def farm(self, devices, steps, **flags):
        return self.value("run_matrix", targets=list(devices), steps=steps,
                          farm={"devices": devices, "reserve_mib": 0, **flags})

    def test_farm_starts_fresh_profiles_but_never_takes_over_a_busy_phone(self):
        devices = {"tablet": {"x86sim": "busy"}, "test": {"x86sim": "qa"}}
        plan = self.farm(devices, [], plan_only=True)
        self.assertEqual(self.value("sessions"), [])
        self.assertFalse((self.root / "calls.jsonl").exists())
        if plan["results"][0]["fits_now"] is False:
            self.skipTest("Insufficient host memory for a simulated iOS admission")
        report = self.farm(devices, [{"name": "tap_element", "arguments": {"label": "submit"}}])
        busy, fresh = report["results"]
        self.assertFalse(busy["ok"])
        self.assertEqual(busy["phase"], "boot")
        self.assertIn("powered-off", busy["error"])
        self.assertTrue(fresh["ok"], report)
        self.assertEqual(fresh["completed"], 1)
        self.assertIn("stop_ms", fresh)
        self.assertEqual([name for _, name, _ in self.calls() if name.startswith("sim_")],
                         ["sim_start", "sim_stop"])
        self.assertEqual(self.value("sessions"), [])

    def test_density_policy_is_visible_and_checked_before_farm_start(self):
        for value, expected in (("1", True), ("0", False), ("unknown", None)):
            env = dict(HOME=str(self.root), ANDROID_AVD_HOME=str(self.root), ANDROID_HOME=str(self.root),
                       MOBILE_RUNNER_HOME=str(self.root), MOBILE_X86SIM_DENSITY=value,
                       MOBILE_X86SIM_BIN=str(self.root / "mock tools/x86sim"))
            with self.subTest(value=value), contextlib.closing(Agent("--studio", env)) as agent:
                agent.studio_url()
                info = agent.tool("devices")
                self.assertNotIn("isError", info, info)
                self.assertIs(json.loads(info["content"][0]["text"])["x86sim_density"], expected)
                for low in (True, False):
                    devices = {"one": {"x86sim": "qa", "x86sim_low_ram": False},
                               "two": {"x86sim": "busy", "x86sim_low_ram": low}}
                    invalid = low and expected is None
                    response = agent.tool("run_matrix", targets=list(devices), steps=[], parallelism=1,
                                          farm=dict(devices=devices, keep_running=True, plan_only=not invalid))
                    if invalid:
                        self.assertTrue(response.get("isError"), response)
                        self.assertIn("MOBILE_X86SIM_DENSITY", response["content"][0]["text"])
                    else:
                        self.assertNotIn("isError", response, response)
                self.assertFalse((self.root / "calls.jsonl").exists())

    def test_live_farm_requires_a_successful_compatible_boot_for_the_increment(self):
        for stock, shared, first, expected in [
            (False, "1", "qa", 1024), (True, "0", "qa", 1024),
            (True, "1", "busy", 1024), (True, "1", "qa", 512),
        ]:
            with self.subTest(stock=stock, shared=shared, first=first):
                if stock:
                    (self.root / "stock-021").touch()
                order = [first, "busy" if first == "qa" else "qa"]
                devices = {k: {"x86sim": k} for k in order}
                env = dict(HOME=str(self.root), MOBILE_X86SIM_SHARED_MCP=shared,
                           MOBILE_X86SIM_BIN=str(self.root / "mock tools/x86sim"),
                           MOBILE_X86SIM_LOW_RAM="1", MOBILE_X86SIM_FARM_ESTIMATE_MIB="1024",
                           MOBILE_X86SIM_FARM_ADDITIONAL_MIB="512")
                with contextlib.closing(Agent("--studio", env)) as agent:
                    agent.studio_url()

                    def run(live, plan):
                        response = agent.tool("run_matrix", targets=order, steps=[], parallelism=1,
                                              farm=dict(devices=devices, keep_running=live, reserve_mib=0, plan_only=plan))
                        self.assertNotIn("isError", response, response)
                        return json.loads(response["content"][0]["text"])["results"]

                    jobs = run(False, True)
                    self.assertEqual([r["estimated_mib"] for r in jobs], [1024, 1024])
                    if not all(r["fits_live_group"] for r in jobs):
                        self.skipTest("Insufficient headroom for two independent test phones")
                    preview = run(True, True)
                    self.assertEqual(preview[1]["estimated_mib"], 512 if shared == "1" else 1024)
                    started = run(True, False)
                    self.assertEqual([r["ok"] for r in started], [k == "qa" for k in order], started)
                    self.assertEqual([r["estimated_mib"] for r in started], [1024, expected], started)
                    self.assertEqual(started[1]["retained_mib"], expected)
                    self.assertNotIn("isError", agent.tool("stop", target="qa"))

    def test_live_farm_waits_before_start_and_never_replays_a_refusal(self):
        (self.root / "stock-021").touch()
        (self.root / "busy-host").touch()
        devices = {k: {"x86sim": k} for k in ("qa", "busy")}
        env = dict(HOME=str(self.root), MOBILE_X86SIM_SHARED_MCP="1",
                   MOBILE_X86SIM_BIN=str(self.root / "mock tools/x86sim"),
                   MOBILE_X86SIM_LOW_RAM="1", MOBILE_X86SIM_FARM_ESTIMATE_MIB="1024",
                   MOBILE_X86SIM_FARM_ADDITIONAL_MIB="512")
        for wait in (0, 50):
            with self.subTest(wait=wait), contextlib.closing(Agent("--studio", env)) as agent:
                agent.studio_url()

                def group(plan):
                    response = agent.tool("run_matrix", targets=list(devices), steps=[], parallelism=1,
                                          farm=dict(devices=devices, keep_running=True, reserve_mib=0,
                                                    pressure_wait_ms=wait, plan_only=plan))
                    self.assertNotIn("isError", response, response)
                    return json.loads(response["content"][0]["text"])

                if not all(row["fits_live_group"] for row in group(True)["results"]):
                    self.skipTest("Insufficient headroom for two test devices")
                before = len(self.calls()) if (self.root / "calls.jsonl").exists() else 0
                report = group(False)
                self.assertEqual([r["ok"] for r in report["results"]], [True, False], report)
                self.assertIn("host limit reached", report["results"][1]["error"])
                self.assertEqual(report["farm"]["retry_targets"], ["busy"])
                self.assertEqual(report["farm"]["pressure_waited_ms"], wait)
                self.assertEqual(report["farm"].get("x86sim_load_waited_ms", 0), wait)
                self.assertEqual(report["farm"]["pressure_holds"], int(bool(wait)))
                calls = self.calls()[before:]
                self.assertEqual([args for _, op, args in calls if op == "sim_start"],
                                 [{"phone": name, "priority": "background"} for name in ("qa", "busy")])
                self.assertNotIn("isError", agent.tool("stop", target="qa"))

    def test_stock_farm_rechecks_kind_under_lock_before_boot(self):
        (self.root / "stock-021").touch()
        self.assertEqual(self.value("list_x86sim", live=True)["phones"][0]["kind"], "simulator")
        (self.root / "retail").touch()
        self.assertEqual(self.value("list_x86sim", live=True)["phones"][0]["kind"], "retail")
        devices = {"one": {"x86sim": "qa"}}
        if self.farm(devices, [], plan_only=True)["results"][0]["fits_now"] is False:
            self.skipTest("Insufficient host memory for a simulated iOS admission")
        report = self.farm(devices, [], keep_running=True)
        self.assertFalse(report["ok"])
        self.assertIn("retail firmware", report["results"][0]["error"])
        (self.root / "unknown-kind").touch()
        self.assertIsNone(self.value("list_x86sim", live=True)["phones"][0]["kind"])
        report = self.farm(devices, [], keep_running=True)
        self.assertFalse(report["ok"])
        self.assertIn("simulator profile", report["results"][0]["error"])
        calls = [name for _, name, _ in self.calls()]
        self.assertEqual(calls.count("sim_pairs"), 5)
        self.assertNotIn("tools/list", calls)
        self.assertNotIn("sim_start", calls)
        self.assertNotIn("sim_stop", calls)

    def test_stock_requires_pair_information_each_time(self):
        (self.root / "stock-021").touch()
        self.assertNotIn("paired_boot", self.value("list_x86sim", live=True)["phones"][0])
        (self.root / "linked-boot").touch()
        self.assertTrue(self.value("list_x86sim", live=True)["phones"][0]["paired_boot"])
        (self.root / "bad-pairs").touch()
        self.assertTrue(self.client.tool("list_x86sim", live=True)["isError"])

    def test_farm_never_auto_starts_or_stops_a_companion(self):
        (self.root / "linked-boot").touch()
        phones = self.value("list_x86sim", live=True)["phones"]
        self.assertTrue(phones[0]["paired_boot"])
        devices = {"one": {"x86sim": "qa"}}
        if self.farm(devices, [], plan_only=True)["results"][0]["fits_now"] is False:
            self.skipTest("Insufficient host memory for a simulated iOS admission")
        report = self.farm(devices, [], keep_running=True)
        self.assertFalse(report["ok"])
        self.assertIn("independent profile", report["results"][0]["error"])
        self.assertFalse(any(name in ("sim_start", "sim_stop") for _, name, _ in self.calls()))

    def test_failed_boot_and_lost_stop_block_the_next_farm_start(self):
        devices = {"one": {"x86sim": "qa"}, "two": {"x86sim": "busy"}}
        if self.farm(devices, [], plan_only=True)["results"][0]["fits_now"] is False:
            self.skipTest("Insufficient host memory for a simulated iOS admission")
        (self.root / "interrupted-boot").touch()
        (self.root / "lost-stop").touch()
        report = self.farm(devices, [], keep_running=True)
        self.assertFalse(report["ok"])
        self.assertIn("stop_error", report["results"][0])
        self.assertNotIn("retry_targets", report["farm"])
        self.assertEqual(report["results"][1]["code"], "FARM_STOP_FAILED")
        self.assertEqual([action for _, action, _ in self.calls()].count("sim_stop"), 1)
        self.assertEqual(self.value("sessions"), [])

    def test_farm_stops_a_guest_even_after_a_failed_step(self):
        devices = {"worker": {"x86sim": "qa"}}
        if self.farm(devices, [], plan_only=True)["results"][0]["fits_now"] is False:
            self.skipTest("Insufficient host memory for a simulated iOS admission")
        report = self.farm(devices, [{"name": "tap", "arguments": {"x": 13, "y": 8}}])
        self.assertFalse(report["ok"])
        self.assertEqual(report["results"][0]["failed_step"], 1)
        self.assertIn("stop_ms", report["results"][0])
        self.assertEqual([name for _, name, _ in self.calls() if name in ("tap", "sim_stop")],
                         ["tap", "sim_stop"])
        self.assertEqual(self.value("sessions"), [])

    def test_live_group_hands_successful_guests_to_studio_only_once(self):
        devices = {"phone": {"x86sim": "qa"}}
        if self.farm(devices, [], plan_only=True)["results"][0]["fits_now"] is False:
            self.skipTest("Insufficient host memory for a simulated iOS admission")
        started = self.farm(devices, [], keep_running=True)
        self.assertTrue(started["ok"], started)
        self.assertEqual(started["farm"]["started"], 1)
        self.assertNotIn("retry_targets", started["farm"])
        self.assertEqual(started["farm"]["peak_active"], 1)
        row = started["results"][0]
        self.assertTrue(row["kept_awake"])
        self.assertEqual(row["session"], self.value("sessions")[0]["session"])
        self.assertTrue(self.client.tool("run_matrix", targets=["phone"], steps=[],
                                        farm={"devices": devices, "keep_running": True})["isError"])
        self.assertEqual([name for _, name, _ in self.calls() if name.startswith("sim_")],
                         ["sim_start"])
        self.ok("stop", target="phone", session=row["session"])
        self.assertEqual(self.value("sessions"), [])
        self.assertTrue(self.farm(devices, [], plan_only=True)["ok"])

    def session_until(self, client, **wanted):
        deadline = time.monotonic() + 10
        while True:
            row = json.loads(client.tool("sessions")["content"][0]["text"])[0]
            if all(row.get(key) == value for key, value in wanted.items()):
                return row
            self.assertLess(time.monotonic(), deadline, f"expected {wanted}, last {row}")
            time.sleep(0.05)

    def studio_post(self, url, path, data):
        base, token = url.split("/#")
        request = urllib.request.Request(base + path, json.dumps(data).encode(), headers={
            "X-Mobile-Token": token, "Content-Type": "application/json", "Origin": base})
        with urllib.request.urlopen(request, timeout=10) as reply:
            return reply.status, reply.read()

    def test_live_group_pauses_idle_phones_and_the_next_call_resumes_them(self):
        # The group's own delay works although setUp turns the default one off.
        devices = {"phone": {"x86sim": "qa"}}
        if self.farm(devices, [], plan_only=True)["results"][0]["fits_now"] is False:
            self.skipTest("Insufficient host memory for a simulated iOS admission")
        report = self.farm(devices, [], keep_running=True, idle_pause_secs=1)
        self.assertTrue(report["ok"], report)
        self.assertEqual(report["farm"]["idle_pause_secs"], 1)
        self.assertIs(report["results"][0]["kept_awake"], False)
        row = self.session_until(self.client, sleeping=True)
        self.assertEqual((row["paused"], row["keep_awake"], row["idle_pause_secs"]), (True, False, 1))
        self.assertNotIn("idle_pause_error", row)
        # A page that opens now gets the last screen without waking the phone.
        url = self.client.studio_url()
        before = len(self.calls())
        self.assertEqual(self.studio_post(url, "/preview", {"target": "phone"}), (200, base64.b64decode(PNG)))
        self.assertEqual(len(self.calls()), before)
        self.assertTrue(self.value("sessions")[0]["sleeping"])
        self.ok("tap", target="phone", x=20, y=30)
        self.assertEqual([name for _, name, _ in self.calls()[before:]], ["sim_resume", "tap"])
        self.assertFalse(self.value("sessions")[0]["paused"])
        # Another idle window pauses it again, unless a person keeps it awake.
        self.session_until(self.client, sleeping=True)
        self.studio_post(url, "/keep-awake", {"target": "phone", "on": True})
        self.ok("resume_device", target="phone")
        before = len(self.calls())
        time.sleep(2.5)
        self.assertEqual(len(self.calls()), before)
        self.assertFalse(self.value("sessions")[0]["paused"])
        self.studio_post(url, "/keep-awake", {"target": "phone", "on": False})
        self.session_until(self.client, sleeping=True)
        self.ok("stop", target="phone")
        self.assertEqual([name for _, name, _ in self.calls()].count("sim_pause"), 3)

    def test_a_tool_of_the_x86sim_panel_wakes_a_sleeping_phone_and_keeps_it_awake(self):
        devices = {"phone": {"x86sim": "qa"}}
        if self.farm(devices, [], plan_only=True)["results"][0]["fits_now"] is False:
            self.skipTest("Insufficient host memory for a simulated iOS admission")
        self.assertTrue(self.farm(devices, [], keep_running=True, idle_pause_secs=1)["ok"])
        self.session_until(self.client, sleeping=True)
        before = len(self.calls())

        def used():
            return [name for _, name, _ in self.calls()[before:]
                    if name in ("sim_pause", "sim_resume", "future_tool")]

        def call(**args):
            return self.native_post({"op": "call", "name": "future_tool", "arguments": args})

        # Neither the list of tools nor a tool for another phone wakes it.
        self.native_post({"op": "tools"})
        call(phone="busy")
        self.assertTrue(self.value("sessions")[0]["sleeping"])
        # x86Sim still gets the tool, and tells what is wrong, if the phone cannot wake.
        (self.root / "no-resume").touch()
        self.assertEqual(call(phone="qa")["structuredContent"]["args"], {"phone": "qa"})
        self.assertTrue(self.value("sessions")[0]["sleeping"])
        (self.root / "no-resume").unlink()
        self.assertEqual(used(), ["future_tool", "sim_resume", "future_tool"])
        # This tool takes longer than the idle delay. x86Sim ignores case in the
        # name, and also accepts it as the device.
        call(device="QA", seconds=2.5)
        self.assertEqual(used()[3:], ["sim_resume", "future_tool"])
        row = self.value("sessions")[0]
        self.assertEqual((row["paused"], row["sleeping"]), (False, False))
        self.session_until(self.client, sleeping=True)
        self.assertEqual(used()[5:], ["sim_pause"])
        self.ok("stop", target="phone")

    def test_a_boot_that_x86sim_gave_up_on_ends_at_once(self):
        (self.root / "stock-022").write_text("0.23.0")
        # The reason of an earlier boot can still show for a moment.
        (self.root / "stalled-boot").write_text("old")
        self.ok("start_ios", target="phone", x86sim="qa")
        self.ok("stop", target="phone")
        (self.root / "stalled-boot").write_text("now")
        began = time.monotonic()
        reply = self.client.tool("start_ios", target="phone", x86sim="qa")
        self.assertTrue(reply["isError"], reply)
        self.assertIn('"qa" makes no progress in its boot: no frame λ', reply["content"][0]["text"])
        self.assertLess(time.monotonic() - began, 15)
        self.assertEqual(self.calls()[-1][1], "sim_stop")
        self.assertEqual(self.value("sessions"), [])

    def test_a_slow_boot_may_reach_its_home_screen_before_it_takes_touches(self):
        # From the second minute on, x86Sim calls such a phone unresponsive.
        late = dict(state="unresponsive", hung=True, hung_reason="input down: λ", input="down: λ", uptime_ms=281000)
        (self.root / "input_status.json").write_text(json.dumps({"qa": [late, late, late], "busy": [late]}))
        self.ok("start_ios", target="phone", x86sim="qa")
        self.ok("stop", target="phone")
        self.assertEqual([name for _, name, _ in self.calls() if name.startswith("sim_st")], ["sim_start", "sim_stop"])
        # A phone that was in this state before is refused, and left as it is.
        before = len(self.calls())
        reply = self.client.tool("start_ios", target="phone", x86sim="busy")
        self.assertTrue(reply["isError"], reply)
        self.assertIn('"busy" is unresponsive: input down: λ', reply["content"][0]["text"])
        self.assertEqual({name for _, name, _ in self.calls()[before:]} & {"sim_start", "sim_stop"}, set())

    def test_ready_group_members_sleep_while_the_others_still_start(self):
        (self.root / "stock-021").touch()
        (self.root / "busy-host").touch()
        devices = {k: {"x86sim": k} for k in ("qa", "busy")}
        env = dict(HOME=str(self.root), MOBILE_X86SIM_SHARED_MCP="1", MOBILE_IDLE_PAUSE_SECS="0",
                   MOBILE_X86SIM_BIN=str(self.root / "mock tools/x86sim"),
                   MOBILE_X86SIM_LOW_RAM="1", MOBILE_X86SIM_FARM_ESTIMATE_MIB="1024",
                   MOBILE_X86SIM_FARM_ADDITIONAL_MIB="512")
        with contextlib.closing(Agent("--studio", env)) as agent:
            agent.studio_url()

            def group(plan):
                response = agent.tool("run_matrix", targets=list(devices), steps=[], parallelism=1,
                                      farm=dict(devices=devices, keep_running=True, reserve_mib=0, idle_pause_secs=1,
                                                pressure_wait_ms=3000, plan_only=plan))
                self.assertNotIn("isError", response, response)
                return json.loads(response["content"][0]["text"])

            if not all(row["fits_live_group"] for row in group(True)["results"]):
                self.skipTest("Insufficient headroom for two test devices")
            report = group(False)
            self.assertEqual([r["ok"] for r in report["results"]], [True, False], report)
            self.assertEqual(report["farm"]["retry_targets"], ["busy"])
            power = [(name, args["phone"]) for _, name, args in self.calls() if name.startswith("sim_") and "phone" in args]
            self.assertEqual(power, [("sim_start", "qa"), ("sim_pause", "qa"), ("sim_start", "busy")])
            row = self.session_until(agent, target="qa", sleeping=True)
            self.assertNotIn("farm_reserved", row)
            self.assertNotIn("isError", agent.tool("snapshot", target="qa"))
            self.assertFalse(json.loads(agent.tool("sessions")["content"][0]["text"])[0]["paused"])
            self.assertNotIn("isError", agent.tool("stop", target="qa"))

    def test_ctrl_c_in_a_terminal_stops_the_phones(self):
        # A terminal signals the whole group, so a launcher in it would die first.
        env = dict(HOME=str(self.root), MOBILE_X86SIM_BIN=str(self.root / "mock tools/x86sim"))
        with contextlib.closing(Agent("--studio", env, start_new_session=True)) as agent:
            self.assertNotIn("isError", agent.tool("start_ios", target="phone", x86sim="qa"))
            os.killpg(agent.proc.pid, signal.SIGINT)
            self.assertEqual(agent.proc.wait(timeout=10), 130)
        self.assertEqual([name for _, name, _ in self.calls() if name.startswith("sim_st")], ["sim_start", "sim_stop"])

    def test_ctrl_c_during_a_boot_does_not_wait_for_its_end(self):
        (self.root / "endless-boot").touch()
        (self.root / "calls.jsonl").touch()
        env = dict(HOME=str(self.root), MOBILE_X86SIM_BIN=str(self.root / "mock tools/x86sim"))
        devices = {"phone": {"x86sim": "qa"}}
        starts = [("start_ios", dict(target="phone", x86sim="qa"))]
        if self.farm(devices, [], plan_only=True)["results"][0]["fits_now"] is not False:
            farm = dict(devices=devices, reserve_mib=0, keep_running=True)
            starts.append(("run_matrix", dict(targets=["phone"], steps=[], farm=farm)))
        for name, args in starts:
            with self.subTest(name), contextlib.closing(Agent("--studio", env, start_new_session=True)) as agent:
                before = len(self.calls())

                def power():
                    return [name for _, name, _ in self.calls()[before:] if name.startswith("sim_st")]

                agent.send({"id": 1, "method": "tools/call", "params": {"name": name, "arguments": args}})
                deadline = time.monotonic() + 10
                while not power():
                    self.assertLess(time.monotonic(), deadline)
                    time.sleep(0.05)
                os.killpg(agent.proc.pid, signal.SIGINT)
                self.assertEqual(agent.proc.wait(timeout=10), 130)
                self.assertEqual(power(), ["sim_start", "sim_stop"])

    def test_ctrl_c_in_a_scenario_stops_every_device_before_it_ends(self):
        for flag in ("endless-boot", "slow-exit", "calls.jsonl", "events"):
            (self.root / flag).touch()
        env = {k: v for k, v in os.environ.items() if k not in ("ADB_SERVER_SOCKET", "ANDROID_ADB_SERVER_ADDRESS")}
        env.update(self.env)
        scenario = self.root / "scenario.json"

        def interrupt(phone, begun):
            scenario.write_text(json.dumps([
                {"name": "start_android", "arguments": {"target": "android", "avd": "Template", "read_only": True}},
                {"name": "start_ios", "arguments": {"target": "phone", "x86sim": phone}},
            ]))
            with subprocess.Popen([BINARY, "run", str(scenario)], env=env, stdout=subprocess.PIPE,
                                  stderr=subprocess.PIPE) as runner:
                deadline = time.monotonic() + 20
                while not begun():
                    self.assertLess(time.monotonic(), deadline)
                    self.assertIsNone(runner.poll())
                    time.sleep(0.05)
                runner.send_signal(signal.SIGINT)
                self.assertEqual(runner.wait(timeout=15), 130, runner.stderr.read())
            for stopped in self.root.glob("emulator-*.stop"):
                stopped.unlink()
                break
            else:
                self.fail("the emulator still runs")

        # The boot of the phone fails at once, but the emulator needs a moment to end.
        interrupt("qa", lambda: "sim_start" in [name for _, name, _ in self.calls()])
        self.assertEqual(self.calls()[-1][1], "sim_stop")
        # The scenario already stops its devices, because its second step failed.
        (self.root / "events").write_text("")
        interrupt("missing", lambda: '"kill"' in (self.root / "events").read_text())

    def test_a_group_that_cannot_pause_says_why_and_stays_usable(self):
        (self.root / "no-scope").touch()
        devices = {"phone": {"x86sim": "qa"}}
        if self.farm(devices, [], plan_only=True)["results"][0]["fits_now"] is False:
            self.skipTest("Insufficient host memory for a simulated iOS admission")
        self.assertTrue(self.farm(devices, [], keep_running=True, idle_pause_secs=1)["ok"])
        deadline = time.monotonic() + 10
        while "idle_pause_error" not in (row := self.value("sessions")[0]):
            self.assertLess(time.monotonic(), deadline, row)
            time.sleep(0.05)
        self.assertIn("runs without its own systemd scope", row["idle_pause_error"])
        self.assertEqual((row["paused"], row["sleeping"]), (False, False))
        self.ok("tap", target="phone", x=20, y=30)
        # It is asked again after another idle window, not on every pass.
        time.sleep(1.5)
        self.assertLessEqual([name for _, name, _ in self.calls()].count("sim_pause"), 4)
        # The reason goes away once the phone can be paused.
        (self.root / "no-scope").unlink()
        self.assertNotIn("idle_pause_error", self.session_until(self.client, sleeping=True))
        self.ok("stop", target="phone")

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
        from protocol import Agent, BINARY
        unittest.main()
