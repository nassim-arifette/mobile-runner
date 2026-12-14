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
        self.log(name, target=target, duration=round(time.monotonic()-start, 3),
                 ok=not reply.get("isError"))
        if reply.get("isError"):
            raise RuntimeError(f"{target or 'pair'} {name} failed: {part['text']}")
        if name == "screenshot":
            if part.get("mimeType") != "image/png":
                raise RuntimeError("Expected native PNG")
            return base64.b64decode(part["data"], validate=True)
        return json.loads(part["text"])

    def observe(self, target, expected, timeout):
        deadline = time.monotonic() + timeout
        while True:
            frame = self.call("screenshot", target)
            count = read_count(frame, target)
            if count == expected:
                return frame
            if count is not None and count > expected or time.monotonic() >= deadline:
                (self.out / f"unexpected-{target}.png").write_bytes(frame)
                raise RuntimeError(f"{target} expected Count {expected}, observed {count}")
            time.sleep(2)

    def check_pair(self, expected):
        states = self.call("sessions")
        live = {s["target"]: s for s in states if s.get("paused") is False}
        if (set(live) != set(TARGETS) or live["android"]["engine"] != "Android"
                or live["ios"]["engine"] != "vphone" or not live["ios"].get("disposable")):
            raise RuntimeError("Both disposable sessions must be running")
        self.log("active", targets=TARGETS)
        steps = []
        for target in TARGETS:
            # Before input both frames must already show zero. Never tap a
            # stale screen, and never retry a tap after an uncertain result.
            frame = self.observe(target, expected, 60 if expected else 0)
            w, h = struct.unpack_from(">II", frame, 16)
            filename = f"{target}-{expected}.png"
            (self.out / filename).write_bytes(frame)
            self.log("verified", target=target, count=expected, width=w, height=h,
                     filename=filename, sha256=hashlib.sha256(frame).hexdigest())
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
        time.sleep(26)
        self.call("install", "android", path=str(args.apk.resolve()))
        self.call("launch", "android", id=APP)
        self.observe("android", 0, 60)
        self.call("resume_device", "ios")
        steps = self.check_pair(0)
        self.log("input", steps=steps)
        start = time.monotonic()
        result = self.call("run_matrix", targets=TARGETS, steps=steps)
        if (not result["ok"] or len(result["results"]) != 2 or
                {r["target"] for r in result["results"] if r["ok"] and r["completed"] == 1}
                != set(TARGETS)):
            raise RuntimeError("One or more taps failed")
        time.sleep(2)
        self.check_pair(1)
        self.log("pair_verified", elapsed=round(time.monotonic() - start, 3))
        for target in TARGETS:
            self.call("stop", target)
        if self.call("sessions"):
            raise RuntimeError("Session cleanup incomplete")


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
        try:
            trial.run(args)
        finally:
            # EOF asks the runner to clean up its owned devices on failure too.
            proc.stdin.close()
            proc.wait()
        if proc.returncode:
            raise RuntimeError("Runner exited unsuccessfully")
        trial.log("finished", ok=True)


if __name__ == "__main__":
    main()
