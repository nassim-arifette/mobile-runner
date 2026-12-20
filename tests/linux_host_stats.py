"""Sample the Linux host and the benchmark's cgroup without starting helper processes."""
from pathlib import Path, PurePosixPath
import threading


class LinuxStats:
    def __init__(self, proc="/proc", cgroup="/sys/fs/cgroup"):
        self.proc = Path(proc)
        self.cgroup = Path(cgroup)
        self._stop = threading.Event()
        self._rows = []
        self._errors = 0

    @classmethod
    def available_mib(cls):
        stats = cls()
        stats._sample()
        available, _, _, _, headroom = stats._rows[-1]
        return min(available, headroom) if headroom is not None else available

    def _headroom(self):
        # A parent limit also constrains a child with memory.max set to "max".
        try:
            lines = (self.proc / "self/cgroup").read_text().splitlines()
            path = PurePosixPath(next(line[3:] for line in lines if line.startswith("0::")))
        except (OSError, StopIteration):
            return None
        if not path.is_absolute() or ".." in path.parts:
            return None
        remaining = []
        for group in (path, *path.parents):
            directory = self.cgroup.joinpath(*group.parts[1:])
            try:
                limit = (directory / "memory.max").read_text().strip()
                if limit != "max":
                    used = int((directory / "memory.current").read_text())
                    remaining.append(max(0, int(limit) - used) // 2**20)
            except (OSError, ValueError):
                continue
        return min(remaining, default=None)

    def _sample(self):
        memory = {k: int(v[0]) for k, *v in map(str.split, (self.proc / "meminfo").read_text().splitlines())
                  if k in ("MemAvailable:", "SwapTotal:", "SwapFree:")}
        with (self.proc / "stat").open() as counters:
            # Guest times are already included in user and nice. Exclude wait and steal from work.
            user, nice, system, idle, wait, irq, softirq, steal = map(int, counters.readline().split()[1:9])
        busy = user + nice + system + irq + softirq
        swap = memory["SwapTotal:"] - memory["SwapFree:"]
        self._rows.append((memory["MemAvailable:"] // 1024, swap // 1024, busy,
                           busy + idle + wait + steal, self._headroom()))

    def _observe(self):
        try:
            self._sample()
        except (OSError, KeyError, ValueError):
            self._errors += 1

    def _monitor(self):
        while not self._stop.wait(1):
            self._observe()

    def __enter__(self):
        self._sample()
        self._thread = threading.Thread(target=self._monitor, daemon=True)
        self._thread.start()
        return self

    def __exit__(self, *exc):
        self._stop.set()
        self._thread.join()
        self._observe()

    def summary(self):
        rows = self._rows.copy()
        if not rows:
            return {"count": 0}
        busy = rows[-1][2] - rows[0][2]
        total = rows[-1][3] - rows[0][3]
        stats = dict(count=len(rows), min_available_mib=min(r[0] for r in rows),
                     peak_swap_mib=max(r[1] for r in rows),
                     cpu_busy_pct=round(100 * busy / total, 2) if 0 <= busy <= total and total else None)
        limits = [r[4] for r in rows if r[4] is not None]
        if limits:
            stats["min_cgroup_headroom_mib"] = min(limits)
        if self._errors:
            stats["sampling_errors"] = self._errors
        return stats
