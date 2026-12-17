"""Exercise the clone preflight and audit with a fake offline inventory."""
import json
import unittest
from pathlib import Path
from tempfile import TemporaryDirectory
from unittest.mock import patch

import x86sim_clone as profiles


class CloneTest(unittest.TestCase):
    def setUp(self):
        tmp = TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.root = Path(tmp.name).resolve()
        self.path = self.root / "var" / "device-a64-mr-base"
        self.path.mkdir(parents=True)
        (self.path / "sim.env").write_text("SIMULATOR_UDID=first\n")
        self.name = "Test phone 📱"
        self.phone = dict(name=self.name, path=str(self.path), state="off", installed=True)

    def run_clone(self, names):
        inventory = json.dumps(dict(phones=[self.phone]))
        with patch.object(profiles.subprocess, "check_output", side_effect=[inventory, b"2048"]):
            profiles.clone("x86sim", self.root, self.name, names)

    def test_refuse_unsafe_names_and_collisions_before_copy(self):
        with patch.object(profiles, "require_reflink") as probe:
            for names in [["../bad"], ["mr-a", "mr-a"], ["--arg"], ["mr-a", "mr-base"],
                          ["mr-" + "a" * 22], ["booted"]]:
                with self.subTest(names=names), self.assertRaises((ValueError, FileExistsError)):
                    self.run_clone(names)
            probe.assert_not_called()

    def test_refuse_active_template(self):
        self.phone["state"] = "running"
        with self.assertRaises(ValueError):
            self.run_clone(["mr-clone"])

    def test_refuse_linked_template_data(self):
        original = Path.is_symlink
        with patch.object(Path, "is_symlink", lambda p: p == self.path / "data" or original(p)):
            with self.assertRaisesRegex(ValueError, "Unexpected link"):
                self.run_clone(["mr-clone"])

    def test_reflink_unavailable_stops_before_clone(self):
        with patch.object(profiles, "require_reflink", side_effect=OSError), \
                patch.object(profiles.subprocess, "run") as run, self.assertRaises(OSError):
            self.run_clone(["mr-clone"])
        run.assert_not_called()

    def simulate(self, new_id):
        dest = self.path.with_name("device-a64-mr-clone")

        def invoke(cmd, **kwargs):
            self.assertTrue(kwargs["check"])
            if cmd[2] == "devctl":
                self.assertEqual(kwargs["env"]["X86SIM_DEVICE"], str(self.path))
                dest.mkdir()
                (dest / "sim.env").write_text(f"SIMULATOR_UDID={new_id}\n")
            else:
                self.assertEqual(cmd, ["x86sim", "ctl", "device", "repath", dest, self.path])

        with patch.object(profiles, "require_reflink"), \
                patch.object(profiles, "used_bytes", side_effect=[1000, 1100]), \
                patch.object(profiles.subprocess, "run", side_effect=invoke) as run, \
                patch("builtins.print") as output:
            self.run_clone(["mr-clone"])
        self.assertEqual(run.call_count, 2)
        return json.loads(output.call_args.args[0])

    def test_distinguish_filesystem_growth_from_du(self):
        row = self.simulate("second")
        self.assertEqual((row["filesystem_delta_bytes"], row["du_bytes"]), (100, 2048))

    def test_reject_duplicate_device_id(self):
        with self.assertRaisesRegex(RuntimeError, "Duplicate"):
            self.simulate("first")
