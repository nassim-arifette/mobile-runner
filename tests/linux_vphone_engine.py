"""Verify an installed vphone-linux engine without firmware or a phone image.

Run python3 -B tests/linux_vphone_engine.py RUNNER ENGINE_DIRECTORY on Linux.
Use only a trusted, built engine. This executes its QEMU, not run-vphone.sh.
"""
import argparse
import json
import os
from pathlib import Path
import secrets
import struct
import subprocess
import tempfile
import time


def verify(runner, engine, root):
    env = dict(os.environ, HOME=str(root), MOBILE_RUNNER_HOME=str(root / "runner home"),
               VSETUP_DEVICES=str(root / "empty"))
    for key in ("QEMU", "ACCEL", "MOBILE_VPHONE_LAUNCHER", "MOBILE_VPHONE_VMS"):
        env.pop(key, None)
    subprocess.run([runner, "setup", "ios", "--use", engine], env=env, cwd=root,
                   timeout=30, check=True)
    qemu = engine / "qemu/build/qemu-system-aarch64"
    devices = subprocess.check_output([qemu, "-device", "help"], env=env, cwd=root, timeout=10)
    # Instantiate the same vsock device used by a disposable Linux session.
    # A stopped ARM machine has no guest daemon to answer requests.
    cid = 1_000_000 + secrets.randbelow(10_000_000)
    if b'"virtio-vsock-uds-pci"' in devices:
        device = f"virtio-vsock-uds-pci,guest-cid={cid},uds-path={root}/control.sock"
    else:
        device = f"vhost-vsock-pci,guest-cid={cid}"
    sock = root / "qmp.sock"
    script = root / "scenario.json"
    script.write_text(json.dumps([
        {"name": "attach_vphone", "arguments": {"endpoint": f"unix:{sock}"}},
        {"name": "screenshot"},
        {"name": "stop"},
        {"name": "sessions"},
    ]))
    command = [qemu, "-L", engine / "qemu/pc-bios", "-M", "virt", "-cpu", "max",
               "-accel", "tcg", "-m", "128M", "-S", "-nodefaults", "-no-user-config",
               "-nic", "none", "-display", "none", "-device", "VGA", "-device", device,
               "-qmp", f"unix:{sock},server=on,wait=off"]
    with subprocess.Popen(command, env=env, cwd=root, stdin=subprocess.DEVNULL,
                          stdout=subprocess.DEVNULL) as proc:
        try:
            deadline = time.monotonic() + 15
            while not sock.is_socket() and proc.poll() is None and time.monotonic() < deadline:
                time.sleep(.025)
            if not sock.is_socket() or proc.poll() is not None:
                raise RuntimeError(f"Check QEMU, VGA and {device.split(',')[0]} support and permissions")
            output = subprocess.check_output([runner, "run", script, root / "frames"],
                                             env=env, cwd=root, timeout=45)
            rows = [json.loads(line)["result"] for line in output.splitlines()]
            if len(rows) != 4 or rows[-1] != [] or proc.poll() is not None:
                raise RuntimeError("Expected the runner to detach and leave QEMU running")
            png = Path(rows[1]["png"]).read_bytes()
            if not png.startswith(b"\x89PNG\r\n\x1a\n") or not png.endswith(b"IEND\xaeB\x60\x82"):
                raise RuntimeError("Invalid QMP screenshot")
            width, height = struct.unpack_from(">II", png, 16)
            if not width or not height:
                raise RuntimeError("Empty QMP screenshot")
            print(f"QMP attach, {width}x{height} VGA capture and detach passed with {device.split(',')[0]}.")
            print("Generic ARM machine stopped before execution. No iOS, guest service or GPU test.")
        finally:
            proc.terminate()
            try:
                proc.wait(timeout=5)
            except subprocess.TimeoutExpired:
                proc.kill()


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("runner", type=Path)
    parser.add_argument("engine", type=Path)
    args = parser.parse_args()
    with tempfile.TemporaryDirectory(dir="/tmp") as work:
        verify(args.runner.resolve(strict=True), args.engine.resolve(strict=True), Path(work))
