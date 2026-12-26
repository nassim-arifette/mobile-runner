"""Benchmark the x86Sim translation counter with synthetic 4 KiB page flags."""

import argparse
import gc
import importlib.util
import json
from pathlib import Path
import statistics
import tempfile
import time
import tracemalloc
from unittest.mock import patch


def fixture(module, root, phones, pages):
    """Two readers per phone. The second reader repeats every other page."""
    identities = {}
    groups = []
    for phone in range(phones):
        pair = [100 + phone * 2, 101 + phone * 2]
        groups.append(pair)
        for reader, pid in enumerate(pair):
            proc = root / str(pid)
            proc.mkdir()
            (proc / "stat").write_text(f"{pid} (App) S 1 " + "0 " * 17 + "42\n", encoding="ascii")
            identities[pid] = module.identity(proc)
            if identities[pid] is None:
                raise ValueError("Invalid fixture identity")
            start = 3 + reader * 5 + phone
            (proc / "maps").write_bytes(
                f"{start << 12:x}-{(start + pages) << 12:x} r--p 13000 01:0a 710 /cache/jc-test/iOS.aot.map\n".encode("ascii"))
            # Every second page is shared by all readers. One of the other
            # two pages is shared by one subset, the other by its complement.
            base = [0xA0, 0xA0 if phone % 2 else 0xA1, 0xA0, 0xE0 if phone % 2 else 0xA0]
            block = b"".join(bytes(7) + bytes([b]) for b in (base if not reader else [0xA0, 0, 0xA0, 0]))
            (proc / "pagemap").write_bytes(bytes(start * 8) + block * (pages // 4))

    def measure():
        kib = module.translated_overlap(root, identities, groups)
        if kib != pages // 2 * 4:
            raise ValueError(f"Incorrect or missing overlap in this trial ({kib})")
        return kib

    return measure


def benchmark(module, phones, pages, runs):
    with tempfile.TemporaryDirectory() as tmp, patch.object(module.os, "sysconf", return_value=4096, create=True):
        measure = fixture(module, Path(tmp), phones, pages)
        expected = measure()
        samples = []
        for _ in range(runs):
            start = time.perf_counter_ns()
            measure()
            samples.append((time.perf_counter_ns() - start) / 1e6)
        # Tracing can itself exceed the production deadline, so isolate it
        # from timing and suppress the deadline in this one allocation pass.
        with patch.object(module.time, "monotonic", new=lambda: 0.0):
            gc.collect()
            tracemalloc.start()
            try:
                measure()
                peak = tracemalloc.get_traced_memory()[1]
            finally:
                tracemalloc.stop()
        return dict(phones=phones, readers_per_phone=2, pages=pages, overlap_kib=expected,
                    peak_python_bytes=peak, median_ms=statistics.median(samples), trials_ms=samples)


if __name__ == "__main__":
    cli = argparse.ArgumentParser(description=__doc__)
    default = Path(__file__).resolve().parents[1] / "src/profile/x86sim/rollup.py"
    cli.add_argument("source", type=Path, nargs="?", default=default, help="Local copy of rollup.py to measure")
    args = cli.parse_args()
    spec = importlib.util.spec_from_file_location("probe", args.source)
    probe = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(probe)
    print(json.dumps([benchmark(probe, n, pages, 9) for n, pages in
                      [(2, 8192), (2, 65536), (8, 65536)]], indent=2))
