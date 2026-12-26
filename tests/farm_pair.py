"""Compare two live Android copies after trimming just the first one."""
import ctypes
import math
import time


class PerformanceInfo(ctypes.Structure):
    """PERFORMANCE_INFORMATION from psapi.h. The memory fields count pages."""

    _fields_ = [
        ("cb", ctypes.c_uint32),
        ("commit_total", ctypes.c_size_t),
        ("commit_limit", ctypes.c_size_t),
        ("commit_peak", ctypes.c_size_t),
        ("physical_total", ctypes.c_size_t),
        ("available", ctypes.c_size_t),
        ("cache_and_kernel", ctypes.c_size_t * 4),
        ("page_size", ctypes.c_size_t),
        ("counts", ctypes.c_uint32 * 3),
    ]


def headroom():
    info = PerformanceInfo()
    ok = ctypes.windll.psapi.GetPerformanceInfo(ctypes.byref(info), ctypes.sizeof(info))
    if not ok or not info.page_size:
        raise RuntimeError("Cannot check Windows RAM and commit")
    unit = info.page_size / (1024 * 1024)
    return info.available * unit, max(0, info.commit_limit - info.commit_total) * unit


def validate_pair(names, rounds, interval_ms):
    if not names or len(names) != 2 or names[0] == names[1]:
        raise RuntimeError("Select exactly two recipients in trim and control order")
    if not 2 <= rounds <= 100 or not 0 <= interval_ms <= 60000:
        raise RuntimeError("Use 2–100 rounds and a comparison interval of 0–60000 ms")


def compare(names, rounds, interval_ms, reserve, *, measure, processes, trim_first, run_batch):
    """Start at Count 11. Keep waits, process checks and memory reads outside tap timings."""
    validate_pair(names, rounds, interval_ms)
    trimmed, control = names
    result = {"trimmed": trimmed, "control": control, "interval_ms": interval_ms, "samples": []}

    def check_room():
        free, commit = headroom()
        if min(free, commit) < reserve:
            raise RuntimeError("Windows RAM or commit fell below the requested reserve")
        for key, value in (("min_available_mib", free), ("min_commit_available_mib", commit)):
            result[key] = min(result.get(key, value), value)

    def wait_until(deadline):
        while True:
            check_room()
            remaining = deadline - time.perf_counter()
            if remaining <= 0:
                return
            time.sleep(min(2, remaining))

    check_room()
    original = processes()
    # Allow the one-second profile cache to expire even on very fast guests.
    next_read = time.perf_counter() + 1.1

    def sample(count):
        nonlocal next_read
        wait_until(next_read)
        rows = measure()
        next_read = time.perf_counter() + 1.1
        if set(rows) != set(names) or processes() != original:
            raise RuntimeError("Comparison devices or app processes changed")
        check_room()
        for row in rows.values():
            metrics = [row.get("private_commit_mib"), row.get("resident", {}).get("private_mib")]
            if row.get("state") != "ready" or not all(
                    type(v) in (int, float) and math.isfinite(v) and v >= 0 for v in metrics):
                raise RuntimeError("Incomplete private RAM or commit reading")
        gap = rows[control]["resident"]["private_mib"] - rows[trimmed]["resident"]["private_mib"]
        return {"count": count, "devices": rows, "private_gap_mib": gap}

    before = result["before"] = sample(11)
    result["trim_seconds"] = trim_first()
    start = time.perf_counter()
    # The trim command can perform its own last pre-trim measurement.
    next_read = start + 1.1
    for index in range(1, rounds):
        wait_until(start + (index - 1) * interval_ms / 1000)
        offset = time.perf_counter() - start
        elapsed = run_batch(index)
        point = sample(11 + 10 * index)
        point.update(batch_start_s=round(offset, 4), batch_seconds=elapsed,
                     gap_change_mib=point["private_gap_mib"] - before["private_gap_mib"])
        result["samples"].append(point)
    return result
