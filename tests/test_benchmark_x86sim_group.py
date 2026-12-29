"""Verify the group benchmark's accounting without a live device or Linux host."""
import contextlib
import io
import json
from pathlib import Path
from tempfile import TemporaryDirectory
import unittest
from unittest.mock import patch

import benchmark_x86sim_group as bench

SLICE = "/user.slice/user-1000.slice/user@1000.service"
RUNNER = 50


class GroupBenchmarkTest(unittest.TestCase):
    def setUp(self):
        directory = TemporaryDirectory()
        self.addCleanup(directory.cleanup)
        self.root = Path(directory.name)
        for name in ("PROC", "CGROUP"):
            moved = patch.object(bench, name, self.root)
            moved.start()
            self.addCleanup(moved.stop)

    def process(self, pid, comm, parent, group, ticks=(3, 4), start=100, pss=2048):
        folder = self.root / str(pid)
        folder.mkdir(exist_ok=True)
        user, system = ticks
        folder.joinpath("stat").write_text(
            f"{pid} ({comm}) S {parent} 0 0 0 -1 0 0 0 0 0 {user} {system} 0 0 20 0 1 0 {start} 0 0\n")
        folder.joinpath("cgroup").write_text(f"0::{group}\n")
        folder.joinpath("smaps_rollup").write_text(f"0-1 ---p\nRss: 9 kB\nPss: {pss} kB\nPss_Anon: 1024 kB\n")

    def test_each_process_counts_for_one_part(self):
        phone, own = SLICE + "/x86sim.slice/x86sim-7.scope", SLICE + "/app.slice/shell.scope"
        self.process(RUNNER, "mobile-runner", 1, own)
        self.process(60, "x86sim", RUNNER, own)
        self.process(61, "helper", 60, own)
        # A guest name can contain spaces and brackets.
        self.process(70, "Spring) (Board", 1, phone, ticks=(10, 5))
        self.process(71, "ps", 70, phone)
        # A phone that is open on the same host but not part of the test.
        self.process(75, "launchd_sim", 1, SLICE + "/x86sim.slice/x86sim-9.scope")
        self.process(80, "mtlvk", 1, SLICE + "/x86sim.slice/x86sim-mtlvk-1.scope")
        self.process(81, "mtlvk", 1, own)
        # This phone has no scope. The launcher reports the host PID of its guest only.
        self.process(88, "darlingserver", 1, own)
        self.process(89, "mldr", 88, own)
        self.process(90, "launchd_sim", 89, own)
        self.process(91, "helper", 88, own)
        # Neither has this one, which is not part of the test.
        self.process(95, "darlingserver", 1, own)
        self.process(96, "launchd_sim", 95, own)
        self.process(99, "browser", 1, own)
        rows = bench.processes()
        self.assertEqual(rows[70, "100"], dict(comm="Spring) (Board", parent=1, ticks=15, group=phone))
        scopes = bench.scopes_of(rows, {70, 90})
        self.assertEqual(scopes, {phone})
        parts = bench.classify(rows, RUNNER, {90}, scopes)
        self.assertEqual({pid: part for (pid, _), part in parts.items()}, {
            RUNNER: "mobile_runner", 60: "launcher", 61: "launcher", 70: "phones", 71: "phones", 75: "other",
            80: "gpu_helper", 81: "gpu_helper", 88: "phones", 89: "phones", 90: "phones", 91: "phones",
            95: "other", 96: "other", 99: "other"})
        shares = bench.shares(rows, parts)
        self.assertEqual({part: row["Pss"] for part, row in shares.items()},
                         dict(phones=12, gpu_helper=4, launcher=4, mobile_runner=2))
        self.assertEqual(shares["phones"]["Pss_Anon"], 6)

    def test_phone_scopes_show_swap_and_kernel_memory(self):
        scopes = {SLICE + f"/x86sim.slice/x86sim-{i}.scope" for i in (7, 8)}
        for scope in scopes:
            folder = self.root / scope.lstrip("/")
            folder.mkdir(parents=True)
            for name, value in {"memory.current": 300 << 20, "memory.swap.current": 40 << 20,
                                "memory.stat": f"anon {200 << 20}\npagetables {30 << 20}\nthp_split 5"}.items():
                folder.joinpath(name).write_text(f"{value}\n")
        # One of these phones has stopped since.
        scopes.add(SLICE + "/x86sim.slice/x86sim-9.scope")
        self.assertEqual(bench.held(scopes), dict(
            phones=3, current=600, swapped=80, anon=400, shmem=0, file=0, pagetables=60, kernel_stack=0, slab=0))

    def test_settings_leave_out_secrets_and_paths(self):
        env = dict(MOBILE_X86SIM_BIN="/home/name/x86sim", X86SIM_KSM="1", MOBILE_API_KEY="hidden", HOME="/home/name",
                   MOBILE_RUNNER_HOME="C:\\Users\\name")
        with patch.dict(bench.os.environ, env, clear=True):
            self.assertEqual(bench.settings(), dict(
                MOBILE_RUNNER_HOME="(a path)", MOBILE_X86SIM_BIN="(a path)", X86SIM_KSM="1"))

    def test_a_process_that_exits_is_skipped(self):
        self.process(70, "app", 1, "/")
        (self.root / "71").mkdir()
        rows = bench.processes()
        self.assertEqual(list(rows), [(70, "100")])
        (self.root / "70/smaps_rollup").unlink()
        self.assertEqual(bench.shares(rows, {(70, "100"): "phones"})["phones"]["Pss"], 0)

    def test_idle_disk_wait_and_steal_are_not_work(self):
        (self.root / "stat").write_text("cpu  50 1 20 300 30 2 3 40 10 0\ncpu0 1 1 1 1 1 1 1 1 1 1\n")
        self.assertEqual(bench.host_ticks(), 76)

    def test_the_report_names_every_phase(self):
        cores = dict.fromkeys(bench.PARTS, 0.25)
        answer = dict(first=bench.spread([30, 10, 20]), next=bench.spread([5]))
        self.assertEqual(answer["first"], dict(n=3, median_ms=20, p95_ms=30, max_ms=30))
        report = dict(start=dict(started=2), host=dict(launcher=["x86sim 0.23.0"]),
                      phases=dict(awake=dict(cores=cores, memory=dict(MemAvailable=4096), paused=0)),
                      answers=dict(awake=dict(together=bench.spread([44])), just_paused=answer))
        table = bench.table(report)
        for text in ("2 phones", "x86sim 0.23.0", "4096", "awake together", "just_paused first", "just_paused next"):
            self.assertIn(text, table)

    def run_script(self, host, *args):
        """Run the whole script against a made-up host. Its report."""
        out = self.root / "new folder" / "report.json"
        quiet = contextlib.redirect_stdout(io.StringIO()), contextlib.redirect_stderr(io.StringIO())
        with patch.multiple(bench, Runner=host.runner, time=host, processes=dict, host_ticks=lambda: 0, gpu=lambda: None,
                            memory=lambda: dict(MemAvailable=4096), describe_host=lambda _: dict(launcher=["x86sim"])), \
                patch.object(bench.Group, "guests", lambda _, phones: {phone: {1} for phone in phones}), \
                patch.object(bench.sys, "argv", ["bench", "mobile-runner", *host.phones, "--out", str(out), *args]), \
                quiet[0], quiet[1] as errors:
            try:
                bench.main()
            finally:
                self.errors = errors.getvalue()
                self.report = json.loads(out.read_text()) if out.exists() else None
        return self.report

    def test_every_phase_measures_the_state_it_names(self):
        # With this many phones and slow answers, a round takes longer than a short rest.
        host = Host([f"λ {i}" for i in range(44)], answer=1.5)
        report = self.run_script(host, "--settle", "5", "--seconds", "5")
        self.assertEqual({phase: row["paused"] for phase, row in report["phases"].items()},
                         dict(awake=0, asleep=44, asleep_a_while=44))
        awake, slept, paused = (report["answers"][phase] for phase in ("awake", "asleep_a_while", "just_paused"))
        self.assertEqual((awake["first"]["n"], awake["first"]["max_ms"]), (132, 1500))
        self.assertEqual((slept["first"]["n"], slept["first"]["median_ms"]), (44, 1500 + host.WAKE + host.COMPRESSED))
        # No phone waits long enough for x86Sim to compress it before its turn.
        self.assertEqual((paused["first"]["n"], paused["first"]["max_ms"]), (44, 1500 + host.WAKE))
        self.assertEqual({row["next"]["max_ms"] for row in (awake, slept, paused)}, {1500})
        self.assertNotIn("stopped_by", report)
        self.assertEqual(host.closed, 1)

    def test_a_phone_in_the_wrong_state_ends_the_run_and_keeps_the_rest(self):
        host = Host(["one", "two"], answer=0.1)
        host.sleeper = "bench-2"
        with self.assertRaisesRegex(RuntimeError, "Not awake before the call: bench-2"):
            self.run_script(host)
        self.assertEqual(list(self.report["phases"]), ["awake"])
        self.assertEqual(self.report["phases"]["awake"]["paused"], 1)
        self.assertEqual(self.report["stopped_by"], "RuntimeError: Not awake before the call: bench-2")
        self.assertEqual(host.closed, 1)

    def test_the_report_leaves_out_names_and_personal_paths(self):
        host = Host(["a", "a b", "gone"], answer=0.1)
        host.failed["gone"] = ("x86Sim phone 'gone' is not installed in /home/name/x86sim/devices (a, a b and gone-2), "
                               "see C:\\Users\\name\\log.txt or /proc/sys/fs/inotify/max_user_instances")
        host.refusal = f"a b runs without its own systemd scope at {Path.home()}/My phones/a"
        report = self.run_script(host)
        self.assertEqual(report["start"]["errors"], [
            "x86Sim phone 'phone-3' is not installed in (a path) (phone-1, phone-2 and phone-3-2), "
            "see (a path) or /proc/sys/fs/inotify/max_user_instances"])
        self.assertEqual(report["pause_refused"], "phone-2 runs without its own systemd scope at (a path) phones/phone-1")
        self.assertEqual(list(report["phases"]), ["awake"])

    def test_a_profile_that_perf_cannot_record_is_refused_before_the_phones_start(self):
        for failure in (FileNotFoundError("no perf here"), None):
            host = Host(["one"], answer=0.1)
            done = bench.subprocess.CompletedProcess([], 255, "", "Error:\nno perf here\n")
            with patch.object(bench.subprocess, "run", side_effect=failure, return_value=done):
                with self.assertRaises(SystemExit):
                    self.run_script(host, "--perf", "5")
            self.assertRegex(self.errors, "perf is not usable here: .*no perf here")
            self.assertIsNone(self.report)
            self.assertEqual(host.closed, 0)

    def test_phones_that_may_still_run_are_mentioned(self):
        host = Host(["one"], answer=0.1)
        host.exit_code = 1
        self.run_script(host)
        self.assertIn("Mobile Runner ended with 1. Check that the phones are off", self.errors)


class Host:
    """A clock, and a Mobile Runner whose phones pause after their idle delay."""
    WAKE, COMPRESSED = 40, 300

    def __init__(self, phones, answer):
        self.phones, self.answer, self.now = phones, answer, 1000
        self.last, self.failed, self.refusal, self.sleeper = {}, {}, None, None
        self.exit_code = self.closed = 0

    def runner(self, _command):
        self.process = bench.argparse.Namespace(pid=RUNNER)
        return self

    def monotonic(self):
        return self.now

    def sleep(self, seconds):
        self.now += seconds

    def paused(self, target):
        """For how long this phone has been paused."""
        return 1 if target == self.sleeper else max(0, self.now - self.last[target] - self.delay)

    def tool(self, name, args=None, _timeout=0):
        if name == "run_matrix":
            self.delay = args["farm"]["idle_pause_secs"]
            rows = []
            for target, device in args["farm"]["devices"].items():
                error = self.failed.get(device["x86sim"])
                rows.append(dict(target=target, ok=not error, error=error, boot_ms=9))
                self.now += 10
                if not error:
                    self.last[target] = self.now
            return dict(results=rows, ok=not self.failed), 10
        if name == "sessions":
            rows = [dict(target=target, paused=not self.refusal and self.paused(target) > 0) for target in self.last]
            if self.refusal and any(map(self.paused, self.last)):
                rows[0]["idle_pause_error"] = self.refusal
            return dict(sessions=rows), 1
        target = args["target"]
        if name == "pause_device":
            self.last[target] = self.now - self.delay - 0.001
            return None, 1
        slept = self.paused(target)
        ms = self.answer * 1000 + (self.WAKE if slept else 0) + (self.COMPRESSED if slept > 60 else 0)
        self.now += ms / 1000
        self.last[target] = self.now
        return None, ms

    def together(self, name, calls):
        start = self.now
        for args in calls:
            self.now = start
            self.tool(name, args)

    def close(self, _timeout):
        self.closed += 1
        return self.exit_code


if __name__ == "__main__":
    unittest.main()
