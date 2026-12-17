"""Time verified counter increments on a disposable vphone-windows guest.

Run with Windows Python or WSL Python and Windows interop. Pass absolute
Windows paths for the IPA and the powered-off, blank template directory.
The runner executable can also use its /mnt/... path under WSL. Redirect
stdout to a JSONL file. A missing accessibility service fails the trial.
With --visual-check and Pillow, also test one screen-verified tap if the
initial label lookup failed before any tap. This never contributes to p95.
"""
import argparse
import base64
import contextlib
import json
import os
from pathlib import Path, PureWindowsPath
import queue
import re
import struct
import subprocess
import sys
import time

from benchmark_x86sim import APP, Counter, emit, timings


TARGET = "a"


class Baseline(Counter):
    def request(self, name, timeout=360, **args):
        """Check setup and shutdown payloads, including disposable ownership."""
        if name != "sessions":
            args["target"] = TARGET
        self.seq += 1
        request = dict(jsonrpc="2.0", id=self.seq, method="tools/call",
                       params=dict(name=name, arguments=args))
        start = time.perf_counter()
        self.proc.stdin.write((json.dumps(request) + "\n").encode())
        self.proc.stdin.flush()
        while True:
            try:
                received, line = self.replies.get(timeout=max(0, start + timeout - time.perf_counter()))
            except queue.Empty:
                raise TimeoutError(f"{name} timed out") from None
            if not line:
                raise RuntimeError(f"Runner exited during {name}")
            packet = json.loads(line)
            if packet.get("id") == self.seq:
                break
            # A cancelled or timed-out operation may finish before stop.
            if name != "stop":
                raise RuntimeError(f"Unexpected reply during {name}")
        result = packet.get("result", {})
        if "error" in packet or result.get("isError"):
            raise RuntimeError(f"{name} failed: {packet.get('error', result)}")
        if name == "screenshot":
            part = result["content"][0]
            if part.get("mimeType") != "image/png":
                raise RuntimeError("Expected a native PNG from vphone")
            return base64.b64decode(part["data"], validate=True)
        body = json.loads(result["content"][0]["text"])
        if name not in ("boot_vphone", "sessions") and body.get("ok") is not True:
            raise RuntimeError(f"Unconfirmed {name}")
        emit(name, elapsed_ms=round((received - start) * 1000, 3))
        return body


def visual_check(agent):
    from counter_frame import read_count

    def observe(expected):
        deadline = time.monotonic() + 60
        while time.monotonic() < deadline:
            frame = agent.request("screenshot", timeout=30)
            count = read_count(frame, "ios")
            if count == expected:
                return struct.unpack_from(">II", frame, 16)
            if count is not None and count > expected:
                break
            time.sleep(.3)
        raise RuntimeError(f"Could not verify Count {expected} on screen")

    size = observe(0)
    start = time.monotonic()
    agent.request("tap", x=size[0] // 2, y=size[1] // 2)
    if observe(1) != size:
        raise RuntimeError("Screen size changed during the visual check")
    emit("visual_check", before=0, after=1, size=size, comparable=False,
         elapsed_ms=round((time.monotonic() - start) * 1000, 3))


def run(agent, args):
    emit("starting", engine="vphone", target=TARGET, disposable=True, bundle=APP)
    opened = agent.request("boot_vphone", path=args.phone, disposable=True)
    try:
        if opened.get("engine") != "vphone" or opened.get("disposable") is not True:
            raise RuntimeError("Runner did not confirm a disposable vphone. Aborting before install")
        agent.request("wait_ready", timeout=args.ready_seconds + 60,
                      timeout_ms=args.ready_seconds * 1000)
        agent.request("install", path=args.ipa)
        agent.request("launch", id=APP)
        counts = {TARGET: 0}
        latencies = []
        initial_label = False
        try:
            agent.request("wait_for", label="Count 0", timeout_ms=60000, timeout=90)
            initial_label = True
            warmup = agent.increment(counts, [TARGET])
            emit("warmup", counts=counts, ms=warmup)
            start = time.monotonic()
            for index in range(1, args.rounds + 1):
                ms = agent.increment(counts, [TARGET])
                latencies.append(ms[TARGET])
                emit("verified", phase="single", iteration=index, counts=counts, ms=ms)
        except (RuntimeError, TimeoutError) as exc:
            # An unsupported AX method and a missing label are distinct failures.
            failure = str(exc).lower()
            ax_error = re.search(r"ax element query failed\s*\((-?\d+)\)", failure)
            unsupported = any(s in failure for s in (
                "unknown method", "method not found", "unsupported method", "not implemented",
            ))
            emit("unverified", verified_rounds=len(latencies), comparable=False,
                 ax_code=int(ax_error[1]) if ax_error else None,
                 reason="Guest accessibility API unsupported" if unsupported else
                        "Could not verify the counter using ui.wait and ui.tap_element")
            if args.visual_check and not initial_label and isinstance(exc, RuntimeError):
                visual_check(agent)
            raise
        emit("summary", engine="vphone", phase="single", seconds=round(time.monotonic() - start, 3),
             by_target={TARGET: timings(latencies)})
    finally:
        failed = sys.exc_info()[0] is not None
        try:
            agent.request("stop", timeout=60)
            if agent.request("sessions", timeout=15) != []:
                raise RuntimeError("Session cleanup incomplete")
            emit("stopped")
        except Exception as exc:
            emit("cleanup_failed", error=type(exc).__name__)
            if not failed:
                raise
            print(f"Also check guest cleanup: {exc}", file=sys.stderr)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("runner")
    parser.add_argument("ipa")
    parser.add_argument("phone")
    parser.add_argument("--rounds", default=20, type=int)
    parser.add_argument("--visual-check", action="store_true", help="Requires Pillow")
    parser.add_argument("--ready-seconds", default=2700, type=int)
    args = parser.parse_args()
    if args.rounds < 1 or not 1 <= args.ready_seconds <= 5400:
        parser.error("Use positive rounds and 1 to 5400 seconds for readiness")
    if not all(PureWindowsPath(p).is_absolute() for p in (args.ipa, args.phone)):
        parser.error("Pass absolute Windows paths for the IPA and vphone template")
    env = dict(os.environ, MOBILE_IDLE_PAUSE_SECS="0", MOBILE_MCP_WORKERS="2")
    runner = args.runner
    if os.name != "nt":
        if PureWindowsPath(runner).is_absolute():
            runner = subprocess.check_output(["wslpath", "-u", runner], text=True).strip()
        # WSL only forwards variables named in WSLENV to a Windows child.
        keys = ["MOBILE_IDLE_PAUSE_SECS", "MOBILE_MCP_WORKERS"]
        keys.extend(k for k in env if k.startswith("MOBILE_VPHONE_"))
        env["WSLENV"] = ":".join([env.get("WSLENV", ""), *keys]).strip(":")
    with subprocess.Popen([str(Path(runner).resolve()), "mcp"], env=env,
                          stdin=subprocess.PIPE, stdout=subprocess.PIPE) as proc:
        try:
            agent = Baseline(proc, [])
            agent.initialize(30)
            run(agent, args)
        finally:
            # EOF also closes an owned guest if the boot reply was lost.
            with contextlib.suppress(OSError):
                proc.stdin.close()
            try:
                proc.wait(timeout=60)
            except subprocess.TimeoutExpired:
                proc.kill()
                proc.wait()
                raise
    if proc.returncode:
        raise RuntimeError(f"Runner exited with code {proc.returncode}")


if __name__ == "__main__":
    try:
        main()
    except Exception as error:
        emit("failed", error=type(error).__name__)
        print(error, file=sys.stderr)
        sys.exit(1)
