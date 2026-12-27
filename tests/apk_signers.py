"""Compare the fixture APK signers before allocating any Android guests."""
import os
from pathlib import Path
import re
import shutil
import subprocess
import sys


def verifier():
    """Find apksigner without invoking a Windows batch file on APK paths."""
    if sys.platform != "win32" and (tool := shutil.which("apksigner")):
        return [tool]
    sdk = os.getenv("ANDROID_HOME") or os.getenv("ANDROID_SDK_ROOT")
    home = os.getenv("JAVA_HOME")
    local = os.getenv("LOCALAPPDATA")
    if not sdk and local:
        sdk = Path(local) / "Android" / "Sdk"
    if not sdk:
        return None
    name = "java.exe" if sys.platform == "win32" else "java"
    java = shutil.which(name, path=str(Path(home) / "bin")) if home else None
    java = java or shutil.which(name)
    if not java and local:
        java = shutil.which(name, path=str(Path(local) / "mobile-runner" / "jdk" / "bin"))
    if not java:
        return None
    jars = {}
    for jar in (Path(sdk) / "build-tools").glob("*/lib/apksigner.jar"):
        version = jar.parents[1].name
        if re.fullmatch(r"[0-9]+\.[0-9]+\.[0-9]+", version) and jar.is_file():
            jars[tuple(map(int, version.split(".")))] = str(jar)
    if jars:
        return [java, "-Xmx128m", "-jar", jars[max(jars)]]
    return None


def fingerprints(command, apk):
    try:
        result = subprocess.run([*command, "verify", "--print-certs", str(apk.resolve())],
                                stdin=subprocess.DEVNULL, stdout=subprocess.PIPE, stderr=subprocess.DEVNULL,
                                timeout=30, encoding="utf-8", errors="replace")
    except (OSError, subprocess.TimeoutExpired):
        raise RuntimeError("Could not verify counter APK with apksigner") from None
    signers = {}
    for line in result.stdout.splitlines():
        line = line.strip()
        if line.startswith("Signer #") and " certificate SHA-256 digest" in line:
            match = re.fullmatch(r"Signer #([1-9][0-9]*) certificate SHA-256 digest:\s*([0-9a-fA-F]{64})", line)
            if not match or match[1] in signers:
                raise RuntimeError("Could not verify counter APK signing certificate")
            signers[match[1]] = match[2].lower()
    expected = {str(n + 1) for n in range(len(signers))}
    if result.returncode or not signers or signers.keys() != expected:
        raise RuntimeError("Could not verify counter APK signing certificate")
    return sorted(signers.values())


def compare(original, variant):
    command = verifier()
    if not command:
        print("No apksigner found. Android will check the variant signature during installation.", file=sys.stderr)
        return
    if fingerprints(command, original) != fingerprints(command, variant):
        raise RuntimeError("Different APK signing certificates. Use two counter builds signed by the same key.")
