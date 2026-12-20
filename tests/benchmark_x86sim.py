"""Time one and then two dedicated x86Sim counter phones via Mobile Runner MCP.

Run inside Linux with two powered-off test profiles and the same runtime.
See PERFORMANCE.md. Only the two named phones are used. No reset or deletion.
"""
import argparse
import contextlib
import csv
import errno
import json
import math
import os
from pathlib import Path, PurePosixPath
import queue
import re
import shutil
import statistics
import subprocess
import sys
import threading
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


def benchmark_slice():
    """Only allow reclaim from a benchmark explicitly launched in x86sim.slice."""
    unified, = (line[3:] for line in Path("/proc/self/cgroup").read_text().splitlines()
                if line.startswith("0::"))
    scope = PurePosixPath(unified)
    if (not scope.is_absolute() or ".." in scope.parts or scope.parent.name != "x86sim.slice"
            or not scope.match("mr-x86sim-*.scope")):
        raise RuntimeError("Run in a dedicated mr-x86sim-*.scope under x86sim.slice")
    group = Path("/sys/fs/cgroup") / scope.parent.relative_to("/")
    if not os.access(group / "memory.reclaim", os.W_OK):
        raise RuntimeError("The benchmark user cannot reclaim memory in this slice")
    return group


def slice_stats(group):
    stats = dict(line.split() for line in (group / "memory.stat").read_text().splitlines())
    return dict(file_mib=round(int(stats["file"]) / 2**20, 2),
                refaults=int(stats["workingset_refault_file"]),
                major_faults=int(stats["pgmajfault"]) if "pgmajfault" in stats else None,
                events=(group / "memory.events").read_text().splitlines(),
                pressure=(group / "memory.pressure").read_text().splitlines())


def reclaim_cache(group, mib, phase):
    """Request file-cache reclaim only. Never change host swap or VM settings."""
    before = slice_stats(group)
    start = time.monotonic()
    partial = False
    try:
        (group / "memory.reclaim").write_text(f"{mib}M swappiness=0\n")
    except OSError as error:
        if error.errno != errno.EAGAIN:
            raise
        partial = True
    emit("reclaim", phase=phase, request_mib=mib, partial=partial, before=before,
         after=slice_stats(group), elapsed_ms=round((time.monotonic() - start) * 1000, 2))


def windows_rows(path, since_ms, until_ms):
    """Keep one complete sample per timestamp within the observation window."""
    rows = {}
    with path.open(encoding="utf-8-sig", newline="") as file:
        for row in csv.DictReader(line for line in file if line.endswith("\n")):
            if row.get("wsl_working_set_mib") is not None:
                stamp = int(row["unix_ms"])
                if since_ms <= stamp <= until_ms:
                    rows[stamp] = row
    return [rows[stamp] for stamp in sorted(rows)]


def windows_snapshot(path, since_ms):
    """Use only the current trial's complete Windows samples."""
    until_ms = time.time_ns() // 1_000_000
    rows = windows_rows(path, since_ms, until_ms)
    if not rows:
        return None
    stamps = [int(row["unix_ms"]) for row in rows]
    stamps = [since_ms, *stamps, until_ms]
    return dict(samples=len(rows), max_gap_ms=max(b - a for a, b in zip(stamps, stamps[1:])),
                min_available_mib=min(int(r["available_mib"]) for r in rows),
                min_commit_free_mib=min(int(r["commit_free_mib"]) for r in rows))


def check_headroom(path, floor_mib, *, budget=None, target=None):
    """Budget host RAM and commit separately before a boot. Never add PSS to WSL."""
    if not floor_mib:
        return
    recent = windows_snapshot(path, time.time_ns() // 1_000_000 - 5000)
    if not recent or recent["max_gap_ms"] > 3000:
        raise RuntimeError("Missing or stale Windows memory samples")
    if budget is not None:
        ram, commit = budget
        ram_left = recent["min_available_mib"] - ram
        commit_left = recent["min_commit_free_mib"] - commit
        admitted = min(ram_left, commit_left) >= floor_mib
        emit("boot_budget", target=target, windows=recent, floor_mib=floor_mib,
             ram_cost_mib=ram, commit_cost_mib=commit, projected_ram_mib=ram_left,
             projected_commit_mib=commit_left, admitted=admitted)
        if not admitted:
            raise MemoryAbort(f"Skipped {target} before boot. Projected free Windows RAM "
                              f"{ram_left} MiB, commit {commit_left} MiB, floor {floor_mib} MiB")
        return
    if recent["min_available_mib"] < floor_mib:
        raise RuntimeError(f"Available Windows RAM below {floor_mib} MiB in the last five seconds")


class MemoryAbort(RuntimeError):
    """The host cannot safely continue this trial."""


def check_emergency(path, abort_mib):
    now = time.time_ns() // 1_000_000
    rows = windows_rows(path, now - 5000, now)
    if not rows or now - int(rows[-1]["unix_ms"]) > 3000:
        raise MemoryAbort("Missing or stale Windows memory samples")
    for field, name in (("available_mib", "RAM"), ("commit_free_mib", "commit capacity")):
        if len(rows) >= 3 and all(int(row[field]) < abort_mib for row in rows[-3:]):
            raise MemoryAbort(f"Available Windows {name} below {abort_mib} MiB for three consecutive samples")


@contextlib.contextmanager
def watch_memory(agent, path, abort_mib):
    """Wake a pending MCP call on failure. Only the main thread closes stdin."""
    if not abort_mib:
        yield
        return
    with phase_window(path, "watch_start"):
        check_emergency(path, abort_mib)
    done = threading.Event()

    def monitor():
        while not done.wait(1):
            try:
                check_emergency(path, abort_mib)
            except Exception as error:
                agent.memory_error = error
                agent.replies.put((None, error))
                return

    thread = threading.Thread(target=monitor, daemon=True)
    thread.start()
    try:
        yield
    finally:
        done.set()
        thread.join()
    if agent.memory_error:
        raise agent.memory_error


def report_host(path, since_ms, event, **fields):
    """Preserve the original benchmark failure if the sampler also failed."""
    try:
        snapshot = windows_snapshot(path, since_ms)
    except (OSError, ValueError, KeyError, TypeError, csv.Error) as error:
        snapshot = None
        fields["sampling_error"] = type(error).__name__
    emit(event, windows=snapshot, **fields)


@contextlib.contextmanager
def phase_window(path, phase):
    start_ms = time.time_ns() // 1_000_000
    try:
        yield start_ms
    except Exception as error:
        if path:
            report_host(path, start_ms, "phase_failed", phase=phase, error=type(error).__name__)
        raise


def linux_command(*args):
    if os.name == "nt":
        return ["wsl.exe", "--distribution", os.environ["MOBILE_X86SIM_DISTRO"], "--exec", *args]
    return list(args)


def cli(*args):
    return subprocess.check_output(linux_command(os.environ["MOBILE_X86SIM_BIN"], *args),
                                   text=True, timeout=75).strip()


def ios_call_timeout():
    """Include the configured boot budget and the time needed to release the guest."""
    seconds = int(os.getenv("MOBILE_X86SIM_BOOT_TIMEOUT_SECS", "240"))
    if not 1 <= seconds <= 1800:
        raise ValueError("MOBILE_X86SIM_BOOT_TIMEOUT_SECS must be between 1 and 1800")
    return max(360, seconds + 90)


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
    memory_error = None

    def batch_calls(self, calls, timeout=60):
        if self.memory_error:
            raise self.memory_error
        requests, pending = [], {}
        for target, (name, args) in calls.items():
            self.seq += 1
            pending[self.seq] = target, name
            params = dict(name=name, arguments=args)
            requests.append(dict(jsonrpc="2.0", id=self.seq, method="tools/call", params=params))
        wire = "".join(json.dumps(r) + "\n" for r in requests).encode()
        start = time.perf_counter()
        self.proc.stdin.write(wire)
        self.proc.stdin.flush()
        elapsed = {}
        while pending:
            try:
                received, line = self.replies.get(timeout=max(0, timeout + start - time.perf_counter()))
            except queue.Empty:
                raise TimeoutError(f"Missing replies for {list(pending.values())}") from None
            if isinstance(line, Exception):
                raise line
            if not line:
                raise RuntimeError("Runner exited during the benchmark")
            packet = json.loads(line)
            target, name = pending.pop(packet["id"])
            result = packet.get("result", {})
            if "error" in packet or result.get("isError"):
                raise RuntimeError(f"{target} {name} failed: {packet.get('error', result)}")
            if name == "start_android":
                session = json.loads(result["content"][0]["text"])
                if session.get("owned") is not True or session["info"].get("ui_reader") != "instrumentation":
                    raise RuntimeError("The Android benchmark requires a disposable AVD with the UI reader")
                if (os.getenv("MOBILE_ANDROID_UI_TAP") == "1"
                        and session["info"].get("tap_backend") != "instrumentation"):
                    raise RuntimeError("The requested instrumentation tap backend is unavailable")
                self.android_serial = session.get("serial")
                emit("android_ready", info=session["info"])
            if name == "run_matrix":
                report = json.loads(result["content"][0]["text"])
                row, = report["results"]
                if (not report["ok"] or not row["ok"] or row["target"] != target
                        or row.get("completed") != 2):
                    raise RuntimeError(f"Unverified increment on {target}: {row}")
                args = calls[target][1]
                if "snapshot" in args:
                    expected = args["steps"][-1]["arguments"]["label"]
                    elements = row["snapshot"]["elements"]
                    if not any(expected in (e.get("label"), e.get("id"), e.get("value")) for e in elements):
                        raise RuntimeError(f"Missing {expected} in the final snapshot on {target}")
            elapsed[target] = round((received - start) * 1000, 3)
        return elapsed

    def call(self, target, tool, **args):
        timeout = ios_call_timeout() if tool == "start_ios" else 360
        ms = self.batch_calls({target: (tool, dict(target=target, **args))}, timeout)[target]
        emit(tool, target=target, elapsed_ms=ms)

    def verify(self, counts):
        self.batch_calls({t: ("wait_for", dict(target=t, label=f"Count {n}", timeout_ms=10000))
                          for t, n in counts.items()})

    def increment(self, counts, targets, *, observe=False):
        calls = {}
        for t in targets:
            count = counts[t]
            steps = [
                dict(name="tap_element", arguments=dict(label=f"Count {count}")),
                dict(name="wait_for", arguments=dict(label=f"Count {count + 1}", timeout_ms=15000)),
            ]
            args = dict(targets=[t], steps=steps)
            if observe:
                args["snapshot"] = {"limit": 40}
            calls[t] = "run_matrix", args
        ms = self.batch_calls(calls)
        for t in targets:
            counts[t] += 1
        return ms


def measure(agent, counts, names, phase, rounds, duration=0, windows_csv=None, floor_mib=0,
            progress_seconds=0):
    with phase_window(windows_csv, phase) as start_ms:
        latencies = {t: [] for t in counts}
        memory = []
        start = time.monotonic()
        next_progress = start + progress_seconds
        before = sample([])
        index = 0
        while index < rounds or time.monotonic() - start < duration:
            if index % 5 == 0:
                if len(names) == 2:
                    check_headroom(windows_csv, floor_mib)
                current = sample(names, os.environ["MOBILE_X86SIM_BIN"],
                                 mappings=phase == "pair" and index == 0)
                emit("sample", phase=phase, **current)
                if current["pss_mib"] is not None:
                    memory.append(current["pss_mib"])
            times = agent.increment(counts, counts)
            for t, ms in times.items():
                latencies[t].append(ms)
            index += 1
            emit("verified", phase=phase, iteration=index, counts=counts, ms=times)
            if duration:
                now = time.monotonic()
                if progress_seconds and now >= next_progress:
                    emit("progress", phase=phase, seconds=round(now - start, 1), iteration=index,
                         by_target={t: timings(values) for t, values in latencies.items()})
                    next_progress = now + progress_seconds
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
    # Release both counter apps before loading the larger catalog on either phone.
    for phone in names:
        cli("--phone", phone, "terminate", APP)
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
    group = benchmark_slice() if args.reclaim_mib else None
    with phase_window(args.windows_csv, "baseline"):
        emit("baseline", **sample([]))
    for t, name in zip(("a", "b"), args.phones):
        with phase_window(args.windows_csv, f"setup_{t}"):
            budget = args.start_budget_mib if t == "a" else args.second_budget_mib
            if budget or t == "b":
                check_headroom(args.windows_csv, args.min_windows_mib, budget=budget, target=t)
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
        phase = "single" if t == "a" else "pair"
        if group:
            reclaim_cache(group, args.reclaim_mib, phase)
        pss.append(measure(agent, counts, names, phase, args.rounds,
                           windows_csv=args.windows_csv, floor_mib=args.min_windows_mib))
    if len(pss) == 2:
        emit("delta", second_pss_mib=None if None in pss else round(pss[1] - pss[0], 3))
        if args.seconds:
            measure(agent, counts, names, "endurance", 0, args.seconds, args.windows_csv,
                    args.min_windows_mib, getattr(args, "progress_seconds", 0))
    if args.demo_ipa:
        with phase_window(args.windows_csv, "scroll"):
            scroll_demo(agent, counts, names, args.demo_ipa)
    with phase_window(args.windows_csv, "stop"):
        for t in reversed(counts):
            agent.call(t, "stop")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("runner", type=Path)
    parser.add_argument("ipa", type=Path)
    parser.add_argument("phones", nargs="+", help="One or two existing test profiles, initially off")
    parser.add_argument("--rounds", default=20, type=int)
    parser.add_argument("--reclaim-mib", type=int, default=0,
                        help="Request file cache reclaim in a dedicated x86sim.slice before single and pair")
    parser.add_argument("--demo-ipa", type=Path, help="Scroll the Sauce Labs iOS demo after the counter")
    parser.add_argument("--windows-csv", type=Path, help="Live output of windows_memory.ps1")
    parser.add_argument("--min-windows-mib", type=int, default=0,
                        help="Free RAM floor for paired rounds and the reserve for boot budgets")
    parser.add_argument("--start-budget-mib", type=int, nargs=2, metavar=("RAM", "COMMIT"),
                        help="Expected total Windows draw through setup, checked before phone A")
    parser.add_argument("--second-budget-mib", type=int, nargs=2, metavar=("RAM", "COMMIT"),
                        help="Expected additional Windows draw, rechecked before phone B")
    parser.add_argument("--abort-windows-mib", type=int, default=0,
                        help="Abort on three consecutive low Windows samples, including during MCP waits")
    parser.add_argument("--seconds", default=0, type=int, help="Duration of the extra two-phone endurance run")
    parser.add_argument("--progress-seconds", type=int, default=0,
                        help="Emit cumulative latency statistics during endurance at this interval")
    args = parser.parse_args()
    if args.seconds and len(args.phones) != 2:
        parser.error("Endurance requires two profiles")
    if args.min_windows_mib < 0 or (args.min_windows_mib and
                                  (not args.windows_csv or (len(args.phones) == 1 and not args.start_budget_mib))):
        parser.error("Use --min-windows-mib with --windows-csv and a pair or a startup budget")
    if args.second_budget_mib and len(args.phones) != 2:
        parser.error("The second boot budget requires two profiles")
    for budget in (args.start_budget_mib, args.second_budget_mib):
        if budget and (min(budget) <= 0 or not args.min_windows_mib):
            parser.error("Boot budgets require positive RAM and commit costs and --min-windows-mib")
    if args.abort_windows_mib < 0 or (args.abort_windows_mib and not args.windows_csv):
        parser.error("Use a non-negative abort threshold with --windows-csv")
    if args.progress_seconds < 0 or (args.progress_seconds and not args.seconds):
        parser.error("Use a non-negative progress interval with --seconds")
    if args.reclaim_mib < 0:
        parser.error("Use a non-negative cache budget")
    if (len(args.phones) > 2 or len(set(args.phones)) != len(args.phones)
            or args.rounds < 1 or args.seconds < 0 or not args.ipa.is_file()
            or (args.demo_ipa and not args.demo_ipa.is_file())
            or (args.windows_csv and not args.windows_csv.is_file())):
        parser.error("Use a counter IPA, one or two distinct phones and positive rounds")
    os.environ.setdefault("MOBILE_X86SIM_BIN", shutil.which("x86sim") or "x86sim")
    start_ms = time.time_ns() // 1_000_000
    try:
        execute(args)
    finally:
        if args.windows_csv:
            report_host(args.windows_csv, start_ms, "host")


def execute(args, scenario=None):
    with phase_window(args.windows_csv, "preflight"):
        boot_timeout = ios_call_timeout()
        model, runtime = check_off(args.phones)
        emit("engine", version=cli("--version").splitlines()[0], model=model, runtime=runtime)
    env = dict(os.environ, MOBILE_IDLE_PAUSE_SECS="0", MOBILE_MCP_WORKERS="2")
    try:
        with subprocess.Popen([str(args.runner.resolve()), "mcp"], env=env,
                              stdin=subprocess.PIPE, stdout=subprocess.PIPE) as proc:
            agent = None
            try:
                agent = Counter(proc, [])
                with phase_window(args.windows_csv, "initialize"):
                    agent.initialize(30)
                with watch_memory(agent, args.windows_csv, args.abort_windows_mib):
                    (scenario or run)(agent, args)
            finally:
                # EOF tells Mobile Runner to close only sessions it started.
                failed = sys.exc_info()[0] is not None
                with phase_window(args.windows_csv, "await_exit"):
                    with contextlib.suppress(BrokenPipeError):
                        proc.stdin.close()
                    # MCP drains in-flight calls before close_all. A memory alert
                    # can interrupt our wait early in a long iOS boot.
                    interrupted = agent is not None and agent.memory_error is not None
                    try:
                        proc.wait(timeout=boot_timeout if interrupted else 60)
                    except subprocess.TimeoutExpired:
                        proc.terminate()
                        try:
                            proc.wait(timeout=10)
                        except subprocess.TimeoutExpired:
                            proc.kill()
                        raise
                    if proc.returncode and not failed:
                        raise RuntimeError(f"Runner exited with code {proc.returncode}")
    finally:
        failed = sys.exc_info()[0] is not None
        try:
            with phase_window(args.windows_csv, "cleanup"):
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
