"""Verify Android and x86Sim agent actions together through one Windows MCP server.

Use a powered-off dedicated x86Sim profile, disposable AVD and two counter builds.
The benchmark times through receipt of the verified UI page, excluding model time.
"""
import argparse
import os
from pathlib import Path
import subprocess
import sys
import time

from benchmark_x86sim import (APP, MemoryAbort, check_headroom, emit, execute, linux_command,
                              phase_window, report_host, timings, windows_snapshot)


TARGETS = ("ios", "android")


def reclaim(mib):
    """Run the same scoped file reclaim as the Linux benchmark before Android boots."""
    directory = subprocess.check_output(linux_command("wslpath", "-a", "-u", "--",
                                                       str(Path(__file__).resolve().parent)),
                                        timeout=15, text=True).strip()
    if not directory.startswith("/") or "\n" in directory:
        raise RuntimeError("Cannot locate the Linux benchmark helpers")
    command = linux_command("systemd-run", "--user", "--scope", "--quiet",
                            "--slice=x86sim.slice", f"--unit=mr-x86sim-trim-{os.getpid()}",
                            "python3", "-B", "-c",
                            "import sys; sys.path.insert(0,sys.argv[1]); "
                            "from benchmark_x86sim import benchmark_slice, reclaim_cache; "
                            "reclaim_cache(benchmark_slice(),int(sys.argv[2]),'before_android')",
                            directory, str(mib))
    subprocess.run(command, timeout=30, check=True)


def measure_pair(agent, counts, rounds, path):
    """Interleave sequential and concurrent requests with both devices awake."""
    samples = {mode: {key: [] for key in (*TARGETS, "both")} for mode in ("serial", "parallel")}
    with phase_window(path, "mixed") as start_ms:
        for i in range(rounds):
            modes = ("serial", "parallel") if i % 2 == 0 else ("parallel", "serial")
            for mode in modes:
                # Balance which device goes first independently of the mode order.
                order = TARGETS if (i // 2) % 2 == 0 else TARGETS[::-1]
                groups = [order] if mode == "parallel" else [(t,) for t in order]
                times = {}
                start = time.perf_counter()
                for group in groups:
                    times.update(agent.increment(counts, group, observe=True))
                times["both"] = round((time.perf_counter() - start) * 1000, 3)
                for key, ms in times.items():
                    samples[mode][key].append(ms)
                emit("verified", phase=mode, iteration=i + 1, counts=counts, ms=times)
        agent.verify(counts)
        emit("mixed_summary", modes={mode: {k: timings(v) for k, v in rows.items()}
                                     for mode, rows in samples.items()},
             counts=counts, windows=windows_snapshot(path, start_ms))


def run(agent, args):
    counts = {}
    with phase_window(args.windows_csv, "setup_ios"):
        check_headroom(args.windows_csv, args.reserve_mib, budget=args.start_budget_mib, target="ios")
        agent.call("ios", "start_ios", x86sim=args.phones[0])
        agent.call("ios", "install", path=str(args.ipa.resolve()))
        agent.call("ios", "launch", id=APP)
        agent.call("ios", "wait_for", label="Count 0", timeout_ms=60000)
        counts["ios"] = 0
        emit("warmup", ms=agent.increment(counts, ("ios",), observe=True), counts=counts)
        if args.reclaim_mib:
            reclaim(args.reclaim_mib)
    with phase_window(args.windows_csv, "setup_android"):
        # Allow a full new Windows sampling window after reclaim.
        if args.reclaim_mib:
            time.sleep(6)
        # WSL can return pages to Windows asynchronously. Wait for fresh samples
        # without sending another guest command or changing any memory limits.
        deadline = time.monotonic() + args.admission_wait
        while True:
            try:
                check_headroom(args.windows_csv, args.reserve_mib, budget=args.android_budget_mib,
                               target="android")
                break
            except MemoryAbort:
                if time.monotonic() >= deadline or agent.memory_error:
                    raise
                time.sleep(5)
        agent.call("android", "start_android", avd=args.avd, read_only=True, window=False)
        agent.call("android", "wait_ready", android="package_manager", timeout_ms=120000)
        agent.call("android", "install", path=str(args.apk.resolve()))
        agent.call("android", "launch", id=APP)
        agent.call("android", "wait_for", label="Count 0", timeout_ms=60000)
        counts["android"] = 0
        agent.verify(counts)
        # Each isolated gesture must leave the other device unchanged.
        for t in TARGETS:
            ms = agent.increment(counts, (t,), observe=True)
            agent.verify(counts)
            emit("isolation", tapped=t, counts=counts, ms=ms)
    measure_pair(agent, counts, args.rounds, args.windows_csv)
    for t in reversed(TARGETS):
        agent.call(t, "stop")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("runner", type=Path)
    parser.add_argument("avd")
    parser.add_argument("phone")
    parser.add_argument("apk", type=Path)
    parser.add_argument("ipa", type=Path)
    parser.add_argument("--rounds", default=20, type=int)
    parser.add_argument("--windows-csv", type=Path, required=True)
    parser.add_argument("--reserve-mib", type=int, default=1536)
    parser.add_argument("--start-budget-mib", type=int, nargs=2, required=True, metavar=("RAM", "COMMIT"),
                        help="Expected total Windows draw for the pair before starting iOS")
    parser.add_argument("--android-budget-mib", type=int, nargs=2, required=True, metavar=("RAM", "COMMIT"),
                        help="Expected additional Windows draw after the iPhone is ready")
    parser.add_argument("--abort-windows-mib", type=int, default=512)
    parser.add_argument("--reclaim-mib", type=int, default=0)
    parser.add_argument("--admission-wait", type=int, default=0,
                        help="Seconds to wait for Windows to regain headroom before starting Android")
    args = parser.parse_args()
    args.phones = [args.phone]
    if os.name != "nt" or not all(os.getenv(k) for k in ("MOBILE_X86SIM_DISTRO", "MOBILE_X86SIM_BIN")):
        parser.error("Use Windows with MOBILE_X86SIM_DISTRO and MOBILE_X86SIM_BIN")
    if not all(p.is_file() for p in (args.runner, args.apk, args.ipa, args.windows_csv,
                                      Path(os.environ.get("MOBILE_ANDROID_UI_APK", "")))):
        parser.error("Check the runner, counter APK and IPA, sampler CSV and MOBILE_ANDROID_UI_APK")
    if (min(args.rounds, args.abort_windows_mib, *args.start_budget_mib, *args.android_budget_mib) < 1
            or args.reserve_mib < args.abort_windows_mib or min(args.reclaim_mib, args.admission_wait) < 0):
        parser.error("Use positive budgets and rounds, a reserve at least as high as the emergency "
                     "threshold and a non-negative reclaim amount")
    start = time.time_ns() // 1_000_000
    try:
        execute(args, scenario=run)
    finally:
        report_host(args.windows_csv, start, "host")


if __name__ == "__main__":
    try:
        main()
    except Exception as error:
        emit("failed", error=type(error).__name__)
        print(error, file=sys.stderr)
        sys.exit(1)
