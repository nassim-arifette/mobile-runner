"""Compare separate MCP calls with run_matrix on the same live Android AVD.

python -B tests/benchmark_counter.py BINARY MobileRunner artifacts/counter.apk
Use the test counter on a clean template. The guest runs read-only.
"""
import json
from pathlib import Path
import statistics
import sys
import time

from protocol import Agent  # consumes BINARY


def call(client, name, **args):
    reply = client.tool(name, **args)
    if reply.get("isError"):
        raise RuntimeError(f"{name}: {reply}")
    return json.loads(reply["content"][0]["text"])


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
    agent = Agent("--studio", {"MOBILE_IDLE_PAUSE_SECS":"0"})
    try:
        measure(agent, *sys.argv[1:])
    finally:
        agent.close()
