"""Verified counter workload shared by the device CI job and local A/B runs."""
from functools import partial
from hashlib import sha256
from http.client import HTTPConnection
import json
from math import ceil
from statistics import median
import struct
import time
from urllib.parse import urlsplit


def timed(action, *args, **kwargs):
    start = time.perf_counter_ns()
    result = action(*args, **kwargs)
    return result, round((time.perf_counter_ns() - start) / 1e6, 3)


def studio(url, path, data):
    endpoint = urlsplit(url)
    connection = HTTPConnection(endpoint.hostname, endpoint.port, timeout=50)
    try:
        connection.request("POST", path, body=json.dumps(data).encode(), headers={
            "X-Mobile-Token": endpoint.fragment, "Content-Type": "application/json"})
        response = connection.getresponse()
        payload = response.read()
        if response.status != 200:
            raise RuntimeError(f"{path} returned {response.status}")
        return payload
    finally:
        connection.close()


def verify(page, label):
    if not any(label in (e.get("label"), e.get("id"), e.get("value")) for e in page["elements"]):
        raise RuntimeError(f"Expected {label!r} in the returned accessibility page")


def matrix(call, ref, steps, label):
    target = ref["target"]
    result, elapsed = timed(call, "run_matrix", targets=[target], sessions={target: ref["session"]},
                            preflight=True, steps=steps, snapshot={"limit": 40})
    row, = result["results"]
    if not result["ok"] or not row["ok"] or row["completed"] != len(steps):
        raise RuntimeError(f"Could not verify {label!r} at step {row.get('failed_step')}. "
                           f"No replay. {row.get('code', 'unknown error')}")
    verify(row["snapshot"], label)
    return elapsed


def expectation(call, ref, count):
    label = f"Count {count}"
    steps = [dict(name="wait_for", arguments={"expect": {"visible": {"label": label}},
                                               "timeout_ms": 15000})]
    return matrix(call, ref, steps, label)


def preview(url, target):
    png, elapsed = timed(studio, url, "/preview", {"target": target, "live": True, "max_width": 384})
    if (len(png) < 45 or not png.startswith(b"\x89PNG\r\n\x1a\n\0\0\0\rIHDR")
            or not png.endswith(b"\0\0\0\0IEND\xaeB\x60\x82")):
        raise RuntimeError("Incomplete PNG preview")
    width, height = struct.unpack_from(">II", png, 16)
    if not 0 < width <= 384 or not height:
        raise RuntimeError(f"Unexpected preview dimensions {width} x {height}")
    return dict(preview_ms=elapsed, png_bytes=len(png), frame=sha256(png).hexdigest(),
                width=width, height=height)


def increment(call, ref, url, count):
    label = f"Count {count + 1}"
    steps = [dict(name="tap_element", arguments={"label": f"Count {count}"}),
             dict(name="wait_for", arguments={"label": label, "timeout_ms": 15000})]
    gesture = matrix(call, ref, steps, label)
    page, read = timed(call, "snapshot", **ref, limit=40)
    verify(page, label)
    return dict(count=count + 1, matrix_ms=gesture, snapshot_ms=read, **preview(url, ref["target"]))


def summarize(samples, waits):
    if len(samples) < 2 or len({s["frame"] for s in samples}) < 2:
        raise RuntimeError("Live previews never changed during the counter run")
    metrics = {}
    for key in ("matrix_ms", "snapshot_ms", "preview_ms", "loop_ms", "expect_ms"):
        values = sorted(waits if key == "expect_ms" else (s[key] for s in samples))
        metrics[key] = {"median": median(values), "p95": values[ceil(.95 * len(values)) - 1]}
    return metrics


def measure_live(request, url, avd, apk, report):
    """Run the same verified three-call loop as the paired Windows benchmark."""
    session, boot = timed(request, "start_android", avd=avd, read_only=True)
    try:
        if not session.get("owned") or session["info"].get("ui_reader") != "instrumentation":
            raise RuntimeError("The live benchmark requires a disposable AVD and the UI reader")
        # The text result decoded by benchmark_counter.call is the array itself.
        row, = request("sessions", capabilities=True)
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
        request("stop")
