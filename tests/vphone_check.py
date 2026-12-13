"""Verify that CLI and MCP can diagnose a partial VM without a device."""
import json
import os
from pathlib import Path
import subprocess
import tempfile
import unittest

from protocol import Agent, BINARY


class CheckVm(unittest.TestCase):
    def test_explicit_folder_and_missing_files(self):
        with tempfile.TemporaryDirectory() as root:
            vm = Path(root) / "incomplete VM"
            vm.mkdir()
            env = {"MOBILE_RUNNER_HOME": root, "MOBILE_VPHONE_VMS": root,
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
                self.assertEqual(report, value("check_vphone", path=str(vm)))
                self.assertEqual([], value("check_vphone")["phones"])
                self.assertEqual([], value("sessions"))
                self.assertEqual([], list(vm.iterdir()))
            finally:
                owner.close()


if __name__ == "__main__":
    unittest.main()
