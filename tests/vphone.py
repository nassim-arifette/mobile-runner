"""MCP vphone smoke test and loopback QMP benchmark. No iOS VM needed.

python -B tests/vphone.py target/release/mobile-runner [--baseline OLD_BINARY]

The delay is synthetic per input command. Report includes the real 90 ms
touch hold, MCP and loopback overhead. It does not measure guest rendering.
On Windows, exercise disposable copies with a fake launcher and disk.
On Linux, add --linux-disposable to exercise real qcow2 overlays on a
synthetic raw image with a fake launcher (requires qemu-utils).
"""
import argparse
import contextlib
import hashlib
import json
import os
from pathlib import Path
import shutil
import socket
import socketserver
import statistics
import subprocess
import sys
import tempfile
import threading
import time

from benchmark import Agent

if sys.platform == "linux":
    import fcntl


class Qmp(socketserver.StreamRequestHandler):
    disable_nagle_algorithm = True
    timeout = 15

    def handle(self):
        self.wfile.write(b'{"QMP":{}}\r\n')
        for line in self.rfile:
            packet = json.loads(line)
            name, args = packet["execute"], packet["arguments"]
            if hasattr(self.server, "trace"):
                print(name, file=self.server.trace, flush=True)
                if name == "quit":
                    if (self.server.folder / "lose-quit").exists():
                        # The QMP connection dies but the emulator still holds its overlay.
                        self.request.shutdown(socket.SHUT_RDWR)
                        time.sleep(30)
                        return
                    self.wfile.write(b'{"return":{}}\r\n')
                    return
                if name == "screendump":
                    dest = Path(args["filename"]).resolve()
                    # capture::directory prefers a private tmpfs folder on Linux.
                    if sys.platform == "linux" and dest.parent.parent == Path("/dev/shm"):
                        assert dest.parent.name.startswith(".tmp") and dest.name == "screen.ppm"
                        assert dest.parent.stat().st_uid == os.getuid() and not dest.exists()
                    else:
                        dest.relative_to(Path.cwd().resolve())
            result = {}
            if name == "query-status":
                result = {"status": "running"}
            elif name == "screendump":
                frame = b"P6\n100 200\n255\n" + bytes(60000)
                if hasattr(self.server, "folder"):
                    display = self.server.folder / "display.ppm"
                    if display.is_file():
                        frame = display.read_bytes()
                Path(args["filename"]).write_bytes(frame)
            elif name == "input-send-event":
                self.server.calls.append(args["events"])
                time.sleep(self.server.delay)
                self.wfile.write(b'{"event":"TEST"}\r\n')
            elif name != "qmp_capabilities":
                raise AssertionError(f"Unexpected QMP command: {name}")
            self.wfile.write(json.dumps({"return": result}).encode() + b"\r\n")


LAUNCHER = r"""
# mobile-runner: disposable-vphone-v1
param([string]$VM, [int]$Qmp, [int]$Vsock, [int]$Smp, [string]$Mem)
$ErrorActionPreference = 'Stop'
$gate = Join-Path $VM '.mobile-runner-armed'
$deadline = [DateTime]::UtcNow.AddSeconds(10)
while (!(Test-Path -LiteralPath $gate)) {
    if ([DateTime]::UtcNow -gt $deadline) { throw 'Worker not armed' }
    Start-Sleep -Milliseconds 25
}
& $env:FIXTURE_PYTHON -B $env:FIXTURE_SCRIPT --worker $VM $Qmp $Vsock $Smp $Mem
exit $LASTEXITCODE
"""


LINUX_LAUNCHER = r"""#!/usr/bin/env bash
# mobile-runner: disposable-linux-v1
# mobile-runner: vsock-auto-linux-v1
set -eu
exec "$FIXTURE_PYTHON" -B "$FIXTURE_SCRIPT" --linux-worker "$@"
"""


def worker_qmp(server, folder, cid):
    server.folder = folder
    with Path(cid + ".log").open("w", encoding="utf-8") as server.trace:
        if sys.platform == "linux":
            # An open socket can be unlinked while its server is still alive.
            # A lock outside the worker also detects leaks after a lost quit.
            fcntl.flock(server.trace, fcntl.LOCK_EX | fcntl.LOCK_NB)
        print(folder, file=server.trace, flush=True)
        server.timeout = 30
        server.handle_request()


def worker(vm, qmp, vsock, smp, mem):
    """Run in the launcher's child process, inside the runner's Job Object."""
    folder = Path(vm).resolve()
    assert folder.parent == Path.cwd().resolve() and folder.name.startswith("mobile-vphone-")
    assert Path(os.environ["MOBILE_VPHONE_BASE"]).samefile("source VM")
    assert (folder / ".mobile-runner-disposable").is_file()
    assert (folder / ".mobile-runner-armed").is_file()
    assert not (folder / "Disk.img").exists()
    for key in ("TMP", "TEMP", "TMPDIR"):
        assert folder.samefile(os.environ[key]), (key, os.environ[key])
    assert int(vsock) == int(qmp) + 1 and (smp, mem) == ("3", "2G")
    for name in ("nvram.bin", "SEPStorage"):
        state = folder / name
        assert state.read_bytes() == b"initial"
        state.write_bytes(qmp.encode())
    Qmp.timeout = 90
    with socketserver.TCPServer(("127.0.0.1", int(qmp)), Qmp) as server, \
            (Path(os.environ["TEMP"]) / "vl.fixture").open("xb") as overlay:
        overlay.write(b"private guest writes")
        overlay.flush()
        worker_qmp(server, folder, qmp)


def linux_worker(vm, flag, endpoint):
    """Act as QEMU on private Unix sockets. Only a synthetic disk is opened."""
    folder = Path(vm).resolve()
    base = Path.cwd() / "source VM"
    cid = os.environ["CID"]
    assert cid.isdecimal() and 1025 <= int(cid) < 65535
    assert folder.parent == Path("/tmp") and folder.name.startswith("mobile-vphone-")
    assert folder.stat().st_mode & 0o777 == 0o700 and folder.stat().st_uid == os.getuid()
    assert os.environ["MOBILE_VPHONE_DISPOSABLE"] == os.environ["MOBILE_VPHONE_MANAGED"] == "1"
    devices = Path("devices").read_text()
    mode = "uds" if '"virtio-vsock-uds-pci"' in devices else "vhost"
    assert os.environ["VSOCK"] == mode and folder.samefile(os.environ["VSOCK_DIR"])
    assert Path(os.environ["REIMS_VGPU_CENSUS_DIR"]) == folder / "census"
    assert not {"LOG", "DFLAGS", "TRACE", "GDB"}.intersection(os.environ)
    (folder / "census").mkdir(exist_ok=True)
    assert (os.environ["SMP"], os.environ["MEM"]) == ("3", "2G")
    qmp = folder / "qmp.sock"
    assert (flag, endpoint) == ("-qmp", f"unix:{qmp},server=on,wait=off")

    disk, overlay = folder / "Disk.img", folder / "Disk.qcow2"
    assert disk.is_symlink() and disk.samefile(base / "Disk.img")
    assert overlay.is_file() and not overlay.is_symlink() and not overlay.samefile(disk)
    info = json.loads(subprocess.check_output(
        ["qemu-img", "info", "--output=json", overlay], timeout=10))
    assert info["format"] == "qcow2" and info["virtual-size"] == disk.stat().st_size, info
    assert info["backing-filename-format"] == "raw", info
    assert (folder / info["backing-filename"]).samefile(disk), info
    # Every overlay must read the seed from the base, even after another
    # instance has written to the same sector of its own overlay.
    subprocess.run(["qemu-io", "-f", "qcow2", "-c", "read -P 0x5c 0 4096",
                    "-c", "write -P 0xa5 0 4096", "-c", "read -P 0xa5 0 4096", overlay],
                   check=True, timeout=10)
    for name in ("nvram.bin", "SEPStorage"):
        state = folder / name
        assert not state.is_symlink() and not state.samefile(base / name)
        assert state.read_bytes() == (base / name).read_bytes()
        state.write_bytes(cid.encode())

    # TCP_NODELAY is invalid for AF_UNIX. These overrides are local to the child.
    Qmp.disable_nagle_algorithm = Guest.disable_nagle_algorithm = False
    Qmp.timeout = 90
    if mode == "vhost":
        # Verify the QMP and lifecycle path without reaching any real guest
        # on the kernel-wide vsock namespace. No AF_VSOCK service is simulated.
        with socketserver.UnixStreamServer(str(qmp), Qmp) as server:
            worker_qmp(server, folder, cid)
        return
    with socketserver.UnixStreamServer(str(folder / f"{cid}.sock"), Guest) as guest, \
            socketserver.UnixStreamServer(str(qmp), Qmp) as server:
        guest.apps = [{"bundle_id": f"fixture.{cid}"}]
        guest.calls = []
        threading.Thread(target=guest.serve_forever, daemon=True).start()
        worker_qmp(server, folder, cid)


def verify_installation(call, folder, trace):
    # Same synthetic landmarks as capture.rs::tests::progress_frame.
    header = b"P6\n320 700\n255\n"
    pixels = bytearray(320 * 700 * 3)
    for left, right, top, bottom, shade in ((140, 176, 324, 360, 255), (163, 170, 308, 318, 255),
                                             (62, 144, 392, 395, 255), (144, 258, 392, 395, 77)):
        for y in range(top, bottom):
            start = (320 * y + left) * 3
            pixels[start:(320 * y + right) * 3] = bytes([shade]) * ((right - left) * 3)
    installing = header + pixels
    clear = header + bytes(len(pixels))
    display = folder / "display.ppm"
    # The fake launcher names its trace after the QMP port. On Windows the
    # disposable guest bridge listens on the next port.
    with serve(Guest, int(trace.stem) + 1) as guest:
        guest.apps = [{"bundle_id": "org.example.demo"}]
        assert call("vphone_apps", target="first")["apps"] == guest.apps
        # A single clear frame is not enough. The returning bar must block
        # even after the original three-second settling period would expire.
        for frame, timeout in ((installing, 1000), (clear, 1000), (installing, 3000)):
            display.write_bytes(frame)
            call("wait_ready", target="first", timeout_ms=timeout,
                 expected_error="iOS installation screen has not cleared")
        display.write_bytes(clear)
        guest.migrating = True
        assert call("wait_ready", target="first", timeout_ms=15000)["ok"]
        # Only read-only RPCs and screen captures, including a final check
        # of the app service after the display has stayed clear.
        assert guest.calls[0] == ("apps.list", {"limit": 1000}), guest.calls
        assert guest.calls[1:6] == [("apps.list", {})] * 5, guest.calls
        assert [method for method, _ in guest.calls[6:]] == ["setup.settle"] * 2, guest.calls
        for _, params in guest.calls[6:]:
            assert 0 < params["timeout_ms"] < 15000
            assert params["poll_ms"] == 1000 and params["stable_polls"] == 2
        # A warm session can check the app service immediately.
        assert call("wait_ready", target="first", timeout_ms=1500)["ok"]
        assert guest.calls[8:] == [("apps.list", {})]
        commands = trace.read_text(encoding="utf-8").splitlines()[4:]
        assert len(commands) >= 5 and set(commands) == {"screendump"}, commands


def check_lock(path, *, held):
    if sys.platform == "linux":
        with path.open("rb") as stream:
            try:
                fcntl.flock(stream, fcntl.LOCK_EX | fcntl.LOCK_NB)
            except BlockingIOError:
                assert held, f"Worker did not release {path}"
                return
    else:
        try:
            with path.open("r+b"):
                pass
        except PermissionError:
            assert held, f"Worker did not release {path}"
            return
    assert not held, f"Expected a worker to still hold {path}"


def verify_disposable(binary):
    linux = sys.platform == "linux"
    # Keep the fixture independent of a CI workspace or TMPDIR containing
    # commas. Exercise the worker with TMPDIR longer than Linux's sun_path.
    with tempfile.TemporaryDirectory(prefix="vphone test ", dir="/tmp" if linux else None) as tmp:
        root = Path(tmp)
        base = root / "source VM"
        base.mkdir()
        disk = base / "Disk.img"
        with disk.open("wb") as stream:
            if linux:
                stream.write(b"\x5c" * 4096)
            stream.truncate(64 << 20)
        (base / "config.plist").write_text("<plist><dict/></plist>", encoding="ascii")
        for name in ("AVPBooter.vresearch1.bin", "AVPSEPBooter.vresearch1.bin", "nvram.bin",
                     "ecid", "SEPStorage"):
            (base / name).write_bytes(b"initial")
        if linux:
            (base / "nvram.bin").write_bytes(b"\x00" * 16384 + b"initial")
            (base / "ecid").write_text("0x0123456789abcdef\n", encoding="ascii")

        def contents():
            hashes = {}
            for path in base.rglob("*"):
                if path.is_file():
                    digest = hashlib.sha256()
                    with path.open("rb") as stream:
                        for block in iter(lambda: stream.read(1024 * 1024), b""):
                            digest.update(block)
                    hashes[path.relative_to(base)] = digest.digest()
            return hashes

        original = contents()
        launcher = root / ("fake launcher.sh" if linux else "fake launcher.ps1")
        launcher.write_text(LINUX_LAUNCHER if linux else LAUNCHER, encoding="ascii")
        inherited = os.environ
        if linux:
            launcher.chmod(0o700)
            probe = root / "probe devices"
            probe.write_text('#!/bin/sh\ntest "$*" = "-device help" || exit 1\ncat devices\n')
            probe.chmod(0o700)
            devices = root / "devices"
            devices.write_text('name "vhost-user-vsock-pci", bus PCI\n')
            inherited = {key: os.environ[key] for key in ("PATH", "LD_LIBRARY_PATH", "LANG", "LC_ALL")
                         if key in os.environ}
            long_tmp = root / ("long-temporary-directory" * 5)
            long_tmp.mkdir()
            inherited.update(HOME=tmp, TMPDIR=str(long_tmp), QEMU=str(probe), REIMS_VGPU_CENSUS_DIR=tmp,
                             LOG="shared.log", DFLAGS="guest_errors", TRACE="shared", GDB="1234")
        env = dict(inherited, TMP=tmp, TEMP=tmp, MOBILE_RUNNER_HOME=tmp, MOBILE_IDLE_PAUSE_SECS="0",
                   MOBILE_VPHONE_LAUNCHER=str(launcher), MOBILE_VPHONE_SMP="3", MOBILE_VPHONE_MEM="2G",
                   FIXTURE_PYTHON=sys.executable, FIXTURE_SCRIPT=str(Path(__file__).resolve()))
        with subprocess.Popen([str(binary.resolve()), "mcp"], env=env, stdin=subprocess.PIPE,
                              stdout=subprocess.PIPE) as proc:
            try:
                agent = Agent(proc, ["second"])
                agent.initialize(10)

                def call(name, expected_error=None, **args):
                    agent.seq += 1
                    request = {"jsonrpc": "2.0", "id": agent.seq, "method": "tools/call",
                               "params": {"name": name, "arguments": args}}
                    proc.stdin.write((json.dumps(request) + "\n").encode())
                    proc.stdin.flush()
                    _, line = agent.replies.get(timeout=75)
                    reply = json.loads(line)
                    assert reply["id"] == agent.seq and "result" in reply, reply
                    if expected_error is not None:
                        assert reply["result"].get("isError"), reply
                        assert expected_error in reply["result"]["content"][0]["text"], reply
                        return
                    assert not reply["result"].get("isError"), reply
                    return json.loads(reply["result"]["content"][0]["text"])

                def boot(tool, target, kernel=False):
                    reply = call(tool, path=str(base), disposable=True, target=target)
                    assert reply["disposable"] is True and reply["engine"] == "vphone", reply
                    if linux:
                        port = reply["control"].removeprefix("vsock:") if kernel else Path(reply["control"]).stem
                        assert port.isdecimal(), reply
                    else:
                        port = reply["endpoint"].rsplit(":", 1)[1]
                        assert int(reply["control"]) == int(port) + 1
                    trace = root / (port + ".log")
                    folder, *commands = trace.read_text(encoding="utf-8").splitlines()
                    assert commands == ["qmp_capabilities", "query-status", "screendump"], commands
                    for name in ("nvram.bin", "SEPStorage"):
                        assert (Path(folder) / name).read_text() == port
                    if linux:
                        assert reply["endpoint"] == f"unix:{folder}/qmp.sock", reply
                        if kernel:
                            assert reply["control"] == f"vsock:{port}", reply
                            assert not (Path(folder) / f"{port}.sock").exists()
                        else:
                            assert reply["control"] == f"unix:{folder}/{port}.sock", reply
                            assert call("vphone_apps", target=target)["apps"] == [{"bundle_id": f"fixture.{port}"}]
                    else:
                        assert (Path(folder) / "vl.fixture").is_file()
                    return Path(folder), trace

                if linux:
                    # A persistent writer already running on the template
                    # must prevent even the first disposable worker.
                    with disk.open("r+b") as writer:
                        fcntl.flock(writer, fcntl.LOCK_EX | fcntl.LOCK_NB)
                        call("boot_vphone", path=str(base), disposable=True, target="first",
                             expected_error="stop the writable vphone")
                    call("boot_vphone", path=str(base), disposable=True, target="first",
                         expected_error="neither virtio-vsock-uds-pci nor vhost-vsock-pci")
                    assert not list(root.glob("*.log")) and contents() == original
                    devices.write_text('name "vhost-vsock-pci", bus PCI\nname "virtio-vsock-uds-pci", bus PCI\n')
                first, log1 = boot("boot_vphone", "first")
                second, log2 = boot("start_ios", "second")
                assert first != second and log1 != log2
                sessions = call("sessions")
                assert sorted(s["target"] for s in sessions) == ["first", "second"]
                for s in sessions:
                    assert s["disposable"] is True and base.samefile(s["profile"]), s
                if linux:
                    assert not (first / "Disk.qcow2").samefile(second / "Disk.qcow2")
                    check_lock(log1, held=True)
                    check_lock(disk, held=True)
                    assert contents() == original
                else:
                    verify_installation(call, first, log1)
                assert call("stop", target="first")["ok"]
                assert log1.read_text(encoding="utf-8").splitlines()[-1] == "quit"
                assert not first.exists() and second.is_dir()
                if linux:
                    check_lock(log1, held=False)
                assert [s["target"] for s in call("sessions")] == ["second"]
                failed, trace = boot("boot_vphone", "failed")
                (failed / "lose-quit").touch()
                call("stop", target="failed", expected_error="waiting for QMP quit")
                assert trace.read_text(encoding="utf-8").splitlines()[-1] == "quit"
                assert not failed.exists() and second.is_dir()
                check_lock(disk, held=True)
                if linux:
                    check_lock(trace, held=False)
                    assert call("vphone_apps", target="second")["apps"] == [{"bundle_id": f"fixture.{log2.stem}"}]
                    devices.write_text('name "vhost-vsock-pci", bus PCI\n')
                    other, kernel_log = boot("boot_vphone", "kernel", kernel=True)
                    assert other != second
                    assert call("stop", target="kernel")["ok"]
                    assert not other.exists() and kernel_log.read_text().splitlines()[-1] == "quit"
                    check_lock(kernel_log, held=False)
                    assert call("vphone_apps", target="second")["apps"] == [{"bundle_id": f"fixture.{log2.stem}"}]
                agent.batch("screenshot", lambda _: {}, 10)
                assert log2.read_text(encoding="utf-8").splitlines()[-2:] == ["screendump"] * 2
                # EOF must also send quit and reclaim the last worker.
                proc.stdin.close()
                assert proc.wait(timeout=15) == 0
                assert log2.read_text(encoding="utf-8").splitlines()[-1] == "quit"
                assert not second.exists() and contents() == original
                check_lock(disk, held=False)
                if linux:
                    check_lock(log2, held=False)
                return {"copies": 4 if linux else 3, "qmp_quit": 3 if linux else 2,
                        "lost_quit": 1, "base_unchanged": True}
            finally:
                if proc.poll() is None:
                    proc.stdin.close()
                    try:
                        proc.wait(timeout=20)
                    except subprocess.TimeoutExpired:
                        proc.kill()


class Guest(socketserver.StreamRequestHandler):
    disable_nagle_algorithm = True
    timeout = 5

    def handle(self):
        assert self.rfile.readline() == b"CONNECT 1339\n"
        self.wfile.write(b"OK 1339\n")
        assert self.rfile.readline() == b"POST /v1/rpc HTTP/1.1\r\n"
        headers = dict(line.split(b": ", 1) for line in iter(self.rfile.readline, b"\r\n"))
        request = json.loads(self.rfile.read(int(headers[b"Content-Length"])))
        method, params = request["method"], request["params"]
        self.server.calls.append((method, params))
        element = {"label": "Confirm", "identifier": "submit", "role": "button",
                   "visible": True, "clickable": True, "x": 17, "y": 45}
        if method == "ui.tap_element" and params.get("text") == "commit":
            self.server.after_tap = 0
        if method == "ui.tree" and hasattr(self.server, "after_tap"):
            self.server.after_tap += 1
            if self.server.after_tap >= 2:
                element["label"] = "Confirmed ✓"
        if method == "ui.tree" and getattr(self.server, "disconnected", False):
            return
        results = {
            "apps.list": {"apps": getattr(self.server, "apps", [])},
            "setup.settle": {"settled": not getattr(self.server, "migrating", False)},
            "apps.launch": {"pid": 442, "frontmost_verified": True},
            "ui.tree": {"elements": [element], "count": 1},
            "input.paste": {"sent": 1, "method": "unicode"},
            "ui.tap_element": {"tapped": True, "element": element},
            "ui.wait": {"found": True, "element": element, "waited_ms": 300},
        }
        if method == "setup.settle":
            self.server.migrating = False
        if method == "input.button" or params.get("text") == "lost":
            return  # The guest received the request but its reply was lost.
        if params.get("text") == "absent":
            reply = {"error": {"message": "element wait timed out"}}
        elif params.get("text") == "legacy":
            reply = {"error": {"message": "unknown method"}}
        else:
            reply = {"result": results[method]}
        body = json.dumps({"id": request["id"], **reply}).encode()
        self.wfile.write(b"HTTP/1.1 200 OK\r\nContent-Length: %d\r\n\r\n" % len(body) + body)


@contextlib.contextmanager
def serve(handler, port=0):
    with socketserver.TCPServer(("127.0.0.1", port), handler) as server:
        server.calls = []
        server.endpoint = f"tcp:127.0.0.1:{server.server_address[1]}"
        threading.Thread(target=server.serve_forever, args=(.05,), daemon=True).start()
        try:
            yield server
        finally:
            server.shutdown()


def verify(call, qmp, guest):
    def reject(why, tool, **args):
        try:
            call(tool, **args)
        except RuntimeError as err:
            assert why in str(err), err
        else:
            raise AssertionError(f"{tool} should have failed")

    qmp.calls.clear()
    reject("outside", "swipe", x=1, y=2, to_x=100, to_y=4)
    reject("60000", "wait_for", label="invalid", timeout_ms=60001)
    reject("65536", "type_text", text="λ" * 32769)
    assert not guest.calls and not qmp.calls
    # Attaching to a running VM must never change its screen lock implicitly.
    call("launch", id="org.example.demo")
    call("snapshot")
    call("wait_for", label="Confirm", timeout_ms=755)
    call("tap_element", label="submit")
    call("type_text", text="It's #1 🎉")
    reject("timed out", "wait_for", label="absent", timeout_ms=0)
    reject("unknown method", "tap_element", label="legacy")
    reject("waiting for vphoned", "tap_element", label="lost")
    reject("waiting for vphoned", "press_key", key="lock")
    assert guest.calls == [
        ("apps.launch", {"bundle_id": "org.example.demo"}),
        ("ui.tree", {"visible_only": True, "max_elements": 500}),
        ("ui.wait", {"text": "Confirm", "match": "exact", "timeout_ms": 755}),
        ("ui.tap_element", {"text": "submit", "match": "exact"}),
        ("input.paste", {"text": "It's #1 🎉"}),
        ("ui.wait", {"text": "absent", "match": "exact", "timeout_ms": 0}),
        ("ui.tap_element", {"text": "legacy", "match": "exact"}),
        ("ui.tap_element", {"text": "lost", "match": "exact"}),
        ("input.button", {"name": "power"}),
    ], guest.calls
    assert not qmp.calls, "A guest RPC must never be replayed via QMP"
    call("swipe", x=1, y=2, to_x=99, to_y=199, duration_ms=20)
    assert [len(events) for events in qmp.calls] == [3, 2, 1]
    assert [e["data"]["value"] for e in qmp.calls[1]] == [99*32767//100, 199*32767//200]
    assert qmp.calls[2][0]["data"] == {"button": "left", "down": False}


def run(binary, args, baseline=False):
    env = dict(os.environ, MOBILE_IDLE_PAUSE_SECS="0")
    with serve(Qmp) as qmp, serve(Guest) as guest, subprocess.Popen(
            [str(binary.resolve()), "mcp"], env=env, stdin=subprocess.PIPE, stdout=subprocess.PIPE) as proc:
        try:
            qmp.delay = args.delay_ms / 1000
            agent = Agent(proc, ["phone"])
            agent.initialize(10)

            def call(tool, **kw):
                start = time.perf_counter()
                agent.batch(tool, lambda _: kw, 10)
                return (time.perf_counter() - start) * 1000

            call("attach_vphone", endpoint=qmp.endpoint, control=guest.endpoint)
            call("tap", x=1, y=1)
            qmp.calls.clear()
            timings = [call("tap", x=50, y=100) for _ in range(args.rounds)]
            count = 3 if baseline else 2
            assert len(qmp.calls) == args.rounds * count
            for i in range(0, len(qmp.calls), count):
                events = [event for batch in qmp.calls[i:i+count] for event in batch]
                assert [e["type"] for e in events] == ["abs", "abs", "btn", "btn"]
                assert [e["data"]["value"] for e in events[:2]] == [16383, 16383]
                assert [e["data"]["down"] for e in events[2:]] == [True, False]
            if not baseline:
                verify(call, qmp, guest)
            call("stop")
            proc.stdin.close()
            assert proc.wait(timeout=10) == 0
            return {"taps": args.rounds, "commands_per_tap": count,
                    "median_ms": round(statistics.median(timings), 2)}
        finally:
            if proc.poll() is None:
                proc.kill()


if __name__ == "__main__":
    if os.name == "nt" and sys.argv[1:2] == ["--worker"]:
        worker(*sys.argv[2:])
        sys.exit(0)
    if sys.platform == "linux" and sys.argv[1:2] == ["--linux-worker"]:
        linux_worker(*sys.argv[2:])
        sys.exit(0)
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("binary", type=Path)
    parser.add_argument("--baseline", type=Path)
    parser.add_argument("--delay-ms", type=int, default=20)
    parser.add_argument("--rounds", type=int, default=20)
    parser.add_argument("--linux-disposable", action="store_true",
                        help="also test Linux disposable vphone workers using qemu-utils")
    options = parser.parse_args()
    if options.linux_disposable and (sys.platform != "linux" or
                                     not all(shutil.which(x) for x in ("qemu-img", "qemu-io"))):
        parser.error("--linux-disposable requires Linux and qemu-utils (qemu-img and qemu-io)")
    report = {"delay_ms": options.delay_ms}
    if options.baseline:
        report["baseline"] = run(options.baseline, options, baseline=True)
    report["current"] = run(options.binary, options)
    if os.name == "nt" or options.linux_disposable:
        report["disposable"] = verify_disposable(options.binary)
    print(json.dumps(report, indent=2))
