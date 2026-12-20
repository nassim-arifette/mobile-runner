"""Clone powered-off test phones on one Linux filesystem. Never boot or erase a phone."""
import argparse
import json
import os
from pathlib import Path
import re
import subprocess
import tempfile
import time


def require_reflink(root):
    """Do not silently benchmark full copies on a filesystem without reflink."""
    with tempfile.TemporaryDirectory(dir=root) as tmp:
        source, copy = Path(tmp) / "source", Path(tmp) / "copy"
        data = os.urandom(65536)
        source.write_bytes(data)
        subprocess.run(["cp", "--reflink=always", source, copy], check=True)
        if source.samefile(copy) or copy.read_bytes() != data:
            raise RuntimeError("The test clone is not an independent copy")
        copy.write_bytes(b"changed")
        if source.read_bytes() != data:
            raise RuntimeError("Changing a test clone affected the source")


def used_bytes(root):
    subprocess.run(["sync", "-f", root], check=True)
    stats = os.statvfs(root)
    return (stats.f_blocks - stats.f_bfree) * stats.f_frsize


def identity(path):
    lines = (path / "sim.env").read_text().splitlines()
    value, = (line.split("=", 1)[1] for line in lines if line.startswith("SIMULATOR_UDID="))
    if not value:
        raise RuntimeError("Missing simulator UDID")
    return value


def clone(exe, root, source, names):
    devices = root.resolve(strict=True) / "var"
    if devices.is_symlink() or not devices.is_dir():
        raise ValueError("Expected a dedicated x86Sim data directory with a local var folder")
    if len(set(names)) != len(names) or not all(
            len(name) <= 24 and re.fullmatch(r"mr-[a-z0-9]+(?:-[a-z0-9]+)*", name) for name in names):
        raise ValueError("Use distinct mr- names up to 24 lowercase letters, digits and hyphens")
    rows = json.loads(subprocess.check_output([exe, "device", "list", "--json"]))["phones"]
    base, = (row for row in rows if row["name"] == source)
    path = Path(base["path"])
    if (path.parent != devices or path.is_symlink() or not path.name.startswith("device-a64")
            or not base["installed"] or base.get("unavailable")
            or any(row["state"] != "off" for row in rows)):
        raise ValueError("Use a local installed template with all phones off")
    for entry in ("data", "data/var", "name", "sim.env", "capabilities.plist", "LaunchDaemons"):
        if (path / entry).is_symlink():
            raise ValueError(f"Unexpected link in the template at {entry}")
    for name in names:
        if (os.path.lexists(devices / f"device-a64-{name}")
                or any(row["name"].casefold() == name for row in rows)):
            raise FileExistsError(name)
    require_reflink(devices)
    ids = {identity(path)}
    for name in names:
        dest = devices / f"device-a64-{name}"
        before = used_bytes(devices)
        start = time.monotonic()
        subprocess.run([exe, "ctl", "devctl", "clone", name], check=True,
                       env=dict(os.environ, X86SIM_DEVICE=str(path)), stdout=subprocess.DEVNULL)
        seconds = time.monotonic() - start
        if dest.is_symlink() or not dest.is_dir():
            raise RuntimeError(f"Unexpected clone path for {name}")
        # 0.16.0's clone ignores repath errors. Check again on the new copy.
        subprocess.run([exe, "ctl", "device", "repath", dest, path], check=True,
                       stdout=subprocess.DEVNULL)
        udid = identity(dest)
        if udid in ids:
            raise RuntimeError(f"Duplicate device identity for {name}")
        ids.add(udid)
        delta = used_bytes(devices) - before
        allocated = int(subprocess.check_output(["du", "-sB1", dest]).split()[0])
        print(json.dumps(dict(phone=name, clone_seconds=round(seconds, 3),
                              filesystem_delta_bytes=delta, du_bytes=allocated)), flush=True)


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("template", help="Name of an offline, disposable test profile without accounts")
    parser.add_argument("names", nargs="+", help="New phone names prefixed with mr-")
    args = parser.parse_args()
    clone(os.environ["MOBILE_X86SIM_BIN"], Path(os.environ["X86SIM_DATA"]), args.template, args.names)
