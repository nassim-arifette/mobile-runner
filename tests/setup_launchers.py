"""Offline Android and vphone setup tests. Run with python tests/setup_launchers.py."""
import os
from pathlib import Path
import shutil
import subprocess
import sys
import tempfile
import time
import unittest

SETUP = Path(__file__).resolve().parents[1] / "setup"
# The Windows executable inherited through WSL's PATH cannot open the Linux
# fixture paths or inherit this process's temporary MOBILE_RUNNER_HOME.
PS = (shutil.which("powershell.exe") if os.name == "nt" else None) or shutil.which("pwsh")
PS_FILE = [PS, "-NoProfile", "-ExecutionPolicy", "RemoteSigned", "-File"]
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

# Reproduce the package launcher's disk handling without running any emulator.
WINDOWS_DRIVES = WINDOWS.replace("[string]$VM)", "[string]$VM, [switch]$Export)").replace(
    "function Get-Process", r"""
if (Test-PhoneFolder $VM) { throw 'Managed VM was registered' }
if ($Export) { throw 'Unexpected export' }
function Get-Process""").replace("function Start-Process", r"""
$PhoneFiles = 'Disk.img', 'nvram.bin', 'ecid', 'config.plist'
foreach ($f in $PhoneFiles) {
    if (!(Test-Path -LiteralPath "$VM/$f")) { throw "Missing $f" }
}
$VM = (Resolve-Path -LiteralPath $VM).Path.Replace([char]92, [char]47)
$vmQemu = $VM.Replace(',', ',,')
$diskCache = ',cache=unsafe'
$drives = @(
    '-drive', "file=$vmQemu/nvram.bin,if=pflash,format=raw,offset=16384,file.locking=off",
    '-drive', "file=$vmQemu/Disk.img,if=pflash,format=raw,file.locking=off",
    '-drive', "file=$vmQemu/Disk.img,if=none,id=root-pci,format=raw,file.locking=off$diskCache",
    '-drive', "file=$vmQemu/nvram.bin,if=none,id=aux-pci,format=raw,offset=16384,file.locking=off"
)
[IO.File]::WriteAllLines("$VM/args.txt", [string[]]($drives + $env:TEMP))
function Start-Process""")


def linux_qemu(engine, *, machine="vresearch101", accel="tcg",
               graphics="  resolution=<str>\n  process-isolation=<bool>", device="virtio-vsock-uds-pci"):
    qemu = engine / "qemu/build/qemu-system-aarch64"
    qemu.parent.mkdir(parents=True, exist_ok=True)
    # Even an unknown device can return status zero with no properties.
    qemu.write_text(f"""#!/bin/sh
case "$*" in
    '-machine help') echo '{machine} Test machine' ;;
    '-accel help') echo 'Accelerators supported in QEMU binary:'
               echo '{accel}' ;;
    '-device apple-gfx-mmio,help') echo '{graphics}' ;;
    '-device help') echo 'name "{device}", bus PCI' ;;
    *) touch "$MOBILE_RUNNER_HOME/unexpected-qemu"; exit 42 ;;
esac
""")
    qemu.chmod(0o700)
    return qemu


class LauncherTest(unittest.TestCase):
    def setUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        # Hosted Windows may supply an 8.3 TEMP alias (e.g. RUNNER~1).
        # Compare the same absolute paths the managed launcher receives.
        self.root = Path(tmp.name).resolve()
        (self.root / "vphone/.git").mkdir(parents=True)
        self.env = dict(os.environ, MOBILE_RUNNER_HOME=tmp.name, MOBILE_VPHONE_MANAGED="1",
                        MOBILE_VPHONE_HEADLESS="1", READY=str(self.root / "ready"),
                        LOCALAPPDATA=tmp.name)
        self.env.pop("MOBILE_VPHONE_WINDOWS_DIR", None)
        self.env.pop("MOBILE_VPHONE_BASE", None)
        self.env.pop("QEMU", None)
        self.env.pop("ACCEL", None)
        if sys.platform.startswith("linux"):
            # A missing launcher must never turn a fixture into a network request.
            git = self.root / "git"
            git.write_text('#!/bin/sh\ntouch "$MOBILE_RUNNER_HOME/git-called"\nexit 33\n')
            git.chmod(0o700)
            self.env["PATH"] = str(self.root) + os.pathsep + self.env["PATH"]
        for vm in ("one", "two"):
            (self.root / vm).mkdir()
            (self.root / vm / "Disk.img").touch()

    def patch(self, command, path, source):
        launcher = self.root / "vphone" / path
        managed = launcher.with_name("mobile-runner" + launcher.suffix)
        launcher.parent.mkdir(exist_ok=True)
        launcher.write_text("# unknown launcher")
        failed = subprocess.run(command + ["ios"], env=self.env, capture_output=True, timeout=15)
        self.assertNotEqual(failed.returncode, 0)
        self.assertEqual(launcher.read_text(), "# unknown launcher")
        self.assertFalse(managed.exists())
        launcher.write_text(source)
        for attempt in range(2):
            subprocess.run(command + ["ios"], env=self.env, stdout=subprocess.DEVNULL,
                           check=True, timeout=15)
            if attempt == 0:
                first = managed.read_bytes()
        self.assertEqual(launcher.read_text(), source)
        self.assertEqual(managed.read_bytes(), first, "setup must be idempotent")
        return managed

    def hold(self, vm, arm=False):
        ready = Path(self.env["READY"])
        ready.unlink(missing_ok=True)
        proc = subprocess.Popen(self.run_vm + [self.root / vm], env=self.env, stdin=subprocess.PIPE)
        self.addCleanup(self.release, proc)
        if arm:
            time.sleep(.6)
            self.assertIsNone(proc.poll())
            self.assertFalse(ready.exists(), "QEMU started before job assignment")
            (self.root / vm / ".mobile-runner-armed").touch()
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

    def test_android_custom_avd_and_interactive_license(self):
        sdk = self.root / "Android SDK"
        tools = sdk / "cmdline-tools/latest/bin"
        tools.mkdir(parents=True)
        (sdk / "emulator").mkdir()
        avds = self.root / "custom devices"
        env = dict(self.env, ANDROID_HOME=str(sdk), MOBILE_AVD="TestPixel",
                   ANDROID_USER_HOME=str(self.root / "android-user"), ANDROID_AVD_HOME=str(avds),
                   JAVA_HOME=str(self.root / "jdk"), PATH=str(tools) + os.pathsep + os.environ["PATH"])
        if os.name == "nt":
            # Mock the SDK's absolute emulator path without shipping a Windows binary.
            java = self.root / "jdk/bin/java.exe"
            java.parent.mkdir(parents=True)
            java.touch()
            wrapper = self.root / "mock-sdk.ps1"
            wrapper.write_text(r"""
param([string]$Setup, [string]$Runtime)
function Get-TestEmulatorList { if ($args[0] -ne '-list-avds') { throw 'Unexpected command' } }
Set-Alias -Name "$env:ANDROID_HOME\emulator\emulator.exe" -Value Get-TestEmulatorList
& $Setup $Runtime
exit $LASTEXITCODE
""")
            (tools / "sdkmanager.bat").write_text(r"""@echo off
set /p answer=
echo %answer%>>"%MOBILE_RUNNER_HOME%\answers"
""")
            # The profile list these tools know, oldest first, and a create
            # that records the profile it was given.
            (tools / "avdmanager.bat").write_text(r"""@echo off
if "%~1"=="list" (
  echo pixel
  echo pixel_7
  echo pixel_9
  echo pixel_9_pro
  echo Warning: a line on stderr 1>&2
  exit /b 0
)
set "name=%~4"
rem cmd splits the image ID at its semicolons: look for --device.
:scan
if "%~1"=="" goto create
if "%~1"=="--device" set "device=%~2"
shift
goto scan
:create
mkdir "%ANDROID_AVD_HOME%\%name%.avd"
>"%ANDROID_AVD_HOME%\%name%.ini" echo target=android-0
>"%ANDROID_AVD_HOME%\%name%.avd\config.ini" echo hw.device.name=%device%
>>"%ANDROID_AVD_HOME%\%name%.avd\config.ini" echo hw.cpu.ncore=3
>>"%ANDROID_AVD_HOME%\%name%.avd\config.ini" echo vm.heapSize=228M
""")
            command = PS_FILE + [wrapper, SETUP / "windows.ps1"]
        else:
            scripts = {
                tools / "java": "exit 0",
                sdk / "emulator/emulator": "exit 0",
                tools / "sdkmanager": 'read -r answer\necho "$answer" >> "$MOBILE_RUNNER_HOME/answers"',
                tools / "avdmanager": """
                    if [ "$1" = list ]; then
                      printf 'pixel\\npixel_7\\npixel_9\\npixel_9_pro\\n'
                      echo 'Warning: a line on stderr' >&2
                      exit 0
                    fi
                    mkdir -p "$ANDROID_AVD_HOME/$4.avd"
                    echo target=android-0 > "$ANDROID_AVD_HOME/$4.ini"
                    printf 'hw.device.name=%s\\nhw.cpu.ncore=3\\nvm.heapSize=228M\\n' "$8" \\
                      > "$ANDROID_AVD_HOME/$4.avd/config.ini"
                """,
            }
            for path, body in scripts.items():
                path.write_text("#!/bin/sh\nset -eu\n" + body + "\n")
                path.chmod(0o700)
            command = ["bash", SETUP / "linux.sh"]

        # A forced yes, a suppressed prompt or a blanket --licenses pass must all fail.
        subprocess.run(command + ["android"], input="user-choice\n", text=True, env=env,
                       check=True, timeout=15)
        self.assertEqual((self.root / "answers").read_text().splitlines(), ["user-choice"])
        config = avds / "TestPixel.avd/config.ini"
        self.assertIn("showDeviceFrame = no", config.read_text())
        self.assertIn("hw.ramSize = 1024M", config.read_text())
        # The newest Pixel phone the tools know, unless MOBILE_AVD_DEVICE says.
        self.assertIn("hw.device.name=pixel_9", config.read_text().split())
        # Keys from the profile template that setup sets appear once, with its value.
        keys = [line.split("=")[0].strip() for line in config.read_text().splitlines() if "=" in line]
        self.assertEqual(len(keys), len(set(keys)), keys)
        self.assertIn("hw.cpu.ncore = 2", config.read_text().splitlines())
        env.update(MOBILE_AVD="TestPixel17", MOBILE_ANDROID_IMAGE="system-images;android-37.0;google_apis;x86_64",
                   MOBILE_AVD_DEVICE="pixel_7")
        subprocess.run(command + ["android"], input="user-choice\n", text=True, env=env,
                       check=True, timeout=15)
        modern = (avds / "TestPixel17.avd/config.ini").read_text()
        self.assertIn("hw.device.name=pixel_7", modern.split())
        self.assertIn("hw.ramSize = 4096M", modern)
        self.assertIn("disk.dataPartition.size = 6442450944", modern)
        self.assertEqual((avds / "TestPixel17.ini").read_text().strip(), "target=android-37.0")
        for version in ("37.2", "38.0-beta1"):
            name = "TestPixel" + version
            env.update(MOBILE_AVD=name, MOBILE_ANDROID_IMAGE=f"system-images;android-{version};google_apis_ps16k;x86_64")
            subprocess.run(command + ["android"], input="user-choice\n", text=True, env=env,
                           check=True, timeout=15)
            self.assertIn("hw.ramSize = 4096M", (avds / f"{name}.avd/config.ini").read_text())
            self.assertEqual((avds / f"{name}.ini").read_text().strip(), "target=android-" + version)

    @unittest.skipUnless(sys.platform.startswith("linux"), "Linux only")
    def test_linux_prebuilt_and_incompatible_qemu(self):
        engine = self.root / "vphone"
        (engine / ".git").rmdir()
        linux_qemu(self.root / "vphone")
        command = ["bash", SETUP / "linux.sh"]
        managed = self.patch(command, "run-vphone.sh", LINUX)
        original = managed.read_bytes()
        # A failed refresh must keep the last working version, even if the
        # upstream script has changed since we installed it.
        updated = LINUX + "# newer launcher\n"
        (engine / "run-vphone.sh").write_text(updated)
        for options, accel, expected in [
            ({"machine": "virt"}, "tcg", b"./build.sh"),
            ({"accel": "kvm"}, "tcg", b"support tcg"),
            ({"accel": "tcg"}, "kvm", b"support kvm"),
            ({"graphics": ""}, "tcg", b"apple-gfx-mmio"),
            ({"graphics": "  resolution=<str>"}, "tcg", b"process-isolation"),
            ({"graphics": "  process-isolation=<bool>"}, "tcg", b"resolution"),
            ({"device": "vhost-user-vsock-pci"}, "tcg", b"Missing guest control"),
        ]:
            with self.subTest(options=options, accel=accel):
                linux_qemu(self.root / "vphone", **options)
                result = subprocess.run(command + ["ios"], env=dict(self.env, ACCEL=accel),
                                        capture_output=True, timeout=15)
                self.assertNotEqual(result.returncode, 0)
                self.assertIn(expected, result.stderr)
                self.assertEqual(managed.read_bytes(), original)
        linux_qemu(self.root / "vphone", accel="kvm")
        subprocess.run(command + ["ios"], env=dict(self.env, ACCEL="kvm"), capture_output=True,
                       check=True, timeout=15)
        self.assertIn(b"# newer launcher", managed.read_bytes())
        self.assertEqual((engine / "run-vphone.sh").read_text(), updated)
        self.assertFalse((self.root / "git-called").exists())
        self.assertFalse((self.root / "unexpected-qemu").exists())

    @unittest.skipUnless(sys.platform.startswith("linux"), "Linux only")
    def test_linux_use_external_engine_offline(self):
        engine = self.root / "Runner's $(touch unexpected) & $HOME [engine]"
        qemu = linux_qemu(engine)
        source = engine / "run-vphone.sh"
        source.write_text(LINUX.replace("exec cat", r'''
QEMU=${QEMU:-$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)/qemu/build/qemu-system-aarch64}
root=$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)
printf '%s\n' "$QEMU" "$root/qemu/pc-bios"
'''))

        def contents():
            return {p: p.stat().st_mtime_ns for p in (engine, *engine.rglob("*"))}

        before = contents()
        dst = self.root / "vphone"
        managed = dst / "mobile-runner.sh"
        command = ["bash", SETUP / "linux.sh", "ios", "--use", engine.name]
        for attempt in range(2):
            subprocess.run(command, cwd=self.root, env=self.env, check=True, capture_output=True, timeout=15)
            if attempt == 0:
                first = managed.read_bytes()
            self.assertEqual(managed.read_bytes(), first)
        result = subprocess.check_output(["bash", managed, self.root / "one"], env=self.env,
                                         cwd=dst, text=True, timeout=5)
        self.assertEqual(result.splitlines(), [str(qemu), str(engine / "qemu/pc-bios")])
        self.assertEqual(contents(), before)
        self.assertFalse(any(self.root.rglob("unexpected")))
        self.assertFalse((self.root / "unexpected-qemu").exists())

        # Never replace the selected engine with a clone or a broken launcher.
        bad = self.root / "incomplete"
        linux_qemu(bad)
        (bad / "run-vphone.sh").write_text(LINUX + "if bad syntax\n")
        for args in [[], ["--use", bad]]:
            result = subprocess.run(command[:3] + args, cwd=self.root, env=self.env,
                                    capture_output=True, timeout=15)
            self.assertNotEqual(result.returncode, 0)
            self.assertEqual(managed.read_bytes(), first)
            self.assertFalse(list(dst.glob(".launcher.*")))
        self.assertFalse((self.root / "git-called").exists())

    @unittest.skipUnless(sys.platform.startswith("linux"), "Linux only")
    def test_linux_disposable_uses_readonly_firmware_and_requires_overlay(self):
        source = LINUX.replace("exec cat", '''if [ -f "$VM/Disk.qcow2" ]; then
  disk_pflash=(-drive "file=$VM/Disk.img,if=pflash,format=raw,readonly=on,file.locking=off")
  disk_root=(-drive "file=$VM/Disk.qcow2,if=none,id=root-pci,format=qcow2")
else
  echo "unsafe raw fallback"
  exit 4
fi
echo "${disk_pflash[@]}" "${disk_root[@]}" "uds-path=$VSOCK_DIR/$CID.sock"''')
        linux_qemu(self.root / "vphone")
        marker = "# mobile-runner: disposable-linux-v1"
        unsupported = self.patch(["bash", SETUP / "linux.sh"], "run-vphone.sh",
                                 source.replace(",readonly=on", ""))
        self.assertNotIn(marker, unsupported.read_text())
        unsupported.unlink()
        launcher = self.patch(["bash", SETUP / "linux.sh"], "run-vphone.sh", source)
        self.assertIn(marker, launcher.read_text())
        auto = "# mobile-runner: vsock-auto-linux-v1"
        self.assertNotIn(auto, launcher.read_text())
        vm = self.root / "one"
        env = dict(self.env, MOBILE_VPHONE_DISPOSABLE="1", VSOCK_DIR=str(vm), CID="4455")
        missing = subprocess.run(["bash", launcher, vm], env=env, capture_output=True, timeout=5)
        self.assertEqual(missing.returncode, 1)
        self.assertIn(b"no writable overlay", missing.stderr)
        (vm / "Disk.qcow2").touch()
        args = subprocess.check_output(["bash", launcher, vm], env=env, timeout=5)
        self.assertIn(b"if=pflash,format=raw,readonly=on", args)
        self.assertIn(b"Disk.qcow2,if=none,id=root-pci,format=qcow2", args)
        launcher.unlink()
        dual = source + '''
VSOCK=${VSOCK:-vhost}
if [ "$VSOCK" = uds ]; then
  args+=(-device "virtio-vsock-uds-pci,guest-cid=$CID,uds-path=$VSOCK_DIR/$CID.sock")
else
  args+=(-device "vhost-vsock-pci,guest-cid=$CID")
fi
'''
        launcher = self.patch(["bash", SETUP / "linux.sh"], "run-vphone.sh", dual)
        self.assertIn(auto, launcher.read_text())
        for device, expected in [("virtio-vsock-uds-pci", b"private Unix socket"),
                                 ("vhost-vsock-pci", b"kernel vsock")]:
            linux_qemu(self.root / "vphone", device=device)
            check = subprocess.run(["bash", SETUP / "linux.sh", "ios"], env=self.env,
                                   capture_output=True, timeout=15, check=True)
            self.assertIn(expected, check.stdout + check.stderr)
            default = "uds" if device == "virtio-vsock-uds-pci" else "vhost"
            self.assertIn("VSOCK=${VSOCK:-" + default + "}", launcher.read_text())

    @unittest.skipUnless(sys.platform.startswith("linux"), "Linux only")
    def test_linux_raw_and_overlay(self):
        linux_qemu(self.root / "vphone")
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
        command = PS_FILE
        qemu = self.root / "vphone/_work/out/qemu-release/qemu-system-aarch64.exe"
        qemu.parent.mkdir(parents=True)
        qemu.touch()
        launcher = self.patch(command + [SETUP / "windows.ps1"], "app/vphone.ps1", WINDOWS)
        self.assertNotIn("disposable-vphone-v1", launcher.read_text(encoding="utf-8-sig"))
        self.run_vm, self.expected = command + [launcher, "-VM"], "0"
        self.env["MOBILE_VPHONE_BASE"] = str(self.root / "one")
        self.blocked("two")
        del self.env["MOBILE_VPHONE_BASE"]
        first = self.hold("one")
        self.blocked("one")
        self.release(self.hold("two"))
        self.release(first)
        self.release(self.hold("one"))
        self.env["MOBILE_VPHONE_MANAGED"] = "0"
        self.assertEqual(subprocess.run(self.run_vm + [self.root / "one"], env=self.env,
                                        timeout=8).returncode, 7)

    def disposable_fixture(self):
        qemu = self.root / "vphone/_work/out/qemu-release/qemu-system-aarch64.exe"
        qemu.parent.mkdir(parents=True)
        qemu.touch()
        launcher = self.patch(PS_FILE + [SETUP / "windows.ps1"], "app/vphone.ps1", WINDOWS_DRIVES)
        self.assertIn("# mobile-runner: disposable-vphone-v1", launcher.read_text(encoding="utf-8-sig"))
        self.run_vm, self.expected = PS_FILE + [launcher, "-VM"], "0"
        base = self.root / "base, original"
        base.mkdir()
        (base / "Disk.img").write_bytes(b"fixture")
        for directory in [base, self.root / "first, copy", self.root / "second"]:
            directory.mkdir(exist_ok=True)
            for name in ("nvram.bin", "config.plist", "ecid"):
                (directory / name).write_bytes(b"private")
            if directory != base:
                (directory / ".mobile-runner-disposable").write_bytes(b"1")
        self.env["MOBILE_VPHONE_BASE"] = str(base)
        return base

    @unittest.skipUnless(PS, "requires PowerShell")
    def test_windows_disposable_drives_and_leases(self):
        base = self.disposable_fixture()
        first = self.hold("first, copy", arm=True)
        private = self.root / "first, copy"
        disk = (base / "Disk.img").as_posix().replace(",", ",,")
        nvram = (private / "nvram.bin").as_posix().replace(",", ",,")
        args = (private / "args.txt").read_text(encoding="utf-8-sig").splitlines()
        self.assertEqual(args[:-1], [
            "-drive", f"file={nvram},if=pflash,format=raw,offset=16384,file.locking=off",
            "-drive", f"file={disk},if=pflash,format=raw,readonly=on,file.locking=off",
            "-drive", f"file={disk},if=none,id=root-pci,format=raw,snapshot=on",
            "-drive", f"file={nvram},if=none,id=aux-pci,format=raw,offset=16384,file.locking=off",
        ])
        self.assertEqual(Path(args[-1]), private)
        self.assertFalse((private / "Disk.img").exists())
        self.blocked("first, copy")
        (self.root / "second/.mobile-runner-armed").touch()
        second = self.hold("second")
        del self.env["MOBILE_VPHONE_BASE"]
        self.release(first)
        self.blocked(base.name)
        if os.name == "nt":
            with self.assertRaises(PermissionError):
                (base / "Disk.img").open("r+b").close()
        self.release(second)
        self.release(self.hold(base.name))
        normal = (base / "args.txt").read_text(encoding="utf-8-sig")
        self.assertNotIn("snapshot=on", normal)
        self.assertIn(f"file={disk},if=none,id=root-pci,format=raw,file.locking=off,cache=unsafe", normal)
        self.assertEqual((base / "Disk.img").read_bytes(), b"fixture")

    @unittest.skipUnless(PS, "requires PowerShell")
    def test_windows_disposable_bad_inputs(self):
        base = self.disposable_fixture()
        copy = self.root / "second"
        unarmed = subprocess.run(self.run_vm + [copy], env=self.env, stdin=subprocess.DEVNULL,
                                 capture_output=True, timeout=25)
        self.assertNotEqual(unarmed.returncode, 0)
        self.assertIn(b"not armed", unarmed.stderr)
        self.assertFalse((copy / "args.txt").exists())
        (copy / ".mobile-runner-armed").touch()
        self.blocked("one")  # base without marker
        del self.env["MOBILE_VPHONE_BASE"]
        self.blocked(copy.name)
        self.env["MOBILE_VPHONE_BASE"] = str(base)
        for path in (base / "Disk.qcow2", base / ".vphone-copy-started", copy / "Disk.qcow2", copy / "Disk.img"):
            path.touch()
            self.blocked(copy.name)
            path.unlink()
        (copy / ".mobile-runner-disposable").write_bytes(b"0")
        self.blocked(copy.name)
        (copy / ".mobile-runner-disposable").write_bytes(b"1")
        self.env["MOBILE_VPHONE_BASE"] = str(copy)
        self.blocked(copy.name)
        self.env["MOBILE_VPHONE_BASE"] = str(base)
        (copy / "ecid").unlink()
        self.blocked(copy.name)

    @unittest.skipUnless(PS, "requires PowerShell")
    def test_installed_windows_package(self):
        package = self.root / "runner's Windows installation"
        self.env["MOBILE_VPHONE_WINDOWS_DIR"] = str(package)
        (package / "bin").mkdir(parents=True)
        for helper in ("vphone-ctl.ps1", "vphone-devices.ps1", "vphone-transfer-ui.ps1"):
            (package / helper).touch()
        source = WINDOWS.replace("function Get-Process", r"""
$Qemu = Join-Path $PSScriptRoot 'bin\qemu-system-aarch64.exe'
if (!(Test-Path -LiteralPath $Qemu)) { throw 'Package path was lost' }
function Get-Process""")
        launcher = package / "vphone.ps1"
        launcher.write_text(source)
        command = PS_FILE + [SETUP / "windows.ps1", "ios"]
        failed = subprocess.run(command, env=self.env, capture_output=True, timeout=15)
        self.assertNotEqual(failed.returncode, 0)
        self.assertIn(b"qemu-system-aarch64.exe", failed.stderr)
        (package / "bin/qemu-system-aarch64.exe").touch()
        subprocess.run(command, env=self.env, stdout=subprocess.DEVNULL, check=True, timeout=15)
        self.assertEqual(launcher.read_text(), source)
        managed = self.root / "vphone/app/mobile-runner.ps1"
        self.run_vm, self.expected = PS_FILE + [managed, "-VM"], "0"
        self.release(self.hold("one"))


if __name__ == "__main__":
    unittest.main()
