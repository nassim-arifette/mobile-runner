"""Embedded build helper. Only invoked for an explicit CLI build."""
import hashlib
import json
import os
from pathlib import Path
import plistlib
import re
import subprocess
import sys


def compile_app(engine, binary, project, scheme, cache):
    env = os.environ.copy()
    if engine == "x86sim":
        if scheme:
            env["XCODE_SCHEME"] = scheme
        command = [binary, "dev", "build", str(project)]
        cwd = project
    else:
        cwd = project.parent
        scheme = scheme or project.stem
        if scheme.startswith("-") or not scheme.strip():
            raise ValueError("specify --scheme NAME")
        # Never mix incremental products from different SDKs or projects.
        key = hashlib.sha256(os.fsencode(project) + b"\0" + scheme.encode()).hexdigest()[:24]
        out = cache / engine / key
        out.mkdir(parents=True, exist_ok=True)
        flag = "-workspace" if project.suffix == ".xcworkspace" else "-project"
        common = [flag, str(project), "-scheme", scheme, "-configuration", "Debug"]
        if engine == "isim":
            # Optional user-local LLVM installation on WSL. No system changes.
            llvm = Path.home() / ".local/opt/isim-llvm21/usr"
            tools = llvm / "lib/llvm-21/bin"
            if (tools / "clang").is_file():
                env["PATH"] = str(tools) + os.pathsep + os.environ.get("PATH", os.defpath)
                libs = str(llvm / "lib/x86_64-linux-gnu")
                env["LD_LIBRARY_PATH"] = os.pathsep.join(filter(None, (libs, env.get("LD_LIBRARY_PATH"))))
            command = [binary, "build", *common, "-o", str(out)]
        else:
            command = [binary, *common, "-sdk", "iphonesimulator", "-destination",
                       "generic/platform=iOS Simulator", "-derivedDataPath", str(out), "build"]
    # Forward progress separately. Never interpret a login prompt or a stale
    # .app left on disk as a successful build after a non-zero compiler exit.
    last = ""
    with subprocess.Popen(command, cwd=cwd, env=env, stdout=subprocess.PIPE,
                          stdin=subprocess.DEVNULL, encoding="utf-8", errors="replace") as job:
        for line in job.stdout:
            sys.stderr.write(line)
            if line.strip():
                last = line.rstrip("\r\n")
        if job.wait():
            raise ValueError(f"{engine} compiler exited with {job.returncode}")
    if engine == "xcode":
        products = out / "Build/Products/Debug-iphonesimulator"
        apps = list(products.glob("*.app"))
        if len(apps) != 1:
            raise ValueError(f"expected one simulator app in {products}, found {len(apps)}")
        return apps[0]
    if engine == "isim":
        prefix = "isim build: done: "
        if not last.startswith(prefix):
            raise ValueError("missing final isim build product")
        last = last[len(prefix):]
    return cwd / last


def describe(app, host):
    app = app.resolve()
    if app.suffix != ".app" or not app.is_dir():
        raise ValueError(f"compiler did not return an .app directory: {app}")
    with (app / "Info.plist").open("rb") as stream:
        info = plistlib.load(stream)
    bundle = info.get("CFBundleIdentifier")
    exe = info.get("CFBundleExecutable")
    if not isinstance(bundle, str) or not re.fullmatch(r"[a-zA-Z0-9-]+(?:\.[a-zA-Z0-9-]+)*", bundle):
        raise ValueError("invalid bundle identifier in build product")
    if not isinstance(exe, str) or Path(exe).name != exe or not (app / exe).is_file():
        raise ValueError("missing bundle executable")
    path = str(app)
    if host == "wsl":
        path = subprocess.check_output(["wslpath", "-w", "--", path], encoding="utf-8").rstrip("\r\n")
        if not re.match(r"^[A-Za-z]:\\", path):
            raise ValueError("build on a mounted Windows drive to use the result in Studio")
    return {"path": path, "id": bundle}


if __name__ == "__main__":
    engine, binary, project, scheme, cache, host = sys.argv[1:]
    try:
        product = compile_app(engine, binary, Path(project), scheme, Path(cache))
        print(json.dumps(describe(product, host)))
    except (OSError, ValueError, plistlib.InvalidFileException, subprocess.CalledProcessError) as exc:
        sys.exit(f"iOS build: {exc}")
