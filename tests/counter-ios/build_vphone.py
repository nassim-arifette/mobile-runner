"""Build the UIKit fixture with Apple's iPhoneOS SDK, or verify its IPA offline."""

import argparse
import hashlib
import plistlib
from pathlib import Path
import struct
import subprocess
import tempfile
import zipfile


SOURCE = Path(__file__).resolve().parent
PREFIX = "Payload/counter.app/"
BUNDLE = "org.example.mobilercounter"


def check(condition, message):
    if not condition:
        raise ValueError(message)


def verify_macho(binary):
    # A simulator binary on Apple Silicon also reports arm64. Require iOS (2)
    # in LC_BUILD_VERSION, not iOS Simulator (7). This fixture is thin.
    magic, cpu, _, kind, count, size, _, _ = struct.unpack_from("<8I", binary)
    check((magic, cpu, kind) == (0xFEEDFACF, 0x0100000C, 2), "expected an arm64 executable")
    offset, end = 32, 32 + size
    check(end <= len(binary) and count <= size // 8, "truncated load commands")
    platforms = []
    for _ in range(count):
        check(offset + 8 <= end, "missing load command")
        command, length = struct.unpack_from("<II", binary, offset)
        check(length >= 8 and offset + length <= end, "invalid load command")
        if command == 0x32:
            check(length >= 24, "truncated LC_BUILD_VERSION")
            platforms.append(struct.unpack_from("<I", binary, offset + 8)[0])
        offset += length
    check(offset == end and platforms == [2], "expected iPhoneOS platform")


def verify(path):
    with zipfile.ZipFile(path) as archive:
        check(archive.namelist() == [PREFIX + "Info.plist", PREFIX + "counter"],
              "unexpected entries in the counter fixture")
        info = plistlib.loads(archive.read(PREFIX + "Info.plist"))
        check(info["CFBundleIdentifier"] == BUNDLE and info["CFBundleExecutable"] == "counter"
              and info["CFBundleSupportedPlatforms"] == ["iPhoneOS"]
              and info["MinimumOSVersion"] == "17.0", "wrong counter metadata")
        check(archive.getinfo(PREFIX + "counter").external_attr >> 16 == 0o100755,
              "missing executable mode")
        verify_macho(archive.read(PREFIX + "counter"))
    print(hashlib.sha256(path.read_bytes()).hexdigest(), path.name)


def build(output):
    info = plistlib.loads((SOURCE / "Info.plist").read_bytes())
    info["CFBundleSupportedPlatforms"] = ["iPhoneOS"]
    minimum = info["MinimumOSVersion"]
    tools = ["xcrun", "--sdk", "iphoneos"]
    sdk = subprocess.check_output(tools + ["--show-sdk-path"], text=True).strip()
    output.parent.mkdir(exist_ok=True, parents=True)
    with tempfile.TemporaryDirectory(dir=output.parent) as tmp:
        binary = Path(tmp) / "counter"
        subprocess.run(tools + ["clang", "-target", f"arm64-apple-ios{minimum}",
                                "-isysroot", sdk, "-Os", "-fobjc-arc", "-fmodules",
                                "-framework", "UIKit", "-framework", "Foundation",
                                str(SOURCE / "main.m"), "-o", str(binary)], check=True)
        subprocess.run(["xcrun", "vtool", "-show-build", str(binary)], check=True)
        staged = Path(tmp) / output.name
        with zipfile.ZipFile(staged, "w") as archive:
            for name, mode, data in [("Info.plist", 0o644, plistlib.dumps(info)),
                                     ("counter", 0o755, binary.read_bytes())]:
                entry = zipfile.ZipInfo(PREFIX + name)
                entry.create_system = 3
                entry.external_attr = (0o100000 | mode) << 16
                archive.writestr(entry, data, compress_type=zipfile.ZIP_DEFLATED)
        verify(staged)
        staged.replace(output)


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--verify", type=Path, help="check the counter IPA without Xcode")
    args = parser.parse_args()
    if args.verify:
        verify(args.verify)
    else:
        build(SOURCE.parents[1] / "artifacts" / "counter.ipa")
