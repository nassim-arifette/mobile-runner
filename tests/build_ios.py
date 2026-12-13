"""Compiler contract tests. Real isim and Xcode builds run in separate CI steps."""
import json
import os
from pathlib import Path
import subprocess
import sys
import tempfile
import unittest


BIN = Path(sys.argv.pop(1)).resolve()


class ProjectTest(unittest.TestCase):
    def setUp(self):
        temp = tempfile.TemporaryDirectory(prefix="runner test ")
        self.addCleanup(temp.cleanup)
        self.root = Path(temp.name)
        self.project = self.root / "Sample's Project.xcodeproj"
        self.project.mkdir()
        self.env = dict(os.environ, MOBILE_RUNNER_HOME=str(self.root / "config"))
        for key in ("MOBILE_ISIM_BIN", "MOBILE_X86SIM_BIN"):
            self.env.pop(key, None)

    def call(self, *args, fail=False):
        result = subprocess.run([BIN, *args], env=self.env, stdout=subprocess.PIPE,
                                stderr=subprocess.PIPE, timeout=30)
        if fail:
            self.assertNotEqual(result.returncode, 0)
            self.assertEqual(result.stdout, b"")
            return result.stderr
        self.assertEqual(result.returncode, 0, result.stderr)
        return result.stdout

    def test_rejects_bad_options_before_launching_tools(self):
        self.assertIn(b"--scheme", self.call("build-ios", "xcode", self.project,
                                            "--scheme", "-list", fail=True))
        self.assertIn(b"build-ios", self.call("build-ios", "wrong", self.project, fail=True))
        if sys.platform != "darwin":
            self.assertIn(b"macOS", self.call("build-ios", "xcode", self.project, fail=True))
            self.assertIn(b"expected a local", self.call("setup", "x86sim", self.root / "missing", fail=True))
            self.assertFalse((self.root / "config/x86sim.json").exists())

    @unittest.skipUnless(sys.platform == "linux", "executable Linux fixtures")
    def test_two_independent_tools_and_failed_build_never_returns_old_product(self):
        for engine in ("isim", "x86sim"):
            fake = self.root / engine
            fake.write_text("""#!/usr/bin/env python3
from pathlib import Path
import os, plistlib, sys
args = sys.argv[1:]
cwd = Path.cwd()
if Path(sys.argv[0]).name == 'isim':
    assert args[:7] == ['build', '-project', str(cwd / "Sample's Project.xcodeproj"), '-scheme',
                        'QA & Dev', '-configuration', 'Debug']
    product = Path(args[args.index('-o') + 1]) / 'Product.app'
    prefix = 'isim build: done: '
else:
    assert args == ['dev', 'build', str(cwd)]
    assert os.environ['XCODE_SCHEME'] == 'QA & Dev'
    product = cwd / 'Product.app'
    prefix = ''
product.mkdir(exist_ok=True, parents=True)
(product / 'Info.plist').write_bytes(plistlib.dumps(
    dict(CFBundleIdentifier='com.example.test', CFBundleExecutable='testapp'), fmt=plistlib.FMT_BINARY))
(product / 'testapp').touch()
print('installing dependencies')
print(prefix + str(product))
sys.exit(int(os.environ.get('FAKE_FAILURE', '0')))
""")
            fake.chmod(0o700)
            self.call("setup", engine, "--use", fake)
            self.call("setup", engine, "--use", self.root / "missing", fail=True)
            settings = json.loads((self.root / f"config/{engine}.json").read_bytes())
            self.assertEqual(settings, {"bin": str(fake), "distro": None})
        for engine, source in [("isim", self.project), ("x86sim", self.root)]:
            args = ["build-ios", engine, source, "--scheme", "QA & Dev"]
            data = json.loads(self.call(*args))
            self.assertEqual(data["engine"], engine)
            self.assertEqual(data["id"], "com.example.test")
            self.assertEqual(Path(data["path"]).name, "Product.app")
            self.env["FAKE_FAILURE"] = "1"
            self.assertIn(b"compiler exited", self.call(*args, fail=True))
            del self.env["FAKE_FAILURE"]


if __name__ == "__main__":
    unittest.main()
