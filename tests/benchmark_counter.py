"""Compare separate MCP calls with run_matrix on the same live Android AVD.

python -B tests/benchmark_counter.py BINARY MobileRunner artifacts/counter.apk
Append --starts 3 to measure three disposable launches through Count 1.
Use --report PATH for verified live previews, timing and memory.
Use the test counter on a clean template. The guest runs read-only.
"""
import argparse
from functools import partial
import json
from pathlib import Path
import statistics
import sys
import time

from live_counter import expectation, increment, studio, summarize, timed
from protocol import Agent, redact  # consumes BINARY


def call(client, name, **args):
    reply = client.tool(name, **args)
    if reply.get("isError"):
        raise RuntimeError(f"{name}: {redact(reply)}")
    return json.loads(reply["content"][0]["text"])


def measure_starts(avd, apk, rounds):
    scenario = Path(__file__).resolve().parents[1] / "examples/pair-counter.json"
    matrix = json.loads(scenario.read_text(encoding="utf-8"))[1]["arguments"]
    steps = [step for step in matrix["steps"] if "android" in step.pop("only", ["android"])]
    install, = (s for s in steps if s["name"] == "install")
    install["arguments"]["path"] = str(apk.resolve(strict=True))
    samples = []
    for iteration in range(1, rounds + 1):
        begin = time.perf_counter()
        # A real AVD: the SDK may live in the runner home, so the owner keeps it.
        client = Agent("--studio", {"MOBILE_IDLE_PAUSE_SECS": "0"}, real_home=True)
        try:
            session = call(client, "start_android", avd=avd, read_only=True)
            ready = time.perf_counter() - begin
            result = call(client, "run_matrix", targets=["main"], steps=steps, snapshot={})
            verified = time.perf_counter() - begin
            assert result["ok"] and result["results"][0]["completed"] == len(steps), result
            page = result["results"][0]["snapshot"]
            assert any(row.get("label") == "Count 1" for row in page["elements"]), page
            call(client, "stop")
            assert call(client, "sessions") == []
        finally:
            client.close()
        samples.append((ready, verified))
        print(json.dumps({"iteration": iteration, "device": session["info"],
                          "ready_s": round(ready, 3), "count_1_s": round(verified, 3)}), flush=True)
    print(json.dumps({"rounds": rounds,
                      "median_ready_s": round(statistics.median(r for r, _ in samples), 3),
                      "median_count_1_s": round(statistics.median(v for _, v in samples), 3)}))


def measure_live(client, avd, apk, report):
    """Run the same verified three-call loop as the paired Windows benchmark."""
    request = partial(call, client)
    url = client.studio_url()
    session, boot = timed(call, client, "start_android", avd=avd, read_only=True)
    try:
        if not session.get("owned") or session["info"].get("ui_reader") != "instrumentation":
            raise RuntimeError("The live benchmark requires a disposable AVD and the UI reader")
        row, = call(client, "sessions", capabilities=True)["sessions"]
        ref = dict(target=row["target"], session=row["session"])

        tool = partial(request, **ref)

        tool("install", path=str(apk.resolve(strict=True)))
        tool("launch", id="org.example.mobilercounter")
        tool("wait_for", label="Count 0", timeout_ms=30000)
        time.sleep(3)
        tool("wait_for", label="Count 0", actionable=True, stable_ms=500, timeout_ms=10000)
        for count in range(3):
            increment(request, ref, url, count)

        samples = [increment(request, ref, url, count) for count in range(3, 23)]
        profile = json.loads(studio(url, "/profile", {"target": ref["target"]}))
        if (profile["session"] != ref["session"] or profile["state"] != "ready"
                or not profile.get("memory_mib")):
            raise RuntimeError("Missing memory reading for the active Android session")
        for sample in samples:
            sample["loop_ms"] = sum(sample[k] for k in ("matrix_ms", "snapshot_ms", "preview_ms"))
        waits = [expectation(request, ref, 23) for _ in range(10)]
        output = {"boot_ms": boot, "memory_kind": profile["memory_kind"],
                  "memory_mib": profile["memory_mib"], "summary": summarize(samples, waits), "expect_ms": waits,
                  "samples": samples}
        report.parent.mkdir(parents=True, exist_ok=True)
        report.write_text(json.dumps(output, indent=2) + "\n", encoding="utf-8")
        print(json.dumps(output["summary"]))
    finally:
        call(client, "stop")


def measure(client, avd, apk):
    session = call(client, "start_android", avd=avd, read_only=True)
    print(session["info"], flush=True)
    call(client, "install", path=str(Path(apk).resolve()))
    call(client, "launch", id="org.example.mobilercounter")
    call(client, "wait_for", label="Count 0", timeout_ms=30000)
    samples = {"separate": [], "matrix": []}
    # One warm-up per mode, then six alternating pairs in balanced order.
    for i, mode in enumerate(["separate", "matrix"] + ["matrix", "separate", "separate", "matrix"] * 3):
        steps = [
            {"name":"wait_for", "arguments":{"label":f"Count {i}"}},
            {"name":"tap_element", "arguments":{"label":f"Count {i}"}},
            {"name":"wait_for", "arguments":{"label":f"Count {i + 1}"}},
        ]
        start = time.perf_counter()
        if mode == "separate":
            for step in steps:
                call(client, step["name"], **step["arguments"])
            page = call(client, "snapshot")
        else:
            result = call(client, "run_matrix", targets=["main"], steps=steps, snapshot={})
            assert result["ok"] and result["results"][0]["completed"] == 3, result
            page = result["results"][0]["snapshot"]
        elapsed = (time.perf_counter() - start) * 1000
        assert any(row.get("label") == f"Count {i + 1}" for row in page["elements"]), page
        print(f"Count {i + 1}  {mode}  {elapsed:.1f} ms", flush=True)
        if i >= 2:
            samples[mode].append(elapsed)
    for mode, times in samples.items():
        print(f"{mode} n={len(times)} median={statistics.median(times):.1f} ms")
    call(client, "stop")
    assert call(client, "sessions") == []


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("avd")
    parser.add_argument("apk", type=Path)
    mode = parser.add_mutually_exclusive_group()
    mode.add_argument("--report", type=Path, help="Record a verified counter and preview benchmark as JSON")
    mode.add_argument("--starts", type=int, metavar="N",
                      help="Measure N fresh sessions through the first verified increment")
    args = parser.parse_args()
    if args.starts is not None:
        if not 1 <= args.starts <= 100:
            parser.error("--starts must be between 1 and 100")
        measure_starts(args.avd, args.apk, args.starts)
        sys.exit(0)
    agent = Agent("--studio", {"MOBILE_IDLE_PAUSE_SECS":"0"}, real_home=True)
    try:
        if args.report:
            measure_live(agent, args.avd, args.apk, args.report)
        else:
            measure(agent, args.avd, args.apk)
    finally:
        agent.close()
