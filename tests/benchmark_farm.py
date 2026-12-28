"""Start a group of Android emulators and verify one selective upload end to end.

Usage: python tests/benchmark_farm.py BINARY --avd TEST_AVD --apk counter.apk
       [--reader mobile-runner-ui.apk] [--copies 6] [--rounds 5] [--variant counter-b.apk]
       [--quick-boot [--trim-after-boot]] [--check-reinstall]
       [--trim-after-warmup | --compare-trim-ms 30000]
       [--gpu host] [--memory-mb 1024] [--idle-seconds 90] [--input-workers 2]
       [--recipients N | --select 1 3 5] [--pressure-wait-ms 15000] [--profile-samples 3]

The AVD must not already contain the counter. Only disposable copies are
started. By default the first and last live members receive the APK. Explicit
positions refer to the original request, so a failed boot cannot silently
change the recipient list. Unselected copies must remain unmodified. Check via
ADB. An optional second APK with the same manifest and signer goes to the last
selected device after all timing samples. An optional repeat checks that only
changed builds are installed and other counters keep running. An explicit GPU
mode also records each guest's GLES driver after timing. JSON goes to stdout.
No screenshots, host paths, process IDs or Studio links are saved.
"""
import argparse
import contextlib
import hashlib
import json
import math
import re
import statistics
import subprocess
import sys
import time
from http.client import HTTPConnection
from pathlib import Path
from urllib.parse import urlsplit
from zipfile import ZipFile

import apk_signers
import farm_pair
from protocol import Agent, BINARY, redact

PACKAGE = "org.example.mobilercounter"
GPU_MODES = ("auto", "host", "software", "lavapipe", "swiftshader", "swangle")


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
    return checked_group(tool(agent, "sessions", measure=requested), requested)


def fresh_group(agent, requested, previous, *, active=False):
    start = time.perf_counter()
    report = tool(agent, "sessions", measure=requested)
    elapsed = round(time.perf_counter() - start, 6)
    rows = checked_group(report, requested)
    measured = [r for r in report["sessions"] if "performance" in r]
    stamps = {r["target"]: r["performance"].get("sampled_at_ms") for r in measured}
    require(not report["accounting"]["missing"] and
            all(type(t) is int and t > previous.get(k, 0) for k, t in stamps.items()),
            "Missing or stale process reading")
    if active:
        require(all(r.get("keep_awake") and r.get("paused") is False for r in measured),
                "A comparison device is no longer active")
    previous.update(stamps)
    return rows, elapsed, report["accounting"].get("snapshot_overlap_mib")


def record_group(result, stage, agent, selected, samples):
    """Time only the pinned MCP request and check every response independently."""
    if samples == 1:
        result[stage] = measure_group(agent, selected)
        return
    require(2 <= samples <= 9, "Invalid profile sample count")
    requested = {row["target"]: row["session"] for row in selected}
    seconds, overlaps, readings, previous = [], [], [], {}
    for _ in range(samples):
        # The process profiler can reuse counters for one second. Wait outside
        # the timer, including before the first request after a profile check.
        time.sleep(1.1)
        result[stage], elapsed, overlap = fresh_group(agent, requested, previous)
        seconds.append(elapsed)
        overlaps.append(overlap)
        readings.append(result[stage])
    result.setdefault("profile_timings", {})[stage] = {
        "seconds": seconds, "median_seconds": statistics.median(seconds),
        "snapshot_overlap_mib": overlaps, "complete_overlap": sum(v is not None for v in overlaps),
        "readings": readings, "gap_ms": 1100, "devices": len(requested),
    }


def checked_group(report, requested):
    measured = {row["target"]: row for row in report["sessions"] if "performance" in row}
    require(len(measured) == sum("performance" in row for row in report["sessions"]),
            "Duplicate measurements for one target")
    require({t: r["session"] for t, r in measured.items()} == requested,
            "Measured the wrong sessions")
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
    fields = ("state", "memory_mib", "memory_kind", "resident", "gpu_helper_mib", "gpu_shared_by", "gpu_buffers",
              "ksm_mapped_mib", "swap_pss_mib", "private_commit_mib", "snapshot_overlap_mib")
    return {t: {k: row["performance"][k] for k in fields if k in row["performance"]}
            for t, row in measured.items()}


def emulator_query(adb, session, *command):
    """Retry only fixed read-only checks on a disappearing transport."""
    serial = session["serial"]
    require(isinstance(serial, str) and re.fullmatch(r"emulator-[0-9]{1,5}", serial)
            and 0 < int(serial[9:]) < 65536, "Refusing to query a physical device")
    require(command in (("pidof", PACKAGE), ("pm", "list", "packages", "--user", "0", PACKAGE),
                        ("dumpsys", "SurfaceFlinger")),
            "Only counter package, process and renderer observations are allowed")
    args = [adb, "-s", serial, "shell", *command]
    deadline = time.monotonic() + 35
    delays = iter((0.15, 0.3, 0.6, 1, 1))
    transient = re.compile(r"(?:adb(?:\.exe)?: )?(?:error: )?device (?:offline|'" + serial + r"' not found)")
    while True:
        remaining = deadline - time.monotonic()
        if remaining <= 0:
            raise subprocess.TimeoutExpired(args, 35)
        try:
            return subprocess.check_output(args, stderr=subprocess.PIPE, encoding="utf-8", errors="replace",
                                           timeout=remaining)
        except subprocess.CalledProcessError as exc:
            delay = next(delays, None)
            if (delay is None or time.monotonic() + delay >= deadline
                    or exc.stdout or not transient.fullmatch((exc.stderr or "").strip())):
                raise
            session["adb_read_retries"] = session.get("adb_read_retries", 0) + 1
            time.sleep(delay)


def renderer(adb, session):
    """Report only the observed GLES line. Requested host rendering can fall back to software."""
    dump = emulator_query(adb, session, "dumpsys", "SurfaceFlinger")
    lines = [line for line in dump.splitlines() if line.lstrip().startswith("GLES:")]
    return lines[0] if len(lines) == 1 else None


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


def require_same_build(path, digest):
    require(file_digest(path) == digest, "The APK changed on disk. No further install was sent")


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


def requested_recipients(targets, first=None, positions=None):
    """Resolve explicit one-based positions before any device starts."""
    if first is None and positions is None:
        return None
    if first is not None:
        require(positions is None and 1 <= first <= len(targets), "Invalid recipient count")
        return targets[:first]
    require(positions and all(1 <= i <= len(targets) for i in positions),
            "Recipient positions must be between 1 and the number of copies")
    require(len(set(positions)) == len(positions), "Duplicate recipient position")
    return [targets[i - 1] for i in positions]


def admission_detail(report, missing):
    """Explain a refused start without copying device logs or unselected failures."""
    if not report:
        return ""
    reasons = {row.get("code") for row in report["results"]
               if row["target"] in missing and not row["ok"]}
    if reasons != {"FARM_LOW_MEMORY"}:
        return ""
    farm = report["farm"]
    available, reserve = farm.get("available_mib"), farm.get("reserve_mib")
    if type(available) is not int or type(reserve) is not int:
        return " (FARM_LOW_MEMORY)"
    return f" (FARM_LOW_MEMORY, {available} MiB initially available, {reserve} MiB reserved)"


def recipients(live, requested=None, *, report=None):
    if requested is None:
        require(len(live) >= 3, "Need at least three admitted guests for an unselected control")
        return [live[0], live[-1]]
    by_name = {row["target"]: row for row in live}
    require(requested, "Empty recipient list. No APK was sent")
    missing = set(requested).difference(by_name)
    if missing:
        detail = admission_detail(report, missing)
        raise RuntimeError(f"Started {len(requested) - len(missing)} of {len(requested)} requested devices"
                           f"{detail}. No APK was sent")
    return [by_name[name] for name in requested]


def validate_builds(original, variant):
    """Reject the wrong fixture before requesting any devices."""
    with ZipFile(original) as a, ZipFile(variant) as b:
        name = "AndroidManifest.xml"
        for archive in (a, b):
            require(archive.namelist().count(name) == 1, "Expected a single counter manifest")
        require(a.getinfo(name).file_size == b.getinfo(name).file_size <= 1024 * 1024,
                "Expected matching counter manifests")
        require(a.read(name) == b.read(name), "Different package manifests")
    first, second = file_digest(original), file_digest(variant)
    require(first != second, "The two fixture builds must differ")
    apk_signers.compare(original, variant)
    return first, second


def verify_variant(agent, url, live, args, *, selected=None, digests=None):
    """Update just the last recipient. Re-check both builds on every session."""
    first, second = digests or validate_builds(args.apk, args.variant)
    selected = recipients(live) if selected is None else selected
    target = selected[-1]
    if digests:
        require_same_build(args.variant, second)
    reply = send_apk(url, args.variant, [target])
    check_rows(reply, [target["target"]])
    require(reply.get("apk_sha256") == second, "Incorrect second receipt")
    versions = {}
    for row in live:
        present = row in selected
        changed = row == target
        require(installed(args.adb, row) == present, "Package distribution changed")
        matches = []
        for digest in (first, second):
            app = tool(agent, "app_status", id=PACKAGE, target=row["target"],
                       session=row["session"], verify_apk_sha256=digest)
            require(app.get("installed") is present, "Incorrect variant installation state")
            matches.append(app.get("apk_matches"))
        wanted = [not changed, changed] if present else [None, None]
        require(matches == wanted, "Variant reached the wrong device or could not be verified")
        versions[row["target"]] = "B" if changed else ("A" if present else "absent")
    return versions


def failure_reason(row, tool_name):
    """Keep useful diagnostics without printing device labels, commands or local paths."""
    message = str(row.get("error", ""))
    failure = re.search(r"\bINSTALL_(?:PARSE_)?FAILED_[A-Z0-9_]+\b", message)
    if failure:
        return failure[0]
    if row.get("code"):
        return row["code"]
    if tool_name == "launch" and "Status: timeout" in message:
        return "Android launch timeout"
    if tool_name == "wait_for":
        if re.search(r'timed out waiting for "Count [0-9]+"', message):
            return "counter timeout"
        if "event-driven wait_for response interrupted" in message:
            return "reader interrupted"
    return "unknown"


def check_rows(result, targets):
    rows = result["results"]
    require([r["target"] for r in rows] == targets, "Unexpected device selection or order")
    for row in rows:
        if not row["ok"]:
            name = row.get("tool") or row.get("phase") or "install"
            index = row.get("failed_step")
            position = f" step {index}" if type(index) is int and index > 0 else ""
            raise RuntimeError(f"{row['target']} failed at {name}{position} ({failure_reason(row, name)})")


def step(name, **args):
    return {"name": name, "arguments": args}


def counter(value):
    return step("wait_for", label=f"Count {value}", timeout_ms=30000)


def counter_pid(adb, row):
    try:
        pid = emulator_query(adb, row, "pidof", PACKAGE).strip()
    except subprocess.CalledProcessError as exc:
        raise RuntimeError(f"No counter process confirmed on {row['target']} (adb exit {exc.returncode})") from exc
    require(pid.isdigit(), f"Expected one running counter process on {row['target']}")
    return pid


def verify_repeat(agent, url, live, args, value, *, digest, selected=None, changed=False):
    """Check identical installs in Studio and restore only the changed app over MCP."""
    selected = recipients(live) if selected is None else selected
    pins = {row["target"]: row["session"] for row in selected}
    require_same_build(args.apk, digest)
    keep = selected[:-1] if changed else selected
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
    return {"seconds": elapsed, "unchanged": list(before), "preserved_counter": value if before else None,
            "installed": [name for name in pins if name not in before]}


def trim_selected(agent, selected):
    """Only trim the selected, managed sessions after recording a baseline."""
    require(all(row.get("can_trim_memory") and not row["paused"] for row in selected),
            "Need active Windows emulator jobs to trim after warmup")
    before = measure_group(agent, selected)
    require(before.keys() == {s["target"] for s in selected} and
            all(row.get("state") == "ready" and row.get("private_commit_mib") is not None
                for row in before.values()), "Missing Windows memory reading before the trim")
    start = time.perf_counter()
    for row in selected:
        reply = tool(agent, "android_action", action="trim_memory",
                     target=row["target"], session=row["session"])
        require(reply.get("action") == "trim_memory", "Missing trim acknowledgement")
    return {"before": before, "seconds": round(time.perf_counter() - start, 4)}


def run_checks(agent, sessions, steps, input_workers):
    names = list(sessions)
    options = {} if input_workers is None else {"parallelism": input_workers}
    start = time.perf_counter()
    response = tool(agent, "run_matrix", targets=names, sessions=sessions,
                    steps=steps, snapshot={"limit": 32}, preflight=True, **options)
    elapsed = time.perf_counter() - start
    check_rows(response, names)
    width = response.get("parallelism")
    if width is not None:
        require(type(width) is int and 1 <= width <= min(8, len(names)), "Invalid live worker count")
        if input_workers is not None:
            require(width == min(input_workers, len(names)), "Runner ignored the requested worker count")
    return elapsed, response


def verify_after_idle(agent, selected, adb, count, seconds, *, input_workers=None):
    """Check a quiet interval without restarting the app or changing session pins."""
    pins = {row["target"]: row["session"] for row in selected}
    processes = [counter_pid(adb, row) for row in selected]
    previous = {}
    time.sleep(seconds)
    resting, _, _ = fresh_group(agent, pins, previous, active=True)
    elapsed, response = run_checks(agent, pins, [
        counter(count), step("tap_element", label=f"Count {count}"), counter(count + 1),
    ], input_workers)
    # A cached pre-input sample would hide the cost of the new action.
    time.sleep(1.1)
    resumed, _, _ = fresh_group(agent, pins, previous, active=True)
    require([counter_pid(adb, row) for row in selected] == processes,
            "A counter process changed after idle")
    return {"idle_seconds": seconds, "count_before": count, "count_after": count + 1,
            "input_seconds": round(elapsed, 6), "workers": response.get("parallelism"),
            "resting": resting, "resumed": resumed}


def exercise(agent, live, rounds, *, selected=None, trim_after_warmup=False,
             compare_trim_ms=None, adb="adb", reserve=768, input_workers=None):
    chosen = recipients(live) if selected is None else selected
    names = [s["target"] for s in chosen]
    sessions = {s["target"]: s["session"] for s in chosen}

    def run(steps):
        return run_checks(agent, sessions, steps, input_workers)

    # Only the first guest receives the initial tap. Check every other counter.
    _, launch = run([step("launch", id=PACKAGE), counter(0),
                     dict(step("tap_element", label="Count 0"), only=names[:1]),
                     dict(counter(1), only=names[:1])])
    if len(names) > 1:
        run([dict(counter(1), only=names[:1]), dict(counter(0), only=names[1:])])
        run([dict(step("tap_element", label="Count 0"), only=names[1:]), counter(1)])
    checks = {"isolated_counts": [1] + [0] * (len(names) - 1),
              "launch_workers": launch.get("parallelism"), "batch_workers": []}
    seconds = []

    def batch(r):
        steps = []
        for i in range(1 + r * 10, 11 + r * 10):
            steps.extend([step("tap_element", label=f"Count {i}"), counter(i + 1)])
        elapsed, response = run(steps)
        seconds.append(round(elapsed, 4))
        checks["batch_workers"].append(response.get("parallelism"))
        for row in response["results"]:
            values = [e.get("label") for e in row["snapshot"]["elements"]]
            require(f"Count {11 + r * 10}" in values, "Missing final counter value")
        return seconds[-1]

    batch(0)
    if compare_trim_ms is not None:
        previous = {}
        checks["paired_trim"] = farm_pair.compare(
            names, rounds, compare_trim_ms, reserve,
            measure=lambda: fresh_group(agent, sessions, previous, active=True)[0],
            processes=lambda: tuple(counter_pid(adb, row) for row in chosen),
            trim_first=lambda: trim_selected(agent, chosen[:1])["seconds"],
            run_batch=batch)
    else:
        if trim_after_warmup:
            checks["trim_after_warmup"] = {"at_count": 11, **trim_selected(agent, chosen)}
        for r in range(1, rounds):
            batch(r)
    checks.update(verified_per_selection=rounds * 10 + 1, seconds_per_ten=seconds,
                  median_seconds=statistics.median(seconds))
    return checks


def live_recipe(targets, args):
    require(0 <= args.reserve <= 1048576, "Invalid RAM reserve")
    options = {"compact": True, "quick_boot": args.quick_boot}
    gpu = getattr(args, "gpu", None)
    if gpu is not None:
        require(gpu in GPU_MODES, "Invalid GPU mode")
        options["gpu"] = gpu
    memory = getattr(args, "memory_mb", None)
    if memory is not None:
        require(type(memory) is int and 512 <= memory <= 32768, "Invalid guest memory")
        options["memory_mb"] = memory
    devices = {t: {"avd": args.avd, "options": options.copy()} for t in targets}
    farm = {"devices": devices, "reserve_mib": args.reserve, "keep_running": True}
    if args.trim_after_boot:
        farm["trim_after_boot"] = True
    if getattr(args, "budget_shared_ram", False):
        require(args.quick_boot and len(targets) >= 3 and not args.trim_after_boot,
                "The shared RAM budget needs at least three Quick Boot copies without trimming")
        farm["budget_shared_ram"] = True
    if args.pressure_wait_ms is not None:
        require(0 <= args.pressure_wait_ms <= 60000, "Invalid wait for RAM")
        farm["pressure_wait_ms"] = args.pressure_wait_ms
    return farm


def benchmark(args):
    targets = [f"farm-{i + 1}" for i in range(args.copies)]
    requested = requested_recipients(targets, args.recipients, args.select)
    workers = getattr(args, "input_workers", None)
    require(workers is None or (type(workers) is int and 1 <= workers <= 8),
            "Expected 1 to 8 input workers")
    idle = getattr(args, "idle_seconds", 0)
    require(type(idle) is int and (idle == 0 or 2 <= idle <= 600), "Invalid idle interval")
    if args.compare_trim_ms is not None:
        farm_pair.validate_pair(requested, args.rounds, args.compare_trim_ms)
        require(sys.platform == "win32", "Paired trimming needs managed Windows emulators")
    builds = validate_builds(args.apk, args.variant) if args.variant else None
    env = {"MOBILE_IDLE_PAUSE_SECS": "0"}
    if args.reader:
        env["MOBILE_ANDROID_UI_APK"] = str(args.reader.resolve(strict=True))
    farm = live_recipe(targets, args)
    result = {"requested": len(targets), "avd": args.avd, "quick_boot_requested": args.quick_boot,
              "requested_options": farm["devices"][targets[0]]["options"],
              "input_workers": workers,
              "runner_sha256": file_digest(Path(BINARY))}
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
            if args.trim_after_boot:
                require(start["farm"].get("trimmed") == len(owned) and
                        all(r.get("trimmed_after_boot") for r in start["results"] if r["ok"]),
                        "A copy did not restore and trim successfully")
            if farm.get("budget_shared_ram"):
                require(start["farm"].get("budget_shared_ram") is True, "Runner did not accept the shared RAM budget")
                result["shared_allowance_mib"] = {
                    r["target"]: r["shared_allowance_mib"] for r in start["results"]
                    if r["ok"] and r.get("shared_allowance_mib", 0) > 0}
            result["boot_ms"] = {r["target"]: r.get("boot_ms") for r in start["results"] if r["ok"]}
            live = tool(agent, "sessions")["sessions"]
            require({s["target"]: s["session"] for s in live} == owned,
                    "Unexpected, missing or replaced sessions")
            require(all(not s["paused"] and s.get("keep_awake") for s in live),
                    "A guest was not kept awake")
            live.sort(key=lambda s: targets.index(s["target"]))
            selected = recipients(live, requested, report=start)
            if args.trim_after_warmup or args.compare_trim_ms is not None:
                require(all(s.get("can_trim_memory") for s in selected),
                        "The selected devices cannot trim Windows memory")
            before = [installed(args.adb, s) for s in live]
            require(not any(before), "Counter is already installed on the template")
            result["controls"] = [s["target"] for s in live if s not in selected]
            result["targets"] = [s["target"] for s in live]
            result["selected"] = [s["target"] for s in selected]
            result["before"] = before
            result["idle"] = [profile(url, s) for s in live]
            record_group(result, "before_install", agent, selected, args.profile_samples)
            if builds:
                require_same_build(args.apk, builds[0])
            now = time.perf_counter()
            upload = send_apk(url, args.apk, selected)
            result["install_seconds"] = round(time.perf_counter() - now, 3)
            check_rows(upload, result["selected"])
            result["upload_bytes"] = args.apk.stat().st_size
            # Keep the install timing independent of the profiler cache.
            # Sample before pm or a launch can affect the devices.
            if args.profile_samples == 1:
                time.sleep(1.1)
            record_group(result, "after_install", agent, selected, args.profile_samples)
            after = [installed(args.adb, s) for s in live]
            require(after == [s in selected for s in live], "Unexpected package distribution")
            result["after"] = after
            if builds:
                require(upload.get("apk_sha256") == builds[0], "Original APK changed after preflight")
            result["installed_apps"] = verify_upload(agent, live, after, args.apk, upload)
            result["apk_sha256"] = upload["apk_sha256"]
            result["checks"] = exercise(agent, live, args.rounds, selected=selected,
                                        trim_after_warmup=args.trim_after_warmup,
                                        compare_trim_ms=args.compare_trim_ms, adb=args.adb, reserve=args.reserve,
                                        input_workers=workers)
            result["active"] = [profile(url, s) for s in live]
            record_group(result, "measured", agent, selected, args.profile_samples)
            result["active_apps"] = check_apps(agent, live, after, True)
            final = result["checks"]["verified_per_selection"]
            if idle:
                result["stability"] = verify_after_idle(agent, selected, args.adb, final, idle,
                                                        input_workers=workers)
                final = result["stability"]["count_after"]
                check_apps(agent, live, after, True)
            if args.check_reinstall:
                result["repeat"] = verify_repeat(
                    agent, url, live, args, final, digest=result["apk_sha256"], selected=selected)
            if args.variant:
                result["variant_check"] = verify_variant(
                    agent, url, live, args, selected=selected, digests=builds)
                if args.check_reinstall:
                    result["restore_original"] = verify_repeat(
                        agent, url, live, args, final, digest=result["apk_sha256"], selected=selected, changed=True)
            # Keep graphics diagnostics outside the memory and input timings.
            if "gpu" in result["requested_options"]:
                result["renderers"] = {row["target"]: renderer(args.adb, row) for row in live}
            result["adb_read_retries"] = sum(row.get("adb_read_retries", 0) for row in live)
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
    parser.add_argument("--gpu", choices=GPU_MODES,
                        help="Override the compact renderer and record each guest's GLES description after timing")
    parser.add_argument("--memory-mb", type=int, help="Override compact guest memory in MB (512 to 32768)")
    parser.add_argument("--quick-boot", action="store_true", help="Request a matching compact snapshot")
    parser.add_argument("--trim-after-boot", action="store_true",
                        help="Require a verified Windows trim on every admitted Quick Boot copy")
    parser.add_argument("--budget-shared-ram", action="store_true",
                        help="Use verified shared RAM for live Linux ATD copies with file-backed Quick Boot")
    trim = parser.add_mutually_exclusive_group()
    trim.add_argument("--trim-after-warmup", action="store_true",
                      help="Trim only the selected Windows guests after 11 taps and continue exercising them")
    trim.add_argument("--compare-trim-ms", type=int, metavar="MS",
                      help="Select two Windows copies. Trim the first after 11 taps, then sample both after "
                           "each batch, scheduling batch starts MS apart (0–60000)")
    selection = parser.add_mutually_exclusive_group()
    selection.add_argument("--recipients", type=int, metavar="N",
                           help="Send the APK to the first N requested copies")
    selection.add_argument("--select", type=int, nargs="+", metavar="INDEX",
                           help="One-based copy positions in request order, such as 1 3 5")
    parser.add_argument("--check-reinstall", action="store_true",
                        help="Check identical APK skips and restore the original after --variant")
    parser.add_argument("--variant", type=Path)
    parser.add_argument("--reader", type=Path)
    parser.add_argument("--adb", default="adb")
    parser.add_argument("--copies", type=int, default=3)
    parser.add_argument("--reserve", type=int, default=768)
    parser.add_argument("--pressure-wait-ms", type=int,
                        help="Wait up to this many milliseconds in total for free RAM between boots (0–60000)")
    parser.add_argument("--profile-samples", type=int, choices=range(1, 10), default=1,
                        help="Save 1–9 readings of the selected group per stage, with fresh counters for repeats")
    parser.add_argument("--idle-seconds", type=int, default=0,
                        help="After input, idle for 2–600 s and verify one more tap per recipient (0 disables)")
    parser.add_argument("--input-workers", type=int, choices=range(1, 9),
                        help="Limit concurrent launch and input checks without changing the group size")
    parser.add_argument("--rounds", type=int, default=3)
    options = parser.parse_args()
    if options.trim_after_boot and not options.quick_boot:
        parser.error("--trim-after-boot requires --quick-boot")
    if options.trim_after_warmup and options.rounds < 2:
        parser.error("--trim-after-warmup requires at least two rounds")
    implicit_selection = options.recipients is None and options.select is None
    if options.compare_trim_ms is not None and implicit_selection:
        parser.error("--compare-trim-ms requires --select INDEX INDEX or --recipients 2")
    minimum = 3 if implicit_selection else 1
    require(minimum <= options.copies <= 64 and 1 <= options.rounds <= 100, "Invalid group size or number of rounds")
    require(options.apk.is_file() and options.apk.suffix.lower() == ".apk"
            and 0 < options.apk.stat().st_size <= 256 * 1024 * 1024, "Invalid APK")
    if options.variant:
        require(options.variant.is_file() and options.variant.suffix.lower() == ".apk"
                and 0 < options.variant.stat().st_size <= 256 * 1024 * 1024, "Invalid variant APK")
    benchmark(options)
