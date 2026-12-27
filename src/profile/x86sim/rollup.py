"""Read resident counters for selected x86Sim guests on Linux or WSL.

Profile paths arrive on stdin and are matched only against launchd markers.
All filesystem reads stay under /proc. Missing details yield null per phone.
"""
import json
import os
import re
import sys
import time
from collections import Counter, defaultdict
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


def merge_any(proc):
    """Report only process-wide KSM opt-in, independent of per-region flags."""
    try:
        for line in (proc / "ksm_stat").read_bytes().splitlines():
            if line.startswith(b"ksm_merge_any:"):
                return {b"yes": 1, b"no": 0}.get(line.split(b":", 1)[1].strip())
    except OSError:
        pass
    return None


def rollup(root, pid, identities, children):
    total = dict(processes=0, pss=0, private=0, shared=0)
    optional = {"ksm": 0, "swap_pss": 0, "merge_any": 0}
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
        if "merge_any" in optional:
            flag = merge_any(proc)
            if flag is None:
                del optional["merge_any"]
            else:
                optional["merge_any"] += flag
        if identity(proc) != identities[current]:
            return None
        total["processes"] += 1
        pending.extend(children.get(current, ()))
    total.update(optional)
    return total, seen


# Older caches use a bare image or .map. 0.21 and later also map a relocated
# image, its index and a content-addressed dispatcher (the prelude).
TRANSLATION = re.compile(rb".+\.aot(?:\.(?:[0-9a-f]+\.)?map(?:\.idx)?|\.prelude\.[0-9a-f]{16})?")
MAP_CHUNK = 64 * 1024


def translation_lines(stream):
    """Filter maps in bounded chunks while preserving split lines and paths."""
    carry = b""
    while True:
        chunk = stream.read(MAP_CHUNK)
        if not chunk:
            if b".aot" in carry:
                yield carry
            return
        data = carry + chunk if carry else chunk
        end = data.rfind(b"\n") + 1
        carry = data[end:]
        if len(carry) > MAP_CHUNK:
            raise ValueError()
        start = 0
        while True:
            match = data.find(b".aot", start, end)
            if match == -1:
                break
            first = data.rfind(b"\n", start, match) + 1
            last = data.find(b"\n", match, end)
            yield data[max(first, start):last]
            start = last + 1


def translated_regions(proc):
    """Match only the runtime's mapped translations and indexes in /proc."""
    regions = []
    with (proc / "maps").open("rb") as stream:
        for line in translation_lines(stream):
            fields = line.split(None, 5)
            if len(fields) != 6 or not fields[5].startswith(b"/"):
                continue
            names = fields[5].rsplit(b"/", 2)
            if len(names) != 3 or not (names[1] == b"jitcache" or names[1].startswith(b"jc-")):
                continue
            if not TRANSLATION.fullmatch(names[2]):
                continue
            start, end = [int(x, 16) for x in fields[0].split(b"-")]
            offset, inode = int(fields[2], 16), int(fields[4])
            if not inode or not (0 <= start < end) or offset < 0 or (start | end | offset) % 4096:
                raise ValueError()
            regions.append(((fields[3], inode), start, (end - start) // 4096, offset // 4096))
            if len(regions) > 1024:
                raise ValueError()
    return regions


# Linux pagemap bits 63, 62, 61 and 56. Inspect only the high flag byte.
# Present, file backed, neither swapped nor exclusive. Ignore frame numbers.
RESIDENT = bytes(int(flags & 0xE1 == 0xA0) for flags in range(256))
BLOCK = 4096  # pages per block, independent of the mapping address
popcount = getattr(int, "bit_count", lambda bits: bin(bits).count("1"))


class ResidentPages:
    """A sparse union per phone, restricted to pages still common to all."""

    def __init__(self, pending=None):
        self.blocks = {}
        self.count = 0
        # The first phone must scan everything. Each subsequent phone
        # consumes the previous intersection, which can only shrink. Once
        # all candidates in a block are seen, skip its other readers.
        self.pending = pending

    def add(self, index, offset, entries):
        flags = entries[7::8].translate(RESIDENT)
        bits = int.from_bytes(flags, "little") << (offset * 8)
        if not bits:
            return
        previous = self.blocks.get(index, 0)
        if self.pending is None:
            bits &= ~previous
        else:
            missing = self.pending[index]
            bits &= missing
            if bits:
                self.pending[index] = missing ^ bits
        if bits:
            self.blocks[index] = previous | bits
            self.count += popcount(bits)
            if self.count > 131072 or len(self.blocks) > 1024:
                raise ValueError()


def resident_offsets(proc, areas, shared, offsets, deadline):
    with (proc / "pagemap").open("rb", buffering=0) as table:
        for key, address, count, file_page in areas:
            if key not in shared:
                continue
            if count > 1048576:
                raise ValueError()
            position = (address // 4096) * 8
            seek = True
            while count:
                if time.monotonic() >= deadline:
                    raise TimeoutError()
                block, offset = divmod(file_page, BLOCK)
                pages = min(count, BLOCK - offset)
                index = key, block
                if offsets.pending is None or offsets.pending.get(index):
                    if seek:
                        table.seek(position)
                        seek = False
                    data = table.read(pages * 8)
                    if len(data) != pages * 8:
                        raise ValueError()
                    offsets.add(index, offset, data)
                else:
                    seek = True
                position += pages * 8
                file_page += pages
                count -= pages


def translated_overlap(root, identities, members, *, seconds=2):
    """Compare file offsets once per phone, or omit on incomplete coverage."""
    try:
        if sys.byteorder != "little" or os.sysconf("SC_PAGE_SIZE") != 4096:
            return None
        deadline = time.monotonic() + seconds
        groups, shared = [], None
        for pids in members:
            group, used = {}, set()
            for pid in pids:
                proc = root / str(pid)
                if identity(proc) != identities[pid] or time.monotonic() >= deadline:
                    return None
                regions = translated_regions(proc)
                if regions:
                    group[pid] = regions
                    used.update(row[0] for row in regions)
            shared = used if shared is None else shared.intersection(used)
            if not shared:
                return None
            groups.append(group)
        common = None
        for group in groups:
            pages = ResidentPages(common)
            for pid, regions in group.items():
                proc = root / str(pid)
                if identity(proc) != identities[pid]:
                    return None
                resident_offsets(proc, regions, shared, pages, deadline)
                if regions != translated_regions(proc) or identity(proc) != identities[pid]:
                    return None
            common = pages.blocks
        if common is None or time.monotonic() >= deadline:
            return None
        return sum(map(popcount, common.values())) * 4
    except (OSError, KeyError, ValueError, OverflowError, AttributeError):
        return None


def phone_rollups(root, identities, children, servers, markers):
    """Keep process sets and counters in request order, including failed rows."""
    uses = Counter(server[0] for server in servers.values())

    def sample(marker):
        server = servers.get(marker)
        if not server or uses[server[0]] != 1:
            return None, None
        return rollup(root, server[0], identities, children) or (None, None)

    # smaps_rollup walks a guest's page tables inside the kernel. A small
    # fixed pool overlaps these reads without one thread per guest.
    if len(markers) >= 8:
        from concurrent.futures import ThreadPoolExecutor
        try:
            with ThreadPoolExecutor(max_workers=4) as pool:
                return list(pool.map(sample, markers))
        except (OSError, RuntimeError):
            # A tight process limit can prevent new threads. Re-read the
            # whole selection serially and keep the same identity checks.
            pass
    return list(map(sample, markers))


def springboards(snapshot, markers):
    """Match one SpringBoard directly under each unambiguous guest launcher."""
    identities, children, servers = snapshot
    uses = Counter(server[0] for server in servers.values())
    result = []
    for marker in markers:
        server = servers.get(marker)
        if not server or uses[server[0]] != 1:
            return None
        candidates = [p for p in children[server[2]] if identities[p][0] == b"SpringBoard"]
        if len(candidates) != 1:
            return None
        pid = candidates[0]
        result.append((server, pid, identities[pid]))
    return result


def springboard_overlap(root, markers, before, after):
    """A separate comparison for groups with volatile background processes."""
    group = springboards(before, markers)
    if not group or group != springboards(after, markers):
        return None
    subset = [{pid} for _, pid, _ in group]
    amount = translated_overlap(root, after[0], subset, seconds=0.5)
    if amount is not None and group == springboards(guests(root), markers):
        return amount
    return None


def measure(paths, root, *, compare=True):
    before = guests(root)
    identities, children, servers = before
    markers = [b"/Volumes/SystemRoot" + p.encode() + b"/data/var/run/launchd_bootstrap.plist" for p in paths]
    samples = phone_rollups(root, identities, children, servers, markers)
    result = [row for row, _ in samples]
    members = [group for _, group in samples]
    selection = compare and len(result) >= 2 and len(set(markers)) == len(result) and all(result)
    overlap = translated_overlap(root, identities, members) if selection else None
    # Reject a replacement, a reused PID or a phone that disappeared mid-sample.
    after = guests(root)
    current, children_after, servers_after = after
    result = [row if servers_after.get(marker) == servers.get(marker) else None
              for marker, row in zip(markers, result)]
    if overlap is not None and all(result) and all(
            current.get(pid) == identities[pid] and set(children[pid]) == set(children_after[pid])
            for group in members for pid in group):
        for row in result:
            row["translated_overlap_kib"] = overlap
    elif selection and all(result):
        partial = springboard_overlap(root, markers, before, after)
        if partial is not None:
            for row in result:
                row["springboard_overlap_kib"] = partial
    return result


if __name__ == "__main__":
    paths = json.load(sys.stdin.buffer)
    json.dump(measure(paths, Path("/proc"), compare=sys.argv[1:] == ["--compare"]), sys.stdout)
