"""Read resident counters for selected x86Sim guests in one WSL invocation.

Profile paths arrive on stdin and are matched only against launchd markers.
All filesystem reads stay under /proc. Missing details yield null per phone.
"""
import json
import sys
from collections import defaultdict
from pathlib import Path


def identity(proc):
    try:
        # The command in parentheses can contain both spaces and ')'.
        stat = (proc / "stat").read_bytes()
        name, fields = stat.rsplit(b") ", 1)
        fields = fields.split()
        if fields[0] != b"Z":
            return name.split(b"(", 1)[1], int(fields[1]), int(fields[19])
    except (OSError, ValueError, IndexError):
        pass
    return None


def guests(root):
    """Match the same launchd_sim to darlingserver ancestry as native Linux."""
    identities = {}
    children = defaultdict(list)
    markers = defaultdict(list)
    for proc in root.iterdir():
        if not proc.name.isdecimal():
            continue
        pid = int(proc.name)
        info = identity(proc)
        if not info:
            continue
        identities[pid] = info
        children[info[1]].append(pid)
        if info[0] != b"launchd_sim":
            continue
        try:
            args = (proc / "cmdline").read_bytes().split(b"\0")
        except OSError:
            continue
        for arg in args:
            if arg.startswith(b"/Volumes/SystemRoot/") and arg.endswith(b"/data/var/run/launchd_bootstrap.plist"):
                markers[arg].append(pid)
    servers = {}
    for arg, candidates in markers.items():
        if len(candidates) != 1:
            continue
        pid = candidates[0]
        for _ in range(12):
            if pid not in identities:
                break
            name, parent, _ = identities[pid]
            if name == b"darlingserver":
                servers[arg] = (pid, identities[pid], candidates[0], identities[candidates[0]])
                break
            if name not in (b"mldr", b"launchd_sim"):
                break
            pid = parent
    return identities, children, servers


def rollup(root, pid, identities, children):
    total = dict(processes=0, pss=0, private=0, shared=0)
    optional = {"ksm": 0, "swap_pss": 0}
    seen, pending = set(), [pid]
    while pending:
        current = pending.pop()
        proc = root / str(current)
        if current in seen or identity(proc) != identities[current]:
            return None
        seen.add(current)
        fields = {}
        try:
            for line in (proc / "smaps_rollup").read_bytes().splitlines():
                parts = line.split()
                if len(parts) == 3 and parts[2] == b"kB":
                    fields[parts[0]] = int(parts[1])
            total["pss"] += fields[b"Pss:"]
            total["private"] += fields[b"Private_Clean:"] + fields[b"Private_Dirty:"]
            total["shared"] += fields[b"Shared_Clean:"] + fields[b"Shared_Dirty:"]
            for key, tag in (("ksm", b"KSM:"), ("swap_pss", b"SwapPss:")):
                if tag not in fields:
                    optional.pop(key, None)
                elif key in optional:
                    optional[key] += fields[tag]
        except (OSError, KeyError, ValueError):
            return None
        if identity(proc) != identities[current]:
            return None
        total["processes"] += 1
        pending.extend(children[current])
    total.update(optional)
    return total


def measure(paths, root):
    identities, children, servers = guests(root)
    markers = [b"/Volumes/SystemRoot" + p.encode() + b"/data/var/run/launchd_bootstrap.plist" for p in paths]
    result = []
    for marker in markers:
        server = servers.get(marker)
        if server and sum(other[0] == server[0] for other in servers.values()) == 1:
            result.append(rollup(root, server[0], identities, children))
        else:
            result.append(None)
    # Reject a replacement, a reused PID or a phone that disappeared mid-sample.
    _, _, after = guests(root)
    return [row if after.get(marker) == servers.get(marker) else None
            for marker, row in zip(markers, result)]


if __name__ == "__main__":
    json.dump(measure(json.load(sys.stdin.buffer), Path("/proc")), sys.stdout)
