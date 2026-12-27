"""MCP tests with a simulated local Appium child. No SDK, Xcode or phone needed.

Run python3 tests/appium.py PATH_TO_BINARY.
"""
import json
import os
from pathlib import Path
import socket
import socketserver
import subprocess
import sys
import tempfile
import threading
import unittest
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer


ELEMENT = {"element-6066-11e4-a52e-4f735466cecf": "field_1"}
XML = '<App>' + '<Button name="other" visible="true"/>' * 1000 + (
    '<Text label="Ready" visible="true"/><Text label="100%"/><Text label="Hidden" visible="false"/></App>')
LOG = threading.Lock()


def record(**entry):
    with LOG, open("calls.jsonl", "a", encoding="utf-8") as log:
        print(json.dumps(entry), file=log)


class Fixture(BaseHTTPRequestHandler):
    protocol_version = "HTTP/1.1"
    disable_nagle_algorithm = True

    def log_message(self, *_):
        pass

    def reply(self, value, status=200):
        data = json.dumps({"value": value}).encode()
        record(route=self.route, body=self.body, size=len(data), client=self.client_address[1])
        self.send_response(status)
        self.send_header("Content-Type", "application/json")
        self.send_header("Content-Length", str(len(data)))
        self.end_headers()
        self.wfile.write(data)

    def dispatch(self):
        assert self.path.startswith(self.server.prefix + "/")
        self.route = route = self.path[len(self.server.prefix):]
        self.body = None
        if self.command == "POST":
            self.body = json.loads(self.rfile.read(int(self.headers["Content-Length"])))
        if route == "/status":
            return self.reply({"ready": True})
        if route == "/session":
            device = self.body["capabilities"]["alwaysMatch"]["appium:deviceName"]
            if self.server.barrier:
                self.server.barrier.wait(timeout=8)
            caps = {} if device == "legacy" else {"pixelRatio": 3}
            return self.reply({"sessionId": device, "capabilities": caps})
        if route.endswith("/se/log"):
            assert self.body == {"type": "syslog"}
            return self.reply([{"message":"first"}, {"message":"last"}])
        if self.command == "DELETE":
            return self.reply(None)
        if route.endswith("/execute/sync"):
            if "/registration/" in route and self.body["script"] == "mobile: launchApp":
                bundle = self.body["args"][0]["bundleId"]
                if bundle == "app.ready":
                    self.server.attempts = getattr(self.server, "attempts", 0) + 1
                    if self.server.attempts == 6:
                        return self.reply(None)
                if bundle == "app.wrong":
                    bundle = "app.other"
                message = (
                    'Error Domain=FBSOpenApplicationServiceErrorDomain Code=1 '
                    'UserInfo={BSErrorCodeDescription=RequestDenied, NSUnderlyingError=0x123 '
                    '{Error Domain=FBSOpenApplicationErrorDomain Code=4 '
                    f'"Application "{bundle}" is unknown to FrontBoard." '
                    'UserInfo={BSErrorCodeDescription=NotFound}}}'
                )
                if bundle == "app.ambiguous":
                    message = "App launch timed out"
                return self.reply({"error": "invalid argument", "message": message},
                                  500 if bundle == "app.server" else 400)
            return self.reply({"scale": 2} if self.body["script"] == "mobile: deviceScreenInfo" else None)
        if route.endswith("/elements"):
            if "/legacy/" in route:
                return self.reply({"error": "invalid selector", "message": "unsupported"}, 400)
            if "/lost/" in route:
                return self.reply({"error": "invalid session id", "message": "session lost"}, 404)
            return self.reply([] if "Hidden" in self.body["value"] else [ELEMENT])
        if route.endswith("/source"):
            return self.reply(XML)
        if route.endswith("/element/active"):
            return self.reply({"ELEMENT": "../bad"} if "/bad/" in route else ELEMENT)
        if route.endswith("/element/field_1/value"):
            return self.reply(None)
        self.send_error(404)

    do_GET = do_POST = do_DELETE = dispatch


class LoopbackHTTPServer(ThreadingHTTPServer):
    def server_bind(self):
        # HTTPServer normally calls getfqdn, which may block on a CI host's DNS.
        socketserver.TCPServer.server_bind(self)
        self.server_name, self.server_port = self.server_address


def serve():
    args = dict(zip(sys.argv[1::2], sys.argv[2::2]))
    assert args["--address"] == "127.0.0.1" and args["--use-drivers"] == "xcuitest"
    assert args["--base-path"].startswith("/mr-")
    if os.environ.get("MOBILE_WDA_INSTALL") == "1":
        assert int(args["--keep-alive-timeout"]) > 900
    with LoopbackHTTPServer(("127.0.0.1", int(args["--port"])), Fixture) as server:
        record(route="server", port=server.server_port)
        server.prefix = args["--base-path"]
        server.barrier = threading.Barrier(2) if os.environ["TEST_PARALLEL"] == "1" else None
        server.serve_forever()


def run_calls(*steps, parallel=False, predicates=True, headless=False, install_wda=False, prebuilt=False,
              installed_udid="", simctl=False):
    frames = [{"jsonrpc": "2.0", "id": index, "method": "tools/call",
               "params": {"name": name, "arguments": args}}
              for index, (name, args) in enumerate(steps)]
    with tempfile.TemporaryDirectory() as folder:
        # Python runs this file as "python server --address ...". No shim
        # process or shell is needed, even on Windows.
        root = Path(folder)
        (root / "server").write_bytes(Path(__file__).read_bytes())
        (root / "counter.app").mkdir()
        env = dict(os.environ, MOBILE_RUNNER_HOME=folder, MOBILE_APPIUM_BIN=sys.executable,
                   MOBILE_IOS_HEADLESS=str(int(headless)),
                   MOBILE_APPIUM_URL="http://127.0.0.1:1", MOBILE_MCP_WORKERS="2" if parallel else "1",
                   MOBILE_APPIUM_PREDICATES=str(int(predicates)), TEST_PARALLEL=str(int(parallel)))
        log = root / "calls.jsonl"
        env["MOBILE_IOS_SIMCTL_LAUNCH"] = str(int(simctl))
        if simctl:
            tool = root / "xcrun"
            tool.write_text("""#!/usr/bin/env python3
import json, sys
with open("calls.jsonl", "a") as out:
    print(json.dumps({"route":"simctl","args":sys.argv[1:]}), file=out)
sys.exit(1 if sys.argv[-1] == "test.fail" else 0)
""")
            tool.chmod(0o700)
            env["PATH"] = str(root) + os.pathsep + env["PATH"]
        for key in ("MOBILE_WDA_PREBUILT", "MOBILE_WDA_INSTALL", "MOBILE_WDA_INSTALLED_UDID"):
            env.pop(key, None)
        if install_wda or prebuilt:
            (root / "Build/Products/Debug-iphonesimulator/WebDriverAgentRunner-Runner.app").mkdir(parents=True)
            env.update(MOBILE_WDA_PREBUILT=str(root), MOBILE_WDA_INSTALL=str(int(install_wda)),
                       MOBILE_WDA_INSTALLED_UDID=installed_udid)
        try:
            proc = subprocess.run([BINARY, "mcp"], env=env, cwd=folder, capture_output=True,
                                  input=b"".join(json.dumps(f).encode()+b"\n" for f in frames), timeout=40)
        except subprocess.TimeoutExpired as e:
            routes = [json.loads(line)["route"] for line in log.read_text().splitlines()] if log.exists() else []
            raise AssertionError(f"Local fixture stalled after {routes!r}: {e.stdout!r} {e.stderr!r}") from e
        assert proc.returncode == 0, proc.stderr
        replies = {item["id"]: item["result"] for item in map(json.loads, proc.stdout.splitlines())}
        events = [json.loads(s) for s in log.read_text().splitlines()] if log.exists() else []
        return [replies[i] for i in range(len(steps))], events


class AppiumTests(unittest.TestCase):
    def test_simulator_waits_for_startup_before_sending_more_calls(self):
        from ios_simulator import run_mcp

        with tempfile.TemporaryDirectory() as folder:
            previous = os.getcwd()
            try:
                os.chdir(folder)
                Path("mcp").write_text("""
import json, sys
for line in sys.stdin:
    call = json.loads(line)
    name = call["params"]["name"]
    with open("sent", "a") as log:
        print(name, file=log)
    if name == "screenshot":
        result = {"content": [{"data": "A" * 1000000}]}
    else:
        result = {"isError": True, "content": [{"text": "startup failed"}]}
    print(json.dumps({"id": call["id"], "result": result}), flush=True)
""")
                for first, second in (("start_ios", "start_android"), ("start_android", "start_ios")):
                    with self.subTest(first=first):
                        Path("sent").write_text("")
                        with self.assertRaisesRegex(RuntimeError, first + " failed: .*startup failed"):
                            run_mcp(sys.executable, os.environ, [(first, {}), (second, {})])
                        self.assertEqual(Path("sent").read_text().splitlines(), [first])
                replies = run_mcp(sys.executable, os.environ, [("screenshot", {})] * 2)
                self.assertEqual([len(replies[i]["data"]) for i in range(2)], [1000000] * 2)
            finally:
                os.chdir(previous)

    @unittest.skipIf(os.name == "nt", "uses executable xcrun fixture")
    def test_simctl_launch_targets_one_simulator_without_retry(self):
        udid = "12345678-2222-3333-4444-ABCDEF012345"
        replies, events = run_calls(
            ("start_ios", {"device": "sim"}),
            ("start_ios", {"device": "sim", "udid": udid}),
            ("install", {"path": "counter.app"}),
            ("launch", {"id": "--wait-for-debugger"}),
            ("launch", {"id": "test.ok"}),
            ("launch", {"id": "test.fail"}),
            ("stop", {}), simctl=True)
        self.assertEqual([bool(r.get("isError")) for r in replies],
                         [True, False, False, True, False, True, False], replies)
        self.assertEqual([e["args"] for e in events if e["route"] == "simctl"],
                         [["simctl", "launch", udid, bundle] for bundle in ("test.ok", "test.fail")])
        self.assertFalse(any("mobile: launchApp" in str(e) for e in events))

    def test_constrained_pair_staggers_startup_but_checks_both_devices_together(self):
        from ios_simulator import counter_steps
        prepared = counter_steps("counter.app", "counter.apk", "sim", True, True)
        self.assertEqual([(name, args.get("target")) for name, args in prepared[:5]], [
            ("start_ios", "ios"), ("install", "ios"), ("launch", "ios"),
            ("start_android", "android"), ("launch", "android")])
        self.assertTrue(prepared[3][1]["read_only"])
        self.assertEqual(prepared[2][1]["id"], prepared[4][1]["id"])
        name, matrix = prepared[5]
        self.assertEqual(name, "run_matrix")
        self.assertEqual(matrix["targets"], ["android", "ios"])
        self.assertEqual([s["name"] for s in matrix["steps"]],
                         ["wait_ready", "wait_for", "tap_element", "wait_for"])
        self.assertTrue(all("only" not in s for s in matrix["steps"]))
        self.assertEqual([s["arguments"]["label"] for s in matrix["steps"][1:]],
                         ["Count 0", "Count 0", "Count 1"])
        for first in (False, True):
            ordinary = dict(counter_steps("counter.app", "counter.apk", "sim", first))
            names = [s["name"] for s in ordinary["run_matrix"]["steps"]]
            self.assertEqual(names.count("install"), 2)
            self.assertEqual(names.count("launch"), 1)

    def test_syslog_requested_once_on_demand(self):
        replies, events = run_calls(("start_ios", {"device": "sim"}), ("device_logs", {"lines":1}),
                                    ("stop", {}))
        self.assertEqual(json.loads(replies[1]["content"][0]["text"]), {"engine":"Appium", "log":"last"})
        self.assertEqual(sum(event["route"].endswith("/se/log") for event in events), 1)

    def test_only_retry_explicit_frontboard_refusal_after_simulator_install(self):
        install = ("install", {"path": "counter.app"})
        launch = lambda name: ("launch", {"id": "app." + name})
        replies, events = run_calls(
            ("start_ios", {"device": "registration"}), launch("before"),
            install, launch("ready"), launch("later"),
            install, launch("ambiguous"), install, launch("wrong"),
            install, launch("server"), install, launch("missing"), ("stop", {}))
        self.assertEqual([i for i, r in enumerate(replies) if r.get("isError")],
                         [1, 4, 6, 8, 10, 12], replies)
        calls = [e["body"] for e in events if e["route"].endswith("/execute/sync")]
        self.assertEqual(sum(c["script"] == "mobile: installApp" for c in calls), 5)
        self.assertEqual([c["args"][0]["bundleId"] for c in calls if c["script"] == "mobile: launchApp"],
                         ["app.before"] + ["app.ready"] * 6 + ["app.later", "app.ambiguous",
                          "app.wrong", "app.server"] + ["app.missing"] * 8)
        self.assertIn("is unknown to FrontBoard", replies[12]["content"][0]["text"])

    def test_two_simulators_share_one_local_server(self):
        replies, events = run_calls(
            ("start_ios", {"target": "one", "device": "sim1"}),
            ("start_ios", {"target": "two", "device": "sim2"}), parallel=True)
        self.assertTrue(all(not r.get("isError") for r in replies), replies)
        servers = [e for e in events if e["route"] == "server"]
        self.assertEqual(len(servers), 1)
        port = servers[0]["port"]
        caps = [e["body"]["capabilities"]["alwaysMatch"] for e in events if e["route"] == "/session"]
        self.assertEqual(len({c["appium:derivedDataPath"] for c in caps}), 2)
        self.assertEqual(len({port} | {c[key] for c in caps for key in
                                      ("appium:wdaLocalPort", "appium:mjpegServerPort")}), 5)
        self.assertTrue(all(c["appium:wdaBindingIP"] == "127.0.0.1" for c in caps))
        self.assertTrue(all("appium:isHeadless" not in c for c in caps))
        self.assertCountEqual([e["route"] for e in events], [
            "server", "/status", "/session", "/session", "/session/sim1", "/session/sim2"])
        with socket.socket() as sock:
            sock.settimeout(1)
            self.assertNotEqual(sock.connect_ex(("127.0.0.1", port)), 0)

    def test_headless_requires_explicit_opt_in(self):
        replies, events = run_calls(("start_ios", {"device": "sim"}), ("stop", {}), headless=True)
        self.assertFalse(any(r.get("isError") for r in replies))
        caps, = [e["body"]["capabilities"]["alwaysMatch"] for e in events if e["route"] == "/session"]
        self.assertIs(caps["appium:isHeadless"], True)
        self.assertEqual(caps["appium:simulatorStartupTimeout"], 240000)

    def test_prebuilt_wda_has_a_single_extended_launch_only_in_headless_mode(self):
        for headless in (True, False):
            with self.subTest(headless=headless):
                replies, events = run_calls(("start_ios", {"device": "sim"}), ("stop", {}),
                                            headless=headless, prebuilt=True)
                self.assertFalse(any(r.get("isError") for r in replies), replies)
                caps, = [e["body"]["capabilities"]["alwaysMatch"] for e in events if e["route"] == "/session"]
                self.assertIs(caps["appium:usePrebuiltWDA"], True)
                self.assertNotIn("appium:usePreinstalledWDA", caps)
                self.assertEqual(caps["appium:wdaLaunchTimeout"], 480000 if headless else 120000)
                if headless:
                    self.assertEqual(caps["appium:wdaStartupRetries"], 1)
                    self.assertIs(caps["appium:skipLogCapture"], True)
                else:
                    self.assertNotIn("appium:wdaStartupRetries", caps)
                    self.assertNotIn("appium:skipLogCapture", caps)

    def test_install_wda_skips_xcodebuild(self):
        replies, events = run_calls(("start_ios", {"device": "sim"}), ("stop", {}), install_wda=True)
        self.assertFalse(any(r.get("isError") for r in replies))
        caps, = [e["body"]["capabilities"]["alwaysMatch"] for e in events if e["route"] == "/session"]
        self.assertIs(caps["appium:usePreinstalledWDA"], True)
        self.assertNotIn("appium:usePrebuiltWDA", caps)
        self.assertEqual(Path(caps["appium:prebuiltWDAPath"]).name, "WebDriverAgentRunner-Runner.app")

    def test_skip_wda_install_only_on_explicitly_prepared_simulator(self):
        prepared = "12345678-2222-3333-4444-ABCDEF012345"
        other = "12345678-2222-3333-4444-ABCDEF012346"
        replies, events = run_calls(
            ("start_ios", {"device": "sim", "udid": prepared}), ("stop", {}),
            ("start_ios", {"device": "sim", "udid": other}), ("stop", {}),
            install_wda=True, installed_udid=prepared)
        self.assertFalse(any(r.get("isError") for r in replies), replies)
        first, second = [e["body"]["capabilities"]["alwaysMatch"] for e in events if e["route"] == "/session"]
        self.assertIs(first["appium:usePreinstalledWDA"], True)
        self.assertNotIn("appium:prebuiltWDAPath", first)
        self.assertIn("appium:prebuiltWDAPath", second)

    def test_reject_duplicate_and_release_for_reuse(self):
        sim = "12345678-2222-3333-4444-ABCDEF012345"
        start = ("start_ios", {"device": "phone", "udid": sim})
        replies, events = run_calls(start, ("start_ios", {"target": "same", "device": "other",
                                                          "udid": sim.lower()}), ("stop", {}), start)
        self.assertEqual([bool(r.get("isError")) for r in replies], [False, True, False, False])
        paths = [e["body"]["capabilities"]["alwaysMatch"]["appium:derivedDataPath"]
                 for e in events if e["route"] == "/session"]
        self.assertEqual(len(paths), 2)
        self.assertEqual(paths[0], paths[1])

    def test_invalid_identifier_and_port(self):
        replies, events = run_calls(
            ("start_ios", {"device": "phone", "udid": "auto"}),
            ("start_ios", {"device": "phone", "wda_local_port": 9000, "mjpeg_server_port": 9000}))
        self.assertTrue(all(r["isError"] for r in replies))
        self.assertFalse(events)

    def test_wait_payload_and_unicode_text(self):
        wait = ("wait_for", {"label": "Ready", "timeout_ms": 0})
        sizes = {}
        for enabled in (False, True):
            replies, events = run_calls(
                ("start_ios", {"device": "sim"}), wait,
                ("wait_for", {"label": "Hidden", "timeout_ms": 0}),
                ("type_text", {"text": "It's %s ☃"}), ("tap", {"x": 90, "y": 120}),
                predicates=enabled)
            self.assertEqual([bool(r.get("isError")) for r in replies], [False, False, True, False, False])
            self.assertEqual(len({e["client"] for e in events if e["route"].startswith("/session")}), 1)
            first = events[3]
            self.assertEqual(first["route"], "/session/sim/" + ("elements" if enabled else "source"))
            if enabled:
                self.assertEqual(first["body"]["using"], "-ios predicate string")
                self.assertIn("visible == 1", first["body"]["value"])
            sizes[enabled] = first["size"]
            self.assertEqual(events[6]["body"], {"text": "It's %s ☃"})
            self.assertEqual(events[7]["body"]["args"], [{"x": 30, "y": 40}])
        self.assertLess(sizes[True] * 100, sizes[False])
        print(f"Simulated wait, HTTP response body bytes: XML {sizes[False]}, predicate {sizes[True]}")

    def test_unsupported_predicate_falls_back_once(self):
        wait = ("wait_for", {"label": "Ready", "timeout_ms": 0})
        replies, events = run_calls(("start_ios", {"device": "legacy"}), wait, wait)
        self.assertTrue(all(not r.get("isError") for r in replies), replies)
        self.assertEqual([e["route"].split("/")[-1] for e in events[3:-1]],
                         ["sync", "elements", "source", "source"])

    def test_only_ambiguous_label_uses_xml_and_errors_are_preserved(self):
        replies, events = run_calls(("start_ios", {"device": "lost"}),
                                   ("wait_for", {"label": "100%"}),
                                   ("wait_for", {"label": "Ready"}),
                                   ("stop", {}), ("start_ios", {"device": "bad"}),
                                   ("type_text", {"text": "hello"}))
        self.assertEqual([bool(r.get("isError")) for r in replies], [False, False, True, False, False, True])
        self.assertIn("session lost", replies[2]["content"][0]["text"])
        self.assertEqual(sum(e["route"].endswith("/source") for e in events), 1)
        self.assertFalse(any(e["route"].endswith("/value") for e in events))


if __name__ == "__main__":
    if Path(sys.argv[0]).name == "server":
        serve()
    else:
        BINARY = str(Path(sys.argv.pop(1)).resolve())
        unittest.main()
