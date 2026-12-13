"""Private stdio adapter for isim 0.36.0. Invoked with python3 -I -u -c."""

import base64
import errno
import json
import os
from pathlib import Path
import plistlib
import re
import shutil
import signal
import socket
import stat
import subprocess
import sys
import tempfile
import threading
import time


def read_file(path, limit):
    fd = os.open(path, os.O_RDONLY | os.O_NONBLOCK | os.O_NOFOLLOW)
    with os.fdopen(fd, "rb") as stream:
        if not stat.S_ISREG(os.fstat(fd).st_mode):
            raise ValueError("expected a regular file")
        data = stream.read(limit + 1)
        if len(data) > limit:
            raise ValueError("isim file too large")
        return data


def inspect_app(path):
    if not path.is_absolute() or path.suffix != ".app" or not path.is_dir():
        raise ValueError("expected an absolute local .app directory")
    info = plistlib.loads(read_file(path / "Info.plist", 1024 * 1024))
    bundle = info.get("CFBundleIdentifier")
    exe = info.get("CFBundleExecutable")
    if not isinstance(bundle, str) or len(bundle) > 255 or not re.fullmatch(
        r"[a-zA-Z0-9-]+(?:\.[a-zA-Z0-9-]+)*", bundle
    ):
        raise ValueError("invalid CFBundleIdentifier")
    if (not isinstance(exe, str) or not exe or exe in (".", "..") or
            Path(exe).name != exe or "\\" in exe or
            (path / exe).is_symlink() or not (path / exe).is_file()):
        raise ValueError("missing or invalid CFBundleExecutable")
    return bundle


def send(fd, line):
    wire = (line + "\n").encode()
    if len(wire) > os.fpathconf(fd, "PC_PIPE_BUF"):
        raise ValueError("isim command exceeds FIFO atomic write limit")
    if os.write(fd, wire) != len(wire):
        raise OSError("partial isim command, outcome unknown")


class AppOutput:
    """Keep only the last 64 KiB of a single isim run, including partial lines."""

    LIMIT = 64 * 1024

    def __init__(self, reader):
        self.reader = reader
        self.data = bytearray()
        self.lock = threading.Lock()
        self.worker = threading.Thread(target=self.drain, daemon=True)
        self.worker.start()

    def drain(self):
        # A blocking read costs nothing while idle. Never wait for newlines,
        # since an app can emit arbitrarily long lines or non-UTF-8 bytes.
        with self.reader:
            while True:
                try:
                    chunk = self.reader.recv(16384)
                except OSError:
                    return  # Keep the captured tail if the writer crashed.
                if not chunk:
                    return
                with self.lock:
                    self.data.extend(chunk)
                    del self.data[:-self.LIMIT]

    def finish(self):
        self.worker.join(timeout=0.1)
        if self.worker.is_alive():
            # A descendant may have inherited the writer after the app exited.
            try:
                self.reader.shutdown(socket.SHUT_RD)
            except OSError:
                pass  # EOF raced shutdown.
            self.reader.close()
            self.worker.join(timeout=0.2)

    def tail(self, lines):
        if type(lines) is not int or not 1 <= lines <= 1000:
            raise ValueError("expected 1 to 1000 output lines")
        with self.lock:
            data = bytes(self.data)
        if not data:
            raise RuntimeError("no stdout or stderr captured for this isim launch")
        return b"\n".join(data.splitlines()[-lines:]).decode("utf-8", "replace")


class Device:
    def __init__(self, directory, binary, preset):
        self.root = Path(directory)
        self.env = dict(os.environ, ISIM_DATA=str(self.root / "data"), ISIM_ANIMATIONS="0")
        self.binary = shutil.which(binary) or binary
        self.preset = preset
        self.ready = False
        self.apps = {}
        self.process = self.fd = None
        self.output = None
        self.serial = 0

    def query(self, flag):
        with tempfile.TemporaryFile(dir=self.root) as out:
            subprocess.run([self.binary, flag], cwd=self.root, env=self.env,
                           stdin=subprocess.DEVNULL, stdout=out, stderr=subprocess.STDOUT,
                           timeout=5, check=True)
            out.seek(0)
            data = out.read(65537)
            if len(data) > 65536:
                raise ValueError("oversized isim probe output")
            return data.decode().strip()

    def close(self, keep_output=False):
        try:
            self.stop_process()
        finally:
            if self.output is not None:
                self.output.finish()
                if not keep_output:
                    self.output = None

    def stop_process(self):
        child, self.process = self.process, None
        if self.fd is not None:
            try:
                send(self.fd, "quit")
            except OSError:
                pass
            os.close(self.fd)
            self.fd = None
        if child is None:
            return
        for sig in (signal.SIGTERM, signal.SIGKILL):
            try:
                child.wait(timeout=0.25)
                return
            except subprocess.TimeoutExpired:
                try:
                    os.killpg(child.pid, sig)
                except ProcessLookupError:
                    pass
        child.wait(timeout=1)

    def wait(self, deadline):
        code = self.process.poll()
        if code is not None:
            raise RuntimeError(f"isim exited with status {code}")
        if time.monotonic() >= deadline:
            raise TimeoutError("isim control timeout, outcome unknown")
        time.sleep(0.005)

    def launch(self, bundle):
        path = self.apps.get(bundle)
        if path is None or inspect_app(path) != bundle:
            raise ValueError("install the matching .app before launch")
        self.close()
        fifo = self.root / "control"
        fifo.unlink(missing_ok=True)
        try:
            # An anonymous Unix socket pair isolates this launch from the
            # bridge's own stdio, other sessions, and device-wide logs.
            reader, writer = socket.socketpair()
            with writer:
                self.output = AppOutput(reader)
                self.process = subprocess.Popen(
                    [self.binary, "run", path, "--device", self.preset, "--headless", "--control", fifo],
                    cwd=self.root, env=self.env, start_new_session=True, stdin=subprocess.DEVNULL,
                    stdout=writer, stderr=subprocess.STDOUT,
                )
            deadline = time.monotonic() + 15
            while True:
                try:
                    self.fd = os.open(fifo, os.O_WRONLY | os.O_NONBLOCK | os.O_NOFOLLOW)
                    break
                except OSError as exc:
                    if exc.errno not in (errno.ENOENT, errno.ENXIO):
                        raise
                    self.wait(deadline)
            if not stat.S_ISFIFO(os.fstat(self.fd).st_mode):
                raise ValueError("invalid isim control FIFO")
            # Wait out the launch overlay before making the first frame available.
            self.control("wait 0.4")
        except Exception:
            self.close(keep_output=True)
            raise

    def control(self, command, capture=None):
        if self.fd is None:
            raise RuntimeError("launch an app before using isim controls")
        self.serial += 1
        marker = self.root / f"done-{self.serial}.txt"
        output = self.root / f"frame-{self.serial}.{capture}"
        if capture:
            command = f"{command} {output.name}"
        try:
            # A second dump begins only after the requested file has closed.
            # Use a new filename every time, including after a failed operation.
            send(self.fd, f"{command}; dump {marker.name}")
            deadline = time.monotonic() + 15
            while not marker.exists():
                self.wait(deadline)
            if capture == "txt":
                return {"tree": read_file(output, 2 * 1024 * 1024).decode()}
            if capture == "png":
                data = read_file(output, 16 * 1024 * 1024)
                if not data.startswith(b"\x89PNG\r\n\x1a\n") or not data.endswith(b"IEND\xaeB\x60\x82"):
                    raise ValueError("invalid isim screenshot")
                return {"png": base64.b64encode(data).decode("ascii")}
            return {}
        except (OSError, RuntimeError):
            # A timed-out gesture may already have run. Do not retry it.
            self.close(keep_output=True)
            raise
        finally:
            marker.unlink(missing_ok=True)
            if capture:
                output.unlink(missing_ok=True)

    def call(self, method, params):
        if method == "init":
            version = self.query("--version").partition("\n")[0]
            if version != "isim 0.36.0":
                raise ValueError(f"expected isim 0.36.0, got {version[:80]}")
            devices = self.query("devices")
            if self.preset not in re.findall(r"(?m)^(i(?:phone|pad)[a-z0-9]+)\s+", devices):
                raise ValueError(f"unknown isim preset: {self.preset}")
            self.ready = True
            return {"version": version, "preset": self.preset}
        if not self.ready:
            raise RuntimeError("initialize isim first")
        if method == "install":
            path = Path(params["path"])
            bundle = inspect_app(path)
            self.apps[bundle] = path.resolve(strict=True)
            return {"id": bundle}
        if method == "launch":
            self.launch(params["id"])
            return {}
        if method == "logs":
            if self.output is None:
                raise RuntimeError("launch an app before reading isim output")
            if self.process is not None and self.process.poll() is not None:
                self.output.finish()
            return {"logs": self.output.tail(params["lines"])}
        if method == "read":
            return self.control("dump", "txt")
        if method == "shot":
            return self.control("shot", "png")
        if method == "act":
            command = params["command"]
            if (not isinstance(command, str) or any(c in command for c in "\r\n\\;\0")
                    or command.partition(" ")[0] not in
                    ("tap", "tapid", "taptext", "drag", "type", "key", "home", "activate")):
                raise ValueError("invalid isim action")
            return self.control(command)
        raise ValueError("unknown isim method")


def terminate(*_):
    raise SystemExit


def main():
    signal.signal(signal.SIGTERM, terminate)
    with tempfile.TemporaryDirectory(prefix="mobile-runner-isim-") as directory:
        device = Device(directory, *sys.argv[1:])
        try:
            while line := sys.stdin.buffer.readline(65537):
                request_id = None
                stopping = len(line) > 65536
                try:
                    if stopping:
                        raise ValueError("oversized isim request")
                    request = json.loads(line)
                    request_id = request["id"]
                    if request["method"] == "stop":
                        stopping = True
                        device.close()
                        result = {}
                    else:
                        result = device.call(request["method"], request.get("params", {}))
                except Exception as exc:
                    result = {"error": str(exc)[:1024] or type(exc).__name__}
                print(json.dumps({"jsonrpc": "2.0", "id": request_id, "result": result},
                                 ensure_ascii=False, separators=(",", ":")), flush=True)
                if stopping:
                    break
        finally:
            device.close()


if __name__ == "__main__":
    main()
