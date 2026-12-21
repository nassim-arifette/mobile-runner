"""Verified counter workload shared by the device CI job and local A/B runs."""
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
