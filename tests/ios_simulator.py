"""Exercise a real, local Xcode iPhone Simulator via stdio MCP on macOS.

Run python3 tests/ios_simulator.py target/release/mobile-runner on a test
machine with Appium, XCUITest and a stopped iPhone. The default Settings
title assumes an English runtime. Override IOS_SETTINGS_TITLE if needed.
Pass the test counter.app as a second argument to install and test it
instead. Use a disposable simulator for the latter.
"""
import base64
import json
import os
from pathlib import Path
import signal
import struct
import subprocess
import sys
import tempfile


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


def counter_steps(app):
    scenario = Path(__file__).resolve().parents[1] / "examples/pair-counter.json"
    matrix = json.loads(scenario.read_text())[1]["arguments"]
    steps = []
    for step in matrix["steps"]:
        if "ios" not in step.pop("only", ["ios"]):
            continue
        if step["name"] == "install":
            step["arguments"]["path"] = str(app)
        steps.append(step)
    return {"targets":["main"], "steps":steps, "snapshot":matrix["snapshot"]}


def exercise(binary, env, udid, app):
    # One MCP worker keeps the final, fleet-wide sessions request after stop.
    steps = [
        ("start_ios", {"udid": udid}),
        ("launch", {"id": "com.apple.Preferences"}),
        ("wait_for", {"label": env.get("IOS_SETTINGS_TITLE", "Settings"), "timeout_ms": 20000}),
        ("snapshot", {"limit": 120}),
        ("screenshot", {}),
        ("stop", {}),
        ("sessions", {}),
    ]
    if app:
        steps[1:3] = [("run_matrix", counter_steps(app)), ("wait_for", {"label":"Count 1"})]
    frames = [{"jsonrpc": "2.0", "id": i, "method": "tools/call",
               "params": {"name": name, "arguments": args}}
              for i, (name, args) in enumerate(steps)]
    data = b"".join(json.dumps(frame).encode() + b"\n" for frame in frames)
    with subprocess.Popen([binary, "mcp"], env=env, stdin=subprocess.PIPE, stdout=subprocess.PIPE,
                          start_new_session=True) as proc:
        try:
            output, _ = proc.communicate(data, timeout=810)
        except BaseException:
            if proc.poll() is None:
                os.killpg(proc.pid, signal.SIGTERM)
                try:
                    proc.wait(timeout=10)
                except subprocess.TimeoutExpired:
                    os.killpg(proc.pid, signal.SIGKILL)
            raise
        if proc.returncode:
            raise RuntimeError(f"MCP exited with {proc.returncode}")

    replies = {r["id"]: r for r in map(json.loads, output.splitlines())}
    for i, (name, _) in enumerate(steps):
        reply = replies[i]
        if "error" in reply or reply["result"].get("isError"):
            raise RuntimeError(f"{name} failed: {str(reply)[:2000]}")
        if name == "run_matrix":
            matrix = json.loads(reply["result"]["content"][0]["text"])
            if not matrix["ok"]:
                raise RuntimeError(f"counter test failed: {str(matrix)[:2000]}")

    def content(i):
        return replies[i]["result"]["content"][0]

    session = json.loads(content(0)["text"])
    assert session["local"] and session["udid"] == udid and session["scale"] > 0
    if app:
        run = json.loads(content(1)["text"])
        assert run["ok"] and run["results"][0]["snapshot"]["engine"] == "appium", run
    page = json.loads(content(3)["text"])
    assert page["engine"] == "appium" and page["tag"] and page["elements"]
    title = "Count 1" if app else env.get("IOS_SETTINGS_TITLE", "Settings")
    role = "Button" if app else "Application"
    assert any(e.get("role") == role and title in (e.get("id"), e.get("label"))
               for e in page["elements"]), f"Expected {title}: {page['elements'][:3]}"
    image = content(4)
    assert image["mimeType"] == "image/png"
    png = base64.b64decode(image["data"], validate=True)
    assert png.startswith(b"\x89PNG\r\n\x1a\n\x00\x00\x00\rIHDR") and png.endswith(b"IEND\xaeB\x60\x82")
    width, height = struct.unpack_from(">II", png, 16)
    assert any(e.get("action") and 0 <= e.get("x", -1) < width and 0 <= e.get("y", -1) < height
               for e in page["elements"]), "No visible controls inside the screenshot"
    assert json.loads(content(6)["text"]) == [], "MCP stop left a session active"
    if app and env.get("IOS_TEST_SCREENSHOT"):
        proof = Path(env["IOS_TEST_SCREENSHOT"])
        proof.parent.mkdir(exist_ok=True, parents=True)
        proof.write_bytes(png)
    print(f"{title} verified with {len(page['elements'])} visible elements, {width} x {height} PNG. Session closed.")


def main(binary, app=None):
    if sys.platform != "darwin":
        raise SystemExit("This smoke test requires Xcode on macOS")
    with tempfile.TemporaryDirectory() as home:
        env = dict(os.environ, MOBILE_RUNNER_HOME=home, MOBILE_MCP_WORKERS="1")
        for key in ("MOBILE_APPIUM_BIN", "MOBILE_APPIUM_URL", "MOBILE_APPIUM_PREDICATES"):
            env.pop(key, None)
        phone = choose_phone(binary, env)
        udid = phone["udid"]
        print(f"Testing {phone['device']} on iOS {phone['version']}", flush=True)
        try:
            # Start Appium before boot. CoreSimulator can be unresponsive to
            # new discovery calls during first-boot system migrations.
            log = Path(home) / "appium.log"
            env["MOBILE_APPIUM_LOG"] = str(log)
            try:
                exercise(binary, env, udid, app)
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
            stopped = subprocess.run(["xcrun", "simctl", "shutdown", udid],
                                     capture_output=True, text=True, timeout=150)
            if stopped.returncode and "current state: Shutdown" not in stopped.stderr:
                raise RuntimeError(f"simulator shutdown failed: {stopped.stderr[:400]}")


if __name__ == "__main__":
    main(Path(sys.argv[1]).resolve(), Path(sys.argv[2]).resolve(strict=True) if len(sys.argv) > 2 else None)
