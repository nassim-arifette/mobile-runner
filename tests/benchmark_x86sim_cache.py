"""Measure x86Sim 0.21.0, 0.22.0, 0.22.1 and 0.23.0 translations for a trained, offline test runtime on Linux.

The default prints a plan. --build compiles into a fresh output directory.
This experiment never installs an image or starts a phone. See PERFORMANCE.md.
"""

import argparse
import json
import os
from pathlib import Path
import re
import shutil
import subprocess
import sys
import time


def components(status):
    """Match x86Sim's comma-separated *substrings* against the complete plan."""
    chunks = status["chunks"]
    if not chunks or len(chunks) != status["total"] or status["scope"] != "hot":
        raise ValueError("Expected the complete hot plan for this runtime")
    hot = []
    cold = []
    for row in chunks:
        name, blocks = row["name"], row["hot_blocks"]
        if not isinstance(name, str) or not name or type(blocks) is not int or blocks < 0:
            raise ValueError("Invalid x86Sim translation plan")
        (hot if blocks else cold).append(name)
    if not hot or not status["training_files"]:
        raise ValueError("Record a representative test on this runtime first")
    if len(set(hot)) != len(hot) or any(
            x.strip() != x or any(c in x for c in ",\r\n\0") for x in hot):
        raise ValueError("A trained component cannot be selected unambiguously")
    if any(token in name for name in cold for token in hot):
        raise ValueError("A selected name would also compile an untrained component")
    value = ",".join(hot)
    if len(os.fsencode(value)) > 120_000:
        raise ValueError("The selection exceeds the Linux command argument budget")
    return value, len(hot)


def profile(launcher, phone, source):
    rows = json.loads(subprocess.check_output([launcher, "device", "list", "--json"]))["phones"]
    if any(r.get("state") != "off" for r in rows):
        raise ValueError("Use a dedicated catalog with all phones off")
    matches = [r for r in rows if r.get("name") == phone]
    if len(matches) != 1 or matches[0].get("kind") != "simulator" or not matches[0].get("installed"):
        raise ValueError("Choose one installed simulator by its exact name")
    device = matches[0]["id"]
    if not re.fullmatch(r"device-a64(?:-[A-Za-z0-9._-]+)?", device):
        raise ValueError("Unexpected device identifier")
    fields = (Path(matches[0]["path"]) / "sim.env").read_text(encoding="utf-8").splitlines()
    builds = [s.partition("=")[2] for s in fields if s.startswith("SIMULATOR_RUNTIME_BUILD_VERSION=")]
    if len(builds) != 1 or source.name != "jc-" + builds[0]:
        raise ValueError("The training directory must match the phone's runtime build")
    return device


def stage(source, output):
    if not re.fullmatch(r"jc-[A-Za-z0-9]+", source.name):
        raise ValueError("Use an existing jc-BUILD source")
    # x86Sim adds release training for jc-BUILD directories. A different
    # basename keeps this plan local to the selected runtime's recordings.
    if source in (output, *output.parents):
        raise ValueError("Keep the experiment outside the source cache")
    files = [source / "placement.txt", *source.glob("*.stubs")]
    recordings = [*source.glob("*.bin"), *source.glob("*.live")]
    if not recordings:
        raise ValueError("No local training files in the source cache")
    if any(p.is_symlink() or not p.is_file() for p in files + recordings):
        raise ValueError("Expected regular files for placement, stubs and training")
    output.mkdir(mode=0o700, exist_ok=False)
    cache = output / "local-training"
    cache.mkdir(mode=0o700)
    for p in files:
        shutil.copyfile(p, cache / p.name)
    aot = cache / "aot"
    aot.mkdir(mode=0o700)
    # Training is read directly from the source without copying the recordings.
    (aot / "config.json").write_text(json.dumps({"training": [str(source)]}), encoding="utf-8")
    return cache


def planned_placement(table):
    """Match the launcher's appcache::without_apps before asking for the image ID."""
    if os.environ.get("X86SIM_APP_AOT", "").strip() in ("1", "sync"):
        return table
    # The fifth field is the entire path, including any spaces. Keep every
    # byte of the system rows so an unrelated placement change still fails.
    def app_row(line):
        fields = line.split(None, 4)
        return len(fields) == 5 and fields[4].startswith(b"Containers/")

    return b"".join(line for line in table.splitlines(keepends=True) if not app_row(line))


def footprint(output, image):
    if not re.fullmatch(r"[a-f0-9]{32}-[a-f0-9]{16}\.aot", image):
        raise ValueError("Invalid image name")
    main = output / image
    files = [main, *(p for p in output.glob(image + ".*") if p.suffix != ".lock")]
    if any(p.is_symlink() or not p.is_file() for p in files) or not main.stat().st_size:
        raise ValueError("Missing or unexpected translation output")
    return dict(image_bytes=main.stat().st_size,
                image_allocated_bytes=main.stat().st_blocks * 512,
                image_and_maps_allocated_bytes=sum(p.stat().st_blocks * 512 for p in files))


def measure(launcher, phone, source, output, build):
    release = subprocess.check_output([launcher, "--version"], text=True).split()[:2]
    if release not in [["x86Sim", v] for v in ("0.21.0", "0.22.0", "0.22.1", "0.23.0")]:
        raise ValueError("Use the official 0.21.0, 0.22.0, 0.22.1 or 0.23.0 launcher")
    device = profile(launcher, phone, source)
    cache = stage(source, output)
    staged = cache / "placement.txt"
    original = staged.read_bytes()
    expected = planned_placement(original)
    if original != expected:
        staged.write_bytes(expected)

    def check_placement(phase):
        if (source / "placement.txt").read_bytes() != original or staged.read_bytes() != expected:
            raise ValueError(f"Placement changed during {phase}")

    cmd = [launcher, "aot", "--jc", cache, "--device", device]
    status = json.loads(subprocess.check_output([*cmd, "status", "--json"]))
    only, count = components(status)
    image = status["image"]
    check_placement("planning")
    if not re.fullmatch(r"[a-f0-9]{32}", status["cache_uuid"]) or not image.startswith(
            status["cache_uuid"] + "-"):
        raise ValueError("Unexpected translation identity")
    result = dict(training_files=status["training_files"], hot_blocks=status["hot_blocks"],
                  selected=count, excluded=status["total"] - count, built=False)
    if build:
        if profile(launcher, phone, source) != device:
            raise ValueError("Device changed during planning")
        start = time.monotonic()
        subprocess.run([*cmd, "update", "--only", only, "--workers", "1", "--json"],
                       stdout=subprocess.DEVNULL, check=True)
        progress = json.loads((cache / "aot/progress.json").read_bytes())
        manifest = json.loads((cache / "aot/manifest.json").read_bytes())
        if (progress["state"] != "done" or progress["failed"] or progress["chunks_done"] != count
                or progress["chunks_total"] != count or manifest["cache_uuid"] != status["cache_uuid"]
                or set(manifest["chunks"]) != set(only.split(","))):
            raise RuntimeError("The build did not finish the exact selection")
        check_placement("the build")
        result.update(footprint(cache, image), built=True, seconds=round(time.monotonic() - start, 3))
        # MCP drops the per-process cache override. It expects jc-BUILD under
        # X86SIM_CACHE. Publish only the new experiment, never the source.
        dest = output / source.name
        if cache.resolve() != cache or dest.exists() or dest.is_symlink():
            raise ValueError("The experimental cache directory changed")
        cache.rename(dest)
    return result


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("launcher", type=Path)
    parser.add_argument("phone", help="Exact name of an installed test simulator")
    parser.add_argument("source", type=Path, help="Cache directory for its build, such as jc-24C64")
    parser.add_argument("output", type=Path, help="New directory for the plan or build")
    parser.add_argument("--build", action="store_true", help="Compile with one worker")
    args = parser.parse_args()
    if sys.platform != "linux" or os.geteuid() == 0:
        parser.error("Use a regular Linux user")
    print(json.dumps(measure(args.launcher.absolute(), args.phone, args.source.resolve(strict=True),
                             args.output.resolve(), args.build), indent=2))
