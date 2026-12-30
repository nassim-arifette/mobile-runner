"""Measure a live group of x86Sim phones at rest, asleep, and when it wakes.

Run this on the Linux or WSL host that runs x86Sim, with powered-off test
profiles. It starts only the named phones and stops them at the end. It
changes no host setting. See setup/x86sim/README.md.
"""
import argparse
from concurrent.futures import ThreadPoolExecutor
import contextlib
import gzip
import json
import os
from pathlib import Path, PurePosixPath
import platform
import queue
import re
import shutil
import statistics
import subprocess
import sys
import threading
import time

APP = "org.example.mobilercounter"
PROC = Path("/proc")
CGROUP = Path("/sys/fs/cgroup")
PARTS = ("phones", "gpu_helper", "launcher", "mobile_runner", "other")


class Refused(RuntimeError):
    pass


class Runner:
    """Mobile Runner over stdio. Calls can overlap."""

    def __init__(self, command):
        # Ctrl-C reaches only this script. It then lets Mobile Runner stop the phones.
        self.process = subprocess.Popen(command, stdin=subprocess.PIPE, stdout=subprocess.PIPE, start_new_session=True)
        self.waiting, self.last, self.lock = {}, 0, threading.Lock()
        threading.Thread(target=self._read, daemon=True).start()
        self.request("initialize", dict(protocolVersion="2025-06-18", capabilities={},
                                        clientInfo=dict(name="group-benchmark", version="1")), 60)
        self._write(dict(jsonrpc="2.0", method="notifications/initialized"))

    def _read(self):
        for line in self.process.stdout:
            now, message = time.perf_counter(), json.loads(line)
            replies = self.waiting.pop(message.get("id"), None)
            if replies:
                replies.put((now, message))
        for replies in list(self.waiting.values()):
            replies.put((0, None))

    def _write(self, message):
        self.process.stdin.write((json.dumps(message) + "\n").encode())
        self.process.stdin.flush()

    def send(self, method, params):
        with self.lock:
            self.last += 1
            replies = self.waiting[self.last] = queue.Queue()
            start = time.perf_counter()
            self._write(dict(jsonrpc="2.0", id=self.last, method=method, params=params))
        return start, replies

    @staticmethod
    def receive(sent, timeout):
        start, replies = sent
        end, message = replies.get(timeout=timeout)
        if message is None:
            raise RuntimeError("Mobile Runner exited")
        result = message.get("result", {})
        if "error" in message or result.get("isError"):
            raise Refused(json.dumps(message.get("error") or result["content"][0].get("text")))
        return result, (end - start) * 1000

    def request(self, method, params, timeout):
        return self.receive(self.send(method, params), timeout)

    def tool(self, name, args=None, timeout=120):
        result, ms = self.request("tools/call", dict(name=name, arguments=args or {}), timeout)
        return result.get("structuredContent"), ms

    def together(self, name, calls, timeout=300):
        """Send one call per phone at the same moment. Milliseconds of each reply."""
        sent = [self.send("tools/call", dict(name=name, arguments=args)) for args in calls]
        return [self.receive(one, timeout)[1] for one in sent]

    def close(self, timeout):
        # End of input makes Mobile Runner stop the phones it started.
        with contextlib.suppress(OSError):
            self.process.stdin.close()
        return self.process.wait(timeout=timeout)


def text(path, default=""):
    try:
        return Path(path).read_text().strip()
    except OSError:
        return default


def processes():
    """CPU ticks, parent and control group of every process, by PID and start time."""
    rows = {}
    for folder in PROC.glob("[0-9]*"):
        with contextlib.suppress(OSError, IndexError, ValueError):
            comm, fields = (folder / "stat").read_text().split("(", 1)[1].rsplit(")", 1)
            fields = fields.split()
            group = (folder / "cgroup").read_text().rsplit("0::", 1)[-1].strip()
            rows[int(folder.name), fields[19]] = dict(
                comm=comm, parent=int(fields[1]), ticks=int(fields[11]) + int(fields[12]), group=group)
    return rows


def scopes_of(rows, guests):
    """The control groups that x86Sim made for these guests. Each holds one phone."""
    groups = {row["group"] for (pid, _), row in rows.items() if pid in guests}
    return {group for group in groups if re.fullmatch(r"x86sim-\d+\.scope", PurePosixPath(group).name)}


def classify(rows, runner, guests, scopes):
    """Sort processes by what they work for. Other phones on the host count as other."""
    parents = {pid: row["parent"] for (pid, _), row in rows.items()}
    names = {pid: row["comm"] for (pid, _), row in rows.items()}

    def line(pid):
        """A process and its ancestors."""
        found = set()
        while pid in parents and pid not in found:
            found.add(pid)
            pid = parents[pid]
        return found

    # The launcher lists the guest processes, but not the server that all of them run under.
    servers = {pid for guest in guests for pid in line(guest) if names[pid] == "darlingserver"}

    def part(pid, row):
        if "mtlvk" in PurePosixPath(row["group"]).name or "mtlvk" in row["comm"]:
            return "gpu_helper"
        above = line(pid)
        if row["group"] in scopes or pid in guests or above & servers:
            return "phones"
        if pid == runner:
            return "mobile_runner"
        return "launcher" if runner in above or row["comm"].startswith("x86sim") else "other"

    return {key: part(key[0], row) for key, row in rows.items()}


def host_ticks():
    # Idle, disk wait and time taken by other virtual machines are not work.
    user, nice, system, _idle, _wait, irq, softirq, _steal = map(
        int, (PROC / "stat").read_text().split("\n", 1)[0].split()[1:9])
    return user + nice + system + irq + softirq


def memory():
    fields = dict(line.split(":", 1) for line in (PROC / "meminfo").read_text().splitlines())
    result = {name: int(fields[name].split()[0]) // 1024 for name in
              ("MemTotal", "MemAvailable", "AnonPages", "Shmem", "Cached", "PageTables", "KernelStack", "SUnreclaim",
               "SwapTotal", "SwapFree")}
    stats = [text(path).split() for path in Path("/sys/block").glob("zram*/mm_stat")]
    if stats:
        # Bytes stored, bytes after compression, and RAM used for them.
        result["zram"] = [sum(int(row[i]) for row in stats) // 2**20 for i in range(3)]
    return result


def shares(rows, parts):
    """Proportional memory by part. Pages shared by phones are split between them."""
    result = {part: dict.fromkeys(("Pss", "Pss_Anon", "Pss_File", "Pss_Shmem", "SwapPss"), 0) for part in PARTS}
    for (pid, _), row in rows.items():
        part = parts[pid, _]
        if part == "other":
            continue
        for line in text(PROC / str(pid) / "smaps_rollup").splitlines():
            name, _sep, value = line.partition(":")
            if name in result[part]:
                result[part][name] += int(value.split()[0])
    del result["other"]
    return {part: {name: value // 1024 for name, value in fields.items()} for part, fields in result.items()}


def held(scopes):
    """What the phones' control groups hold, with the kernel memory that no process shows as its own."""
    total = dict.fromkeys(("current", "swapped", "anon", "shmem", "file", "pagetables", "kernel_stack", "slab"), 0)
    for folder in (CGROUP / group.lstrip("/") for group in scopes):
        stat = dict(line.split() for line in text(folder / "memory.stat").splitlines())
        stat["current"], stat["swapped"] = (text(folder / f"memory.{name}", "0") for name in ("current", "swap.current"))
        for name in total:
            total[name] += int(stat.get(name, 0))
    return dict(phones=len(scopes), **{name: value // 2**20 for name, value in total.items()})


def gpu():
    if not shutil.which("nvidia-smi"):
        return None
    query = ["nvidia-smi", "--query-gpu=name,utilization.gpu,memory.used", "--format=csv,noheader"]
    done = subprocess.run(query, capture_output=True, text=True, timeout=30)
    return done.stdout.strip().splitlines() if done.returncode == 0 else None


def kernel_options():
    """PT_RECLAIM frees the page tables of memory that a phone gave back (Linux 6.14)."""
    for path in ("/proc/config.gz", f"/boot/config-{platform.release()}"):
        with contextlib.suppress(OSError):
            with (gzip.open if path.endswith(".gz") else open)(path, "rt") as config:
                return dict(re.findall(r"^CONFIG_(PT_RECLAIM|KSM|ZRAM)=(\w+)$", config.read(), re.M))
    return None


def settings():
    """The variables that change how the phones run. A path can name the user, so only say that there is one."""
    return {name: "(a path)" if re.search(r"[/\\]", value) else value for name, value in sorted(os.environ.items())
            if name.startswith(("MOBILE_", "X86SIM_", "MTLVK_", "SIMFB_")) and not re.search("TOKEN|SECRET|PASSWORD|KEY", name)}


def profiler(*args):
    """Run perf. The reason if it cannot do that here."""
    try:
        done = subprocess.run(["perf", *args], capture_output=True, text=True)
    except OSError as error:
        return "", str(error)
    return done.stdout, " ".join(done.stderr.split())[:300] or "no reason given" if done.returncode else None


def describe_host(launcher):
    limits = Path("/proc/sys/fs/inotify/max_user_instances")
    return dict(
        kernel=platform.release(), kernel_options=kernel_options(), cpus=os.cpu_count(),
        cpu=next((line.split(":", 1)[1].strip() for line in text(PROC / "cpuinfo").splitlines()
                  if line.startswith("model name")), None),
        memory=memory(), swaps=[row.split()[0].rsplit("/", 1)[-1] for row in text(PROC / "swaps").splitlines()[1:]],
        ksm=text("/sys/kernel/mm/ksm/run"), inotify_instances=text(limits), gpu=gpu(),
        launcher=subprocess.run([*launcher, "--version"], capture_output=True, text=True,
                                timeout=60).stdout.strip().splitlines()[:1],
        settings=settings())


class Group:
    def __init__(self, args):
        self.args, self.report = args, dict(phases={}, answers={})
        runner = str(args.runner.resolve())
        # Mobile Runner knows which launcher it uses.
        self.launcher = [runner, "x86sim"]
        self.report["host"] = describe_host(self.launcher)
        self.runner = Runner([runner, "mcp"])
        self.targets, self.scopes, self.loose, self.profiled = {}, set(), [], False
        # Long enough for the awake sample, and for a phone to wait while the others answer.
        self.delay = args.settle + args.seconds + (args.perf or 0) + 15 + 3 * len(args.phones)

    def say(self, *words):
        print(*words, file=sys.stderr, flush=True)

    def scrub(self, error):
        """An error without the profile names, and without paths, which can name the user."""
        names = {phone: f"phone-{i}" for i, phone in enumerate(self.args.phones, 1)}
        known = "|".join(map(re.escape, sorted(names, key=len, reverse=True)))
        private = (r"(?<![\w.])(?:[A-Za-z]:)?[/\\](?!(?:proc|sys|dev|etc|usr)\b)[^\s\"'`;,()]+"
                   rf"|(?<!\w)(?:{known})(?!\w)")
        return re.sub(private, lambda found: names.get(found[0], "(a path)"), str(error).replace(str(Path.home()), "/~"))

    def guests(self, phones):
        """Host PIDs of each phone."""
        def one(phone):
            done = subprocess.run([*self.launcher, "--phone", phone, "ps", "--json"], capture_output=True, timeout=60)
            with contextlib.suppress(ValueError, KeyError, TypeError):
                return {row["host_pid"] for row in json.loads(done.stdout)["processes"]}
            return set()

        with ThreadPoolExecutor(8) as pool:
            return dict(zip(phones, pool.map(one, phones)))

    def find(self):
        """Find the control group of each phone. A launcher can also start phones without one."""
        rows = processes()
        for phone, pids in self.guests(list(self.targets.values())).items():
            scopes = scopes_of(rows, pids)
            self.scopes |= scopes
            if not scopes:
                self.loose.append(phone)
        self.report["start"].update(scopes=len(self.scopes), without_scope=len(self.loose))

    def start(self):
        args = self.args
        names = {f"bench-{i + 1}": phone for i, phone in enumerate(args.phones)}
        devices = {name: dict(x86sim=phone, x86sim_low_ram=not args.standard_ram) for name, phone in names.items()}
        before = memory()["MemAvailable"]
        farm = dict(devices=devices, keep_running=True, reserve_mib=args.reserve_mib, idle_pause_secs=self.delay)
        reply, ms = self.runner.tool("run_matrix", dict(targets=list(names), steps=[], parallelism=1, farm=farm),
                                     1000 * len(names))
        rows = reply["results"]
        self.targets = {row["target"]: names[row["target"]] for row in rows if row["ok"]}
        self.report["start"] = dict(
            requested=len(names), started=len(self.targets), seconds=round(ms / 1000, 1),
            boot_ms=[row.get("boot_ms") for row in rows if row["ok"]],
            available_mib=[before, memory()["MemAvailable"]],
            errors=[self.scrub(row.get("error")) for row in rows if not row["ok"]])
        self.say(f"{len(self.targets)} of {len(names)} phones started in {ms / 1000:.0f} s")
        if not self.targets:
            raise RuntimeError(f"No phone started: {self.report['start']['errors']}")

    def install(self):
        if not self.args.ipa:
            return
        steps = [dict(name="install", arguments=dict(path=str(self.args.ipa.resolve()))),
                 dict(name="launch", arguments=dict(id=APP)),
                 dict(name="wait_for", arguments=dict(label="Count 0", timeout_ms=30000))]
        reply, _ = self.runner.tool("run_matrix", dict(targets=list(self.targets), steps=steps), 1800)
        if not reply["ok"]:
            raise RuntimeError(f"The counter app did not start: {reply['results']}")
        self.counts = dict.fromkeys(self.targets, 0)

    def restart_delay(self):
        """Let the idle delay of every phone start again at the same moment."""
        self.runner.together("snapshot", [dict(target=target) for target in self.targets])

    def rows(self):
        """The state of each phone. Asking does not wake them."""
        reply, _ = self.runner.tool("sessions")
        return {row["target"]: row for row in reply["sessions"] if row["target"] in self.targets}

    def expect(self, paused, targets):
        rows = self.rows()
        wrong = [target for target in targets if rows[target]["paused"] != paused]
        if wrong:
            raise RuntimeError(f"Not {'paused' if paused else 'awake'} before the call: {', '.join(wrong)}")

    def sample(self, phase, perf=None):
        # Processes of a phone without a scope come and go, so list them again.
        guests = set().union(*self.guests(self.loose).values())
        before, host, start = processes(), host_ticks(), time.monotonic()
        time.sleep(self.args.seconds)
        after, busy, seconds = processes(), host_ticks() - host, time.monotonic() - start
        if perf:
            _, refused = profiler("record", "-a", "-F", "199", "-o", str(self.data()), "--", "sleep", str(perf))
            self.profiled = not refused
            if refused:
                self.say("perf is not usable here:", refused)
        # A phone that is paused now can have been paused during the sample.
        paused = sum(row["paused"] for row in self.rows().values())
        parts = classify(after, self.runner.process.pid, guests, self.scopes)
        used = dict.fromkeys(PARTS, 0)
        for key, row in after.items():
            used[parts[key]] += row["ticks"] - before.get(key, dict(ticks=0))["ticks"]
        tick = os.sysconf("SC_CLK_TCK")
        cores = {part: round(ticks / tick / seconds, 3) for part, ticks in used.items()}
        self.report["phases"][phase] = dict(
            paused=paused, cores=cores, host_cores=round(busy / tick / seconds, 3), memory=memory(), gpu=gpu(),
            shares_mib=shares(after, parts), scopes_mib=held(self.scopes),
            processes=sum(part == "phones" for part in parts.values()))
        self.say(f"{phase}: {paused} paused, {cores}, {memory()['MemAvailable']} MiB available")

    def data(self):
        return self.args.out.with_suffix(".perf")

    def profile(self):
        """Where the CPU time of the awake group went, by process and by file."""
        if not self.profiled:
            return
        for name, keys in (("by_process", "comm"), ("by_file", "comm,dso"), ("by_symbol", "dso,symbol")):
            lines, _ = profiler("report", "-i", str(self.data()), "--stdio", "--sort", keys, "--percent-limit", "0.5")
            self.report.setdefault("perf", {})[name] = [
                " ".join(line.split()) for line in lines.splitlines() if line.strip() and not line.startswith("#")][:60]

    def ask(self, target):
        """One verified answer: a counted tap with the test app, or a full element list."""
        if not self.args.ipa:
            return self.runner.tool("snapshot", dict(target=target))[1]
        count = self.counts[target]
        steps = [dict(name="tap_element", arguments=dict(label=f"Count {count}")),
                 dict(name="wait_for", arguments=dict(label=f"Count {count + 1}", timeout_ms=30000))]
        reply, ms = self.runner.tool("run_matrix", dict(targets=[target], steps=steps))
        if not reply["ok"]:
            raise RuntimeError(f"Unverified tap on {target}: {reply['results']}")
        self.counts[target] += 1
        return ms

    def answers(self, phase, rounds=1):
        """The first answer of each phone in this state, then the next one."""
        times = dict(first=[], next=[])
        for _ in range(rounds):
            if phase == "awake":
                self.restart_delay()
            for target in self.targets:
                # Not all at once. x86Sim compresses the memory of a phone after a minute.
                if phase == "just_paused":
                    self.runner.tool("pause_device", dict(target=target))
                self.expect(phase != "awake", [target])
                times["first"].append(self.ask(target))
                times["next"].append(self.ask(target))
        self.keep(phase, times)

    def answers_together(self, phase, rounds):
        """One answer of every phone, asked for at the same moment."""
        self.expect(phase != "awake", self.targets)
        with ThreadPoolExecutor(len(self.targets)) as pool:
            self.keep(phase, dict(together=[ms for _ in range(rounds) for ms in pool.map(self.ask, self.targets)]))

    def keep(self, phase, times):
        self.report["answers"].setdefault(phase, {}).update({name: spread(values) for name, values in times.items()})
        self.say(f"{phase}: {self.report['answers'][phase]}")

    def fall_asleep(self):
        """Wait for the automatic pause."""
        end = time.monotonic() + self.delay + 60
        while time.monotonic() < end:
            rows = self.rows().values()
            if all(row["paused"] for row in rows):
                return
            refused = next((row["idle_pause_error"] for row in rows if row.get("idle_pause_error")), None)
            if refused:
                raise Refused(refused)
            time.sleep(1)
        raise RuntimeError("The phones did not pause in time")

    def run(self):
        self.start()
        self.find()
        self.install()
        self.restart_delay()
        self.say(f"Resting for {self.args.settle} s")
        time.sleep(self.args.settle)
        self.sample("awake", self.args.perf)
        self.answers("awake", self.args.rounds)
        self.answers_together("awake", self.args.rounds)
        try:
            self.fall_asleep()
        except Refused as refusal:
            self.report["pause_refused"] = self.scrub(refusal)
            self.say("The phones cannot pause:", refusal)
            return
        asleep = time.monotonic()
        self.sample("asleep")
        time.sleep(max(0, asleep + self.args.page_out - time.monotonic()))
        self.sample("asleep_a_while")
        self.answers("asleep_a_while")
        self.answers("just_paused")

    def save(self):
        self.args.out.write_text(json.dumps(self.report, indent=1, ensure_ascii=False) + "\n")

    def close(self):
        code = self.runner.close(60 + 30 * len(self.args.phones))
        if code:
            self.say(f"Mobile Runner ended with {code}. Check that the phones are off: mobile-runner list-x86sim")


def spread(values):
    ordered = sorted(values)
    return dict(n=len(ordered), median_ms=round(statistics.median(ordered), 1),
                p95_ms=round(ordered[min(len(ordered) - 1, int(len(ordered) * .95))], 1), max_ms=round(ordered[-1], 1))


def table(report):
    lines = [f"{report['start']['started']} phones, launcher {report['host']['launcher']}", "",
             f"{'cores':16}" + "".join(f"{part:>15}" for part in PARTS) + f"{'free MiB':>12}{'paused':>9}"]
    for phase, row in report["phases"].items():
        lines.append(f"{phase:16}" + "".join(f"{row['cores'][part]:15.3f}" for part in PARTS)
                     + f"{row['memory']['MemAvailable']:12}{row['paused']:9}")
    lines += ["", f"{'answers':16}{'median ms':>12}{'p95 ms':>10}{'max ms':>10}"]
    for phase, kinds in report["answers"].items():
        for kind, row in kinds.items():
            lines.append(f"{phase + ' ' + kind:22}{row['median_ms']:6}{row['p95_ms']:10}{row['max_ms']:10}")
    return "\n".join(lines)


def main():
    parser = argparse.ArgumentParser(description=__doc__.split("\n\n")[0])
    parser.add_argument("runner", type=Path)
    parser.add_argument("phones", nargs="+", help="powered-off x86Sim test profiles, by exact name")
    parser.add_argument("--ipa", type=Path, help="the counter app, to time verified taps instead of element lists")
    parser.add_argument("--out", type=Path, default=Path("x86sim-group.json"))
    parser.add_argument("--seconds", type=int, default=30, help="length of each CPU sample")
    parser.add_argument("--settle", type=int, default=60, help="rest before the first sample")
    parser.add_argument("--page-out", type=int, default=150,
                        help="wait after the pause. x86Sim starts to move the memory to zram after 60 s")
    parser.add_argument("--rounds", type=int, default=3)
    parser.add_argument("--reserve-mib", type=int, default=768)
    parser.add_argument("--standard-ram", action="store_true", help="do not ask for x86Sim's low memory settings")
    parser.add_argument("--perf", type=int, metavar="SECONDS", help="also record a profile of the whole host")
    args = parser.parse_args()
    # Find out before the phones start.
    if args.perf and (refused := profiler("record", "-a", "-o", os.devnull, "--", "true")[1]):
        parser.error(f"--perf: perf is not usable here: {refused}")
    args.out.parent.mkdir(parents=True, exist_ok=True)
    args.out.touch()
    group = Group(args)
    try:
        group.run()
    except BaseException as error:
        group.report["stopped_by"] = group.scrub(f"{type(error).__name__}: {error}")
        raise
    finally:
        group.save()
        group.close()
        group.profile()
        group.save()
    print(table(group.report))
    print(f"\nFull report: {args.out.resolve()}")


if __name__ == "__main__":
    main()
