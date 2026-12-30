#!/usr/bin/env python3
"""Run python3 tests/android.py PATH_TO_BINARY on a Unix host.

Fake SDK executables implement the emulator's reverse report socket, local
console and ADB interface. No Android installation, images or KVM required.
"""

import json
import os
import re
import select
import socket
import sys
import time
import unittest
from pathlib import Path


def record(*event):
    with (Path.home() / "events").open("a") as log:
        log.write(json.dumps(event) + "\n")


def fake_emulator(args):
    # Concurrent workers with SO_REUSEADDR can both bind before either calls
    # listen. Retry the whole bind/listen pair with a fresh socket.
    for port in range(5554, 5586, 2):
        try:
            listener = socket.create_server(("127.0.0.1", port))
            break
        except OSError:
            continue
    else:
        raise RuntimeError("No free Android console port")
    with listener:
        serial = f"emulator-{port}"
        record("start", serial, args)
        report = args[args.index("-report-console") + 1]
        with socket.create_connection(("127.0.0.1", int(report.split(":")[1]))) as sock:
            sock.sendall(str(port).encode())
        listener.settimeout(15)
        with listener.accept()[0] as sock:
            sock.setsockopt(socket.IPPROTO_TCP, socket.TCP_NODELAY, 1)
            sock.sendall(b"Android Console: Authentication required\r\nOK\r\n")
            commands = sock.makefile("rb")
            assert commands.readline() == b"auth demo-token\n"
            sock.sendall(b"Android Console: type 'help' for a list of commands\r\nOK\r\n")
            while not (Path.home() / (serial + ".stop")).exists():
                if not select.select([sock], [], [], 0.05)[0]:
                    continue
                line = commands.readline()
                if not line:
                    return
                command = line.decode().strip()
                record("console", serial, command)
                if command == "help event mouse":
                    sock.sendall(b"event mouse X Y Z STATE\r\n")
                elif command == "kill":
                    sock.sendall(b"OK\r\n")
                    if (Path.home() / "slow-exit").exists():
                        time.sleep(1.5)
                    (Path.home() / (serial + ".stop")).touch()
                    return
                elif command.startswith("screenrecord screenshot "):
                    path = Path(command.split(" ", 2)[2]) / "frame.png"
                    path.write_bytes(frame(serial))
                elif not command.startswith(("event mouse ", "avd stop", "avd start", "power capacity ", "geo fix ",
                                             "sensor set acceleration ", "power ac ", "sms send ")):
                    sock.sendall(b"KO: unsupported command\r\n")
                    continue
                sock.sendall(b"OK\r\n")


def frame(serial):
    import struct
    import zlib

    def chunk(name, data):
        return struct.pack(">I", len(data)) + name + data + struct.pack(">I", zlib.crc32(name + data))

    return (b"\x89PNG\r\n\x1a\n" + chunk(b"IHDR", struct.pack(">2I5B", 1, 1, 8, 2, 0, 0, 0))
            + chunk(b"tEXt", b"serial\0" + serial.encode())
            + chunk(b"IDAT", zlib.compress(bytes(4))) + chunk(b"IEND", b""))


def fake_adb(args):
    assert args[0] == "-s"
    serial, cmd = args[1], args[2:]
    record("adb", serial, cmd)
    if cmd == ["shell", "getprop", "sys.boot_completed"]:
        # Leave time for concurrent boots to overlap before reporting ready.
        time.sleep(0.35)
        record("ready", serial)
        print("1")
    elif cmd[0] == "shell" and cmd[1].startswith("echo M="):
        print(f"M={serial}\nS=35\nPhysical size: 720x1280")
    elif cmd[0] == "shell" and "uiautomator" in cmd[1]:
        assert re.fullmatch(
            r"trap 'rm -f (/data/local/tmp/mobile-runner-\d+-\d+\.xml)' EXIT; "
            r"uiautomator dump \1 >/dev/null && cat \1", cmd[1]
        )
        print(f'<node text="{serial}" bounds="[10,20][30,40]"/>')
    elif cmd == ["emu", "kill"]:
        (Path.home() / (serial + ".stop")).touch()
    else:
        raise RuntimeError(f"Unexpected ADB command {cmd}")


@unittest.skipUnless(os.name == "posix", "uses executable Python scripts as SDK tools")
class AndroidTest(unittest.TestCase):
    def test_cli_failure_stops_owned_emulator(self):
        import subprocess
        import tempfile
        from protocol import BINARY

        with tempfile.TemporaryDirectory() as folder:
            home = Path(folder)
            for name in ("emulator/emulator", "platform-tools/adb"):
                tool = home / name
                tool.parent.mkdir()
                tool.write_text(Path(__file__).read_text())
                tool.chmod(0o700)
            (home / ".emulator_console_auth_token").write_text("demo-token\n")
            env = dict(os.environ, HOME=folder, ANDROID_AVD_HOME=folder,
                       ANDROID_HOME=folder, ANDROID_SDK_ROOT=folder,
                       MOBILE_ANDROID_CONSOLE="1", MOBILE_ANDROID_ADB_DIRECT="0")
            for name in ("ADB_SERVER_SOCKET", "ANDROID_ADB_SERVER_ADDRESS"):
                env.pop(name, None)
            scenario = home / "failure.json"
            scenario.write_text(json.dumps([
                {"name":"start_android", "arguments":{"avd":"Template","read_only":True}},
                {"name":"run_matrix", "arguments":{"targets":["main"],"steps":[
                    {"name":"wait_for", "arguments":{"label":"missing", "timeout_ms":0}}
                ]}}
            ]))
            result = subprocess.run([BINARY, "run", str(scenario)], env=env, text=True,
                                    capture_output=True, timeout=30)
            self.assertNotEqual(result.returncode, 0)
            self.assertIn("run_matrix failed at step 2", result.stderr)
            serial = json.loads(result.stdout.splitlines()[0])["result"]["serial"]
            self.assertTrue((home / (serial + ".stop")).exists())

    def test_four_workers(self):
        import base64
        import concurrent.futures
        import contextlib
        import tempfile
        import urllib.error
        import urllib.request
        from unittest.mock import patch

        with contextlib.ExitStack() as stack:
            home = Path(stack.enter_context(tempfile.TemporaryDirectory()))
            for tool in ["emulator/emulator", "platform-tools/adb"]:
                dst = home / tool
                dst.parent.mkdir()
                dst.write_text(Path(__file__).read_text())  # Normalize CRLF for the shebang.
                dst.chmod(0o700)
            (home / ".emulator_console_auth_token").write_text("demo-token\n")
            stack.enter_context(patch.dict(os.environ))
            for key in ["ADB_SERVER_SOCKET", "ANDROID_ADB_SERVER_ADDRESS"]:
                os.environ.pop(key, None)
            owner = Agent("--studio", {
                "ANDROID_HOME": str(home), "ANDROID_SDK_ROOT": str(home),
                "ANDROID_AVD_HOME": str(home), "HOME": str(home),
                "MOBILE_ANDROID_QUICKBOOT": "1", "MOBILE_ANDROID_BOOT_PARALLELISM": "2",
                "MOBILE_ANDROID_CONSOLE": "1", "MOBILE_IDLE_PAUSE_SECS": "0",
                "MOBILE_ANDROID_ADB_DIRECT": "0",  # Exercise the subprocess fallback only.
            })
            stack.callback(owner.close)
            origin, token = owner.studio_url().split("/#")

            def boot(target):
                body = {"name": "start_android", "arguments": {
                    "target": target, "avd": "Template", "read_only": True,
                }}
                req = urllib.request.Request(origin + "/call", data=json.dumps(body).encode(),
                                             headers={"X-Mobile-Token": token})
                try:
                    with urllib.request.urlopen(req, timeout=20) as response:
                        return json.load(response)["serial"]
                except urllib.error.HTTPError as error:
                    self.fail(f"Boot {target} failed ({error.code}): {redact(error.read())}")

            targets = ["a", "b", "c", "d"]
            with concurrent.futures.ThreadPoolExecutor(4) as pool:
                serials = list(pool.map(boot, targets))
            self.assertEqual(len(set(serials)), 4)

            def tool(name, **kwargs):
                reply = owner.tool(name, target=target, **kwargs)
                self.assertNotIn("isError", reply, redact(reply))
                return reply["content"][0]

            for i, (target, serial) in enumerate(zip(targets, serials)):
                controls = json.loads(tool("android_action", action="list")["text"])
                self.assertTrue(controls["emulator"])
                schemas = {entry["action"]: entry["inputSchema"] for entry in controls["actions"]}
                self.assertEqual(schemas["gps"]["properties"]["latitude"], {"type": "number", "minimum": -90, "maximum": 90})
                self.assertEqual(schemas["charger"]["properties"]["enabled"]["type"], "boolean")
                tool("android_action", action="battery", value=str(50 + i))
                tool("android_action", action="gps", value="48.85, 2.35")
                tool("android_action", action="gps", arguments={"latitude": -33.85, "longitude": 151.2})
                tool("android_action", action="acceleration", arguments={"x": 0.1, "y": -1, "z": 9.81})
                tool("android_action", action="charger", arguments={"enabled": False})
                tool("android_action", action="sms", arguments={"number": "+33123", "message": "Hello 東京"})
                self.assertTrue(owner.tool("android_action", target=target, action="gps", value="1, 2\nkill")["isError"])
                tool("pause_device")
                paused_catalog = owner.tool("android_action", target=target, action="list")
                self.assertEqual(paused_catalog["structuredContent"], controls)
                for args in ({"arguments": {"latitude": 91, "longitude": 0}},
                             {"arguments": {"latitude": 1, "longitude": 0}, "value": "1, 0"}):
                    error = owner.tool("android_action", target=target, action="gps", **args)
                    self.assertTrue(error["isError"])
                    self.assertIn("arguments", error["content"][0]["text"])
                    detail = error["structuredContent"]["error"]
                    self.assertEqual((detail["code"], detail["target"], detail["effect"]),
                                     ("INVALID_ARGUMENT", target, "none"))
                self.assertEqual(json.loads(tool("android_stats")["text"]), {"paused": True})
                tool("tap", x=i, y=100)  # Implicit resume before input.
                tool("swipe", x=i, y=100, to_x=i, to_y=200, duration_ms=20)
                self.assertIn(serial, tool("source")["text"])
                tool("tap_element", label=serial)
                self.assertEqual(frame(serial), base64.b64decode(tool("screenshot")["data"]))
                tool("stop")

            events = [json.loads(line) for line in (home / "events").read_text().splitlines()]
            active = peak = 0
            for event in events:
                if event[0] == "start":
                    self.assertIn("-read-only", event[2])
                    self.assertIn("-no-snapshot-save", event[2])
                    self.assertNotIn("-no-snapshot", event[2])
                    active += 1
                    peak = max(peak, active)
                if event[0] == "ready":
                    active -= 1
            self.assertEqual((peak, active), (2, 0))
            for i, serial in enumerate(serials):
                commands = [e[2] for e in events if e[:2] == ["console", serial]]
                self.assertEqual(commands[:-2], [
                    "help event mouse", f"power capacity {50 + i}", "geo fix 2.35 48.85",
                    "geo fix 151.2 -33.85", "sensor set acceleration 0.1:-1:9.81", "power ac off",
                    "sms send +33123 Hello 東京", "avd stop", "avd start",
                    f"event mouse {i} 100 0 1", f"event mouse {i} 100 0 0",
                    f"event mouse {i} 100 0 1", f"event mouse {i} 200 0 1",
                    f"event mouse {i} 200 0 0", "event mouse 20 30 0 1", "event mouse 20 30 0 0",
                ])
                self.assertTrue(commands[-2].startswith("screenrecord screenshot "))
                self.assertEqual(commands[-1], "kill")
                # Only boot, device metadata and the two XML requests use ADB.
                self.assertEqual(sum(e[:2] == ["adb", serial] for e in events), 4)


if __name__ == "__main__":
    if Path(sys.argv[0]).name == "adb":
        fake_adb(sys.argv[1:])
    elif Path(sys.argv[0]).name == "emulator":
        fake_emulator(sys.argv[1:])
    else:
        from protocol import Agent, redact
        unittest.main()
