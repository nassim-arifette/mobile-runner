"""Optional QMP integration test: python3 tests/qmp.py target/release/mobile-runner

Requires qemu-system-x86_64 on PATH (override via QEMU_BINARY). If QEMU_ROOT
is set, use its share/seabios and share/qemu firmware directories. Runs three
diskless x86 PCs under TCG without guest networking. This exercises the real
QMP transport, gestures and frame path, without requiring iOS or vphoned.
"""
import argparse
import base64
import contextlib
import http.client
import json
import os
import socket
import statistics
import struct
import subprocess
import tempfile
import threading
import time
from concurrent.futures import ThreadPoolExecutor
from pathlib import Path

from studio_link import redact, studio_link


@contextlib.contextmanager
def guest():
    with socket.socket() as sock:
        sock.bind(("127.0.0.1", 0))
        address = sock.getsockname()
    endpoint = f"tcp:127.0.0.1:{address[1]}"
    command = [os.getenv("QEMU_BINARY", "qemu-system-x86_64")]
    if root := os.getenv("QEMU_ROOT"):
        command += ["-L", str(Path(root, "share", "seabios")), "-L", str(Path(root, "share", "qemu"))]
    command += ["-machine", "pc,accel=tcg", "-m", "64", "-display", "none", "-nic", "none",
                "-serial", "none", "-monitor", "none", "-usb", "-device", "usb-tablet",
                "-qmp", endpoint + ",server=on,wait=off"]
    with subprocess.Popen(command, stdin=subprocess.DEVNULL, stdout=subprocess.DEVNULL) as proc:
        try:
            deadline = time.monotonic() + 10
            while proc.poll() is None:
                try:
                    with socket.create_connection(address, timeout=1) as conn, conn.makefile() as stream:
                        if "QMP" not in json.loads(stream.readline()):
                            raise RuntimeError("Missing QMP greeting")
                    break
                except OSError:
                    if time.monotonic() >= deadline:
                        raise TimeoutError("QEMU startup timed out")
                    time.sleep(0.05)
            else:
                raise RuntimeError(f"QEMU failed to start, exit status {proc.returncode}")
            yield endpoint
            if proc.poll() is not None:
                raise RuntimeError("QEMU exited during the test")
        finally:
            proc.terminate()
            try:
                proc.wait(timeout=5)
            except subprocess.TimeoutExpired:
                proc.kill()


class Studio:
    def __init__(self, process):
        self.proc = process
        self.seq = 0
        # Studio keeps its session token out of a piped stderr. The line names
        # the address, then the private file that holds the link, last.
        url, _ = studio_link(process.stderr.readline().decode("utf-8"))
        host, self.token = url.split("/#")
        self.port = int(host.rsplit(":", 1)[1])
        self.send({"id": 0, "method": "initialize", "params": {"protocolVersion": "2025-06-18"}})
        if "result" not in json.loads(process.stdout.readline()):
            raise RuntimeError("MCP initialization failed")
        self.send({"method": "notifications/initialized"})

    def send(self, message):
        self.proc.stdin.write((json.dumps({"jsonrpc": "2.0", **message}) + "\n").encode())
        self.proc.stdin.flush()

    def batch(self, name, targets, **args):
        # Pipeline all targets and match replies by id, in any completion order.
        pending = {}
        for key, endpoint in targets.items():
            self.seq += 1
            pending[self.seq] = key
            arguments = {"target": key, **args}
            if name == "attach_vphone":
                arguments["endpoint"] = endpoint
            self.send({"id": self.seq, "method": "tools/call",
                       "params": {"name": name, "arguments": arguments}})
        results = {}
        for _ in targets:
            response = json.loads(self.proc.stdout.readline())
            if "error" in response or response["result"].get("isError"):
                raise RuntimeError(f"{name} failed: {redact(response)}")
            results[pending.pop(response["id"])] = response["result"]["content"][0]
        return results

    def screenshot_sizes(self, targets):
        images = self.batch("screenshot", targets)
        return {key: size(base64.b64decode(item["data"], validate=True))
                for key, item in images.items()}

    def preview(self, key, width=None):
        data = json.dumps({"target": key, "max_width": width})
        start = time.perf_counter()
        with contextlib.closing(http.client.HTTPConnection("127.0.0.1", self.port, timeout=10)) as conn:
            conn.request("POST", "/preview", data, {"X-Mobile-Token": self.token})
            response = conn.getresponse()
            frame = response.read()
        elapsed = (time.perf_counter() - start) * 1000
        if response.status == 204:
            return None
        if response.status != 200 or response.getheader("Content-Type") != "image/png":
            raise RuntimeError(f"Invalid preview response {response.status}")
        w, h = self.native[key]
        if width:
            original = response.getheader("X-Mobile-Width"), response.getheader("X-Mobile-Height")
            if original != (str(w), str(h)):
                raise RuntimeError("Incorrect native coordinate space for downscaled preview")
            w, h = width, (h * width + w // 2) // w
        if size(frame) != (w, h):
            raise RuntimeError("Incorrect preview dimensions")
        return elapsed, len(frame)


def size(png):
    if not png.startswith(b"\x89PNG\r\n\x1a\n") or not png.endswith(b"IEND\xaeB\x60\x82"):
        raise RuntimeError("Incomplete PNG")
    return struct.unpack(">II", png[16:24])


def exercise(studio, targets):
    studio.batch("attach_vphone", targets)
    studio.batch("tap", targets, x=90, y=75)
    studio.batch("swipe", targets, x=90, y=75, to_x=225, to_y=175, duration_ms=120)
    studio.native = studio.screenshot_sizes(targets)
    # A fresh QMP connection queries actual VM state, independent of the old session.
    first, other, _ = targets
    selected = {first: targets[first]}
    for action, paused in [("pause_device", True), ("resume_device", False)]:
        studio.batch(action, selected)
        studio.batch("stop", selected)
        studio.batch("attach_vphone", selected)
        if (studio.preview(first) is None) != paused or studio.preview(other) is None:
            raise RuntimeError(f"{action} did not isolate the selected guest")

    # Alternate full / reduced batches. Omit the previous tag to force real captures.
    samples = {"native": [], "width_256": []}
    with ThreadPoolExecutor(max_workers=len(targets)) as pool:
        for iteration in range(21):
            for label, width in [("native", None), ("width_256", 256)]:
                jobs = [pool.submit(studio.preview, key, width) for key in targets]
                for job in jobs:
                    result = job.result()
                    if result is None:
                        raise RuntimeError("Unexpected empty preview")
                    if iteration:
                        samples[label].append(result)
    if studio.screenshot_sizes(targets) != studio.native:
        raise RuntimeError("MCP screenshot size changed after resizing previews")
    studio.batch("stop", targets)
    report = {"native_sizes": studio.native}
    for label, rows in samples.items():
        timings, lengths = zip(*rows)
        report[label] = {"captures": len(rows), "median_ms": round(statistics.median(timings), 2),
                         "median_bytes": statistics.median(lengths)}
    return report


def main():
    parser = argparse.ArgumentParser(description=__doc__,
                                     formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("binary", type=Path)
    args = parser.parse_args()
    with contextlib.ExitStack() as stack:
        targets = {f"vm-{i}": stack.enter_context(guest()) for i in range(3)}
        # A runner home of its own: the guests are attached by endpoint, and the
        # link file never touches a developer's runner home.
        home = stack.enter_context(tempfile.TemporaryDirectory(ignore_cleanup_errors=True))
        # Let the firmware switch from the initial VGA mode to the BIOS console.
        time.sleep(0.5)
        with subprocess.Popen([str(args.binary.resolve()), "mcp", "--studio"],
                              stdin=subprocess.PIPE, stdout=subprocess.PIPE, stderr=subprocess.PIPE,
                              env=dict(os.environ, MOBILE_IDLE_PAUSE_SECS="0",
                                       MOBILE_RUNNER_HOME=home)) as process:
            watchdog = threading.Timer(60, process.kill)
            watchdog.start()
            try:
                report = exercise(Studio(process), targets)
                process.stdin.close()
                if process.wait(timeout=10):
                    raise RuntimeError(f"MCP exited with {process.returncode}")
            finally:
                watchdog.cancel()
                if process.poll() is None:
                    process.kill()
    print(json.dumps(report, indent=2))


if __name__ == "__main__":
    main()
