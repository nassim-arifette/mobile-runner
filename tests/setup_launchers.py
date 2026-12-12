"""Offline vphone setup tests. Run with python tests/setup_launchers.py."""
import os
from pathlib import Path
import shutil
import subprocess
import sys
import tempfile
import time
import unittest

SETUP = Path(__file__).resolve().parents[1] / "setup"
PS = shutil.which("powershell.exe") or shutil.which("pwsh")
LINUX = """#!/bin/bash
set -euo pipefail
VM=${1:?usage: run-vphone.sh <vm-dir>}
SMP=${SMP:-8}
MEM=${MEM:-8G}
echo "$SMP $MEM" > "$READY"
exec cat
"""
WINDOWS = """param([string]$VM)
$ErrorActionPreference = 'Stop'
function Get-Process { return $true }
if (Get-Process qemu-system-aarch64 -ErrorAction SilentlyContinue) { exit 7 }
$env:REIMS_VGPU_WINDOW = '1'
$Vsock = 4456
if ($Vsock -gt 0 -and -not $NoBar) { throw 'Unexpected GUI' }
function Start-Process($FilePath) {
    $proc = [pscustomobject]@{ ExitCode = 0 }
    $proc | Add-Member -MemberType ScriptMethod -Name WaitForExit -Value { [void][Console]::ReadLine() }
    return $proc
}
$p = Start-Process -FilePath $Qemu -PassThru
[IO.File]::WriteAllText($env:READY, $env:REIMS_VGPU_WINDOW)
"""


class LauncherTest(unittest.TestCase):
    def setUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.root = Path(tmp.name)
        (self.root / "vphone/.git").mkdir(parents=True)
        self.env = dict(os.environ, MOBILE_RUNNER_HOME=tmp.name, MOBILE_VPHONE_MANAGED="1",
                        MOBILE_VPHONE_HEADLESS="1", READY=str(self.root / "ready"))
        for vm in ("one", "two"):
            (self.root / vm).mkdir()
            (self.root / vm / "Disk.img").touch()

    def patch(self, command, path, source):
        launcher = self.root / "vphone" / path
        launcher.parent.mkdir(exist_ok=True)
        launcher.write_text("# unknown launcher")
        failed = subprocess.run(command + ["ios"], env=self.env, capture_output=True, timeout=15)
        self.assertNotEqual(failed.returncode, 0)
        self.assertEqual(launcher.read_text(), "# unknown launcher")
        launcher.write_text(source)
        for attempt in range(2):
            subprocess.run(command + ["ios"], env=self.env, stdout=subprocess.DEVNULL,
                           check=True, timeout=15)
            if attempt == 0:
                first = launcher.read_bytes()
        self.assertEqual(launcher.read_bytes(), first, "setup must be idempotent")
        return launcher

    def hold(self, vm):
        ready = Path(self.env["READY"])
        ready.unlink(missing_ok=True)
        proc = subprocess.Popen(self.run_vm + [self.root / vm], env=self.env, stdin=subprocess.PIPE)
        self.addCleanup(self.release, proc)
        deadline = time.monotonic() + 8
        while not ready.exists() or not ready.stat().st_size:
            self.assertIsNone(proc.poll(), "launcher exited before the fake VM was ready")
            self.assertLess(time.monotonic(), deadline)
            time.sleep(.025)
        self.assertEqual(ready.read_text().strip(), self.expected)
        return proc

    @staticmethod
    def release(proc):
        if proc.poll() is None:
            try:
                proc.communicate(timeout=5)
            except subprocess.TimeoutExpired:
                proc.kill()
                proc.wait()
                raise

    def blocked(self, vm):
        result = subprocess.run(self.run_vm + [self.root / vm], env=self.env, stdin=subprocess.DEVNULL,
                                capture_output=True, timeout=8)
        self.assertNotEqual(result.returncode, 0, "double boot allowed")
        self.assertNotEqual(result.returncode, 7, "managed boot used global guard")

    @unittest.skipUnless(sys.platform.startswith("linux"), "Linux only")
    def test_linux_raw_and_overlay(self):
        launcher = self.patch(["bash", SETUP / "linux.sh"], "run-vphone.sh", LINUX)
        self.run_vm, self.expected = ["bash", launcher], "2 4G"
        first = self.hold("one")
        self.blocked("one")
        self.release(self.hold("two"))
        self.release(first)
        self.release(self.hold("one"))
        (self.root / "two/Disk.img").unlink()
        (self.root / "two/Disk.img").hardlink_to(self.root / "one/Disk.img")
        (self.root / "one/Disk.qcow2").touch()
        self.hold("one")
        self.blocked("one")
        self.blocked("two")  # writing the shared backing image would corrupt the overlay
        (self.root / "two/Disk.qcow2").touch()
        self.hold("two")

    @unittest.skipUnless(PS, "requires PowerShell")
    def test_managed_windows_vm(self):
        command = [PS, "-NoProfile", "-File"]
        launcher = self.patch(command + [SETUP / "windows.ps1"], "app/vphone.ps1", WINDOWS)
        self.run_vm, self.expected = command + [launcher, "-VM"], "0"
        first = self.hold("one")
        self.blocked("one")
        self.release(self.hold("two"))
        self.release(first)
        self.release(self.hold("one"))
        self.env["MOBILE_VPHONE_MANAGED"] = "0"
        self.assertEqual(subprocess.run(self.run_vm + [self.root / "one"], env=self.env,
                                        timeout=8).returncode, 7)


if __name__ == "__main__":
    unittest.main()
