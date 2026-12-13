"""Exercise first-run Android SDK selection offline with fake command-line tools."""
import os
from pathlib import Path
import subprocess
import tempfile
import unittest

SETUP = Path(__file__).resolve().parents[1] / "setup"
WINDOWS = os.name == "nt"


def script(path, body):
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_text("#!/bin/sh\nset -eu\n" + body + "\n")
    path.chmod(0o700)


class FirstRun(unittest.TestCase):
    def setUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.home = Path(tmp.name)
        self.sdk = self.home / "Android SDK"
        self.record = self.home / "used"
        self.env = dict(os.environ, HOME=tmp.name, LOCALAPPDATA=tmp.name, MOBILE_RUNNER_HOME=tmp.name,
                        ANDROID_SDK_ROOT=str(self.sdk), JAVA_HOME=str(self.home / "fake JDK"),
                        MOBILE_AVD="TestPixel", USED=str(self.record))
        self.env.pop("ANDROID_HOME", None)
        if WINDOWS:
            java = self.home / "fake JDK/bin/java.exe"
            java.parent.mkdir(parents=True)
            java.touch()
            wrapper = self.home / "mock.ps1"
            wrapper.write_text(r"""
param([string]$Setup)
function Get-TestEmulatorList { 'TestPixel' }
Set-Alias -Name "$env:ANDROID_SDK_ROOT\emulator\emulator.exe" -Value Get-TestEmulatorList
function Stop-TestDownload {
    [IO.File]::WriteAllText($env:USED, ($args -join ' '))
    throw 'offline'
}
Set-Alias -Name 'curl.exe' -Value Stop-TestDownload
& $Setup android
""")
            self.command = ["powershell.exe", "-NoProfile", "-ExecutionPolicy", "RemoteSigned",
                            "-File", wrapper, SETUP / "windows.ps1"]
        else:
            self.env["PATH"] = str(self.home) + os.pathsep + os.environ["PATH"]
            script(self.home / "java", "exit 0")
            script(self.home / "curl", 'echo "$*" > "$USED"; echo offline >&2; exit 1')
            script(self.sdk / "emulator/emulator", "echo TestPixel")
            # Use LF even when exercising a Windows checkout through WSL.
            setup = self.home / "setup.sh"
            setup.write_text((SETUP / "linux.sh").read_text())
            self.command = ["bash", setup, "android"]

    def tools(self, folder, version):
        tools = self.sdk / "cmdline-tools" / folder / "bin"
        tools.mkdir(parents=True)
        (tools.parent / "source.properties").write_text(f"Pkg.Revision={version}.0\n")
        if WINDOWS:
            (tools / "sdkmanager.bat").write_text(f'@echo {folder}>"%USED%"\n')
            (tools / "avdmanager.bat").write_text("@exit /b 9\n")
        else:
            script(tools / "sdkmanager", f'echo {folder} > "$USED"')
            script(tools / "avdmanager", "exit 9")

    def invoke(self, expected):
        self.record.unlink(missing_ok=True)
        result = subprocess.run(self.command, env=self.env, stdin=subprocess.DEVNULL,
                                capture_output=True, timeout=15)
        if expected is None:
            self.assertNotEqual(result.returncode, 0)
            self.assertIn(b"Incomplete SDK", result.stderr)
            self.assertNotIn(b"offline", result.stderr)
        else:
            self.assertEqual(result.returncode, 0, result.stderr)
            self.assertEqual(self.record.read_text().strip(), expected)

    def test_select_tools(self):
        self.tools("22.0", 22)
        self.invoke("22.0")
        self.tools("latest", 12)
        self.invoke("22.0")
        (self.sdk / "cmdline-tools/latest/source.properties").write_text("Pkg.Revision=23.0\n")
        self.invoke("latest")

    def test_preserve_incomplete_installation(self):
        marker = self.sdk / "cmdline-tools/latest/file"
        marker.parent.mkdir(parents=True)
        marker.write_text("keep")
        self.invoke(None)
        self.assertEqual(marker.read_text(), "keep")

    def test_bootstrap_platform(self):
        platforms = [("Windows", "x86_64", "win")] if WINDOWS else [
            ("Linux", "x86_64", "linux"), ("Darwin", "arm64", "mac_arm64"),
            ("Darwin", "x86_64", "mac_x86_64")]
        for system, arch, package in platforms:
            if not WINDOWS:
                script(self.home / "uname", f'if [ "$1" = -s ]; then echo {system}; else echo {arch}; fi')
            result = subprocess.run(self.command, env=self.env, stdin=subprocess.DEVNULL,
                                    capture_output=True, timeout=15)
            self.assertNotEqual(result.returncode, 0)
            self.assertIn(b"offline", result.stderr)
            self.assertIn(f"commandlinetools-{package}-15859902_latest.zip", self.record.read_text())
            self.assertFalse((self.sdk / "cmdline-tools/latest").exists())

    @unittest.skipIf(WINDOWS, "Bash SDK selection")
    def test_explicit_sdk_beats_mac_default(self):
        script(self.home / "uname", 'if [ "$1" = -s ]; then echo Darwin; else echo arm64; fi')
        (self.home / "Library/Android/sdk").mkdir(parents=True)
        self.tools("latest", 22)
        self.invoke("latest")


if __name__ == "__main__":
    unittest.main()
