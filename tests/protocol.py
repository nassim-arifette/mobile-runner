"""Protocol regression test. Run with python tests/protocol.py PATH_TO_BINARY."""
import contextlib
import json
import os
import socketserver
import subprocess
import sys
import threading
import unittest
import urllib.error
import urllib.request
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path

BINARY = str(Path(sys.argv.pop(1)).resolve())


class LoopbackServer(ThreadingHTTPServer):
    def server_bind(self):
        socketserver.TCPServer.server_bind(self)
        self.server_name, self.server_port = self.server_address


class Remote(BaseHTTPRequestHandler):
    def log_message(self, *_):
        pass

    def reply(self, value):
        payload = json.dumps({"value": value}).encode()
        self.send_response(200)
        self.send_header("Content-Type", "application/json")
        self.send_header("Content-Length", str(len(payload)))
        self.end_headers()
        self.wfile.write(payload)

    def do_POST(self):
        body = json.loads(self.rfile.read(int(self.headers["Content-Length"])))
        if self.path == "/session":
            caps = body["capabilities"]["alwaysMatch"]
            self.server.created.append(caps)
            self.reply({"sessionId": caps["appium:deviceName"], "capabilities": caps})
        elif body["script"] == "mobile: deviceScreenInfo":
            self.reply({"scale": 2})
        elif body["script"] == "mobile: tap":
            # Both devices must reach this point before either can complete.
            self.server.taps.append((self.path, body["args"][0]))
            self.server.barrier.wait(timeout=8)
            self.reply(None)
        else:
            self.send_error(400)

    def do_DELETE(self):
        if self.server.fail_close:
            self.server.fail_close = False
            self.send_error(503)
            return
        self.server.closed.append(self.path)
        self.reply(None)


class Agent:
    def __init__(self, mode, env):
        self.proc = subprocess.Popen([BINARY, "mcp", mode], env={**os.environ, **env},
                                     stdin=subprocess.PIPE, stdout=subprocess.PIPE,
                                     stderr=subprocess.PIPE, text=True)
        self.seq = 0

    def send(self, msg):
        self.proc.stdin.write(json.dumps({"jsonrpc": "2.0", **msg}) + "\n")
        self.proc.stdin.flush()

    def request(self, method, params):
        self.seq += 1
        self.send({"id": self.seq, "method": method, "params": params})
        reply = json.loads(self.proc.stdout.readline())
        assert reply["id"] == self.seq, reply
        return reply["result"]

    def tool(self, name, **args):
        return self.request("tools/call", {"name": name, "arguments": args})

    def close(self):
        self.proc.stdin.close()
        try:
            self.proc.wait(timeout=15)
        finally:
            if self.proc.poll() is None:
                self.proc.kill()
                self.proc.wait()
            self.proc.stdout.close()
            self.proc.stderr.close()


class ProtocolTest(unittest.TestCase):
    @contextlib.contextmanager
    def server(self):
        with contextlib.ExitStack() as stack:
            remote = LoopbackServer(("127.0.0.1", 0), Remote)
            remote.taps, remote.closed, remote.created = [], [], []
            remote.fail_close = False
            remote.barrier = threading.Barrier(2)
            threading.Thread(target=remote.serve_forever, daemon=True).start()
            stack.callback(remote.server_close)
            stack.callback(remote.shutdown)
            owner = Agent("--studio", {"MOBILE_MCP_WORKERS": "2", "MOBILE_APPIUM_URL": f"http://127.0.0.1:{remote.server_port}"})
            stack.callback(owner.close)
            url = owner.proc.stderr.readline().strip().split()[-1]
            yield owner, remote, url
        self.assertEqual(sorted(remote.closed), ["/session/phone-a", "/session/phone-b"])

    def test_prepared_usb_iphone_explicitly_selects_preinstalled_wda(self):
        with self.server() as (owner, remote, _):
            ios = dict(target="usb", device="phone-a", udid="00008101-00123456789ABCDE",
                       platform_version="18.5", preinstalled_wda_bundle_id="org.example.WebDriverAgentRunner",
                       bundle_id="org.example.app", wda_local_port=8101, mjpeg_server_port=9101)
            for change in ({"udid": None}, {"udid": "auto"}, {"platform_version": None},
                           {"platform_version": "18..0"}, {"preinstalled_wda_bundle_id": None},
                           {"preinstalled_wda_bundle_id": ""}, {"mjpeg_server_port": 8101}):
                result = owner.tool("connect_ios", **{**ios, **change})
                self.assertTrue(result.get("isError"), change)
            self.assertEqual(remote.created, [])
            self.assertNotIn("isError", owner.tool("connect_ios", **ios))
            self.assertNotIn("isError", owner.tool("connect_ios", target="other", device="phone-b"))
            phone, other = remote.created
            self.assertEqual(phone["appium:udid"], ios["udid"])
            self.assertEqual(phone["appium:platformVersion"], "18.5")
            self.assertEqual(phone["appium:updatedWDABundleId"], ios["preinstalled_wda_bundle_id"])
            self.assertEqual(phone["appium:bundleId"], ios["bundle_id"])
            self.assertIs(phone["appium:usePreinstalledWDA"], True)
            self.assertNotIn("appium:derivedDataPath", phone)
            self.assertNotIn("appium:usePreinstalledWDA", other)

    def test_broken_output_closes_server_with_stdin_still_open(self):
        with subprocess.Popen([BINARY, "mcp"], stdin=subprocess.PIPE, stdout=subprocess.PIPE,
                              stderr=subprocess.PIPE) as process:
            process.stdout.close()
            process.stdin.write(b'{"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":"sessions"}}\n')
            process.stdin.flush()
            try:
                self.assertNotEqual(process.wait(timeout=5), 0)
            finally:
                if process.poll() is None:
                    process.kill()

    def test_pipelined_calls_and_eof(self):
        # Queue several requests for A ahead of B. Even with only two workers
        # the two phones must reach each barrier together and in input order.
        for join in (False, True):
            with self.subTest(join=join), self.server() as (owner, remote, url):
                with contextlib.ExitStack() as stack:
                    client = owner
                    if join:
                        client = Agent("--join", {"MOBILE_STUDIO_URL": url, "MOBILE_MCP_WORKERS": "2"})
                        stack.callback(client.close)
                    for key in ["phone-a", "phone-b"]:
                        result = client.tool("connect_ios", target=key, device=key)
                        self.assertNotIn("isError", result)
                    requests = []
                    for key in ["phone-a", "phone-b"]:
                        for n in range(10):
                            requests.append({"id": key + str(n), "method": "tools/call",
                                             "params": {"name": "tap", "arguments": {
                                                 "target": key, "x": n * 2, "y": 2}}})
                    requests.insert(2, {"id": "ping", "method": "ping"})
                    for request in requests:
                        client.send(request)
                    client.send({"method": "notifications/cancelled"})
                    # Closing stdin immediately must drain every accepted request.
                    stdout, stderr = client.proc.communicate(timeout=20)
                    self.assertEqual(client.proc.returncode, 0, stderr)
                    replies = [json.loads(line) for line in stdout.splitlines()]
                    self.assertCountEqual([r["id"] for r in replies], [r["id"] for r in requests])
                    for r in replies:
                        self.assertNotIn("isError", r["result"], r)
                    for key in ["phone-a", "phone-b"]:
                        self.assertEqual([p["x"] for route, p in remote.taps
                                          if route == f"/session/{key}/execute/sync"], list(range(10)))

    def test_two_agents_share_two_isolated_targets_and_matrix(self):
        with self.server() as (owner, remote, url), contextlib.ExitStack() as stack:
            origin = url.split("/#")[0]
            with self.assertRaises(urllib.error.HTTPError) as rejected:
                urllib.request.urlopen(urllib.request.Request(origin+"/call", data=b"{}"))
            self.assertEqual(rejected.exception.code, 403)
            hello = owner.request("initialize", {"protocolVersion": "2025-06-18"})
            self.assertEqual(hello["protocolVersion"], "2025-06-18")
            owner.send({"method": "notifications/initialized"})
            tools = owner.request("tools/list", {})["tools"]
            self.assertIn("run_matrix", [tool["name"] for tool in tools])
            wait = next(t for t in tools if t["name"] == "wait_for")["inputSchema"]
            self.assertTrue({"stable_ms", "actionable", "focused"} <= wait["properties"].keys())
            peer = Agent("--join", {"MOBILE_STUDIO_URL": url})
            stack.callback(peer.close)
            for key in ["phone-a", "phone-b"]:
                self.assertNotIn("isError", owner.tool("connect_ios", target=key, device=key))
            for option in ({"stable_ms": 100}, {"actionable": True}, {"focused": True}):
                result = peer.tool("wait_for", target="phone-a", label="Go", **option)
                self.assertTrue(result["isError"])
                self.assertIn("Android target", result["content"][0]["text"])
            self.assertEqual(len(json.loads(peer.tool("sessions")["content"][0]["text"])), 2)
            self.assertTrue(peer.tool("tap", target="missing", x=1, y=1)["isError"])
            result = peer.tool("run_matrix", targets=["phone-a", "phone-b"],
                               steps=[{"name":"tap","arguments":{"x":120,"y":240}}])
            self.assertTrue(json.loads(result["content"][0]["text"])["ok"])
            self.assertEqual(sorted(remote.taps), [
                ("/session/phone-a/execute/sync", {"x":60,"y":120}),
                ("/session/phone-b/execute/sync", {"x":60,"y":120})])
            remote.fail_close = True
            self.assertTrue(peer.tool("stop", target="phone-a")["isError"])
            self.assertEqual(len(json.loads(owner.tool("sessions")["content"][0]["text"])), 2)
            self.assertNotIn("isError", peer.tool("stop", target="phone-a"))
            self.assertEqual(len(json.loads(owner.tool("sessions")["content"][0]["text"])), 1)


if __name__ == "__main__":
    unittest.main()
