"""Exercise a real, local Xcode iPhone Simulator via stdio MCP on macOS.

Run python3 tests/ios_simulator.py target/release/mobile-runner on a test
machine with Appium, XCUITest and a stopped iPhone. The default Settings
title assumes an English runtime. Override IOS_SETTINGS_TITLE if needed.
Pass the test counter.app as a second argument to install and test it
instead. Use a disposable simulator for the latter. Add --pair-android
artifacts/counter.apk to run the same example on the MobileRunner AVD
and iPhone together. The two PNGs go to artifacts/pair by default.
"""
import argparse
import base64
from concurrent.futures import ThreadPoolExecutor
import json
import os
from pathlib import Path
import signal
import shutil
import struct
import subprocess
import sys
import tempfile
import time


def choose_phone(binary, env):
    doctor = json.loads(subprocess.check_output([binary, "doctor"], env=env, timeout=45))
    if doctor.get("ios_simulator_error"):
        raise RuntimeError(doctor["ios_simulator_error"])
    phones = [s for s in doctor["ios_simulators"]
              if s["state"] == "Shutdown" and s["device"].startswith("iPhone")]
    if not phones:
        raise RuntimeError("No stopped iPhone found. Check xcrun simctl list devices available")
    sdk = subprocess.check_output(
        ["xcrun", "--sdk", "iphonesimulator", "--show-sdk-version"], text=True, timeout=30).strip()
    return max(phones, key=lambda s: (s["version"] == sdk, tuple(map(int, s["version"].split("."))),
                                      s["device"].startswith("iPhone SE")))


def android_template():
    """Use the same compact launch settings when saving and restoring the test AVD."""
    seed = Path(__file__).with_name("android-pair-template.json")
    first = json.loads(seed.read_bytes())[0]
    if first["name"] != "start_android" or first["arguments"]["read_only"] is not False:
        raise ValueError("The Android template must start a writable test AVD")
    return first["arguments"]


def counter_steps(app, apk, udid, ios_first=False, prepared=False):
    scenario = Path(__file__).resolve().parents[1] / "examples/pair-counter.json"
    steps = [(s["name"], s["arguments"]) for s in json.loads(scenario.read_text())]
    matrix = steps[1][1]
    paths = {"ios": app, "android": apk}
    for step in matrix["steps"]:
        if step["name"] == "install" and (apk or "ios" in step["only"]):
            step["arguments"]["path"] = str(paths[step["only"][0]])
    if apk:
        # Both sessions share this host and run the matrix concurrently.
        if ios_first or prepared:
            ios = [("start_ios", {"target": "ios", "udid": udid})]
            android = [("start_android", {"target": "android", "avd": steps[0][1]["avd"],
                                          "read_only": True})]
            if prepared:
                template = android_template()
                if template["avd"] != steps[0][1]["avd"]:
                    raise ValueError("The pair and its prepared Android template must name the same AVD")
                android[0][1]["options"] = template["options"]
                # The template already contains the APK. Launch once per
                # session, including when Quick Boot falls back to a cold boot.
                launch, = (s["arguments"] for s in matrix["steps"] if s["name"] == "launch")
                ios.append(("install", {"target": "ios", "path": str(app)}))
                ios.append(("launch", {"target": "ios", **launch}))
                android.append(("launch", {"target": "android", **launch}))
                matrix["steps"] = [s for s in matrix["steps"] if s["name"] not in ("install", "launch")]
                for step in matrix["steps"]:
                    if step["name"] == "wait_for":
                        step["arguments"]["timeout_ms"] = 120000
            if ios_first:
                return ios + android + steps[1:]
            # Check the reader before parking Android for XCTest. The
            # matrix checks Count 0 on both targets after Android resumes.
            initial = next(s["arguments"] for s in matrix["steps"] if s["name"] == "wait_for")
            android.append(("wait_for", {"target": "android", **initial}))
            android.append(("pause_device", {"target": "android"}))
            resume = ("resume_device", {"target": "android"})
            return android + ios + [resume] + steps[1:]
        # Keep first-boot migrations off Android's startup critical path.
        steps[0][1].update(ios={"udid": udid}, stagger_boot=True)
        return steps
    matrix["targets"] = ["main"]
    matrix["steps"] = [s for s in matrix["steps"] if "ios" in s.pop("only", ["ios"])]
    return [("start_ios", {"udid": udid}), ("run_matrix", matrix),
            ("wait_for", {"label": "Count 1"})]


# XCTest words a cold Accessibility service that answers too late in two ways.
AX_TIMEOUTS = ("Timed out while loading Accessibility", "Timed out waiting for AX loaded notification")


class WdaLaunchFailed(RuntimeError):
    """Xcode reported a failed WebDriverAgent launch on the first MCP call."""


def exchange(proc, steps):
    replies = {}
    for i, (name, args) in enumerate(steps):
        frame = {"jsonrpc": "2.0", "id": i, "method": "tools/call",
                 "params": {"name": name, "arguments": args}}
        proc.stdin.write(json.dumps(frame).encode() + b"\n")
        proc.stdin.flush()
        line = proc.stdout.readline()
        if not line:
            raise RuntimeError(f"MCP closed stdout during {name}")
        reply = json.loads(line)
        if reply.get("id") != i:
            raise RuntimeError(f"Unexpected MCP reply during {name}: {reply.get('id')}")
        if "error" in reply or reply["result"].get("isError"):
            message = f"{name} failed: {str(reply)[:2000]}"
            if (i == 0 and name == "start_ios" and args.get("udid")
                    and "error" not in reply and reply["result"].get("isError")
                    and "Unable to launch WebDriverAgent" in message
                    and "xcodebuild failed with code 65." in message):
                raise WdaLaunchFailed(message)
            raise RuntimeError(message)
        item = reply["result"]["content"][0]
        result = item if name == "screenshot" else json.loads(item["text"])
        if name in ("start_pair", "run_matrix", "stop") and not result["ok"]:
            raise RuntimeError(f"{name} failed: {str(result)[:2000]}")
        replies[i] = result
    proc.stdin.close()
    if proc.wait():
        raise RuntimeError(f"MCP exited with {proc.returncode}")
    return replies


def run_mcp(binary, env, steps, *, timeout=None):
    # Keep one deadline across all blocking reads (including large screenshots)
    # and writes. Only send the next call after validating the preceding reply.
    if timeout is None:
        timeout = 1800 if any(name in ("start_pair", "start_android") for name, _ in steps) else 1170
    with subprocess.Popen([binary, "mcp"], env=env, stdin=subprocess.PIPE, stdout=subprocess.PIPE,
                          start_new_session=True) as proc, ThreadPoolExecutor(1) as pool:
        task = pool.submit(exchange, proc, steps)
        try:
            return task.result(timeout=timeout)
        except BaseException:
            if task.done():
                # On a rejected call, let the runner release its owned sessions.
                proc.stdin.close()
                try:
                    proc.wait(timeout=10)
                except subprocess.TimeoutExpired:
                    pass
            if proc.poll() is None:
                if os.name == "posix":
                    os.killpg(proc.pid, signal.SIGTERM)
                else:
                    proc.terminate()
                try:
                    proc.wait(timeout=10)
                except subprocess.TimeoutExpired:
                    if os.name == "posix":
                        os.killpg(proc.pid, signal.SIGKILL)
                    else:
                        proc.kill()
            raise


def run_checked_pair(binary, env, steps):
    """Allow one fresh XCTest handshake on the dedicated Intel CI pair."""
    deadline = time.monotonic() + 1800
    try:
        return run_mcp(binary, env, steps, timeout=1800)
    except WdaLaunchFailed:
        # The first command failed before there was a WDA session. run_mcp
        # has already reaped its worker. No install or input was sent.
        log = env.get("MOBILE_APPIUM_LOG")
        if env.get("IOS_TEST_RETRY_AX") != "1" or not log:
            raise
        path = Path(log)
        if not path.is_file():
            raise
        text = path.read_text(errors="replace")
        if not any("failed to initialize for ui testing" in line.lower()
                   and any(timeout in line for timeout in AX_TIMEOUTS) for line in text.splitlines()):
            raise
        remaining = deadline - time.monotonic()
        if remaining <= 0:
            raise
        print("XCTest timed out loading Accessibility. Retrying the first WDA launch once.", flush=True)
        return run_mcp(binary, env, steps, timeout=remaining)


def verify_screen(page, image, engine, title, role):
    assert page["engine"] == engine and page["tag"] and page["elements"], page
    assert any(e.get("role") == role and title in (e.get("id"), e.get("label"))
               for e in page["elements"]), f"Expected {title}: {page['elements'][:3]}"
    assert image["mimeType"] == "image/png"
    png = base64.b64decode(image["data"], validate=True)
    assert png.startswith(b"\x89PNG\r\n\x1a\n\x00\x00\x00\rIHDR") and png.endswith(b"IEND\xaeB\x60\x82")
    width, height = struct.unpack_from(">II", png, 16)
    assert any(e.get("action") and 0 <= e.get("x", -1) < width and 0 <= e.get("y", -1) < height
               for e in page["elements"]), "No visible controls inside the screenshot"
    print(f"{engine} {title} verified with {len(page['elements'])} visible elements, "
          f"{width} x {height} PNG. Session closed.")
    return png


def exercise(binary, env, udid, app, apk=None, device=None):
    title = "Count 1" if app else env.get("IOS_SETTINGS_TITLE", "Settings")
    ios_first = env.get("IOS_TEST_FIRST") == "1"
    prepared = env.get("IOS_TEST_ANDROID_PREINSTALLED") == "1"
    steps = counter_steps(app, apk, udid, ios_first, prepared) if app else [
        ("start_ios", {"udid": udid}),
        ("launch", {"id": "com.apple.Preferences"}),
        ("wait_for", {"label": title, "timeout_ms": 20000}),
    ]
    if not apk:
        steps.extend([("snapshot", {"limit": 120}), ("screenshot", {}), ("stop", {})])
    # The preboot phase has already selected this exact, available simulator.
    # Avoid a redundant simctl list during post-boot service initialization.
    if device and env.get("IOS_TEST_PREBOOT") == "1" and (appium := shutil.which("appium")):
        env["MOBILE_APPIUM_BIN"] = appium
        for name, args in steps:
            if name == "start_ios" and args.get("udid") == udid:
                args["device"] = device
    # One MCP worker keeps the final, fleet-wide sessions request after both stops.
    steps.append(("sessions", {}))
    if apk and ios_first and prepared:
        replies = run_checked_pair(binary, env, steps)
    else:
        replies = run_mcp(binary, env, steps)
    assert replies[len(steps) - 1] == [], "MCP stop left a session active"
    if apk:
        if ios_first or prepared:
            sessions = {args["target"]: replies[i] for i, (name, args) in enumerate(steps)
                        if name in ("start_android", "start_ios")}
        else:
            sessions = {r["target"]: r["session"] for r in replies[0]["results"]}
        assert sessions.keys() == {"android", "ios"} and sessions["android"]["owned"], sessions
        if (ios_first or prepared) and env.get("MOBILE_ANDROID_UI_APK") not in (None, "", "0"):
            info = sessions["android"]["info"]
            assert info["ui_reader"] == "instrumentation", info
            startup = info["ui_reader_startup"]
            assert startup["socket_probes"] >= 1 and startup["elapsed_ms"] >= 0, startup
            print("Android reader", startup, flush=True)
        session = sessions["ios"]
        matrix = next(replies[i] for i, (name, _) in enumerate(steps) if name == "run_matrix")
        pages = {r["target"]: r["snapshot"] for r in matrix["results"]}
        images = {args["target"]: replies[i] for i, (name, args) in enumerate(steps) if name == "screenshot"}
        assert pages.keys() == images.keys() == {"android", "ios"}
        android_png = verify_screen(pages["android"], images["android"], "android", title, "Button")
        page, image = pages["ios"], images["ios"]
    else:
        session, page, image = replies[0], replies[3], replies[4]
        if app:
            assert replies[1]["results"][0]["snapshot"]["engine"] == "appium"
    assert session["local"] and session["udid"] == udid and session["scale"] > 0
    png = verify_screen(page, image, "appium", title, "Button" if app else "Application")
    if apk or (app and env.get("IOS_TEST_SCREENSHOT")):
        proof = Path(env.get("IOS_TEST_SCREENSHOT") or "artifacts/pair/ios-simulator.png")
        proof.parent.mkdir(exist_ok=True, parents=True)
        if apk:
            if proof.name.lower() == "android.png":
                raise ValueError("IOS_TEST_SCREENSHOT must differ from android.png")
            proof.with_name("android.png").write_bytes(android_png)
        proof.write_bytes(png)


def shutdown_simulator(udid):
    """Wait for this test phone, including a slow first-boot shutdown on Intel."""
    try:
        stopped = subprocess.run(["xcrun", "simctl", "shutdown", udid],
                                 capture_output=True, text=True, timeout=360)
    except subprocess.TimeoutExpired:
        # Killing the CLI does not cancel CoreSimulator's work. Only move to
        # the next boot if a fresh listing confirms the exact phone stopped.
        listing = subprocess.check_output(["xcrun", "simctl", "list", "devices", "--json"], timeout=45)
        states = [phone["state"] for devices in json.loads(listing)["devices"].values()
                  for phone in devices if phone["udid"] == udid]
        if states != ["Shutdown"]:
            raise
        print("Verified the simulator stopped after simctl timed out", flush=True)
        return
    if stopped.returncode and "current state: Shutdown" not in stopped.stderr:
        raise RuntimeError(f"simulator shutdown failed: {stopped.stderr[:400]}")


def preboot(udid, env, pair):
    """Prepare a previously stopped test device before the Appium timeout."""
    first = env.get("IOS_TEST_FIRST") == "1"
    boot = ["xcrun", "simctl", "bootstatus", udid, "-b"]
    print("Waiting for CoreSimulator first-boot migrations", flush=True)
    subprocess.run(boot, stdout=subprocess.DEVNULL, check=True, timeout=900)
    if pair and first and env.get("IOS_TEST_REBOOT") == "1":
        # Release first-boot services before asking XCTest to attach.
        print("Rebooting the migrated test simulator before XCTest", flush=True)
        shutdown_simulator(udid)
        subprocess.run(boot, stdout=subprocess.DEVNULL, check=True, timeout=600)
    if pair and env.get("MOBILE_WDA_INSTALL") == "1" and env.get("MOBILE_WDA_PREBUILT"):
        runner = (Path(env["MOBILE_WDA_PREBUILT"]) / "Build/Products"
                  / "Debug-iphonesimulator/WebDriverAgentRunner-Runner.app")
        subprocess.run(["xcrun", "simctl", "install", udid, str(runner)], check=True, timeout=360)
        env["MOBILE_WDA_INSTALLED_UDID"] = udid
        print("WebDriverAgent installed before starting Android", flush=True)
    if pair and not first:
        # Keep the migrated data but free memory for the first Android boot.
        shutdown_simulator(udid)
        print("Simulator prepared. Starting Android first.", flush=True)
    else:
        print("Simulator ready for Appium", flush=True)


def main(binary, app=None, apk=None):
    if sys.platform != "darwin":
        raise SystemExit("This smoke test requires Xcode on macOS")
    with tempfile.TemporaryDirectory() as home:
        env = dict(os.environ, MOBILE_RUNNER_HOME=home, MOBILE_MCP_WORKERS="1")
        # A regular start_pair can park Android automatically while Appium
        # starts. For prepared devices CI handles the startup order itself.
        if apk:
            env.setdefault("MOBILE_IDLE_PAUSE_SECS", "10")
        for key in ("MOBILE_APPIUM_BIN", "MOBILE_APPIUM_URL", "MOBILE_APPIUM_PREDICATES"):
            env.pop(key, None)
        phone = choose_phone(binary, env)
        udid = phone["udid"]
        print(f"Testing {phone['device']} on iOS {phone['version']}", flush=True)
        try:
            if env.get("IOS_TEST_PREBOOT") == "1":
                preboot(udid, env, bool(apk))
            log = Path(home) / "appium.log"
            env["MOBILE_APPIUM_LOG"] = str(log)
            try:
                exercise(binary, env, udid, app, apk, phone["device"])
            except Exception:
                if log.is_file():
                    # Strip the ephemeral loopback server path and large payloads.
                    import re
                    lines = log.read_text(errors="replace").splitlines()
                    for line in [line for line in lines if "ECONNREFUSED" not in line][-70:]:
                        print(re.sub(r"/mr-[0-9a-f]{32}", "/<local>", line)[:600])
                raise
        finally:
            # Only shut down the simulator that was stopped when this test began.
            shutdown_simulator(udid)


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("binary", type=Path)
    parser.add_argument("app", type=Path, nargs="?")
    parser.add_argument("--pair-android", type=Path, metavar="APK")
    args = parser.parse_args()
    if args.pair_android and not (args.app and args.app.is_dir() and args.pair_android.is_file()):
        parser.error("--pair-android requires both a counter.app directory and a counter APK")
    main(args.binary.resolve(), args.app.resolve(strict=True) if args.app else None,
         args.pair_android.resolve() if args.pair_android else None)
