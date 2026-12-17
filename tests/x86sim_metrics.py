"""Read WSL counters and x86Sim guest memory without starting any devices.

PSS splits shared pages between mappings. Shared_Clean counts each mapping,
so its sum is diagnostic only. External graphics helpers are outside guest ps.
"""
import argparse
import json
import math
import os
from pathlib import Path
import subprocess
import time


PROC = Path("/proc")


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


def _springboard_files(pids):
    """Identify common backing files, not a byte count of shared physical pages."""
    for pid in pids:
        folder = PROC / str(pid)
        try:
            if (folder / "comm").read_text().strip() != "SpringBoard":
                continue
            files = set()
            for line in (folder / "maps").read_text().splitlines():
                fields = line.split(maxsplit=5)
                if len(fields) < 6 or fields[4] == "0":
                    continue
                name = Path(fields[5]).name
                if (name.endswith(".aot") or ".aot." in name
                        or name.startswith(("dyld_shared_cache", "dyld_sim_shared_cache"))):
                    files.add((fields[3], fields[4], name))
            return sorted(files)
        except OSError:
            continue
    return None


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
            result["phones"][phone]["springboard_files"] = _springboard_files(processes)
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
