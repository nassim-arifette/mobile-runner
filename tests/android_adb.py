"""Test MCP to ADB shell v2 without an SDK. Run python tests/android_adb.py BINARY.

Add --benchmark to compare the SDK's adb client with direct ADB on the same
loopback fixture. Requires a recent adb, no running server or guest.
"""
import base64
import json
import os
import socket
import socketserver
import statistics
import struct
import subprocess
import sys
import tempfile
import threading
import time
import unittest
from pathlib import Path
from unittest.mock import patch

from android import frame
from protocol import Agent, BINARY, redact

PACKAGE_CHECK = "getprop sys.boot_completed && pm path android"
FOREGROUND_CHECK = PACKAGE_CHECK + " && dumpsys window displays"
PACKAGE_READY = "1\npackage:/system/framework/framework-res.apk\n"


def packet(stream, data):
    return struct.pack("<BI", stream, len(data)) + data


class Adb(socketserver.StreamRequestHandler):
    def request_name(self):
        size = int(self.rfile.read(4), 16)
        return self.rfile.read(size).decode()

    def handle(self):
        self.connection.settimeout(4)
        self.connection.setsockopt(socket.IPPROTO_TCP, socket.TCP_NODELAY, 1)
        service = self.request_name()
        if service == "host:version":
            self.wfile.write(b"OKAY00040029")
            return
        if service.startswith("host-serial:") and service.endswith(":features"):
            self.wfile.write(b"OKAY0008shell_v2")
            return
        if service.startswith("host-serial:") and service.endswith(":get-state"):
            self.wfile.write(b"OKAY0006device")
            return
        if service.startswith("host:tport:serial:"):
            serial = service.split(":", 3)[3]
            self.wfile.write(b"OKAY" + struct.pack("<Q", 1))
        elif service.startswith("host:transport:"):
            serial = service.split(":", 2)[2]
            self.wfile.write(b"OKAY")
        else:
            self.wfile.write(b"FAIL0007unknown")
            return
        command = self.request_name()
        if not command.startswith("shell,v2,") or ",raw:" not in command:
            self.wfile.write(b"FAIL0007unknown")
            return
        command = command.split(":", 1)[1]
        self.server.calls.append((serial, command))
        if command == "input tap 9 9":
            return  # The command arrived but its acknowledgement was lost.
        self.wfile.write(b"OKAY")
        out = b""
        if command.startswith("echo M="):
            out = f"M={serial}\nS=35\nPhysical size: 720x1280".encode()
        elif command in (PACKAGE_CHECK, FOREGROUND_CHECK):
            # Keep returning the final observation until the caller stops polling.
            samples = self.server.samples or [""]
            reply = samples.pop(0) if len(samples) > 1 else samples[0]
            out = reply.encode()
        elif command.startswith("cmd package resolve-activity "):
            out = b"org.demo/.Main\n"
        elif command.startswith("am start -W "):
            return  # The service accepted the launch but lost its exit packet.
        elif "uiautomator dump " in command:
            # Queue XML strings and binary stderr responses in observation order.
            dumps = getattr(self.server, "dumps", None)
            reply = dumps.pop(0) if dumps else f'<node text="{serial}" bounds="[10,20][30,40]"/>'
            if isinstance(reply, bytes):
                self.wfile.write(packet(2, reply) + packet(3, b"\x01"))
                return
            out = reply.encode()
        elif command == "screencap" and serial in ("raw", "transparent"):
            alpha = 255 if serial == "raw" else 0
            out = struct.pack("<IIII", 2, 1, 1, 0) + bytes([255, 0, 0, alpha, 0, 255, 0, alpha])
        elif command == "screencap -p":
            out = b"invalid" if serial == "bad-frame" else frame(serial)
            if serial == "transition" and self.server.calls.count((serial, command)) == 1:
                # Preserve the signature and trailer, but invalidate the IDAT CRC.
                out = out[:-13] + bytes([out[-13] ^ 1]) + out[-12:]
        elif command.startswith("logcat -d -t "):
            out = f"system {serial}\napp {serial}\n".encode()
        elif command == "input tap 8 8":
            self.wfile.write(packet(2, b"not allowed") + packet(3, b"\x01"))
            return
        elif command == "input tap 7 7":
            self.wfile.write(struct.pack("<BI", 1, 0xFFFFFFFF))
            return
        elif command == "input tap 6 6":
            self.wfile.write(packet(1, b"partial"))
            return  # An exit packet is required for success.
        elif not command.startswith("input "):
            self.wfile.write(packet(3, b"\x7f"))
            return
        # Split the output into two packets, interleave stderr and fragment a header.
        chunks = packet(1, out[:3]) + packet(2, b"warning") + packet(1, out[3:]) + packet(3, b"\0")
        self.wfile.write(chunks[:2])
        self.wfile.write(chunks[2:])


class AndroidSocketTest(unittest.TestCase):
    def setUp(self):
        home = tempfile.TemporaryDirectory()
        self.addCleanup(home.cleanup)
        self.home = Path(home.name)
        server = socketserver.TCPServer(("127.0.0.1", 0), Adb)
        self.calls = server.calls = []
        self.dumps = server.dumps = []
        self.samples = server.samples = []
        threading.Thread(target=server.serve_forever, daemon=True).start()
        self.addCleanup(server.server_close)
        self.addCleanup(server.shutdown)
        with patch.dict(os.environ):
            os.environ.pop("ANDROID_ADB_SERVER_ADDRESS", None)
            self.agent = Agent("--studio", {
                "ADB_SERVER_SOCKET": f"tcp:127.0.0.1:{server.server_address[1]}",
                "MOBILE_ANDROID_ADB_DIRECT": "1",
                "MOBILE_IDLE_PAUSE_SECS": "0",
                "MOBILE_RUNNER_HOME": home.name,
                "PATH": "",  # No SDK tools on the search path.
            })
        self.addCleanup(self.agent.close)

    def tool(self, name, **args):
        result = self.agent.tool(name, **args)
        self.assertNotIn("isError", result, redact(result))
        return result["content"][0]

    def test_android_readiness_is_opt_in_and_checks_boot_and_package(self):
        self.tool("attach_android", serial="alpha")
        self.calls.clear()
        self.assertTrue(json.loads(self.tool("wait_ready")["text"])["ok"])
        self.assertTrue(self.agent.tool("wait_ready", android="unknown")["isError"])
        self.assertFalse(self.calls)
        self.samples.extend(["0" + PACKAGE_READY[1:], "1\n", PACKAGE_READY])
        reply = self.tool("wait_ready", android="package_manager", timeout_ms=5000)
        self.assertTrue(json.loads(reply["text"])["ok"])
        self.assertEqual(self.calls, [("alpha", PACKAGE_CHECK)] * 3)

    def test_matrix_requires_consecutive_matching_foreground_windows(self):
        self.tool("attach_android", serial="alpha")
        self.calls.clear()
        focus = "Window{123 u0 org.demo/.Main}"
        ready = (PACKAGE_READY + f"mCurrentFocus={focus}\nmObscuringWindow={focus}\n"
                 "mScreenOnFully=true\n")
        splash = ready.replace("u0 ", "u0 Splash Screen ")
        changed = ready.replace("123", "456")
        screens = [splash, splash, ready, PACKAGE_READY, ready, changed, changed]
        self.samples.extend(screens)
        steps = [
            {"name": "wait_ready", "arguments": {"android": "foreground", "timeout_ms": 8000}},
            {"name": "tap", "arguments": {"x": 1, "y": 2}},
        ]
        result = json.loads(self.tool("run_matrix", targets=["main"], steps=steps)["text"])
        self.assertTrue(result["ok"], redact(result))
        self.assertEqual(self.calls, [("alpha", FOREGROUND_CHECK)] * len(screens)
                         + [("alpha", "input tap 1 2")])

    def test_transparent_home_requires_an_awake_screen_and_wallpaper_ownership(self):
        self.tool("attach_android", serial="alpha")
        self.calls.clear()
        focus = "Window{abc u0 org.home/.Launcher}"
        home = (PACKAGE_READY + f"mCurrentFocus={focus}\nmWallpaperTarget={focus}\n"
                "mObscuringWindow=Window{def u0 com.android.systemui.ImageWallpaper}\n"
                "mScreenOnFully=true\n")
        other = home.replace("mWallpaperTarget=Window{abc", "mWallpaperTarget=Window{999")
        asleep = home.replace("Fully=true", "Fully=false")
        self.samples.extend([other, other, asleep, asleep, home, home])
        reply = self.tool("wait_ready", android="foreground", timeout_ms=8000)
        self.assertTrue(json.loads(reply["text"])["ok"])
        self.assertEqual(self.calls, [("alpha", FOREGROUND_CHECK)] * 6)

    def test_foreground_timeout_is_bounded_and_keeps_window_details_private(self):
        self.tool("attach_android", serial="alpha")
        self.calls.clear()
        self.samples.append(PACKAGE_READY + "mCurrentFocus=Window{123 u0 private.app/.Secret}\n"
                            "mScreenOnFully=false\n")
        start = time.monotonic()
        result = self.agent.tool("wait_ready", android="foreground", timeout_ms=450)
        elapsed = time.monotonic() - start
        self.assertTrue(result["isError"])
        self.assertNotIn("private.app", json.dumps(result))
        self.assertGreaterEqual(elapsed, 0.35)
        self.assertLess(elapsed, 3)
        self.assertIn(("alpha", FOREGROUND_CHECK), self.calls)

    def test_lost_launch_acknowledgement_never_replays_or_falls_back_to_monkey(self):
        self.tool("attach_android", serial="alpha")
        self.calls.clear()
        result = self.agent.tool("launch", id="org.demo")
        self.assertTrue(result["isError"])
        self.assertEqual(len(self.calls), 2)
        self.assertTrue(self.calls[0][1].startswith("cmd package resolve-activity "))
        self.assertTrue(self.calls[1][1].startswith("am start -W "))
        self.assertIn("org.demo/.Main", self.calls[1][1])

    def test_cli_joins_live_studio_and_collects_failed_target_once(self):
        url = self.agent.studio_url()
        self.tool("attach_android", serial="alpha", target="../untrusted")
        self.tool("attach_android", serial="beta", target="ok")
        targets = ["../untrusted", "ok"]
        steps = [{"name": "tap", "arguments": {"x": 9, "y": 9}, "only": targets[:1]},
                 {"name": "tap", "arguments": {"x": 3, "y": 2}}]
        scenario = self.home / "scenario.json"
        args = dict(targets=targets, steps=steps, snapshot={}, evidence={"when": "failure", "logs": True})
        scenario.write_text(json.dumps([{"name": "run_matrix", "arguments": args}]))
        child = subprocess.run([BINARY, "run", "--join", str(scenario)], capture_output=True,
                               timeout=15, env=dict(os.environ, MOBILE_STUDIO_URL=url))
        self.assertNotEqual(child.returncode, 0)
        self.assertIn(b"run_matrix failed", child.stderr, redact(child.stderr))
        result = json.loads(child.stdout)["result"]
        self.assertFalse(result["ok"])
        report = Path(result["report"])
        self.assertEqual(report.parent.parent.resolve(), (self.home / "reports").resolve())
        self.assertEqual(report.name, "report.json")
        saved = json.loads(report.read_bytes())
        failed, passed = saved["results"]
        self.assertEqual(failed["failed_step"], 1)
        self.assertEqual(failed["steps"][0]["tool"], "tap")
        self.assertFalse(failed["steps"][0]["ok"])
        self.assertEqual(passed["steps"][0]["step"], 2)
        self.assertIn("duration_ms", passed)
        self.assertNotIn("evidence", passed)
        self.assertNotIn("snapshot", passed)
        self.assertIn("snapshot", result["results"][1])
        self.assertEqual(failed["evidence"], {"screenshot": "target-1.png", "log": "target-1.log"})
        self.assertEqual((report.parent / "target-1.png").read_bytes(), frame("alpha"))
        self.assertIn("app alpha", (report.parent / "target-1.log").read_text())
        self.assertEqual(self.calls.count(("alpha", "input tap 9 9")), 1)
        self.assertNotIn(("alpha", "input tap 3 2"), self.calls)
        self.assertEqual(self.calls.count(("beta", "input tap 3 2")), 1)
        self.assertNotIn(("beta", "screencap -p"), self.calls)
        self.assertEqual(len(json.loads(self.tool("sessions")["text"])), 2)

    def test_optional_evidence_and_capture_failures_do_not_replay_actions(self):
        self.tool("attach_android", serial="bad-frame")
        steps = [{"name": "tap", "arguments": {"x": 1, "y": 3}}]
        def run(**options):
            return json.loads(self.tool("run_matrix", targets=["main"], steps=steps, **options)["text"])
        self.assertNotIn("steps", run()["results"][0])
        self.assertNotIn("report", run(evidence={}))
        self.assertFalse((self.home / "reports").exists())
        first = run(evidence={"when": "always"})
        second = run(evidence={"when": "always"})
        self.assertNotEqual(first["report"], second["report"])
        self.assertTrue(first["ok"])
        self.assertIn("screenshot_error", first["results"][0]["evidence"])
        self.assertIn("twice", first["results"][0]["evidence"]["screenshot_error"])
        self.assertEqual(self.calls.count(("bad-frame", "screencap -p")), 4)
        self.assertEqual(self.calls.count(("bad-frame", "input tap 1 3")), 4)
        self.assertFalse(any(command.startswith("logcat") for _, command in self.calls))
        data = json.loads(self.tool("device_logs", lines=1)["text"])
        self.assertEqual(data, {"engine":"Android", "log":"app bad-frame"})

    def test_one_corrupt_frame_retries_capture_only(self):
        self.tool("attach_android", serial="transition")
        result = json.loads(self.tool("run_matrix", targets=["main"], evidence={"when": "always"},
                            steps=[{"name":"tap", "arguments":{"x":2, "y":1}}])["text"])
        self.assertTrue(result["ok"])
        evidence = result["results"][0]["evidence"]
        path = Path(result["report"]).parent / evidence["screenshot"]
        self.assertEqual(path.read_bytes(), frame("transition"))
        self.assertEqual(self.calls.count(("transition", "screencap -p")), 2)
        self.assertEqual(self.calls.count(("transition", "input tap 2 1")), 1)

    def test_evidence_directory_error_preserves_matrix_result(self):
        self.tool("attach_android", serial="alpha")
        (self.home / "reports").write_text("busy")
        result = json.loads(self.tool("run_matrix", targets=["main"], evidence={"when":"always"},
                            steps=[{"name":"tap","arguments":{"x":1,"y":1}}])["text"])
        self.assertTrue(result["ok"])
        self.assertTrue(result["report_error"])
        self.assertEqual(self.calls.count(("alpha", "input tap 1 1")), 1)

    def test_transient_root_retries_only_the_read(self):
        self.tool("attach_android", serial="notes")
        self.tool("tap", x=1, y=2)
        transient = b"ERROR: null root node returned by UiTestAutomationBridge."
        self.dumps.extend([transient, transient, transient])
        self.tool("wait_for", label="notes", timeout_ms=3000)
        self.assertEqual(sum(cmd.startswith("input tap ") for _, cmd in self.calls), 1)
        self.assertEqual(sum("uiautomator dump " in cmd for _, cmd in self.calls), 4)
        self.dumps.append(transient)
        before = len(self.calls)
        self.assertTrue(self.agent.tool("wait_for", label="notes", timeout_ms=0)["isError"])
        self.assertEqual(len(self.calls) - before, 1)
        for failures, count in [([b"permission denied"], 1), ([transient, transient], 2)]:
            self.dumps.extend(failures)
            before = len(self.calls)
            self.assertTrue(self.agent.tool("source")["isError"])
            self.assertEqual(len(self.calls) - before, count)

    def test_matrix_taps_once_from_the_confirmed_android_bounds(self):
        self.tool("attach_android", serial="notes")
        ready = ('<hierarchy><node clickable="true" enabled="true" bounds="[10,10][300,160]">'
                 '<node package="org.demo" class="android.widget.TextView" resource-id="org.demo:id/save" '
                 'text="Save" clickable="false" enabled="true" bounds="[60,40][160,100]"/>'
                 '</node></hierarchy>')
        disabled = ready.replace('enabled="true"', 'enabled="false"')
        moving = ready.replace("[60,40][160,100]", "[40,40][140,100]")
        transient = b"ERROR: null root node returned by UiTestAutomationBridge."
        # A missing target or a transient root must restart the stability check.
        screens = [disabled, disabled, moving, ready, "<hierarchy/>", ready, transient, ready, ready]
        self.dumps.extend(screens)
        self.calls.clear()
        steps = [
            {"name": "wait_for", "arguments": {"label": "Save", "actionable": True,
                                                "stable_ms": 50, "poll_ms": 80, "timeout_ms": 4000}},
            {"name": "tap_element", "arguments": {"label": "Save"}},
        ]
        result = json.loads(self.tool("run_matrix", targets=["main"], steps=steps)["text"])
        self.assertTrue(result["ok"], redact(result))
        commands = ["dump" if "uiautomator dump " in cmd else cmd for _, cmd in self.calls]
        self.assertEqual(commands, ["dump"] * len(screens) + ["input tap 110 70"])

    def test_matrix_types_once_after_the_field_regains_stable_focus(self):
        self.tool("attach_android", serial="notes")
        field = ('<node package="org.demo" class="android.widget.EditText" resource-id="org.demo:id/title" '
                 'enabled="true" focusable="true" focused="true" bounds="[30,100][300,180]"/>')
        disabled = field.replace('enabled="true"', 'enabled="false"')
        unfocused = field.replace('focused="true"', 'focused="false"')
        parent = f'<node enabled="true" focused="true" bounds="[0,0][720,1280]">{unfocused}</node>'
        screens = [disabled, disabled, field, parent, field, field]
        self.dumps.extend(screens)
        self.calls.clear()
        steps = [
            {"name": "wait_for", "arguments": {"label": "org.demo:id/title", "focused": True,
                                                "stable_ms": 50, "poll_ms": 80, "timeout_ms": 4000}},
            {"name": "type_text", "arguments": {"text": "Release 42"}},
        ]
        result = json.loads(self.tool("run_matrix", targets=["main"], steps=steps)["text"])
        self.assertTrue(result["ok"], redact(result))
        commands = ["dump" if "uiautomator dump " in cmd else cmd for _, cmd in self.calls]
        self.assertEqual(commands, ["dump"] * len(screens) + ["input text 'Release%s42'"])

    def test_actionable_wait_cannot_skip_a_disabled_first_match(self):
        self.tool("attach_android", serial="notes")
        disabled = '<node text="Save" enabled="false" clickable="true" bounds="[10,20][30,40]"/>'
        other = '<node text="Save" enabled="true" clickable="true" bounds="[60,20][90,40]"/>'
        self.dumps.append(f"<hierarchy>{disabled}{other}</hierarchy>")
        steps = [
            {"name": "wait_for", "arguments": {"label": "Save", "actionable": True, "timeout_ms": 0}},
            {"name": "tap_element", "arguments": {"label": "Save"}},
        ]
        result = json.loads(self.tool("run_matrix", targets=["main"], steps=steps)["text"])
        self.assertEqual(result["results"][0]["failed_step"], 1)
        self.assertFalse(self.dumps)
        self.assertFalse(any(cmd.startswith("input ") for _, cmd in self.calls))

    def test_stability_can_check_a_non_clickable_label(self):
        self.tool("attach_android", serial="notes")
        self.calls.clear()
        invalid = self.agent.tool("wait_for", label="Saved", stable_ms=100, timeout_ms=100)
        self.assertTrue(invalid["isError"])
        self.assertFalse(self.calls)
        label = ('<node package="org.demo" class="android.widget.TextView" resource-id="org.demo:id/status" '
                 'text="Saved" clickable="false" enabled="true" bounds="[30,100][130,180]"/>')
        self.dumps.extend([label.replace('package="org.demo"', 'package="org.old"'), label, label])
        self.tool("wait_for", label="Saved", stable_ms=50, poll_ms=80, timeout_ms=3000)
        self.assertEqual(len(self.calls), 3)

    def test_raw_screencap_avoids_png_roundtrip_and_transparent_frames_fall_back(self):
        for target in ("raw", "transparent"):
            self.tool("attach_android", serial=target, target=target)
            self.calls.clear()
            png = base64.b64decode(self.tool("screenshot", target=target)["data"], validate=True)
            if target == "raw":
                self.assertEqual(self.calls, [(target, "screencap")])
                self.assertEqual(png[:8], b"\x89PNG\r\n\x1a\n")
                self.assertEqual(struct.unpack_from(">II", png, 16), (2, 1))
            else:
                self.assertEqual(self.calls, [(target, "screencap"), (target, "screencap -p")])
                self.assertEqual(png, frame(target))
            self.tool("stop", target=target)

    def test_isolated_devices_and_binary_output(self):
        for target in ("alpha", "beta"):
            self.tool("attach_android", serial=target, target=target)
        for target in ("beta", "alpha"):
            self.tool("tap", target=target, x=1, y=2)
            self.tool("swipe", target=target, x=2, y=3, to_x=4, to_y=5, duration_ms=20)
            self.tool("press_key", target=target, key="back")
            self.tool("type_text", target=target, text="a b")
            self.tool("wait_for", target=target, label=target, timeout_ms=1000)
            page = json.loads(self.tool("snapshot", target=target)["text"])
            self.assertEqual(page["elements"],
                             [{"label": target, "x": 20, "y": 30, "bounds": [10, 20, 20, 20]}])
            again = self.tool("snapshot", target=target, previous=page["tag"])
            self.assertEqual(json.loads(again["text"]), {"unchanged": True, "tag": page["tag"]})
            self.tool("tap_element", target=target, label=target)
            data = self.tool("screenshot", target=target)["data"]
            self.assertEqual(base64.b64decode(data), frame(target))
            self.tool("stop", target=target)
            commands = ["dump" if "uiautomator dump " in cmd else cmd
                        for device, cmd in self.calls if device == target]
            self.assertTrue(commands[0].startswith("echo M="))
            self.assertEqual(commands[1:], [
                "input tap 1 2", "input swipe 2 3 4 5 20", "input keyevent KEYCODE_BACK",
                "input text 'a%sb'", "dump", "dump", "dump", "dump", "input tap 20 30",
                "screencap", "screencap -p",
            ])

    def test_matrix_wait_reuses_only_its_immediate_match(self):
        self.tool("attach_android", serial="alpha", target="a")
        wait = {"name":"wait_for", "arguments":{"label":"alpha"}}
        tap = {"name":"tap_element", "arguments":{"label":"alpha"}}

        def run(*steps):
            self.calls.clear()
            result = json.loads(self.tool("run_matrix", targets=["a"], steps=steps, snapshot={})["text"])
            return result["results"][0], ["dump" if "uiautomator dump " in cmd else cmd
                                         for _, cmd in self.calls]

        row, commands = run(wait, tap, wait)
        self.assertTrue(row["ok"])
        self.assertEqual(row["completed"], 3)
        self.assertEqual(row["snapshot"]["elements"],
                         [{"label":"alpha", "x":20, "y":30, "bounds":[10, 20, 20, 20]}])
        self.assertEqual(commands, ["dump", "input tap 20 30", "dump"])
        # A tag or match never survives across agent calls or another gesture.
        _, commands = run(tap)
        self.assertEqual(commands, ["dump", "input tap 20 30", "dump"])
        _, commands = run(wait, {"name":"press_key", "arguments":{"key":"back"}}, tap)
        self.assertEqual(commands, ["dump", "input keyevent KEYCODE_BACK", "dump", "input tap 20 30", "dump"])
        row, commands = run(wait, {"name":"tap_element", "arguments":{"label":"other"}})
        self.assertEqual(row["failed_step"], 2)
        self.assertEqual(commands, ["dump", "dump"])
        row, commands = run(wait, {"name":"tap_element", "arguments":{"label":"alpha", "extra":True}})
        self.assertEqual(row["failed_step"], 2)
        self.assertEqual(commands, ["dump"])

    def test_ambiguous_or_malformed_responses_never_replay_input(self):
        self.tool("attach_android", serial="alpha", target="alpha")
        for n, detail in [(8, "not allowed"), (7, "exceeds"), (6, "incomplete"), (9, "incomplete")]:
            with self.subTest(n=n):
                result = self.agent.tool("tap", target="alpha", x=n, y=n)
                self.assertTrue(result["isError"])
                self.assertIn(detail, result["content"][0]["text"])
                self.assertEqual(self.calls.count(("alpha", f"input tap {n} {n}")), 1)
        self.tool("tap", target="alpha", x=1, y=2)


def benchmark():
    with socketserver.TCPServer(("127.0.0.1", 0), Adb) as server:
        server.calls = []
        threading.Thread(target=server.serve_forever, daemon=True).start()
        try:
            for mode in ("0", "1"):
                # Mode 0 runs the SDK's adb, which may live in the runner home.
                agent = Agent("--studio", {
                    "ADB_SERVER_SOCKET": f"tcp:127.0.0.1:{server.server_address[1]}",
                    "MOBILE_ANDROID_ADB_DIRECT": mode, "MOBILE_IDLE_PAUSE_SECS": "0",
                }, real_home=True)
                try:
                    reply = agent.tool("attach_android", serial="alpha")
                    assert not reply.get("isError"), redact(reply)
                    for tool, args in [("tap", {"x": 1, "y": 2}), ("source", {})]:
                        times = []
                        before = len(server.calls)
                        for _ in range(33):
                            start = time.perf_counter_ns()
                            reply = agent.tool(tool, **args)
                            times.append((time.perf_counter_ns() - start) / 1e6)
                            assert not reply.get("isError"), redact(reply)
                        assert len(server.calls) - before == 33, "unexpected ADB call count"
                        print(f"{mode=} {tool=} n=30 median_ms={statistics.median(times[3:]):.3f}")
                finally:
                    agent.close()
        finally:
            server.shutdown()


if __name__ == "__main__":
    if sys.argv[1:] == ["--benchmark"]:
        with patch.dict(os.environ):
            os.environ.pop("ANDROID_ADB_SERVER_ADDRESS", None)
            os.environ.pop("ANDROID_ADB_SERVER_PORT", None)
            benchmark()
    else:
        unittest.main()
