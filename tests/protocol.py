"""Protocol regression test. Run with python tests/protocol.py PATH_TO_BINARY."""
import contextlib
import json
import os
import shutil
import socketserver
import subprocess
import sys
import tempfile
import threading
import unittest
import urllib.error
import urllib.request
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path

# Shared with qmp.py, and kept importable from here.
from studio_link import redact, studio_link  # noqa: F401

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
            if getattr(self.server, "drop_tap", False):
                self.close_connection = True
                return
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
    def __init__(self, mode, env, real_home=False, **popen):
        """Starts `mobile-runner mcp <mode>` with `env` added to this environment.

        A Studio owner (`--studio`) gets a new temporary runner home, removed by
        `close`, unless `env` names one or `real_home` is set: a test then never
        reads, writes or prunes link files in a developer's runner home, even one
        that `MOBILE_RUNNER_HOME` names in this environment. Set `real_home` only
        for real devices, whose SDK or images may live in the runner home.
        """
        self.home = None
        if mode == "--studio" and "MOBILE_RUNNER_HOME" not in env and not real_home:
            self.home = tempfile.mkdtemp(prefix="mobile-runner-owner-")
            env = {**env, "MOBILE_RUNNER_HOME": self.home}
        self.proc = subprocess.Popen([BINARY, "mcp", mode], env={**os.environ, **env},
                                     stdin=subprocess.PIPE, stdout=subprocess.PIPE,
                                     stderr=subprocess.PIPE, encoding="utf-8", **popen)
        self.seq = 0
        self.link_file = None

    def studio_url(self):
        """Reads the link of an `mcp --studio` owner from the file that stderr names."""
        url, self.link_file = studio_link(self.proc.stderr.readline())
        return url

    def send(self, msg):
        self.proc.stdin.write(json.dumps({"jsonrpc": "2.0", **msg}) + "\n")
        self.proc.stdin.flush()

    def request(self, method, params):
        self.seq += 1
        self.send({"id": self.seq, "method": method, "params": params})
        reply = json.loads(self.proc.stdout.readline())
        assert reply["id"] == self.seq, redact(reply)
        return reply["result"]

    def tool(self, name, /, **args):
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
            if self.home:
                shutil.rmtree(self.home, ignore_errors=True)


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
            home = Path(stack.enter_context(tempfile.TemporaryDirectory(ignore_cleanup_errors=True)))
            owner = Agent("--studio", {"MOBILE_MCP_WORKERS": "2", "MOBILE_RUNNER_HOME": str(home),
                                       "MOBILE_APPIUM_URL": f"http://127.0.0.1:{remote.server_port}"})
            stack.callback(owner.close)
            url = owner.studio_url()
            self.assertTrue(owner.link_file.parent.samefile(home))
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

    def test_operator_x86sim_estimate_only_applies_to_low_ram_plans(self):
        for size in ("1280", "999"):
            with self.subTest(size=size), contextlib.closing(Agent("--studio", {
                "MOBILE_X86SIM_LOW_RAM": "1", "MOBILE_X86SIM_FARM_ESTIMATE_MIB": size,
            })) as owner:
                owner.studio_url()

                def plan(**settings):
                    return owner.tool("run_matrix", targets=["ios"], steps=[], farm={
                        "plan_only": True, "devices": {"ios": {"x86sim": "QA λ", **settings}}})

                standard = json.loads(plan(x86sim_low_ram=False)["content"][0]["text"])
                self.assertEqual(standard["results"][0]["estimated_mib"], 4352)
                for settings in ({}, {"x86sim_low_ram": True}):
                    result = plan(**settings)
                    if size == "999":
                        self.assertTrue(result["isError"])
                        self.assertIn("MOBILE_X86SIM_FARM_ESTIMATE_MIB", result["content"][0]["text"])
                    else:
                        report = json.loads(result["content"][0]["text"])
                        self.assertEqual(report["results"][0]["estimated_mib"], 1280)
                        self.assertEqual(report["results"][0]["retained_mib"], 1280)
                        self.assertEqual(report["farm"]["reserve_mib"], 768)

    def test_documented_catalog(self):
        catalog = json.loads(subprocess.check_output([BINARY, "tools"], timeout=30))
        count = len(catalog)
        structured = sum("outputSchema" in t for t in catalog)
        self.assertEqual(len({t["name"] for t in catalog}), count)
        root = Path(__file__).resolve().parents[1]
        readme = (root / "README.md").read_text(encoding="utf-8")
        guide = (root / "docs/MCP-IMPROVEMENTS.md").read_text(encoding="utf-8")
        for marker in (f"badge/MCP-{count}%20tools-", f'alt="{count} MCP tools"'):
            self.assertTrue(marker in readme, f"Update the README catalog count to {count}")
        for value in (count, structured):
            self.assertTrue(f"**{value} tools**" in guide, f"Check MCP guide counts ({count}, {structured})")

    def test_contract_by_protocol_version(self):
        executable = subprocess.check_output([BINARY, "--version"], text=True, timeout=30).strip()
        for version in ("2024-11-05", "2025-06-18", "2025-11-25"):
            with self.subTest(version=version), contextlib.ExitStack() as stack:
                agent = Agent("--studio", {})
                stack.callback(agent.close)
                agent.studio_url()
                handshake = agent.request("initialize", {"protocolVersion": version})
                self.assertEqual(handshake["protocolVersion"], version)
                server = handshake["serverInfo"]
                self.assertEqual(executable, f"{server['name']} {server['version']}")
                catalog = agent.request("tools/list", {})["tools"]
                if version == "2025-11-25":
                    self.assertEqual(catalog, json.loads(subprocess.check_output([BINARY, "tools"], timeout=30)))
                tools = {t["name"]: t for t in catalog}
                result = agent.tool("sessions", capabilities=True)
                self.assertEqual(result["content"], [{"type":"text", "text":"[]"}])
                refusal = agent.tool("snapshot", target="missing")
                self.assertTrue(refusal["isError"])
                self.assertIn("has no session", refusal["content"][0]["text"])
                if version == "2024-11-05":
                    self.assertNotIn("structuredContent", result)
                    self.assertNotIn("structuredContent", refusal)
                    self.assertNotIn("outputSchema", tools["sessions"])
                    self.assertNotIn("annotations", tools["sessions"])
                    continue
                self.assertEqual(result["structuredContent"], {"sessions":[]})
                self.assertEqual(refusal["structuredContent"]["error"], {
                    "code":"NO_SESSION", "target":"missing", "effect":"none",
                    "phase":"preflight", "retryable":False,
                })
                for name in ("sessions", "snapshot", "run_matrix", "tap_and_observe", "check_x86sim",
                             "start_ios", "start_android", "scroll_until", "android_action", "x86sim_action",
                             "tap", "stop", "android_images", "create_android_avd", "clone_vphone"):
                    self.assertEqual(tools[name]["outputSchema"]["type"], "object")
                for name in ("android_action", "x86sim_action", "android_images", "run_matrix", "stop"):
                    self.assertFalse(tools[name]["annotations"]["readOnlyHint"])
                self.assertTrue(tools["sessions"]["annotations"]["readOnlyHint"])
                self.assertNotIn("outputSchema", tools["screenshot"])
                self.assertIn("session", tools["tap"]["inputSchema"]["properties"])
                self.assertNotIn("session", tools["start_ios"]["inputSchema"]["properties"])
                schema = tools["run_matrix"]["inputSchema"]["properties"]
                for key in ("sessions", "farm", "parallelism"):
                    self.assertIn(key, schema)
                self.assertEqual(schema["targets"]["maxItems"], 64)
                matrix = tools["run_matrix"]
                step_schema = matrix["inputSchema"]["definitions"]["MatrixStep"]["properties"]
                self.assertIn("skip_matching_apk", step_schema)
                self.assertNotIn("staged", step_schema)
                self.assertNotIn("receipt", step_schema)
                launch = matrix["inputSchema"]["definitions"]["Farm"]["properties"]
                self.assertEqual(launch["trim_after_boot"]["type"], "boolean")
                self.assertFalse(launch["trim_after_boot"]["default"])
                self.assertEqual(launch["budget_shared_ram"]["type"], "boolean")
                self.assertFalse(launch["budget_shared_ram"]["default"])
                out = matrix["outputSchema"]["properties"]
                outcomes = out["results"]["items"]["properties"]
                self.assertEqual(outcomes["unchanged_apk_steps"]["items"]["minimum"], 1)
                budget = out["farm"]["properties"]
                for key in ("commit_available_mib", "commit_per_copy_mib", "trimmed"):
                    self.assertEqual(budget[key]["type"], "integer")
                item = out["results"]["items"]["properties"]
                self.assertEqual(item["trimmed_after_boot"]["type"], "boolean")
                self.assertEqual(budget["budget_shared_ram"]["type"], "boolean")
                self.assertEqual(item["shared_allowance_mib"]["type"], "integer")
                self.assertIn("live", tools["list_x86sim"]["inputSchema"]["properties"])
                self.assertIn("include_firmware", tools["list_x86sim"]["inputSchema"]["properties"])
                self.assertIn("firmware", tools["create_x86sim"]["inputSchema"]["properties"])
                clone = tools["clone_x86sim"]
                self.assertEqual(set(clone["inputSchema"]["required"]), {"source", "name"})
                self.assertFalse(clone["annotations"]["destructiveHint"])
                self.assertFalse(clone["annotations"]["idempotentHint"])
                self.assertFalse(clone["annotations"]["readOnlyHint"])
                inventory = tools["list_x86sim"]["outputSchema"]["properties"]
                self.assertEqual(inventory["supports_firmware"]["type"], "boolean")
                self.assertEqual(inventory["supports_clone"]["type"], "boolean")
                row = inventory["firmwares"]["items"]["properties"]
                self.assertEqual(row["download_bytes"]["type"], "integer")
                self.assertNotIn("url", row)
                sessions = tools["sessions"]["outputSchema"]["properties"]["sessions"]
                perf = sessions["items"]["properties"]["performance"]["properties"]
                self.assertEqual(perf["ksm_merge_any_processes"]["type"], "integer")
                self.assertEqual(perf["gpu_buffers"]["enum"], ["shared", "mixed", "copied"])
                self.assertEqual(perf["gpu_shared_by"]["minimum"], 1)

    def test_invalid_call_envelopes_return_protocol_errors_before_dispatch(self):
        agent = Agent("--studio", {})
        self.addCleanup(agent.close)
        agent.studio_url()
        for params in ({"name": "unknown_tool"}, {"name": "sessions", "arguments": []},
                       {"arguments": {}}, {"name": "stop", "arguments": "main"}):
            agent.seq += 1
            agent.send({"id": agent.seq, "method": "tools/call", "params": params})
            reply = json.loads(agent.proc.stdout.readline())
            self.assertEqual(reply["id"], agent.seq)
            self.assertEqual(reply["error"]["code"], -32602)
            self.assertNotIn("result", reply)
        self.assertEqual(agent.tool("sessions")["structuredContent"]["sessions"], [])

    def test_reused_target_cannot_receive_an_old_sessions_action(self):
        with self.server() as (owner, remote, url), contextlib.ExitStack() as stack:
            peer = Agent("--join", {"MOBILE_STUDIO_URL": url})
            stack.callback(peer.close)
            remote.barrier = threading.Barrier(1)
            owner.tool("connect_ios", target="desk", device="phone-a")
            rows = peer.tool("sessions", capabilities=True)
            self.assertEqual(json.loads(rows["content"][0]["text"]), rows["structuredContent"]["sessions"])
            row, = rows["structuredContent"]["sessions"]
            self.assertIn("tap", row["capabilities"]["tools"])
            self.assertNotIn("android_action", row["capabilities"]["tools"])
            old = row["session"]
            self.assertNotIn("isError", owner.tool("stop", target="desk", session=old))
            owner.tool("connect_ios", target="desk", device="phone-b")
            current, = owner.tool("sessions")["structuredContent"]["sessions"]
            self.assertNotIn("capabilities", current)
            self.assertNotEqual(current["session"], old)
            for agent in (owner, peer):
                reply = agent.tool("tap", target="desk", session=old, x=42, y=84)
                self.assertEqual(reply["structuredContent"]["error"]["code"], "SESSION_CHANGED")
                self.assertEqual(reply["structuredContent"]["error"]["effect"], "none")
                bad = agent.tool("tap", target="desk", session=current["session"], x=10)
                self.assertEqual(bad["structuredContent"]["error"]["code"], "INVALID_ARGUMENT")
                rejected = agent.tool("run_matrix", targets=["desk"], preflight=True, steps=[
                    {"name":"tap", "arguments":{"x":4,"y":12}},
                    {"name":"tap", "arguments":{"x":4}},
                ])
                self.assertTrue(rejected["isError"])
            self.assertEqual(remote.taps, [])
            remote.drop_tap = True
            dropped = peer.tool("tap", target="desk", session=current["session"], x=42, y=84)
            self.assertTrue(dropped["isError"])
            self.assertEqual(dropped["structuredContent"]["error"]["effect"], "unknown")
            self.assertFalse(dropped["structuredContent"]["error"]["retryable"])
            self.assertEqual(remote.taps, [("/session/phone-b/execute/sync", {"x":21, "y":42})])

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
                    self.assertEqual(client.proc.returncode, 0, redact(stderr))
                    if not join:
                        # Nothing on stderr holds the token, and the owner
                        # removes its link file when it exits.
                        self.assertFalse(url.split("/#")[1] in stderr.lower(),
                                         "stderr holds the session token")
                        self.assertFalse(owner.link_file.exists())
                    replies = [json.loads(line) for line in stdout.splitlines()]
                    self.assertCountEqual([r["id"] for r in replies], [r["id"] for r in requests])
                    for r in replies:
                        self.assertNotIn("isError", r["result"], redact(r))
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
