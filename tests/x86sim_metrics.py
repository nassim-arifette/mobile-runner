"""Read WSL counters and x86Sim guest memory without starting any devices.

PSS splits shared pages between mappings. Shared_Clean counts each mapping,
so its sum is diagnostic only. External graphics helpers are outside guest ps.

With two SpringBoards, compare common file offsets using a bounded pagemap
sample. File-backed residency is observed sequentially, with one virtual
alias per offset. It does not establish physical page identity or RAM saved.
"""
import argparse
import json
import math
import mmap
import os
from pathlib import Path
import subprocess
import sys
import time


PROC = Path("/proc")
PAGE = mmap.PAGESIZE
PROBES = 128  # Per file class, regardless of the total mapped size.


def _kib(path):
    fields = {}
    for line in path.read_text().splitlines():
        parts = line.split()
        if len(parts) == 3 and parts[2] == "kB":
            fields[parts[0].rstrip(":")] = int(parts[1])
    return fields


def _processes(phone, exe):
    raw = subprocess.check_output([exe, "--phone", phone, "ps", "--json"],
                                  stderr=subprocess.DEVNULL, timeout=15)
    data = json.loads(raw)
    rows = data["processes"]
    if (data["schema"] != 1 or data["phone"] != phone or not isinstance(rows, list)
            or not rows or len(rows) != data["total"]):
        raise ValueError("Incomplete x86Sim process list")
    result = {}
    for row in rows:
        pid = row["host_pid"]
        if type(pid) is not int or pid <= 0:
            raise ValueError("Invalid host PID")
        result[pid] = row.get("pss_mb")
    return result


def _memory(pid, fallback):
    try:
        fields = _kib(PROC / str(pid) / "smaps_rollup")
    except FileNotFoundError:
        return {}  # The guest process exited during the sample.
    except (OSError, ValueError):
        fields = {}
    # x86Sim 0.16 rounds PSS to 0.1 MiB and also returns zero on read errors.
    if ("Pss" not in fields and type(fallback) in (float, int)
            and math.isfinite(fallback) and fallback > 0):
        fields["Pss"] = fallback * 1024
    return fields


def _sum_mib(memory, field):
    if not memory or any(field not in row for row in memory.values()):
        return None
    return round(sum(row[field] for row in memory.values()) / 1024, 3)


def _springboard(pids):
    """Keep the original file inventory alongside the VMAs for each file."""
    for pid in pids:
        folder = PROC / str(pid)
        try:
            if (folder / "comm").read_text().strip() != "SpringBoard":
                continue
            files = set()
            ranges = {"aot": {}, "dyld": {}}
            for line in (folder / "maps").read_text().splitlines():
                fields = line.split(maxsplit=5)
                if len(fields) < 6 or fields[4] == "0":
                    continue
                name = Path(fields[5]).name
                if name.endswith(".aot") or ".aot." in name:
                    kind = "aot"
                elif name.startswith(("dyld_shared_cache", "dyld_sim_shared_cache")):
                    kind = "dyld"
                else:
                    continue
                key = (fields[3], fields[4])
                files.add((*key, name))
                lo, hi = (int(value, 16) // PAGE for value in fields[0].split("-"))
                offset = int(fields[2], 16) // PAGE
                ranges[kind].setdefault(key, []).append((offset, offset + hi - lo, lo - offset))
            return pid, sorted(files), ranges
        except (OSError, ValueError):
            continue
    return None, None, None


def _common_runs(left, right):
    """Intersect file offsets in pages. Count each offset once across aliases."""
    for key in sorted(left.keys() & right.keys()):
        a, b = sorted(left[key]), sorted(right[key])
        i = j = cursor = 0
        while i < len(a) and j < len(b):
            start_a, end_a, delta_a = a[i]
            start_b, end_b, delta_b = b[j]
            lo, hi = max(start_a, start_b, cursor), min(end_a, end_b)
            if lo < hi:
                yield hi - lo, lo + delta_a, lo + delta_b
                cursor = hi
            if end_a <= end_b:
                i += 1
            if end_b <= end_a:
                j += 1


def _file_resident(stream, page):
    # Linux pagemap bits 63 and 61. Restrict checks to known file VMAs.
    # Private anonymous copies and swapped-out pages do not count.
    stream.seek(8 * page)
    entry = stream.read(8)
    if len(entry) != 8:
        raise OSError("Incomplete pagemap entry")
    flags = (1 << 63) | (1 << 61)
    return int.from_bytes(entry, sys.byteorder) & flags == flags


def _compare_files(left, right, pid_a, pid_b):
    runs = list(_common_runs(left, right))
    pages = sum(length for length, _, _ in runs)
    count = min(pages, PROBES)
    result = dict(common_files=len(left.keys() & right.keys()), common_mapped_pages=pages,
                  sampled_pages=0, both_file_resident_pages=None)
    if not count:
        return result
    try:
        with (PROC / str(pid_a) / "pagemap").open("rb", buffering=0) as a, \
                (PROC / str(pid_b) / "pagemap").open("rb", buffering=0) as b:
            index = base = both = 0
            for length, va, vb in runs:
                # Sample the midpoint of each equal-sized stratum.
                while index < count:
                    relative = (2 * index + 1) * pages // (2 * count) - base
                    if relative >= length:
                        break
                    present_a = _file_resident(a, va + relative)
                    present_b = _file_resident(b, vb + relative)
                    both += present_a and present_b
                    index += 1
                base += length
            result.update(sampled_pages=count, both_file_resident_pages=both)
    except OSError:
        # Some kernels restrict pagemap. Preserve the mapping evidence alone.
        pass
    return result


def sample(phones: list[str], exe: str = "x86sim", *, mappings=False) -> dict:
    """Return a JSON-ready sample. Missing or partial measurements are null."""
    host = _kib(PROC / "meminfo")
    # Linux includes guest and guest_nice in user and nice. Count them once.
    ticks = [int(n) for n in (PROC / "stat").read_text().splitlines()[0].split()[1:9]]
    result = {
        "available_mib": host["MemAvailable"] / 1024,
        "swap_used_mib": (host["SwapTotal"] - host["SwapFree"]) / 1024,
        "cpu_ticks": sum(ticks),
        "idle_ticks": ticks[3] + ticks[4],
        "phones": {},
        "pss_mib": None,
    }
    all_memory = {}
    boards = {}
    for phone in dict.fromkeys(phones):
        try:
            processes = _processes(phone, exe)
        except (OSError, subprocess.SubprocessError, KeyError, TypeError, ValueError):
            processes = {}
        for pid, fallback in processes.items():
            if pid not in all_memory:
                all_memory[pid] = _memory(pid, fallback)
        memory = {pid: all_memory[pid] for pid in processes}
        result["phones"][phone] = {
            "processes": len(processes),
            "pss_mib": _sum_mib(memory, "Pss"),
            "shared_clean_mib": _sum_mib(memory, "Shared_Clean"),
            "private_dirty_mib": _sum_mib(memory, "Private_Dirty"),
        }
        if mappings:
            pid, files, ranges = _springboard(processes)
            result["phones"][phone]["springboard_files"] = files
            if pid is not None:
                boards[pid] = ranges
    if mappings and len(result["phones"]) == 2:
        result["springboard_overlap"] = None
        if len(boards) == 2:
            a, b = boards
            overlap = {
                kind: _compare_files(boards[a][kind], boards[b][kind], a, b)
                for kind in ("aot", "dyld")
            }
            # A booting process may remap a range or exit during the probe.
            if all(_springboard([pid])[2] == ranges for pid, ranges in boards.items()):
                result["springboard_overlap"] = dict(page_bytes=PAGE, **overlap)
    if all(row["pss_mib"] is not None for row in result["phones"].values()):
        result["pss_mib"] = _sum_mib(all_memory, "Pss")
    return result


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("phones", nargs="+", help="Existing profile names")
    parser.add_argument("--samples", type=int, default=1)
    parser.add_argument("--interval", type=float, default=4, help="Seconds between samples")
    args = parser.parse_args()
    if args.samples < 1 or not math.isfinite(args.interval) or args.interval < 0:
        parser.error("Use a positive sample count and a non-negative interval")
    exe = os.environ.get("MOBILE_X86SIM_BIN", "x86sim")
    for index in range(args.samples):
        if index:
            time.sleep(args.interval)
        start = time.time_ns() // 1_000_000
        data = json.loads(subprocess.check_output(
            [exe, "device", "list", "--json"], timeout=20))
        states = {p["name"]: p for p in data["phones"]}
        keys = ("state", "home", "uptime_ms", "cpu_pct", "gpu_memory_mb", "gpu_shared_by")
        status = {name: {k: states[name].get(k) for k in keys} for name in args.phones}
        active = [name for name, row in status.items() if row["state"] in ("starting", "running")]
        metrics = sample(active, exe, mappings=True)
        if len(active) != len(status):
            # Keep each active phone's measurements, but never report a partial total.
            metrics["pss_mib"] = None
        print(json.dumps(dict(unix_ms=start, states=status, **metrics)), flush=True)


if __name__ == "__main__":
    main()
