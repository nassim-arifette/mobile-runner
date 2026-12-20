"""Run from the repo root with python3 tests/shared_studio.py BINARY AVD [2|3].

Requires a stopped test AVD and artifacts/counter.apk from tests/counter/build.sh.
Starts three disposable guests by default. Choose two on smaller hosts.
Save their final screens in artifacts/.
"""
import base64
import contextlib
import json
import sys
import time
from concurrent.futures import ThreadPoolExecutor
from pathlib import Path

from benchmark import resources
from studio_link import redact


def call(agent, name, **args):
    start = time.monotonic()
    result = agent.tool(name, **args)
    if result.get("isError"):
        raise RuntimeError(f"{name}: {redact(result)}")
    item = result["content"][0]
    target = args.get("target", "studio")
    if name == "screenshot":
        png = base64.b64decode(item["data"], validate=True)
        if not png.startswith(b"\x89PNG\r\n\x1a\n") or not png.endswith(b"IEND\xaeB`\x82"):
            raise RuntimeError(f"Bad screenshot on {target}")
        path = Path(f"artifacts/counter-{target}.png")
        path.write_bytes(png)
        value = str(path)
    else:
        value = json.loads(item["text"])
        expected = {"sessions": value} if name == "sessions" else value
        if result.get("structuredContent") != expected:
            raise RuntimeError(f"{name} returned inconsistent text and structured data")
        if isinstance(value, dict) and value.get("ok") is False:
            raise RuntimeError(f"{name}: {redact(value)}")
    print(target, name, f"{time.monotonic() - start:.2f}s", redact(value), flush=True)
    return value


def run(avd, count=3):
    if not Path("artifacts/counter.apk").is_file():
        raise SystemExit("Build the fixture with bash tests/counter/build.sh first")
    steps = json.loads(Path("examples/android-counter.json").read_text())
    matrix = next(s["arguments"] for s in steps if s["name"] == "run_matrix")
    targets = ["a", "b", "c"][:count]
    matrix["targets"] = targets
    with contextlib.ExitStack() as stack:
        # Real emulators: the SDK may live in the runner home, so the owner keeps
        # it. Its link file is named after its own port, and only removed with it.
        owner = Agent("--studio", {"MOBILE_IDLE_PAUSE_SECS": "0"}, real_home=True)
        stack.callback(owner.close)
        url = owner.studio_url()
        agents = {}
        for target in targets:
            agents[target] = Agent("--join", {"MOBILE_STUDIO_URL": url})
            stack.callback(agents[target].close)
        pool = stack.enter_context(ThreadPoolExecutor(len(targets)))

        sessions = {}

        def parallel(name, **args):
            def invoke(target):
                guard = {"session": sessions[target]} if sessions else {}
                return call(agents[target], name, target=target, **guard, **args)
            return list(pool.map(invoke, targets))

        started = parallel("start_android", avd=avd, read_only=True)
        if len({s["serial"] for s in started}) != len(targets):
            raise RuntimeError("Two Studio sessions share a serial")
        for row in call(owner, "sessions", capabilities=True):
            if "tap_and_observe" not in row["capabilities"]["tools"]:
                raise RuntimeError("Android session did not advertise tap_and_observe")
            sessions[row["target"]] = row["session"]
        if set(sessions) != set(targets):
            raise RuntimeError("Studio and its clients disagree on active targets")
        print("After startup", resources(owner.proc.pid))
        call(owner, "run_matrix", preflight=True, sessions=sessions, **matrix)
        receipt = call(agents["a"], "tap_and_observe", target="a", session=sessions["a"],
                       selector={"label": "Count 0", "actionable": True},
                       expect={"visible": {"label": "Count 1"}}, timeout_ms=15000)
        if not receipt.get("tapped") or not receipt.get("matched"):
            raise RuntimeError("Expected one confirmed counter tap")

        def check(target):
            label = "Count 1" if target == "a" else "Count 0"
            call(agents[target], "wait_for", target=target, session=sessions[target],
                 expect={"visible": {"label": label}}, timeout_ms=30000)

        list(pool.map(check, targets))
        parallel("screenshot")
        print("After interaction", resources(owner.proc.pid))
        parallel("stop")
        if call(owner, "sessions") != []:
            raise RuntimeError("Studio still has sessions after stop")


if __name__ == "__main__":
    if len(sys.argv) not in (3, 4) or (len(sys.argv) == 4 and sys.argv[3] not in ("2", "3")):
        raise SystemExit(__doc__)
    count = int(sys.argv.pop()) if len(sys.argv) == 4 else 3
    from protocol import Agent  # consumes the binary path
    run(sys.argv[1], count)
