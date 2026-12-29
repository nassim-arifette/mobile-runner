"""Measure a reviewed x86Sim launcher in an empty Linux profile, without an Apple runtime.

Pass the extracted AppRun and a disk-backed scratch directory. Optionally add
the Linux Rust test binary for the pooled inventory trials. See PERFORMANCE.md.
"""
import argparse
import base64
import contextlib
import hashlib
import json
import os
from pathlib import Path
import signal
import struct
import subprocess
import sys
import tempfile
import time

ORDER = (False, True, True, False, True, False, False, True)
LOW_RAM = Path(__file__).resolve().parents[1] / "src/linux_engine/low_ram.sh"
DEVICE = "Test profile 1"
PROBE = "x86sim::mcp::pool::benchmark::launcher_processes"


def prepare(root, launcher):
    # Do not let a local x86Sim configuration, an existing launcher selection
    # or inherited allocator tuning affect either side of the comparison.
    env = dict(PATH="/usr/bin:/bin", LANG="C.UTF-8", X86SIM_DARLING_MODE="system",
               MOBILE_X86SIM_BIN=str(launcher), X86SIM_KSM="0")
    for key in ("HOME", "X86SIM_DATA", "X86SIM_CACHE", "TMPDIR", "XDG_DATA_HOME",
                "XDG_CACHE_HOME", "XDG_CONFIG_HOME", "XDG_RUNTIME_DIR", "MOBILE_RUNNER_HOME"):
        (root / key).mkdir(mode=0o700)
        env[key] = str(root / key)
    version = subprocess.check_output([launcher, "--version"], env=env, cwd=root,
                                      text=True, timeout=120)
    release = version.split()[:2]
    if release not in [["x86Sim", v] for v in ("0.21.0", "0.22.0", "0.22.1", "0.23.0")]:
        raise RuntimeError("Use the official 0.21.0, 0.22.0, 0.22.1 or 0.23.0 AppRun")
    env["MOBILE_BENCH_VERSION"] = release[1]
    for i in range(1, 9):
        profile = root / "X86SIM_DATA/var" / f"device-a64-bench-{i}"
        profile.mkdir(parents=True)
        (profile / "name").write_text(f"Test profile {i}\n")
        spec = f"SIMULATOR_MODEL_IDENTIFIER=iPhone17,1\nSIMULATOR_UDID=BENCH-{i}\n"
        if i == 1:
            ring = root / "x86sim-a64-bench-1-simfb.ring"
            write_frame(ring)
            spec += ("SIMULATOR_MAINSCREEN_WIDTH=1206\nSIMULATOR_MAINSCREEN_HEIGHT=2622\n"
                     f"SIMULATOR_MAINSCREEN_SCALE=3\nSIMFB_RING=/Volumes/SystemRoot{ring}\n")
        (profile / "sim.env").write_text(spec)
    return env


def write_frame(path):
    # A single static BGRA pattern in slot zero of the documented SIMFB v3 ring.
    w, h = 1206, 2622
    slot = (w * h * 4 + 4095) & ~4095
    header = bytearray(4096)
    struct.pack_into("<4s6I", header, 0, b"SFBR", 3, 3, slot, w, h, w * 4)
    struct.pack_into("<QI", header, 32, 1, 0)
    for i in range(3):
        struct.pack_into("<QQIII", header, 64 + 32 * i, int(i == 0), time.time_ns(), w, h, w * 4)
    with path.open("xb") as stream:
        stream.write(header)
        for y in range(h):
            stream.write(b"".join(bytes(((x // 4 + y // 3) % 256, (y // 11 + x // 6) % 256,
                                         (x // 16 + (y // 11) * 7) % 256, 255)) for x in range(w)))
        stream.truncate(4096 + 3 * slot)


def inventory(probe, env, n, shared):
    settings = dict(env, MOBILE_BENCH_CLIENTS=str(n), MOBILE_X86SIM_SHARED_MCP=str(int(shared)))
    report = subprocess.run([probe, "--ignored", "--exact", PROBE, "--nocapture", "--test-threads=1"],
                            cwd=env["HOME"], env=settings, timeout=120,
                            check=True, text=True, capture_output=True)
    row, = [json.loads(line.split("M2_MEASUREMENT ", 1)[1])
            for line in report.stderr.splitlines() if "M2_MEASUREMENT " in line]
    assert row["profiles"] == 8 and row["version"] == env["MOBILE_BENCH_VERSION"]
    assert row["processes"] == (1 if shared else n)
    return row


def request(p, seq, method, **params):
    call = dict(jsonrpc="2.0", method=method, params=params)
    if seq:
        call["id"] = seq
    p.stdin.write(json.dumps(call).encode() + b"\n")
    p.stdin.flush()
    if seq:
        for line in p.stdout:
            response = json.loads(line)
            if response.get("id") == seq:
                result = response["result"]
                if result.get("isError"):
                    raise RuntimeError(f"x86Sim refused {method}")
                return result
        raise RuntimeError(f"x86Sim exited during {method}")


@contextlib.contextmanager
def server(env, low):
    cmd = [env["MOBILE_X86SIM_BIN"], "mcp"]
    if low:
        cmd = ["/bin/sh", LOW_RAM, *cmd]
    with subprocess.Popen(cmd, cwd=env["HOME"], env=env, stdin=subprocess.PIPE, stdout=subprocess.PIPE) as p:
        try:
            signal.alarm(90)
            hello = request(p, 1, "initialize", protocolVersion="2025-06-18", capabilities={},
                            clientInfo={"name": "performance-test", "version": "1"})
            assert hello["serverInfo"]["version"] == env["MOBILE_BENCH_VERSION"]
            request(p, None, "notifications/initialized")
            yield p
        finally:
            signal.alarm(0)
            p.stdin.close()
            try:
                p.wait(timeout=5)
            except subprocess.TimeoutExpired:
                p.kill()


def captures(env, low, full, frames):
    args = dict(phone=DEVICE, format="png", settle=False)
    if full:
        args["scale"] = 1
    elapsed, hashes = [], set()
    with server(env, low) as p:
        for i in range(frames):
            start = time.perf_counter_ns()
            reply = request(p, i + 2, "tools/call", name="screenshot", arguments=args)
            raw, = [x["data"] for x in reply["content"] if x["type"] == "image"]
            image = base64.b64decode(raw, validate=True)
            assert image.startswith(b"\x89PNG\r\n\x1a\n")
            w, h = struct.unpack_from(">II", image, 16)
            assert (w, h) == ((1206, 2622) if full else (402, 874))
            elapsed.append(round((time.perf_counter_ns() - start) / 1e6, 3))
            hashes.add(hashlib.sha256(image).hexdigest())
        time.sleep(0.2)
        rollup = Path(f"/proc/{p.pid}/smaps_rollup").read_text()
        fields = {line.split()[0]: int(line.split()[1]) for line in rollup.splitlines()[1:]}
    digest, = hashes
    return dict(tune=low, frames=frames, width=w, height=h, hash=digest, latencies_ms=elapsed,
                pss_kib=fields["Pss:"], anon_kib=fields["Anonymous:"],
                private_kib=fields["Private_Clean:"] + fields["Private_Dirty:"])


def timeout(*_):
    raise TimeoutError("x86Sim MCP timed out")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("launcher", type=Path)
    parser.add_argument("scratch", type=Path)
    parser.add_argument("--probe", type=Path, help="Linux Mobile Runner test binary for inventory trials")
    parser.add_argument("--smoke", action="store_true", help="Only check the setup and PNG output")
    args = parser.parse_args()
    if not __debug__ or sys.platform != "linux":
        parser.error("Use Linux with Python assertions enabled")
    probe = args.probe.resolve(strict=True) if args.probe else None
    launcher = args.launcher.resolve(strict=True)
    if launcher.name != "AppRun":
        parser.error("Pass AppRun from the extracted official release")
    signal.signal(signal.SIGALRM, timeout)
    with tempfile.TemporaryDirectory(dir=args.scratch.resolve(strict=True)) as temp:
        env = prepare(Path(temp), launcher)
        order = ORDER[:2] if args.smoke else ORDER
        report = {"version": env["MOBILE_BENCH_VERSION"], "profiles": 8, "trials": [], "captures": []}
        if probe:
            report["warmup"] = inventory(probe, env, 1, False)
            for n in (2, 8):
                for shared in order:
                    report["trials"].append(inventory(probe, env, n, shared))
        for full in (False, True):
            rows = [captures(env, low, full, 2 if args.smoke else 20) for low in order]
            assert len({r["hash"] for r in rows}) == 1
            report["captures"].extend(rows)
        print(json.dumps(report, indent=2))


if __name__ == "__main__":
    main()
