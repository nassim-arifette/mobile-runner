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
import sys
import threading
import time
import unittest
from unittest.mock import patch

from android import frame
from protocol import Agent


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
        elif "uiautomator dump " in command:
            if getattr(self.server, "dump_failures", None):
                self.wfile.write(packet(2, self.server.dump_failures.pop(0)) + packet(3, b"\x01"))
                return
            out = f'<node text="{serial}" bounds="[10,20][30,40]"/>'.encode()
        elif command == "screencap -p":
            out = frame(serial)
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
        server = socketserver.TCPServer(("127.0.0.1", 0), Adb)
        self.calls = server.calls = []
        self.failures = server.dump_failures = []
        threading.Thread(target=server.serve_forever, daemon=True).start()
        self.addCleanup(server.server_close)
        self.addCleanup(server.shutdown)
        with patch.dict(os.environ):
            os.environ.pop("ANDROID_ADB_SERVER_ADDRESS", None)
            self.agent = Agent("--studio", {
                "ADB_SERVER_SOCKET": f"tcp:127.0.0.1:{server.server_address[1]}",
                "MOBILE_ANDROID_ADB_DIRECT": "1",
                "MOBILE_IDLE_PAUSE_SECS": "0",
                "PATH": "",  # No SDK tools on the search path.
            })
        self.addCleanup(self.agent.close)

    def tool(self, name, **args):
        result = self.agent.tool(name, **args)
        self.assertNotIn("isError", result)
        return result["content"][0]

    def test_transient_root_retries_only_the_read(self):
        self.tool("attach_android", serial="notes")
        self.tool("tap", x=1, y=2)
        transient = b"ERROR: null root node returned by UiTestAutomationBridge."
        self.failures.extend([transient, transient, transient])
        self.tool("wait_for", label="notes", timeout_ms=3000)
        self.assertEqual(sum(cmd.startswith("input tap ") for _, cmd in self.calls), 1)
        self.assertEqual(sum("uiautomator dump " in cmd for _, cmd in self.calls), 4)
        self.failures.append(transient)
        before = len(self.calls)
        self.assertTrue(self.agent.tool("wait_for", label="notes", timeout_ms=0)["isError"])
        self.assertEqual(len(self.calls) - before, 1)
        for failures, count in [([b"permission denied"], 1), ([transient, transient], 2)]:
            self.failures.extend(failures)
            before = len(self.calls)
            self.assertTrue(self.agent.tool("source")["isError"])
            self.assertEqual(len(self.calls) - before, count)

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
            self.assertEqual(page["elements"], [{"label": target, "x": 20, "y": 30}])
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
                "input text 'a%sb'", "dump", "dump", "dump", "dump", "input tap 20 30", "screencap -p",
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
        self.assertEqual(row["snapshot"]["elements"], [{"label":"alpha", "x":20, "y":30}])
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
                agent = Agent("--studio", {
                    "ADB_SERVER_SOCKET": f"tcp:127.0.0.1:{server.server_address[1]}",
                    "MOBILE_ANDROID_ADB_DIRECT": mode, "MOBILE_IDLE_PAUSE_SECS": "0",
                })
                try:
                    reply = agent.tool("attach_android", serial="alpha")
                    assert not reply.get("isError"), reply
                    for tool, args in [("tap", {"x": 1, "y": 2}), ("source", {})]:
                        times = []
                        before = len(server.calls)
                        for _ in range(33):
                            start = time.perf_counter_ns()
                            reply = agent.tool(tool, **args)
                            times.append((time.perf_counter_ns() - start) / 1e6)
                            assert not reply.get("isError"), reply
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
