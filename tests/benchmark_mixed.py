"""Verify Android and x86Sim agent actions through one Windows or Linux MCP server.

Use a powered-off dedicated x86Sim profile, disposable AVD and two counter builds.
The benchmark times through receipt of the verified UI page, excluding model time.
"""
import argparse
import os
from pathlib import Path
import re
import shutil
import subprocess
import sys
import time

from benchmark_x86sim import (APP, MemoryAbort, check_headroom, cli, emit, execute, linux_command,
                              phase_window, report_host, timings, windows_snapshot)


TARGETS = ("ios", "android")


def reclaim_idle(group, limit, phase):
    """Keep 800 MiB of the guest's file cache, even when admission is delayed."""
    from benchmark_x86sim import reclaim_cache, slice_stats
    stats = slice_stats(group)
    amount = max(0, min(limit, int(stats["file_mib"]) - 800))
    if amount and not any(line.startswith("oom_kill ") and line != "oom_kill 0"
                          for line in stats["events"]):
        reclaim_cache(group, amount, phase)
    else:
        emit("slice", phase=phase, **stats)


def inspect_slice(phase, mib=0, *, idle=False):
    """Read guest memory counters or request scoped reclaim before Android boots."""
    directory = subprocess.check_output(linux_command("wslpath", "-a", "-u", "--",
                                                       str(Path(__file__).resolve().parent)),
                                        timeout=15, text=True).strip()
    if not directory.startswith("/") or "\n" in directory:
        raise RuntimeError("Cannot locate the Linux benchmark helpers")
    command = linux_command("systemd-run", "--user", "--scope", "--quiet",
                            "--slice=x86sim.slice", f"--unit=mr-x86sim-trim-{os.getpid()}",
                            "python3", "-B", "-c",
                            "import sys; sys.path.insert(0,sys.argv[1]); "
                            "from benchmark_x86sim import benchmark_slice, reclaim_cache, slice_stats, emit; "
                            "from benchmark_mixed import reclaim_idle; "
                            "g=benchmark_slice(); n=int(sys.argv[2]); "
                            "reclaim_idle(g,n,sys.argv[3]) if sys.argv[4]=='idle' else "
                            "reclaim_cache(g,n,sys.argv[3]) if n else "
                            "emit('slice',phase=sys.argv[3],**slice_stats(g))",
                            directory, str(mib), phase, "idle" if idle else "initial")
    subprocess.run(command, timeout=30, check=True)


def install_and_observe(agent, apk, count):
    """Wake the iPhone during Android installation without sending it a gesture."""
    start = time.perf_counter()
    ms = agent.batch_calls({
        "android": ("install", dict(target="android", path=str(apk.resolve()))),
        "ios": ("wait_for", dict(target="ios", label=f"Count {count}", timeout_ms=30000)),
    }, timeout=180)
    emit("install_and_observe", ms=ms, elapsed_ms=round((time.perf_counter() - start) * 1000, 3))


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
             counts=counts, windows=windows_snapshot(path, start_ms) if path else None)


def android_diagnostics(agent):
    """Report only memory and liveness for our disposable guest. No UI, logs or input."""
    serial = getattr(agent, "android_serial", None)
    if not isinstance(serial, str) or not re.fullmatch(r"emulator-\d+", serial):
        return
    adb = shutil.which("adb")
    if not adb and os.getenv("ANDROID_HOME"):
        adb = str(Path(os.environ["ANDROID_HOME"]) / "platform-tools" / ("adb.exe" if os.name == "nt" else "adb"))
    if not adb:
        return
    try:
        output = subprocess.check_output(
            [adb, "-s", serial, "shell",
             "cat /proc/meminfo; dumpsys power | grep mWakefulness=; "
             f"pidof {APP} >/dev/null && echo counter_alive; "
             "pidof org.mobilerunner.ui >/dev/null && echo reader_alive; true"],
            timeout=6, stderr=subprocess.DEVNULL, text=True, errors="replace")
    except (OSError, subprocess.SubprocessError) as error:
        emit("android_diagnostic_error", error=type(error).__name__)
        return
    memory = {k: int(v) for k, v in re.findall(r"^(MemTotal|MemAvailable|SwapFree):\s+(\d+)", output, re.M)}
    emit("android_diagnostics", memory_kib=memory, awake="mWakefulness=Awake" in output,
         counter_alive="counter_alive" in output, reader_alive="reader_alive" in output)


def run(agent, args):
    try:
        run_pair(agent, args)
    except MemoryAbort:
        raise
    except Exception:
        android_diagnostics(agent)
        raise


def run_pair(agent, args):
    counts = {}
    if args.ios_budget_mib or (not args.windows_csv and not args.linux_ios_first):
        # Exercise the Android reader through the cold-boot background work
        # before admitting the second device. Keep these timings separate.
        with phase_window(args.windows_csv, "android_only"):
            check_admission(args, "android", args.android_budget_mib)
            start_android(agent, args, counts)
            samples = []
            for i in range(2 * args.rounds):
                ms = agent.increment(counts, ("android",), observe=True)
                samples.append(ms["android"])
                emit("verified", phase="android_only", iteration=i + 1, counts=counts, ms=ms)
            agent.verify(counts)
            emit("android_summary", ms=timings(samples), counts=counts)
        wait_for_budget(agent, args, "ios", args.ios_budget_mib)
    else:
        check_admission(args, "ios", args.start_budget_mib)
    with phase_window(args.windows_csv, "setup_ios"):
        agent.call("ios", "start_ios", x86sim=args.phones[0])
        agent.call("ios", "install", path=str(args.ipa.resolve()))
        agent.call("ios", "launch", id=APP)
        agent.call("ios", "wait_for", label="Count 0", timeout_ms=60000)
        counts["ios"] = 0
        emit("warmup", ms=agent.increment(counts, ("ios",), observe=True), counts=counts)
        if args.reclaim_mib:
            inspect_slice("before_android", args.reclaim_mib)
    if "android" not in counts:
        with phase_window(args.windows_csv, "setup_android"):
            if args.reclaim_mib:
                time.sleep(6)
            wait_for_budget(agent, args, "android", args.android_budget_mib)
            start_android(agent, args, counts)
    with phase_window(args.windows_csv, "isolation"):
        agent.verify(counts)
        # Each isolated gesture must leave the other device unchanged.
        for t in TARGETS:
            ms = agent.increment(counts, (t,), observe=True)
            agent.verify(counts)
            emit("isolation", tapped=t, counts=counts, ms=ms)
    if args.reclaim_mib:
        inspect_slice("before_mixed")
    if args.windows_csv:
        measure_pair(agent, counts, args.rounds, args.windows_csv)
    else:
        from linux_host_stats import LinuxStats
        with LinuxStats() as stats:
            measure_pair(agent, counts, args.rounds, None)
        emit("linux_mixed", **stats.summary())
    if args.reclaim_mib:
        inspect_slice("after_mixed")
    for t in reversed(counts):
        agent.call(t, "stop")


def check_admission(args, target, budget):
    if args.windows_csv:
        return check_headroom(args.windows_csv, args.reserve_mib, budget=budget, target=target)
    from linux_host_stats import LinuxStats
    available = LinuxStats.available_mib()
    ram = args.linux_ram_mib[0 if target == "android" else 1]
    admitted = available >= args.reserve_mib + ram
    emit("linux_budget", target=target, available_mib=available, ram_cost_mib=ram,
         floor_mib=args.reserve_mib, admitted=admitted)
    if not admitted:
        raise MemoryAbort(f"Insufficient Linux memory to start {target}")


def wait_for_budget(agent, args, target, budget):
    deadline = time.monotonic() + args.admission_wait
    idle_at = time.monotonic() + 50
    idle_mib = args.idle_reclaim_mib if target == "android" else 0
    while True:
        try:
            check_admission(args, target, budget)
            return
        except MemoryAbort:
            if time.monotonic() >= deadline or agent.memory_error:
                raise
            if idle_mib and time.monotonic() >= idle_at:
                inspect_slice("idle_refill", idle_mib, idle=True)
                idle_mib = 0
            time.sleep(5)


def start_android(agent, args, counts):
    agent.call("android", "start_android", avd=args.avd, read_only=True, window=False)
    agent.call("android", "wait_ready", android="package_manager", timeout_ms=120000)
    if "ios" in counts:
        if args.reclaim_mib:
            inspect_slice("before_wake")
        install_and_observe(agent, args.apk, counts["ios"])
        if args.reclaim_mib:
            inspect_slice("after_wake")
    else:
        agent.call("android", "install", path=str(args.apk.resolve()))
    agent.call("android", "launch", id=APP)
    agent.call("android", "wait_for", label="Count 0", timeout_ms=60000)
    counts["android"] = 0


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("runner", type=Path)
    parser.add_argument("avd")
    parser.add_argument("phone")
    parser.add_argument("apk", type=Path)
    parser.add_argument("ipa", type=Path)
    parser.add_argument("--rounds", default=20, type=int)
    parser.add_argument("--windows-csv", type=Path)
    parser.add_argument("--reserve-mib", type=int, default=1536)
    order = parser.add_mutually_exclusive_group(required=True)
    order.add_argument("--start-budget-mib", type=int, nargs=2, metavar=("RAM", "COMMIT"),
                       help="Start iOS first and budget the entire pair before starting it")
    order.add_argument("--ios-budget-mib", type=int, nargs=2, metavar=("RAM", "COMMIT"),
                       help="Measure Android first and budget the additional Windows draw of iOS")
    order.add_argument("--linux-ram-mib", type=int, nargs=2, metavar=("ANDROID", "IOS"),
                       help="Native Linux RAM budgets in MiB for Android and iOS, respectively")
    parser.add_argument("--linux-ios-first", action="store_true",
                        help="Verify the iOS app before starting Android, skipping the Android-only baseline")
    parser.add_argument("--android-budget-mib", type=int, nargs=2, metavar=("RAM", "COMMIT"),
                        help="Expected Windows draw of starting the Android emulator")
    parser.add_argument("--abort-windows-mib", type=int, default=512)
    parser.add_argument("--reclaim-mib", type=int, default=0)
    parser.add_argument("--idle-reclaim-mib", type=int, default=0,
                        help="One extra scoped cache reclaim after 50 s waiting for Android admission")
    parser.add_argument("--admission-wait", type=int, default=0,
                        help="Seconds to wait for Windows to regain headroom before starting Android")
    args = parser.parse_args()
    args.phones = [args.phone]
    if args.linux_ios_first and not args.linux_ram_mib:
        parser.error("--linux-ios-first requires --linux-ram-mib")
    if args.linux_ram_mib:
        if not sys.platform.startswith("linux") or args.windows_csv or args.android_budget_mib:
            parser.error("Use --linux-ram-mib on native Linux without Windows sampler arguments")
        args.abort_windows_mib = 0
    elif (os.name != "nt" or not os.getenv("MOBILE_X86SIM_DISTRO") or not args.android_budget_mib
          or not args.windows_csv or not args.windows_csv.is_file() or args.abort_windows_mib < 1):
        parser.error("Windows needs MOBILE_X86SIM_DISTRO, sampler CSV, Android budget and positive abort floor")
    if not os.getenv("MOBILE_X86SIM_BIN") or not all(p.is_file() for p in (
            args.runner, args.apk, args.ipa, Path(os.environ.get("MOBILE_ANDROID_UI_APK", "")))):
        parser.error("Check the runner, counter APK and IPA, MOBILE_X86SIM_BIN and MOBILE_ANDROID_UI_APK")
    if not args.start_budget_mib and (args.reclaim_mib or args.idle_reclaim_mib):
        parser.error("Pre-Android reclaim options require iOS-first startup")
    if (min(args.rounds, args.reserve_mib, *(args.start_budget_mib or args.ios_budget_mib or args.linux_ram_mib),
            *(args.android_budget_mib or [])) < 1
            or args.reserve_mib < args.abort_windows_mib
            or min(args.reclaim_mib, args.idle_reclaim_mib, args.admission_wait) < 0):
        parser.error("Use positive budgets and rounds, a reserve at least as high as the emergency "
                     "threshold and a non-negative reclaim amount")
    start = time.time_ns() // 1_000_000
    if args.linux_ram_mib:
        from linux_host_stats import LinuxStats
        # Use the launcher's own namespace. A host unzip binary may be invisible to it.
        cli("devapp", "inspect", str(args.ipa.resolve()))
        emit("ipa_inspected")
        stats = LinuxStats()
        try:
            with stats:
                execute(args, scenario=run)
        finally:
            emit("linux_host", **stats.summary())
        return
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
