"""Time one and then two dedicated x86Sim counter phones via Mobile Runner MCP.

Run inside Linux with two powered-off test profiles and the same runtime.
See PERFORMANCE.md. Only the two named phones are used. No reset or deletion.
"""
import argparse
import contextlib
import csv
import json
import math
import os
from pathlib import Path
import queue
import re
import shutil
import statistics
import subprocess
import sys
import time

from benchmark import Agent
from x86sim_metrics import sample


APP = "org.example.mobilercounter"


def emit(event, **fields):
    print(json.dumps(dict(unix_ms=time.time_ns() // 1_000_000, event=event, **fields)),
          flush=True)


def timings(values):
    return dict(n=len(values), median_ms=round(statistics.median(values), 2),
                p95_ms=round(sorted(values)[math.ceil(.95 * len(values)) - 1], 2))


def windows_snapshot(path, since_ms):
    """Use only the current trial's contiguous, complete Windows samples."""
    with path.open(encoding="utf-8-sig", newline="") as file:
        rows = [r for r in csv.DictReader(line for line in file if line.endswith("\n"))
                if r.get("wsl_working_set_mib") is not None and int(r["unix_ms"]) >= since_ms]
    if not rows:
        return None
    stamps = [int(row["unix_ms"]) for row in rows]
    stamps = [since_ms, *stamps, time.time_ns() // 1_000_000]
    return dict(samples=len(rows), max_gap_ms=max(b - a for a, b in zip(stamps, stamps[1:])),
                min_available_mib=min(int(r["available_mib"]) for r in rows),
                min_commit_free_mib=min(int(r["commit_free_mib"]) for r in rows))


def check_headroom(path, floor_mib):
    """Use recent host samples to decide whether to start or continue a pair."""
    if not floor_mib:
        return
    recent = windows_snapshot(path, time.time_ns() // 1_000_000 - 5000)
    if not recent or recent["max_gap_ms"] > 3000:
        raise RuntimeError("Missing or stale Windows memory samples")
    if recent["min_available_mib"] < floor_mib:
        raise RuntimeError(f"Available Windows RAM below {floor_mib} MiB in the last five seconds")


def cli(*args):
    return subprocess.check_output([os.environ["MOBILE_X86SIM_BIN"], *args],
                                   text=True, timeout=75).strip()


def check_off(names):
    rows = json.loads(cli("device", "list", "--json"))["phones"]
    profiles = set()
    for name in names:
        found = [row for row in rows if row["name"].casefold() == name.casefold()]
        if (len(found) != 1 or found[0]["name"] != name or found[0]["state"] != "off"
                or not found[0]["installed"] or found[0].get("unavailable")):
            raise RuntimeError(f"Expected an installed, powered-off test phone named {name}")
        profiles.add((found[0]["model"], found[0]["os"]))
    if len(profiles) != 1:
        raise RuntimeError("The benchmark requires the same model and runtime on both phones")
    return profiles.pop()


class Counter(Agent):
    def batch_calls(self, calls, timeout=60):
        requests, pending = [], {}
        for target, (name, args) in calls.items():
            self.seq += 1
            pending[self.seq] = target, name
            params = dict(name=name, arguments=args)
            requests.append(dict(jsonrpc="2.0", id=self.seq, method="tools/call", params=params))
        wire = "".join(json.dumps(r) + "\n" for r in requests).encode()
        start = time.monotonic()
        self.proc.stdin.write(wire)
        self.proc.stdin.flush()
        elapsed = {}
        while pending:
            try:
                received, line = self.replies.get(timeout=max(0, timeout + start - time.monotonic()))
            except queue.Empty:
                raise TimeoutError(f"Missing replies for {list(pending.values())}") from None
            if not line:
                raise RuntimeError("Runner exited during the benchmark")
            packet = json.loads(line)
            target, name = pending.pop(packet["id"])
            result = packet.get("result", {})
            if "error" in packet or result.get("isError"):
                raise RuntimeError(f"{target} {name} failed: {packet.get('error', result)}")
            if name == "run_matrix":
                report = json.loads(result["content"][0]["text"])
                row, = report["results"]
                if (not report["ok"] or not row["ok"] or row["target"] != target
                        or row.get("completed") != 2):
                    raise RuntimeError(f"Unverified increment on {target}: {row}")
            elapsed[target] = round((received - start) * 1000, 3)
        return elapsed

    def call(self, target, tool, **args):
        ms = self.batch_calls({target: (tool, dict(target=target, **args))}, 360)[target]
        emit(tool, target=target, elapsed_ms=ms)

    def verify(self, counts):
        self.batch_calls({t: ("wait_for", dict(target=t, label=f"Count {n}", timeout_ms=10000))
                          for t, n in counts.items()})

    def increment(self, counts, targets):
        calls = {}
        for t in targets:
            count = counts[t]
            steps = [
                dict(name="tap_element", arguments=dict(label=f"Count {count}")),
                dict(name="wait_for", arguments=dict(label=f"Count {count + 1}", timeout_ms=15000)),
            ]
            calls[t] = "run_matrix", dict(targets=[t], steps=steps)
        ms = self.batch_calls(calls)
        for t in targets:
            counts[t] += 1
        return ms


def measure(agent, counts, names, phase, rounds, duration=0, windows_csv=None, floor_mib=0):
    latencies = {t: [] for t in counts}
    memory = []
    start = time.monotonic()
    start_ms = time.time_ns() // 1_000_000
    before = sample([])
    index = 0
    while index < rounds or time.monotonic() - start < duration:
        if index % 5 == 0:
            if len(names) == 2:
                check_headroom(windows_csv, floor_mib)
            current = sample(names, os.environ["MOBILE_X86SIM_BIN"])
            emit("sample", phase=phase, **current)
            if current["pss_mib"] is not None:
                memory.append(current["pss_mib"])
        times = agent.increment(counts, counts)
        for t, ms in times.items():
            latencies[t].append(ms)
        index += 1
        emit("verified", phase=phase, iteration=index, counts=counts, ms=times)
        if duration:
            time.sleep(min(2, max(0, start + duration - time.monotonic())))
    after = sample([])
    seconds = time.monotonic() - start
    busy = 1 - (after["idle_ticks"] - before["idle_ticks"]) / max(
        1, after["cpu_ticks"] - before["cpu_ticks"])
    median_pss = statistics.median(memory) if memory else None
    emit("summary", phase=phase, seconds=round(seconds, 3), linux_cpu_pct=round(100 * busy, 2),
         by_target={t: timings(values) for t, values in latencies.items()},
         windows=windows_snapshot(windows_csv, start_ms) if windows_csv else None,
         median_pss_mib=median_pss, samples=len(memory))
    return median_pss


def wait_for_catalog(agent, target):
    """Wait for the first accessibility response without repeating a launch or gesture."""
    deadline = time.monotonic() + 60
    while True:
        remaining = int((deadline - time.monotonic()) * 1000)
        if remaining <= 0:
            raise TimeoutError("The demo catalog did not become accessible")
        try:
            agent.call(target, "wait_for", label="Sauce Labs Backpack - Black",
                       timeout_ms=remaining)
            return
        except RuntimeError as error:
            if "x86Sim snapshot:" not in str(error) or "no app answers" not in str(error):
                raise
            emit("catalog_pending", target=target)
            time.sleep(.5)


def scroll_demo(agent, targets, names, ipa):
    """Measure compositor output during gestures, separately from the counter."""
    for t in targets:
        agent.call(t, "install", path=str(ipa.resolve()))
        agent.call(t, "launch", id="com.saucelabs.mydemo.app.ios")
        wait_for_catalog(agent, t)
    emit("demo_ready", **sample(names, os.environ["MOBILE_X86SIM_BIN"]))
    seconds = 15
    with contextlib.ExitStack() as stack:
        meters = {}
        for t, name in zip(targets, names, strict=True):
            cmd = [os.environ["MOBILE_X86SIM_BIN"], "--phone", name, "fps", str(seconds)]
            meters[t] = stack.enter_context(subprocess.Popen(cmd, stdout=subprocess.PIPE, text=True))
        end = time.monotonic() + seconds
        y, to_y = 535, 205
        gestures = 0
        while time.monotonic() < end:
            args = dict(x=160, y=y, to_x=160, to_y=to_y, duration_ms=420)
            agent.batch_calls({t: ("swipe", dict(target=t, **args)) for t in targets})
            gestures += 1
            y, to_y = to_y, y
        for t, meter in meters.items():
            output, _ = meter.communicate(timeout=10)
            published = re.search(r"\((\d+) published\)", output)
            if meter.returncode or not published:
                raise RuntimeError(f"No valid frame count on {t}: {output}")
            emit("scroll", target=t, gestures=gestures, seconds=seconds,
                 published_fps=round(int(published[1]) / seconds, 2), meter=output.strip())


def run(agent, args):
    counts, names, containers, pss = {}, [], set(), []
    start_ms = time.time_ns() // 1_000_000
    emit("baseline", **sample([]))
    for t, name in zip(("a", "b"), args.phones):
        if t == "b":
            check_headroom(args.windows_csv, args.min_windows_mib)
        emit("starting", target=t)
        agent.call(t, "start_ios", x86sim=name)
        names.append(name)
        agent.call(t, "install", path=str(args.ipa.resolve()))
        agent.call(t, "launch", id=APP)
        agent.call(t, "wait_for", label="Count 0", timeout_ms=60000)
        container = cli("--phone", name, "get_app_container", APP, "data")
        if not container or container in containers:
            raise RuntimeError("Could not establish distinct app data containers")
        containers.add(container)
        counts[t] = 0
        agent.verify(counts)
        # A tap on one device must leave every other counter unchanged.
        for target in counts:
            agent.increment(counts, [target])
            agent.verify(counts)
            emit("isolation", tapped=target, counts=counts)
        pss.append(measure(agent, counts, names, "single" if t == "a" else "pair", args.rounds,
                           windows_csv=args.windows_csv, floor_mib=args.min_windows_mib))
    if len(pss) == 2:
        emit("delta", second_pss_mib=None if None in pss else round(pss[1] - pss[0], 3))
        if args.seconds:
            measure(agent, counts, names, "endurance", 0, args.seconds, args.windows_csv,
                    args.min_windows_mib)
    if args.demo_ipa:
        scroll_demo(agent, counts, names, args.demo_ipa)
    if args.windows_csv:
        emit("host", windows=windows_snapshot(args.windows_csv, start_ms))
    for t in reversed(counts):
        agent.call(t, "stop")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("runner", type=Path)
    parser.add_argument("ipa", type=Path)
    parser.add_argument("phones", nargs="+", help="One or two existing test profiles, initially off")
    parser.add_argument("--rounds", default=20, type=int)
    parser.add_argument("--demo-ipa", type=Path, help="Scroll the Sauce Labs iOS demo after the counter")
    parser.add_argument("--windows-csv", type=Path, help="Live output of windows_memory.ps1")
    parser.add_argument("--min-windows-mib", type=int, default=0,
                        help="Check recent available RAM before phone B and every five paired rounds")
    parser.add_argument("--seconds", default=0, type=int, help="Duration of the extra two-phone endurance run")
    args = parser.parse_args()
    if args.seconds and len(args.phones) != 2:
        parser.error("Endurance requires two profiles")
    if args.min_windows_mib < 0 or (args.min_windows_mib and
                                  (not args.windows_csv or len(args.phones) != 2)):
        parser.error("Use a non-negative memory floor with two profiles and --windows-csv")
    if (len(args.phones) > 2 or len(set(args.phones)) != len(args.phones)
            or args.rounds < 1 or args.seconds < 0 or not args.ipa.is_file()
            or (args.demo_ipa and not args.demo_ipa.is_file())
            or (args.windows_csv and not args.windows_csv.is_file())):
        parser.error("Use a counter IPA, one or two distinct phones and positive rounds")
    os.environ.setdefault("MOBILE_X86SIM_BIN", shutil.which("x86sim") or "x86sim")
    model, runtime = check_off(args.phones)
    emit("engine", version=cli("--version").splitlines()[0], model=model, runtime=runtime)
    env = dict(os.environ, MOBILE_IDLE_PAUSE_SECS="0", MOBILE_MCP_WORKERS="2")
    try:
        with subprocess.Popen([str(args.runner.resolve()), "mcp"], env=env,
                              stdin=subprocess.PIPE, stdout=subprocess.PIPE) as proc:
            try:
                agent = Counter(proc, [])
                agent.initialize(30)
                run(agent, args)
            finally:
                # EOF tells Mobile Runner to close only sessions it started.
                with contextlib.suppress(BrokenPipeError):
                    proc.stdin.close()
                try:
                    proc.wait(timeout=60)
                except subprocess.TimeoutExpired:
                    proc.terminate()
                    try:
                        proc.wait(timeout=10)
                    except subprocess.TimeoutExpired:
                        proc.kill()
                    raise
        if proc.returncode:
            raise RuntimeError(f"Runner exited with code {proc.returncode}")
    finally:
        failed = sys.exc_info()[0] is not None
        try:
            check_off(args.phones)
            emit("stopped")
        except Exception as exc:
            if not failed:
                raise
            print(f"Also check phone cleanup: {exc}", file=sys.stderr)


if __name__ == "__main__":
    try:
        main()
    except Exception as error:
        emit("failed", error=type(error).__name__)
        print(error, file=sys.stderr)
        sys.exit(1)
