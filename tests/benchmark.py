"""Measure pipelined tools/call requests on ONE stdio MCP connection.

Run against each release binary on the same host, with identical options.
By default the backend is a loopback Appium fixture. Its delay models I/O,
not iPhone performance. --avd starts disposable, headless read-only instances
of an existing AVD. Use a test AVD. Only supply --apk/--package to install
and launch an app you trust. To measure already running test devices, give
one --serial per device. Capturing a screenshot can resume a paused guest.
The process statistics exclude devices started outside this benchmark.

Each round submits one call per target together, then waits for all IDs.
Auto-pause is disabled during the benchmark. Latencies run from batch
submission to receipt of the individual JSON line, before client decoding.
Setup, warm-up rounds and shutdown are excluded from throughput and latency.
Linux CPU and memory cover the runner and its visible descendants, excluding
the Python client, mock and external services. Memory is an end snapshot,
not a peak. RSS can double count shared pages. Prefer PSS where available.
"""
import argparse
import contextlib
import json
import math
import os
import queue
import signal
import socketserver
import subprocess
import threading
import time
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path


class Appium(BaseHTTPRequestHandler):
    protocol_version = "HTTP/1.1"
    disable_nagle_algorithm = True

    def log_message(self, *_):
        pass

    def reply(self, value):
        data = json.dumps({"value": value}).encode()
        self.send_response(200)
        self.send_header("Content-Type", "application/json")
        self.send_header("Content-Length", str(len(data)))
        self.end_headers()
        self.wfile.write(data)

    def do_POST(self):
        body = json.loads(self.rfile.read(int(self.headers["Content-Length"])))
        if self.path == "/session":
            device = body["capabilities"]["alwaysMatch"]["appium:deviceName"]
            return self.reply({"sessionId": device, "capabilities": {}})
        if body["script"] == "mobile: deviceScreenInfo":
            return self.reply({"scale": 1})
        server = self.server
        point = body["args"][0]
        # Encoding both target and round in the tap detects swaps and retries.
        key = f"phone-{int(point['x'])}"
        with server.lock:
            if (body["script"] != "mobile: tap" or self.path != f"/session/{key}/execute/sync"
                    or point["y"] != server.next_round.get(key)):
                return self.send_error(400, "Misrouted or out-of-order tap")
            server.next_round[key] += 1
            server.inflight += 1
            server.peak = max(server.peak, server.inflight)
        time.sleep(server.delay)
        with server.lock:
            server.inflight -= 1
        self.reply(None)

    def do_DELETE(self):
        self.reply(None)


class LoopbackServer(ThreadingHTTPServer):
    request_queue_size = 16

    def server_bind(self):
        socketserver.TCPServer.server_bind(self)
        self.server_name, self.server_port = self.server_address


@contextlib.contextmanager
def mock_backend(targets, delay_ms):
    with LoopbackServer(("127.0.0.1", 0), Appium) as server:
        server.delay = delay_ms / 1000
        server.next_round = dict.fromkeys(targets, 0)
        server.lock = threading.Lock()
        server.peak = server.inflight = 0
        threading.Thread(target=server.serve_forever, daemon=True).start()
        try:
            yield server
        finally:
            server.shutdown()


def resources(root):
    """Sample Linux /proc outside the timed loop. Include reaped child CPU."""
    processes = {}
    for stat in Path("/proc").glob("[0-9]*/stat"):
        try:
            fields = stat.read_bytes().rsplit(b") ", 1)[1].split()
            processes[int(stat.parent.name)] = fields
        except (OSError, IndexError):
            continue
    if root not in processes:
        return {}
    pids = [root]
    for parent in pids:
        pids.extend(pid for pid, row in processes.items() if int(row[1]) == parent)
    cpu = sum(sum(map(int, processes[pid][11:15])) for pid in pids)
    pages = sum(int(processes[pid][21]) for pid in pids)
    result = {"processes": len(pids), "cpu_seconds": cpu / os.sysconf("SC_CLK_TCK"),
              "rss_mib": round(pages * os.sysconf("SC_PAGE_SIZE") / 2**20, 2)}
    try:
        pss = 0
        for pid in pids:
            lines = Path(f"/proc/{pid}/smaps_rollup").read_text().splitlines()
            pss += int(next(line for line in lines if line.startswith("Pss:")).split()[1])
        result["pss_mib"] = round(pss / 1024, 2)
    except (OSError, StopIteration):
        pass
    return result


class Agent:
    def __init__(self, process, targets):
        self.proc = process
        self.targets = targets
        self.seq = 0
        self.replies = queue.Queue()
        threading.Thread(target=self.read, daemon=True).start()

    def read(self):
        for line in self.proc.stdout:
            self.replies.put((time.perf_counter(), line))
        self.replies.put((None, None))

    def initialize(self, timeout):
        params = {"protocolVersion": "2025-06-18", "capabilities": {},
                  "clientInfo": {"name": "benchmark", "version": "1"}}
        hello = {"jsonrpc": "2.0", "id": 0, "method": "initialize", "params": params}
        self.proc.stdin.write((json.dumps(hello) + "\n").encode())
        self.proc.stdin.flush()
        try:
            _, line = self.replies.get(timeout=timeout)
        except queue.Empty:
            raise TimeoutError("MCP initialize timed out") from None
        if not line or "result" not in json.loads(line):
            raise RuntimeError("MCP initialization failed")
        self.proc.stdin.write(b'{"jsonrpc":"2.0","method":"notifications/initialized"}\n')
        self.proc.stdin.flush()

    def batch(self, name, arguments, timeout):
        pending, lines = {}, []
        for i, target in enumerate(self.targets):
            self.seq += 1
            pending[self.seq] = target
            params = {"name": name, "arguments": {"target": target, **arguments(i)}}
            lines.append(json.dumps({"jsonrpc": "2.0", "id": self.seq,
                                     "method": "tools/call", "params": params}) + "\n")
        start = time.perf_counter()
        self.proc.stdin.write("".join(lines).encode())
        self.proc.stdin.flush()
        latency, serials = [], set()
        while pending:
            try:
                received, line = self.replies.get(timeout=max(0, start + timeout - time.perf_counter()))
            except queue.Empty:
                raise TimeoutError(f"{name} timed out on {list(pending.values())}") from None
            if line is None:
                raise RuntimeError(f"MCP exited during {name}")
            message = json.loads(line)
            target = pending.pop(message["id"])
            result = message.get("result", {})
            if "error" in message or result.get("isError"):
                raise RuntimeError(f"{name} on {target}: {message}")
            item = result["content"][0]
            if name == "start_android":
                serials.add(json.loads(item["text"])["serial"])
            if name == "screenshot" and not item["data"].startswith("iVBORw0KGgo"):
                raise RuntimeError(f"Invalid PNG from {target}")
            latency.append((received - start) * 1000)
        if name == "start_android" and len(serials) != len(self.targets):
            raise RuntimeError("Two targets share an Android serial")
        return latency


def measure(agent, args, mock):
    agent.initialize(args.timeout)
    start = time.monotonic()
    if args.serial:
        agent.batch("attach_android", lambda i: {"serial": args.serial[i]}, args.timeout)
    elif args.avd:
        agent.batch("start_android", lambda _: {"avd": args.avd, "read_only": True},
                    args.boot_timeout)
    else:
        agent.batch("connect_ios", lambda i: {"device": agent.targets[i]}, args.timeout)
    setup = time.monotonic() - start
    if args.apk:
        agent.batch("install", lambda _: {"path": str(args.apk.resolve())}, args.timeout)
    if args.package:
        agent.batch("launch", lambda _: {"id": args.package}, args.timeout)
    tool = "tap" if mock else args.android_tool

    def run(index):
        return agent.batch(tool, lambda i: {"x": i, "y": index} if mock else {}, args.timeout)

    for i in range(args.warmup):
        run(i)
    if mock:
        mock.peak = 0
    before = resources(agent.proc.pid)
    latencies, batches = [], []
    start = time.monotonic()
    for index in range(args.warmup, args.rounds + args.warmup):
        batch = run(index)
        batches.append(max(batch))
        latencies.extend(batch)
    elapsed = time.monotonic() - start
    after = resources(agent.proc.pid)
    agent.batch("stop", lambda _: {}, args.timeout)
    def percentiles(samples):
        samples.sort()
        return {f"p{p}": round(samples[math.ceil(len(samples) * p / 100) - 1], 2)
                for p in (50, 95, 99)}

    calls = len(latencies)
    report = {"backend": "mock-appium" if mock else "android", "tool": tool,
              "targets": args.targets, "rounds": args.rounds, "calls": calls,
              "setup_s": round(setup, 3), "elapsed_s": round(elapsed, 4),
              "calls_per_s": round(calls / elapsed, 2),
              "warmup": args.warmup, "latency_ms": percentiles(latencies),
              "batch_latency_ms": percentiles(batches)}
    if mock:
        if set(mock.next_round.values()) != {args.rounds + args.warmup}:
            raise RuntimeError("Unexpected number of taps per target")
        report.update(delay_ms=args.delay_ms, peak_concurrent_taps=mock.peak)
    if before and after:
        after["cpu_seconds"] = round(after["cpu_seconds"] - before["cpu_seconds"], 3)
        report["process_tree"] = after
    return report


def main():
    parser = argparse.ArgumentParser(description=__doc__,
                                     formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("binary", type=Path)
    parser.add_argument("--targets", type=int, default=4, choices=range(1, 9))
    parser.add_argument("--rounds", type=int, default=20)
    parser.add_argument("--warmup", type=int, default=1, help="untimed rounds before measuring")
    parser.add_argument("--delay-ms", type=int, default=25, help="per synthetic Appium tap")
    android = parser.add_mutually_exclusive_group()
    android.add_argument("--avd", help="boot this Android AVD instead of using the Appium fixture")
    android.add_argument("--serial", action="append", help="existing test device, repeat for each target")
    parser.add_argument("--apk", type=Path, help="optional APK to install before measurement")
    parser.add_argument("--package", help="Android package to launch before measurement")
    parser.add_argument("--android-tool", choices=["screenshot", "source"], default="screenshot")
    parser.add_argument("--timeout", type=int, default=180, help="seconds per batch")
    parser.add_argument("--boot-timeout", type=int, default=600, help="seconds for the AVD batch")
    args = parser.parse_args()
    if not 1 <= args.rounds or args.warmup < 0 or args.rounds + args.warmup > 65536 or not 0 <= args.delay_ms <= 60000:
        parser.error("Use 1..65536 total rounds including warmup and 0..60000 ms delay")
    if args.serial:
        if len(set(args.serial)) != len(args.serial) or len(args.serial) > 8:
            parser.error("Use at most 8 distinct serials")
        args.targets = len(args.serial)
    if min(args.timeout, args.boot_timeout) <= 0:
        parser.error("Timeouts must be positive")
    if (args.apk or args.package) and not args.avd:
        parser.error("--apk and --package require --avd")
    if args.apk and not args.apk.is_file():
        parser.error("APK file does not exist")
    targets = [f"phone-{i}" for i in range(args.targets)]
    backend = contextlib.nullcontext() if args.avd or args.serial else mock_backend(targets, args.delay_ms)
    with backend as mock:
        env = dict(os.environ, MOBILE_IDLE_PAUSE_SECS="0")
        if mock:
            env["MOBILE_APPIUM_URL"] = f"http://127.0.0.1:{mock.server_port}"
        with subprocess.Popen([str(args.binary.resolve()), "mcp"], env=env,
                              start_new_session=os.name == "posix",
                              stdin=subprocess.PIPE, stdout=subprocess.PIPE) as process:
            try:
                report = measure(Agent(process, targets), args, mock)
            finally:
                # EOF lets the fleet close owned devices, even on a failed round.
                with contextlib.suppress(BrokenPipeError):
                    process.stdin.close()
                for grace, force in ((30, False), (10, True)):
                    try:
                        process.wait(timeout=grace)
                        break
                    except subprocess.TimeoutExpired:
                        if os.name == "posix":
                            with contextlib.suppress(ProcessLookupError):
                                os.killpg(process.pid, signal.SIGKILL if force else signal.SIGTERM)
                        elif force:
                            process.kill()
                        else:
                            process.terminate()
                process.wait()
            if process.returncode:
                raise RuntimeError(f"MCP exited with {process.returncode}")
    print(json.dumps(report, indent=2))


if __name__ == "__main__":
    try:
        main()
    except (OSError, RuntimeError) as error:
        raise SystemExit(f"Benchmark failed: {error}") from None
