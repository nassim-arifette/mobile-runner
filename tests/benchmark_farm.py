"""Exercise a real Android farm and verify one selective upload end to end.

Usage: python tests/benchmark_farm.py BINARY --avd TEST_AVD --apk counter.apk
       [--reader mobile-runner-ui.apk] [--copies 6] [--rounds 5] [--variant counter-b.apk]
       [--quick-boot [--trim-after-boot]] [--check-reinstall]

The AVD must not already contain the counter. Only disposable copies are
started. The first and last live members receive the APK. All other Android
instances must remain unmodified. Measurements include read-only checks via
ADB. An optional second APK with the same manifest and signer goes to the last
selected device after all timing samples. An optional repeat checks that only
changed builds are installed and other counters keep running. JSON goes to
stdout. No screenshots, host paths, process IDs or Studio links are saved.
"""
import argparse
import contextlib
import hashlib
import json
import math
import statistics
import subprocess
import time
from http.client import HTTPConnection
from pathlib import Path
from urllib.parse import urlsplit
from zipfile import ZipFile

from protocol import Agent, redact

PACKAGE = "org.example.mobilercounter"


def require(condition, message):
    if not condition:
        raise RuntimeError(message)


def tool(agent, name, **args):
    reply = agent.tool(name, **args)
    if reply.get("isError"):
        raise RuntimeError(redact(reply["content"][0]["text"])[:360])
    if "structuredContent" in reply:
        return reply["structuredContent"]
    return json.loads(reply["content"][0]["text"])


def post(url, path, body, **headers):
    link = urlsplit(url)
    headers["X-Mobile-Token"] = link.fragment
    with contextlib.closing(HTTPConnection(link.hostname, link.port, timeout=300)) as conn:
        conn.request("POST", path, body=body, headers=headers)
        response = conn.getresponse()
        payload = response.read()
        require(response.status == 200, f"{path} returned {response.status}")
        return json.loads(payload)


def send_apk(url, build, recipients, *, skip_identical=False):
    headers = {"X-Mobile-Ext": "apk", "Content-Length": str(build.stat().st_size),
               "X-Mobile-Sessions": json.dumps([row["session"] for row in recipients])}
    if skip_identical:
        headers["X-Mobile-Skip-Matching-Apk"] = PACKAGE
    with build.open("rb") as stream:
        return post(url, "/upload-group", stream, **headers)


def profile(url, session):
    data = post(url, "/profile", json.dumps({"target": session["target"]}),
                **{"Content-Type": "application/json"})
    require(data["session"] == session["session"], "Profile belongs to a new session")
    return {k: data[k] for k in ("state", "memory_mib", "memory_kind", "resident", "private_commit_mib") if k in data}


def measure_group(agent, selected):
    requested = {row["target"]: row["session"] for row in selected}
    report = tool(agent, "sessions", measure=requested)
    measured = {row["target"]: row for row in report["sessions"] if "performance" in row}
    summary = report["accounting"]
    require(summary["selected"] == len(requested), "Wrong group size")
    require(summary["measured"] + len(summary["missing"]) == len(requested), "Incomplete coverage")
    if summary["missing"]:
        require("proportional_mib" not in summary and "private_commit_mib" not in summary,
                "Partial reading presented as a total")
    else:
        def cost(row):
            sample = row["performance"]
            if "resident" in sample:
                return sample["resident"]["proportional_mib"]
            require(sample["memory_kind"] == "pss", "Unexpected measurement type")
            return sample["memory_mib"]

        require(math.isclose(sum(map(cost, measured.values())), summary["proportional_mib"]),
                "Group cost differs from proportional costs")
        commits = [r["performance"].get("private_commit_mib") for r in measured.values()]
        if any(c is None for c in commits):
            require("private_commit_mib" not in summary, "Partial commit reported as a total")
        else:
            require(math.isclose(sum(commits), summary["private_commit_mib"]),
                    "Windows private commit differs from measured devices")
        if "private_mib" in summary:
            require(math.isclose(summary["private_mib"] + summary["common_share_mib"],
                                 summary["proportional_mib"]), "Invalid memory breakdown")
    overlaps = [row["performance"].get("snapshot_overlap_mib") for row in measured.values()]
    if any(v is not None for v in overlaps):
        require(len(overlaps) >= 2 and not summary["missing"]
                and all(v == overlaps[0] for v in overlaps)
                and summary.get("snapshot_overlap_mib") == overlaps[0],
                "Quick Boot overlap must describe one complete selection")
    else:
        require("snapshot_overlap_mib" not in summary, "Missing snapshot evidence")
    require({t: r["session"] for t, r in measured.items()} == requested,
            "Measured the wrong sessions")
    fields = ("state", "memory_mib", "memory_kind", "resident", "gpu_helper_mib", "gpu_shared_by",
              "ksm_mapped_mib", "swap_pss_mib", "private_commit_mib", "snapshot_overlap_mib")
    return {t: {k: row["performance"][k] for k in fields if k in row["performance"]}
            for t, row in measured.items()}


def emulator_query(adb, session, *command):
    serial = session["serial"]
    require(serial and serial.startswith("emulator-"), "Refusing to query a physical device")
    return subprocess.check_output([adb, "-s", serial, "shell", *command], text=True, timeout=35)


def installed(adb, session):
    packages = emulator_query(adb, session, "pm", "list", "packages", "--user", "0", PACKAGE)
    return "package:" + PACKAGE in packages.splitlines()


def check_apps(agent, live, installed_on, launched, digest=None):
    """Compare MCP with the package distribution checked independently via adb."""
    apps = {}
    for row, expected in zip(live, installed_on, strict=True):
        target = row["target"]
        options = {"verify_apk_sha256": digest} if digest else {}
        app = tool(agent, "app_status", id=PACKAGE, target=target, session=row["session"], **options)
        if digest:
            require(app.get("apk_matches") is (True if expected else None), "Unexpected installed APK")
        require(app["id"] == PACKAGE and not app["paused"], "Invalid app status")
        require(app.get("installed") is expected, "App status disagrees with adb")
        if launched and expected:
            require(app.get("running") is True, "Counter process missing after verified actions")
        else:
            require(app.get("running") is not True, "Unexpected running counter process")
        apps[target] = app
    return apps


def file_digest(build):
    with build.open("rb") as source:
        expected = hashlib.sha256()
        for block in iter(lambda: source.read(65536), b""):
            expected.update(block)
    return expected.hexdigest()


def verify_upload(agent, live, installed_on, build, response):
    digest = file_digest(build)
    require(response.get("apk_sha256") == digest, "Upload receipt differs from source APK")
    apps = check_apps(agent, live, installed_on, False, digest)
    first = next(row for row, installed_here in zip(live, installed_on, strict=True) if installed_here)
    different = ("0" if digest[0] != "0" else "1") + digest[1:]
    check = tool(agent, "app_status", id=PACKAGE, target=first["target"],
                 session=first["session"], verify_apk_sha256=different)
    require(check.get("apk_matches") is False and check.get("running") is False,
            "Incorrect APK accepted or app process started")
    return apps


def verify_variant(agent, url, live, args):
    """Update just the last recipient. Re-check both builds on every session."""
    original, variant = args.apk, args.variant
    with ZipFile(original) as a, ZipFile(variant) as b:
        name = "AndroidManifest.xml"
        require(a.getinfo(name).file_size == b.getinfo(name).file_size <= 1024 * 1024,
                "Expected matching counter manifests")
        require(a.read(name) == b.read(name), "Different package manifests")
    first, second = file_digest(original), file_digest(variant)
    require(first != second, "The two fixture builds must differ")
    target = live[-1]
    reply = send_apk(url, variant, [target])
    check_rows(reply, [target["target"]])
    require(reply.get("apk_sha256") == second, "Incorrect second receipt")
    versions = {}
    for i, row in enumerate(live):
        present = i in (0, len(live) - 1)
        require(installed(args.adb, row) == present, "Package distribution changed")
        matches = []
        for digest in (first, second):
            app = tool(agent, "app_status", id=PACKAGE, target=row["target"],
                       session=row["session"], verify_apk_sha256=digest)
            require(app.get("installed") is present, "Incorrect variant installation state")
            matches.append(app.get("apk_matches"))
        wanted = [i == 0, i != 0] if present else [None, None]
        require(matches == wanted, "Variant reached the wrong device or could not be verified")
        versions[row["target"]] = "A" if i == 0 else ("B" if present else "absent")
    return versions


def check_rows(result, targets):
    rows = result["results"]
    require([r["target"] for r in rows] == targets, "Unexpected device selection or order")
    for row in rows:
        require(row["ok"], f"{row['target']} failed at {row.get('tool') or row.get('phase') or 'install'} "
                f"({row.get('code', 'unknown')})")


def step(name, **args):
    return {"name": name, "arguments": args}


def counter(value):
    return step("wait_for", label=f"Count {value}", timeout_ms=30000)


def counter_pid(adb, row):
    pid = emulator_query(adb, row, "pidof", PACKAGE).strip()
    require(pid.isdigit(), "Expected one running counter process")
    return pid


def verify_repeat(agent, url, live, args, value, *, changed=False):
    """Check Studio with two matches and MCP with the last recipient changed."""
    selected = [live[0], live[-1]]
    pins = {row["target"]: row["session"] for row in selected}
    digest = file_digest(args.apk)
    keep = selected[:1] if changed else selected
    before = {row["target"]: counter_pid(args.adb, row) for row in keep}
    start = time.perf_counter()
    if changed:
        install = dict(step("install", path=str(args.apk.resolve())), skip_matching_apk=PACKAGE)
        reply = tool(agent, "run_matrix", targets=list(pins), sessions=pins, steps=[install])
    else:
        reply = send_apk(url, args.apk, selected, skip_identical=True)
        require(reply.get("apk_sha256") == digest, "Incorrect repeat APK receipt")
    elapsed = round(time.perf_counter() - start, 3)
    check_rows(reply, list(pins))
    for row in reply["results"]:
        steps = [1] if row["target"] in before else []
        require(row.get("unchanged_apk_steps", []) == steps, "Wrong repeat installation decision")
    for row in live:
        name = row["target"]
        expected = name in pins
        require(installed(args.adb, row) == expected, "Repeat changed the recipient set")
        status = tool(agent, "app_status", id=PACKAGE, target=name, session=row["session"],
                      verify_apk_sha256=digest)
        require(status.get("installed") is expected and
                status.get("apk_matches") is (True if expected else None), "Unexpected repeat build")
        if name in before:
            require(counter_pid(args.adb, row) == before[name], "Identical APK process changed")
            tool(agent, "wait_for", target=name, session=row["session"], label=f"Count {value}",
                 timeout_ms=15000)
    return {"seconds": elapsed, "unchanged": list(before), "preserved_counter": value,
            "installed": [name for name in pins if name not in before]}


def exercise(agent, live, rounds):
    chosen = [live[0], live[-1]]
    names = [s["target"] for s in chosen]
    sessions = {s["target"]: s["session"] for s in chosen}

    def run(steps):
        start = time.perf_counter()
        response = tool(agent, "run_matrix", targets=names, sessions=sessions,
                        steps=steps, snapshot={"limit": 32}, preflight=True)
        elapsed = time.perf_counter() - start
        check_rows(response, names)
        return elapsed, response["results"]

    # Mutate just the first guest, then sample both after the action.
    run([step("launch", id=PACKAGE), counter(0),
         dict(step("tap_element", label="Count 0"), only=names[:1]),
         dict(counter(1), only=names[:1])])
    run([dict(counter(1), only=names[:1]), dict(counter(0), only=names[1:])])
    run([dict(step("tap_element", label="Count 0"), only=names[1:]), counter(1)])
    seconds = []
    for r in range(rounds):
        steps = []
        for i in range(1 + r * 10, 11 + r * 10):
            steps.extend([step("tap_element", label=f"Count {i}"), counter(i + 1)])
        elapsed, results = run(steps)
        seconds.append(round(elapsed, 4))
        for row in results:
            values = [e.get("label") for e in row["snapshot"]["elements"]]
            require(f"Count {11 + r * 10}" in values, "Missing final counter value")
    return {"isolated_counts": [1, 0], "verified_per_selection": rounds * 10 + 1,
            "seconds_per_ten": seconds, "median_seconds": statistics.median(seconds)}


def benchmark(args):
    targets = [f"farm-{i + 1}" for i in range(args.copies)]
    env = {"MOBILE_IDLE_PAUSE_SECS": "0"}
    if args.reader:
        env["MOBILE_ANDROID_UI_APK"] = str(args.reader.resolve(strict=True))
    devices = {t: {"avd": args.avd, "options": {"compact": True, "quick_boot": args.quick_boot}}
               for t in targets}
    farm = {"devices": devices, "reserve_mib": args.reserve, "keep_running": True}
    if args.trim_after_boot:
        farm["trim_after_boot"] = True
    result = {"requested": len(targets), "avd": args.avd, "quick_boot_requested": args.quick_boot}
    with contextlib.closing(Agent("--studio", env)) as agent:
        url = agent.studio_url()
        agent.request("initialize", {"protocolVersion": "2025-11-25", "capabilities": {},
                                      "clientInfo": {"name": "FarmProbe", "version": "1"}})
        agent.send({"method": "notifications/initialized"})
        require(not tool(agent, "sessions")["sessions"], "Expected an empty Studio")
        start = tool(agent, "run_matrix", targets=targets, steps=[], farm=farm, parallelism=1)
        result["farm"] = start["farm"]
        result["rejected"] = [r.get("code") for r in start["results"] if not r["ok"]]
        owned = {r["target"]: r["session"] for r in start["results"] if r["ok"]}
        try:
            require(len(owned) >= 3, "Need at least three admitted guests for an unselected control")
            if args.trim_after_boot:
                require(start["farm"].get("trimmed") == len(owned) and
                        all(r.get("trimmed_after_boot") for r in start["results"] if r["ok"]),
                        "A copy did not restore and trim successfully")
            live = tool(agent, "sessions")["sessions"]
            require({s["target"]: s["session"] for s in live} == owned,
                    "Unexpected, missing or replaced sessions")
            require(all(not s["paused"] and s.get("keep_awake") for s in live),
                    "A guest was not kept awake")
            live.sort(key=lambda s: targets.index(s["target"]))
            before = [installed(args.adb, s) for s in live]
            require(not any(before), "Counter is already installed on the template")
            selected = [live[0], live[-1]]
            result["targets"] = [s["target"] for s in live]
            result["selected"] = [s["target"] for s in selected]
            result["before"] = before
            result["idle"] = [profile(url, s) for s in live]
            result["before_install"] = measure_group(agent, selected)
            now = time.perf_counter()
            upload = send_apk(url, args.apk, selected)
            result["install_seconds"] = round(time.perf_counter() - now, 3)
            check_rows(upload, result["selected"])
            result["upload_bytes"] = args.apk.stat().st_size
            # Keep the install timing independent of the profiler cache.
            # Sample before pm or a launch can affect the devices.
            time.sleep(1.1)
            result["after_install"] = measure_group(agent, selected)
            after = [installed(args.adb, s) for s in live]
            require(after == [s in selected for s in live], "Unexpected package distribution")
            result["after"] = after
            result["installed_apps"] = verify_upload(agent, live, after, args.apk, upload)
            result["checks"] = exercise(agent, live, args.rounds)
            result["active"] = [profile(url, s) for s in live]
            result["measured"] = measure_group(agent, selected)
            result["active_apps"] = check_apps(agent, live, after, True)
            final = result["checks"]["verified_per_selection"]
            if args.check_reinstall:
                result["repeat"] = verify_repeat(agent, url, live, args, final)
            if args.variant:
                result["variant_check"] = verify_variant(agent, url, live, args)
                if args.check_reinstall:
                    result["restore_original"] = verify_repeat(agent, url, live, args, final, changed=True)
        finally:
            for name, session in reversed(owned.items()):
                tool(agent, "stop", target=name, session=session)
            result["remaining"] = len(tool(agent, "sessions")["sessions"])
            require(result["remaining"] == 0, "A session was not released")
    print(json.dumps(result, indent=2))


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--avd", required=True)
    parser.add_argument("--apk", type=Path, required=True)
    parser.add_argument("--quick-boot", action="store_true", help="Request a matching compact snapshot")
    parser.add_argument("--trim-after-boot", action="store_true",
                        help="Require a verified Windows trim on every admitted Quick Boot copy")
    parser.add_argument("--check-reinstall", action="store_true",
                        help="Check identical APK skips and restore the original after --variant")
    parser.add_argument("--variant", type=Path)
    parser.add_argument("--reader", type=Path)
    parser.add_argument("--adb", default="adb")
    parser.add_argument("--copies", type=int, default=3)
    parser.add_argument("--reserve", type=int, default=768)
    parser.add_argument("--rounds", type=int, default=3)
    options = parser.parse_args()
    if options.trim_after_boot and not options.quick_boot:
        parser.error("--trim-after-boot requires --quick-boot")
    require(3 <= options.copies <= 64 and 1 <= options.rounds <= 100, "Invalid farm size or rounds")
    require(options.apk.is_file() and options.apk.suffix.lower() == ".apk"
            and 0 < options.apk.stat().st_size <= 256 * 1024 * 1024, "Invalid APK")
    if options.variant:
        require(options.variant.is_file() and options.variant.suffix.lower() == ".apk"
                and 0 < options.variant.stat().st_size <= 256 * 1024 * 1024, "Invalid variant APK")
    benchmark(options)
