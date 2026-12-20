#!/usr/bin/env python3
"""Optional Linux/WSL2 test for x86Sim's real archive reader.

python3 -I -B tests/inspect_x86sim.py /path/to/x86sim
python3 -I -B tests/inspect_x86sim.py --runner /path/to/mobile-runner

The runner mode also supports Windows with x86Sim configured in WSL2.
Run from a writable directory with tar, gzip and Info-ZIP unzip on Linux.
Uses only "devapp inspect" on inert files. No runtime, SDK or device needed.
Fixtures stay in the current directory. In direct mode use --scratch-here
to also extract archives there instead of the default temp filesystem.
"""
import argparse
import json
import os
from pathlib import Path
import plistlib
import struct
import subprocess
import sys
import tarfile
import tempfile
import time
import zipfile


def bundle(path, platform, cpu=0x0100000C):
    path.mkdir(parents=True)
    info = {"CFBundleExecutable": "Counter", "CFBundleIdentifier": "org.example.mobilercounter"}
    (path / "Info.plist").write_bytes(plistlib.dumps(info))
    # Header + LC_BUILD_VERSION only, no code. Follows the parser unit fixture
    # in x86sim/x86sim v0.13.2 tools/launcher/core/src/devapp.rs (fn macho).
    header = struct.pack("<14I", 0xFEEDFACF, cpu, 0, 2, 1, 24, 0, 0,
                         0x32, 24, platform, 0x1B0000, 0x1B0200, 0)
    (path / "Counter").write_bytes(header)
    return path


TARGETS = {
    2: "ios_device", 3: "tvos_device", 4: "watchos_device", 7: "ios_simulator",
    8: "tvos_simulator", 9: "watchos_simulator", 11: "visionos_device", 12: "visionos_simulator",
}


def fixtures(root):
    sim = bundle(root / "Sim.app", 7)
    archive = root / "Device.xcarchive"
    device = bundle(archive / "Products/Applications/Device.app", 2)
    yield sim, "simulator app", 7
    yield archive, "xcarchive", 2
    for platform, target in TARGETS.items():
        if platform not in (2, 7):
            app = bundle(root / (target + ".app"), platform)
            yield app, "simulator app" if target.endswith("_simulator") else "device app", platform
    for suffix, app, folder, kind, platform in (
        ("ipa", device, "Payload", "ipa", 2),
        ("zip", sim, "Build/Products", "zip archive", 7),
    ):
        path = root / f"Build.{suffix}"
        with zipfile.ZipFile(path, "w", zipfile.ZIP_DEFLATED) as z:
            for entry in app.iterdir():
                z.write(entry, f"{folder}/{app.name}/{entry.name}")
        yield path, kind, platform
    for suffix in ("tar", "tar.gz", "tgz"):
        path = root / f"Build.{suffix}"
        with tarfile.open(path, "w" if suffix == "tar" else "w:gz") as tar:
            tar.add(sim, arcname="Products/Sim.app")
        yield path, "tar archive", 7
    yield bundle(root / "Unsupported.app", 7, cpu=0x01000007), "only arm64", None
    ambiguous = root / "Ambiguous.tar"
    with tarfile.open(ambiguous, "w") as tar:
        for name in ("First.app", "Second.app"):
            tar.add(sim, arcname=name)
    yield ambiguous, "more than one app", None
    # A universal simulator build can use the same Payload/ layout as a
    # device IPA. Include an x86_64 slice alongside the simulator arm64 one.
    arm = (sim / "Counter").read_bytes()
    intel = (root / "Unsupported.app/Counter").read_bytes()
    fat = struct.pack(">12I", 0xCAFEBABE, 2, 0x0100000C, 0, 4096, len(arm), 12,
                      0x01000007, 3, 8192, len(intel), 12)
    path = root / "Universal.Simulator.zip"
    with zipfile.ZipFile(path, "w", zipfile.ZIP_DEFLATED) as z:
        z.write(sim / "Info.plist", "Payload/Sim.app/Info.plist")
        z.writestr("Payload/Sim.app/Counter", (fat.ljust(4096, b"\0") + arm).ljust(8192, b"\0") + intel)
    yield path, "ipa", 7


def check(exe, root, scratch, runner):
    env = os.environ.copy()
    if not runner:
        env.update(HOME=str(root), X86SIM_DATA=str(root / "data"),
                   X86SIM_SCRATCH=str(scratch), X86SIM_CACHE=str(root / "cache"))
    failures = 0
    for artifact, expected, platform in fixtures(root):
        command = ([exe, "inspect-x86sim", artifact] if runner
                   else [exe, "devapp", "inspect", artifact, "--json"])
        begin = time.monotonic()
        result = subprocess.run(command, env=env, encoding="utf-8", capture_output=True, timeout=60)
        row = dict(file=artifact.name, ms=round((time.monotonic() - begin) * 1000, 2),
                   expected=expected, exit_code=result.returncode)
        if platform is None:
            ok = result.returncode != 0 and expected.casefold() in (result.stderr + result.stdout).casefold()
        elif result.returncode == 0:
            report = json.loads(result.stdout)
            binary, = report["binaries"]
            row.update(kind=report["kind"], platform=binary["platform"])
            ok = (report["schema"] == 1 and report["converted"] is False
                  and report["kind"] == expected and binary["platform"] == platform
                  and binary["path"] == "Counter" and binary["changed"] is False)
            if runner:
                row["scope"] = report.get("scope")
                ok = ok and row["scope"] == "metadata_only" and "app" not in report
                row["target"] = report["target_platform"]
                ok = ok and row["target"] == TARGETS[platform]
                if artifact.name == "Universal.Simulator.zip":
                    ok = (ok and report["format"] == "zip" and binary["extra_architectures"] == ["x86_64"]
                          and "device build" not in str(report["notes"]))
        else:
            ok = False
        if not ok:
            failures += 1
            print(artifact.name, (result.stderr or result.stdout).strip()[:500], file=sys.stderr)
        print(json.dumps(dict(row, ok=ok)), flush=True)
    if failures:
        raise SystemExit(f"{failures} inspection checks failed")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("executable", type=Path, help="x86Sim or, with --runner, mobile-runner")
    mode = parser.add_mutually_exclusive_group()
    mode.add_argument("--scratch-here", action="store_true")
    mode.add_argument("--runner", action="store_true")
    args = parser.parse_args()
    scratch_dir = Path.cwd() if args.scratch_here else None
    with tempfile.TemporaryDirectory(prefix="CI demo λ ", dir=Path.cwd()) as temp, \
            tempfile.TemporaryDirectory(prefix="inspection-", dir=scratch_dir) as scratch:
        check(args.executable.resolve(strict=True), Path(temp).resolve(), Path(scratch).resolve(), args.runner)
