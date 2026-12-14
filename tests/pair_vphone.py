"""Exercise the actual Android + iPhoneOS counter on two disposable guests.

Requires Python 3.10+, Pillow, the built APK and IPA, an Android AVD and a
prepared, powered-off vphone. Use only a blank test profile. The screenshots
and a redacted JSONL timeline stay on the host. No signing or image creation.
"""
import argparse
import base64
import contextlib
import ctypes
import hashlib
import json
import os
from pathlib import Path
import struct
import subprocess
import threading
import time

from counter_frame import read_count


APP = "org.example.mobilercounter"
TARGETS = ["android", "ios"]


@contextlib.contextmanager
def stay_awake():
    if os.name != "nt":
        yield
        return
    state = ctypes.windll.kernel32.SetThreadExecutionState
    state.argtypes = [ctypes.c_uint32]
    state.restype = ctypes.c_uint32
    if not state(0x80000001):
        raise RuntimeError("Could not prevent Windows idle sleep")
    try:
        yield
    finally:
        state(0x80000000)


def configuration():
    # Keep one guest paused during the other's cold start on 16 GB hosts.
    # These settings are local to the child process.
    env = dict(os.environ)
    defaults = {
        "MOBILE_VPHONE_MEM": "4G", "MOBILE_VPHONE_SMP": "2",
        "MOBILE_VPHONE_HEADLESS": "0", "MOBILE_VPHONE_FPS": "20",
        "MOBILE_VPHONE_LAUNCH_TIMEOUT_SECS": "210",
        "MOBILE_ANDROID_ACCEL": "on", "MOBILE_ANDROID_GPU": "host",
        "MOBILE_ANDROID_CORES": "1", "MOBILE_ANDROID_RAM_MB": "1536",
        "MOBILE_ANDROID_LCD_SCALE": "0.4", "MOBILE_ANDROID_VULKAN": "0",
        "MOBILE_ANDROID_UI_APK": "0", "MOBILE_ANDROID_QUICKBOOT": "0",
        "MOBILE_ANDROID_BOOT_TIMEOUT_SECS": "300", "MOBILE_ANDROID_ADB_TIMEOUT_SECS": "30",
    }
    for key, value in defaults.items():
        env.setdefault(key, value)
    env.update(MOBILE_MCP_WORKERS="2", MOBILE_IDLE_PAUSE_SECS="0")
    return env


class Trial:
    def __init__(self, process, out):
        self.proc, self.out = process, out
        self.started = time.monotonic()
        self.seq = 0
        self.sizes = {}

    def log(self, event, **info):
        row = dict(seconds=round(time.monotonic() - self.started, 3), event=event, **info)
        line = json.dumps(row, separators=(",", ":"))
        with (self.out / "timeline.jsonl").open("a", encoding="utf-8") as file:
            file.write(line + "\n")
        print(line, flush=True)

    def call(self, name, target=None, **args):
        if target:
            args["target"] = target
        self.seq += 1
        request = {"jsonrpc": "2.0", "id": self.seq, "method": "tools/call",
                   "params": {"name": name, "arguments": args}}
        start = time.monotonic()
        self.proc.stdin.write(json.dumps(request).encode() + b"\n")
        self.proc.stdin.flush()
        raw = self.proc.stdout.readline()
        if not raw:
            raise RuntimeError("MCP stopped during " + name)
        packet = json.loads(raw)
        if packet.get("id") != self.seq or "result" not in packet:
            raise RuntimeError("Unexpected MCP response during " + name)
        reply = packet["result"]
        part = reply["content"][0]
        duration = round(time.monotonic() - start, 3)
        if reply.get("isError"):
            self.log(name, target=target, duration=duration, ok=False)
            raise RuntimeError(f"{target or 'pair'} {name} failed: {part['text']}")
        if name == "screenshot":
            if part.get("mimeType") != "image/png":
                raise RuntimeError("Expected native PNG")
            result = base64.b64decode(part["data"], validate=True)
        else:
            result = json.loads(part["text"])

        # A successful MCP exchange can still report a failed matrix.
        payload = result if isinstance(result, dict) else {}
        ok = payload.get("ok", name != "run_matrix") is True
        details = {}
        if name == "run_matrix" and not ok:
            # Never include raw errors, artifacts or arbitrary target names.
            for row in payload.get("results", []):
                if row.get("ok") is False and row.get("target") in TARGETS:
                    failure = {"target": row["target"]}
                    step = row.get("failed_step")
                    if type(step) is int and 1 <= step <= len(args.get("steps", [])):
                        failure["failed_step"] = step
                    details.setdefault("failures", []).append(failure)
        self.log(name, target=target, duration=duration, ok=ok, **details)
        return result

    def observe(self, target, expected, timeout):
        deadline = time.monotonic() + timeout
        delay = 0.15 if target == "android" else 0.3
        while True:
            frame = self.call("screenshot", target)
            count = read_count(frame, target)
            if count == expected:
                # Anchor each guest to its first good frame, before the pair
                # resumes. A later change would invalidate the tap coordinates.
                size = struct.unpack_from(">II", frame, 16)
                initial = self.sizes.setdefault(target, size)
                if size != initial:
                    (self.out / f"unexpected-{target}.png").write_bytes(frame)
                    raise RuntimeError(f"{target} screenshot size changed from {initial} to {size}")
                return frame
            if count is not None and count > expected or time.monotonic() >= deadline:
                (self.out / f"unexpected-{target}.png").write_bytes(frame)
                raise RuntimeError(f"{target} expected Count {expected}, observed {count}")
            # Fast frames need no fixed wait. Back off when a guest is busy
            # so a slow resume does not trigger a stream of full-screen reads.
            time.sleep(min(delay, max(0, deadline - time.monotonic())))
            delay = min(delay * 2, 2)

    def check_pair(self, expected):
        states = self.call("sessions")
        live = {s["target"]: s for s in states if s.get("paused") is False}
        if (set(live) != set(TARGETS) or live["android"]["engine"] != "Android"
                or live["ios"]["engine"] != "vphone" or not live["ios"].get("disposable")):
            raise RuntimeError("Both disposable sessions must be running")
        self.log("active", targets=TARGETS)
        steps = []
        digests = set()
        for target in TARGETS:
            # Before input both frames must already show zero. Never tap a
            # stale screen, and never retry a tap after an uncertain result.
            # A resumed iOS guest took 58 seconds to repaint on a 16 GB PC.
            # Extend observation only, never issue a second input.
            timeout = 120 if target == "ios" else 60
            frame = self.observe(target, expected, timeout if expected else 0)
            w, h = self.sizes[target]
            digest = hashlib.sha256(frame).hexdigest()
            if digest in digests:
                (self.out / f"unexpected-{target}.png").write_bytes(frame)
                raise RuntimeError("Android and iOS returned identical PNGs")
            digests.add(digest)
            filename = f"{target}-{expected}.png"
            (self.out / filename).write_bytes(frame)
            self.log("verified", target=target, count=expected, width=w, height=h,
                     filename=filename, sha256=digest)
            steps.append({"name": "tap", "only": [target],
                          "arguments": {"x": w // 2, "y": h // 2}})
        return steps

    def run(self, args):
        self.log("boot", engine="vphone", bundle=APP)
        device = self.call("boot_vphone", "ios", path=str(args.phone.resolve()), disposable=True)
        if device.get("engine") != "vphone" or device.get("disposable") is not True:
            raise RuntimeError("Not a temporary vphone copy")
        self.call("wait_ready", "ios", timeout_ms=2_700_000)
        self.call("install", "ios", path=str(args.ipa.resolve()))
        inventory = self.call("vphone_apps", "ios")
        apps = inventory.get("apps", []) if isinstance(inventory, dict) else inventory
        if not any(a.get("bundle_id") == APP for a in apps):
            raise RuntimeError("Could not verify counter in the guest app inventory")
        self.log("installed", target="ios", bundle=APP, entries=len(apps))
        del apps, inventory
        self.call("launch", "ios", id=APP)
        self.observe("ios", 0, 90)
        self.call("pause_device", "ios")
        android = self.call("start_android", "android", avd=args.avd, read_only=True, window=False)
        if android.get("owned") is not True:
            raise RuntimeError("Expected a runner-owned Android emulator")
        self.log("booted", target="android", api=android.get("info", {}).get("api"))
        self.call("wait_ready", "android", android="package_manager", timeout_ms=60_000)
        self.call("install", "android", path=str(args.apk.resolve()))
        self.call("launch", "android", id=APP)
        self.observe("android", 0, 60)
        self.call("resume_device", "ios")
        # QEMU can return its last pre-pause frame while iOS is still
        # recovering. Require a live, read-only guest RPC before checking
        # both displays. The two taps must never be used as a wake-up probe.
        self.call("wait_ready", "ios", timeout_ms=180_000)
        steps = self.check_pair(0)
        self.log("input", steps=steps)
        start = time.monotonic()
        result = self.call("run_matrix", targets=TARGETS, steps=steps)
        if (not result["ok"] or len(result["results"]) != 2 or
                {r["target"] for r in result["results"] if r["ok"] and r["completed"] == 1}
                != set(TARGETS)):
            raise RuntimeError("One or more taps failed")
        self.check_pair(1)
        self.log("pair_verified", elapsed=round(time.monotonic() - start, 3))
        for target in TARGETS:
            self.call("stop", target)
        if self.call("sessions"):
            raise RuntimeError("Session cleanup incomplete")

    def run_bounded(self, args, timeout=75 * 60, grace=60):
        expired = threading.Event()
        forced = threading.Event()

        def close_input():
            # EOF requests normal cleanup, even when a test assertion fails.
            with contextlib.suppress(OSError, ValueError):
                self.proc.stdin.close()

        def expire():
            if self.proc.poll() is None:
                expired.set()
                close_input()

        def force_exit():
            if self.proc.poll() is None:
                expired.set()
                forced.set()
                self.proc.kill()

        # A blocked pipe can stall both readline and close. Keep the final
        # fallback independent of the thread requesting graceful shutdown.
        timers = (threading.Timer(timeout, expire), threading.Timer(timeout + grace, force_exit))
        for timer in timers:
            timer.daemon = True
            timer.start()
        try:
            self.run(args)
        finally:
            try:
                close_input()
                self.proc.wait()
            finally:
                for timer in timers:
                    timer.cancel()
                    timer.join()
            if expired.is_set():
                self.log("timeout", limit_seconds=timeout, cleanup_grace_seconds=grace,
                         forced_exit=forced.is_set())
                raise TimeoutError(f"Counter test exceeded {timeout} seconds")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("runner", type=Path)
    parser.add_argument("--phone", type=Path, required=True)
    parser.add_argument("--avd", default="MobileRunner")
    parser.add_argument("--ipa", type=Path, default=Path("artifacts/counter.ipa"))
    parser.add_argument("--apk", type=Path, default=Path("artifacts/counter.apk"))
    parser.add_argument("--out", type=Path, required=True, help="new directory for test evidence")
    args = parser.parse_args()
    for path in [args.runner, args.ipa, args.apk, args.phone / "Disk.img"]:
        if not path.is_file():
            parser.error(f"Missing file: {path}")
    args.out.mkdir(parents=True, exist_ok=False)
    with stay_awake(), subprocess.Popen([args.runner.resolve(), "mcp"], env=configuration(),
                                        stdin=subprocess.PIPE, stdout=subprocess.PIPE) as proc:
        trial = Trial(proc, args.out)
        trial.run_bounded(args)
        if proc.returncode:
            raise RuntimeError("Runner exited unsuccessfully")
        trial.log("finished", ok=True)


if __name__ == "__main__":
    main()
