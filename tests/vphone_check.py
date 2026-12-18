"""Verify that CLI and MCP can diagnose a partial VM without a device."""
import json
import os
from pathlib import Path
import subprocess
import sys
import tempfile
import unittest

from protocol import Agent, BINARY


class CheckVm(unittest.TestCase):
    def assert_shared_memory(self, report):
        row = next((c for c in report["checks"] if c["name"] == "Shared memory"), {})
        if row and sys.platform == "linux" and os.sysconf("SC_PAGE_SIZE") > 0:
            self.assertIn("available_bytes", row)
            self.assertIn("required_bytes", row)
        free, need = row.get("available_bytes"), row.get("required_bytes")
        expected = None if free is None or need is None else free >= need
        self.assertIs(report["shared_memory_sufficient"], expected)

    @unittest.skipUnless(sys.platform == "linux", "vphone-linux engine registration")
    def test_external_engine_discovery_does_not_execute_qemu(self):
        from setup_launchers import LINUX, linux_qemu
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        root = Path(tmp.name)
        engine = root / "External engine"
        qemu = linux_qemu(engine)
        (engine / "run-vphone.sh").write_text(LINUX)
        phone = engine / "vms" / "External phone"
        phone.mkdir(parents=True)
        (phone / "Disk.img").touch()
        env = dict(os.environ, HOME=tmp.name, MOBILE_RUNNER_HOME=str(root / "runner"),
                   VSETUP_DEVICES=str(root / "empty"))
        for key in ("MOBILE_VPHONE_LAUNCHER", "MOBILE_VPHONE_VMS", "ACCEL", "QEMU"):
            env.pop(key, None)
        subprocess.run([BINARY, "setup", "ios", "--use", engine], env=env, check=True,
                       capture_output=True, timeout=15)
        marker = root / "called"
        qemu.write_text('#!/bin/sh\ntouch "$HOME/called"\nexit 1\n')

        def check():
            result = subprocess.check_output([BINARY, "check-vphone"], env=env, timeout=15)
            report = json.loads(result)
            self.assertEqual([item["name"] for item in report["phones"]], ["External phone"])
            self.assertFalse(report["ready"])  # Only an empty file, never a bootable image.
            self.assert_shared_memory(report)
            return next(c for c in report["checks"] if c["name"] == "vphone-linux")

        self.assertEqual(check()["level"], "ok")
        self.assertFalse(marker.exists())
        qemu.unlink()
        self.assertEqual(check()["level"], "fail")

    @unittest.skipUnless(sys.platform == "linux", "vphone-linux library")
    def test_upstream_device_library_and_additional_search_paths(self):
        with tempfile.TemporaryDirectory() as home:
            root = Path(home)
            default = root / "vphone-setup-work/devices"
            custom = root / "devices for tests"
            extra = root / "separate"
            for base, name in [(default, "default"), (custom, "custom"), (extra, "extra")]:
                folder = base / name
                folder.mkdir(parents=True)
                (folder / "Disk.img").touch()
            env = dict(os.environ, HOME=home, MOBILE_RUNNER_HOME=str(root / "runner"),
                       MOBILE_VPHONE_VMS=str(extra))
            env.pop("VSETUP_DEVICES", None)
            def names():
                data = subprocess.check_output([BINARY, "check-vphone"], env=env, timeout=15)
                return sorted(p["name"] for p in json.loads(data)["phones"])
            self.assertEqual(names(), ["default", "extra"])
            env["VSETUP_DEVICES"] = ""
            self.assertEqual(names(), ["default", "extra"])
            env["VSETUP_DEVICES"] = str(custom)
            self.assertEqual(names(), ["custom", "extra"])
            env["VSETUP_DEVICES"] = str(extra)
            self.assertEqual(names(), ["extra"])

    def test_explicit_folder_and_missing_files(self):
        with tempfile.TemporaryDirectory() as root:
            vm = Path(root) / "incomplete VM"
            vm.mkdir()
            # Discovery also reads the upstream Windows registry and the
            # current user's Linux library. Never inventory a developer's VMs.
            env = {"MOBILE_RUNNER_HOME": root, "MOBILE_VPHONE_VMS": root,
                   "HOME": root, "USERPROFILE": root, "VSETUP_DEVICES": root,
                   "APPDATA": root, "LOCALAPPDATA": root,
                   "MOBILE_VPHONE_LAUNCHER": str(vm / "missing")}
            data = subprocess.check_output([BINARY, "check-vphone", str(vm)],
                                           env={**os.environ, **env}, timeout=15)
            report = json.loads(data)
            self.assertFalse(report["ready"])
            self.assertEqual(report["scope"], "files_only")
            self.assertIn("Disk.img", report["phones"][0]["detail"])
            owner = Agent("--studio", env)
            try:
                tools = owner.request("tools/list", {})["tools"]
                for name in ["check_vphone", "inspect_x86sim"]:
                    tool = next(t for t in tools if t["name"] == name)
                    self.assertNotIn("target", tool["inputSchema"]["properties"])
                def value(name, **args):
                    return json.loads(owner.tool(name, **args)["content"][0]["text"])
                other = value("check_vphone", path=str(vm))
                # The two hosts sample available shared memory at different
                # times. Validate their structure without assuming a fixed load.
                for result in (report, other):
                    self.assert_shared_memory(result)
                    result.pop("shared_memory_sufficient")
                    for row in result["checks"]:
                        if row["name"] == "Shared memory":
                            for key in ("available_bytes", "level", "detail", "fix"):
                                row.pop(key, None)
                self.assertEqual(report, other)
                self.assertEqual([], value("check_vphone")["phones"])
                self.assertEqual([], value("sessions"))
                self.assertEqual([], list(vm.iterdir()))
            finally:
                owner.close()

            launcher = Path(root) / "custom-launcher"
            launcher.write_text("# custom launcher")
            env["MOBILE_VPHONE_LAUNCHER"] = str(launcher)
            data = subprocess.check_output([BINARY, "check-vphone", str(vm)],
                                           env={**os.environ, **env}, timeout=15)
            self.assertIsNone(json.loads(data)["shared_memory_sufficient"])


if __name__ == "__main__":
    unittest.main()
