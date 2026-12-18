"""Run a real iSim counter via MCP, optionally alongside a local Android AVD.

python -B tests/isim.py BINARY counter.app [--pair --apk counter.apk] [--out DIR]
Use an iSim-built .app and a disposable phone. For Windows, set MOBILE_ISIM_BIN
to the Linux executable and MOBILE_ISIM_DISTRO to the WSL2 distribution.
"""
import argparse
import base64
import json
import os
from pathlib import Path
import struct
import subprocess
import time
import zlib


def screenshot(png, name, out):
    assert png.startswith(b"\x89PNG\r\n\x1a\n\x00\x00\x00\rIHDR")
    width, height = struct.unpack_from(">II", png, 16)
    assert width and height
    pos, chunks = 8, []
    while pos < len(png):
        length, kind = struct.unpack_from(">I4s", png, pos)
        end = pos + 8 + length
        assert zlib.crc32(png[pos + 4:end]) == struct.unpack_from(">I", png, end)[0]
        chunks.append(kind)
        pos = end + 4
    assert b"IDAT" in chunks and chunks[-1] == b"IEND"
    if out:
        out.mkdir(exist_ok=True, parents=True)
        (out / f"{name}.png").write_bytes(png)
    print(f"{name} verified Count 1, {width} x {height} PNG", flush=True)


def counter(page, engine, label):
    assert page["engine"] == engine, page
    assert any(label in (e.get("label"), e.get("id"), e.get("value"))
               for e in page["elements"]), page


def exercise(call, args):
    ios = {"isim": "iphone15"}
    if args.pair:
        scenario = Path(__file__).resolve().parents[1] / "examples/pair-counter.json"
        start, run, *_ = json.loads(scenario.read_text(encoding="utf-8"))
        if args.avd:
            start["arguments"]["avd"] = args.avd
        pair = call(start["name"], **start["arguments"], ios=ios)
        assert pair["ok"], pair
        android = next(r["session"] for r in pair["results"] if r["target"] == "android")
        print("Android guest", android["info"], flush=True)
        if args.expected_api is not None:
            assert android["info"]["api"] == args.expected_api, android
        targets = {"android": "android", "ios": "isim"}
        sessions = call("sessions")
        assert {s["target"] for s in sessions} == set(targets), sessions
        paths = {"android": args.apk, "ios": args.app}
        for step in run["arguments"]["steps"]:
            if step["name"] == "install":
                step["arguments"]["path"] = str(paths[step["only"][0]].resolve())
        if args.out:
            run["arguments"]["evidence"] = {"when": "always"}
        matrix = call(run["name"], **run["arguments"])
        assert matrix["ok"], matrix
        assert {r["target"] for r in matrix["results"]} == set(targets), matrix
        for result in matrix["results"]:
            counter(result["snapshot"], targets[result["target"]], "Count 1")
        if args.out:
            report = Path(matrix["report"])
            data = json.loads(report.read_bytes())
            assert data["schema"] == 1 and data["ok"] and len(data["results"]) == 2, data
            for entry, result in zip(data["results"], matrix["results"]):
                assert entry == {k: v for k, v in result.items() if k != "snapshot"}, entry
                assert entry["completed"] == len(entry["steps"]) and entry["steps"], entry
                assert set(entry["evidence"]) == {"screenshot"}, entry
                png = (report.parent / entry["evidence"]["screenshot"]).read_bytes()
                screenshot(png, targets[entry["target"]], args.out)
    else:
        targets = {"main": "isim"}
        call("start_ios", target="main", **ios)
        call("install", path=str(args.app.resolve()))
        call("launch", id="org.example.mobilercounter")
        call("wait_for", label="Count 0", timeout_ms=30000)
        page = call("snapshot")
        counter(page, "isim", "Count 0")
        result = call("tap_and_observe", label="Count 0", snapshot={"previous": page["tag"]})
        assert result.get("tapped") and result.get("changed"), result
        call("wait_for", label="Count 1", timeout_ms=30000)
        counter(call("snapshot"), "isim", "Count 1")
    if not (args.pair and args.out):
        for target, name in targets.items():
            image = call("screenshot", target=target)
            assert image["mimeType"] == "image/png"
            screenshot(base64.b64decode(image["data"], validate=True), name, args.out)
    for target in targets:
        call("stop", target=target)
    assert call("sessions") == [], "stop left a session active"


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("binary", type=Path)
    parser.add_argument("app", type=Path)
    parser.add_argument("--pair", action="store_true")
    parser.add_argument("--apk", type=Path)
    parser.add_argument("--avd", help="Android AVD to start with --pair")
    parser.add_argument("--expected-api", type=int, help="Assert Android API level with --pair")
    parser.add_argument("--out", type=Path)
    args = parser.parse_args()
    if not args.app.is_dir() or args.app.suffix.lower() != ".app":
        parser.error("Pass a local .app directory built with iSim")
    if args.pair and (not args.apk or not args.apk.is_file()):
        parser.error("--pair needs --apk PATH_TO_COUNTER_APK")
    env = dict(os.environ, MOBILE_IDLE_PAUSE_SECS="0", MOBILE_MCP_WORKERS="1")
    with subprocess.Popen([args.binary.resolve(), "mcp"], env=env, stdin=subprocess.PIPE,
                          stdout=subprocess.PIPE, text=True, encoding="utf-8") as process:
        seq = 0

        def call(name, **arguments):
            nonlocal seq
            seq += 1
            start = time.monotonic()
            request = {"jsonrpc": "2.0", "id": seq, "method": "tools/call",
                       "params": {"name": name, "arguments": arguments}}
            process.stdin.write(json.dumps(request) + "\n")
            process.stdin.flush()
            reply = json.loads(process.stdout.readline())
            print(f"{name} {time.monotonic() - start:.3f}s", flush=True)
            if reply.get("id") != seq or "error" in reply or reply["result"].get("isError"):
                raise RuntimeError(f"{name} failed: {str(reply)[:2000]}")
            item = reply["result"]["content"][0]
            return item if item["type"] == "image" else json.loads(item["text"])

        try:
            exercise(call, args)
        finally:
            process.stdin.close()
            try:
                process.wait(timeout=45)
            except subprocess.TimeoutExpired:
                process.kill()
                raise
        assert process.returncode == 0, process.returncode


if __name__ == "__main__":
    main()
