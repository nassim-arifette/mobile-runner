"""Compare two Linux runners on the same Android SDK and x86Sim fixtures.

Run python -B tests/benchmark_regression.py BASE NEW --output results.json.
The measurements cover MCP and the fixture transports. PSS covers only the
runner after the timed calls. No mobile runtime, KVM or Android SDK is needed.
"""
import argparse
import json
from pathlib import Path
from statistics import median
import sys
import time
from unittest.mock import patch


ORDER = "ABBABAAB"
ROUNDS = 8
REQUIRED_PAIRS = 3


def budgets(platform):
    # A new Python adb process for each Android dump costs more than a
    # request to the persistent x86Sim fixture. Allow for CI scheduling noise.
    latency = (0.35, 8.0 if platform == "android" else 0.5)
    return {"matrix_ms": latency, "snapshot_ms": latency,
            "runner_pss_mib": (0.20, 1.0), "backend_reads": (0, 0)}


def compare(platform, trials):
    if "".join(t["variant"] for t in trials) != ORDER:
        raise ValueError("Incomplete or unbalanced benchmark order")
    pairs = [sorted(trials[i:i+2], key=lambda t: t["variant"]) for i in range(0, len(ORDER), 2)]
    results = {}
    for metric, (relative, absolute) in budgets(platform).items():
        values = [(base[metric], new[metric]) for base, new in pairs]
        over = sum(b - a > max(absolute, a * relative) for a, b in values)
        before, after = map(median, zip(*values))
        results[metric] = dict(before=before, after=after, tolerance_fraction=relative,
                               tolerance_absolute=absolute, pairs_over_budget=over,
                               regression=over >= REQUIRED_PAIRS)
    return results


def runner_pss(pid):
    for line in Path(f"/proc/{pid}/smaps_rollup").read_text().splitlines():
        if line.startswith("Pss:"):
            return int(line.split()[1]) / 1024
    raise RuntimeError("Runner PSS is unavailable")


def read_count(fixture, platform):
    if platform == "x86sim":
        return sum(name == "snapshot" for _, name, _ in fixture.calls())
    events = (fixture.root / "events").read_text().splitlines()
    return sum(e[0] == "adb" and any("uiautomator" in word for word in e[2])
               for e in map(json.loads, events))


def iteration(fixture, label, reads):
    step = {"name": "wait_for", "arguments": {"expect": {"visible": {"label": label}}, "timeout_ms": 0}}
    before = reads()
    start = time.perf_counter_ns()
    matrix = fixture.value("run_matrix", targets=["main"], preflight=True, steps=[step], snapshot={})
    matrix_ms = (time.perf_counter_ns() - start) / 1e6
    row, = matrix["results"]
    if not matrix["ok"] or not row["ok"] or row["completed"] != 1:
        raise RuntimeError(f"Fixture matrix failed: {matrix}")
    after_matrix = reads()
    if after_matrix <= before:
        raise RuntimeError("Matrix skipped its backend read")
    start = time.perf_counter_ns()
    page = fixture.value("snapshot")
    snapshot_ms = (time.perf_counter_ns() - start) / 1e6
    if reads() <= after_matrix:
        raise RuntimeError("Independent snapshot skipped its backend read")
    if page != row["snapshot"] or not any(e.get("label") == label for e in page["elements"]):
        raise RuntimeError("Expected the same verified label in both snapshot pages")
    return matrix_ms, snapshot_ms


def trial(fixture, platform):
    try:
        fixture.setUp()
        if platform == "android":
            label = fixture.value("start_android", avd="Template", read_only=True)["serial"]
        else:
            fixture.ok("start_ios", x86sim="busy")
            label = "Confirm"

        def reads():
            return read_count(fixture, platform)

        iteration(fixture, label, reads)  # Warm up both operations.
        initial = reads()
        samples = [iteration(fixture, label, reads) for _ in range(ROUNDS)]
        matrix, snapshot = map(median, zip(*samples))
        result = dict(matrix_ms=matrix, snapshot_ms=snapshot, backend_reads=reads() - initial,
                      runner_pss_mib=runner_pss(fixture.client.proc.pid))
        fixture.ok("stop")
        return result
    finally:
        fixture.doCleanups()


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("base", type=Path)
    parser.add_argument("new", type=Path)
    parser.add_argument("--output", type=Path, required=True)
    args = parser.parse_args()
    if sys.platform != "linux":
        parser.error("Linux is required for executable SDK fixtures and /proc memory sampling")
    binaries = {"A": args.base.resolve(strict=True), "B": args.new.resolve(strict=True)}
    # The standalone protocol test consumes its binary argument at import.
    with patch.object(sys, "argv", [sys.argv[0], str(binaries["A"])]):
        import protocol
    import x86sim

    report = dict(order=ORDER, measured_rounds=ROUNDS, required_pairs=REQUIRED_PAIRS, fixtures={})
    failures = []
    with patch.object(x86sim, "Agent", protocol.Agent, create=True):
        for platform in ("android", "x86sim"):
            trials = []
            for variant in ORDER:
                with patch.object(protocol, "BINARY", str(binaries[variant])):
                    trials.append(dict(variant=variant, **trial(x86sim.X86SimTest(), platform)))
            metrics = compare(platform, trials)
            report["fixtures"][platform] = dict(trials=trials, metrics=metrics)
            for name, result in metrics.items():
                print(f"{platform} {name} {result['before']:.3f} -> {result['after']:.3f}, "
                      f"{result['pairs_over_budget']}/{len(ORDER)//2} pairs over budget")
                if result["regression"]:
                    failures.append(f"{platform} {name}")
    args.output.parent.mkdir(exist_ok=True, parents=True)
    args.output.write_text(json.dumps(report, indent=2) + "\n", encoding="utf-8")
    if failures:
        raise SystemExit("Repeated performance regressions in " + ", ".join(failures))


if __name__ == "__main__":
    main()
