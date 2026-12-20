"""Verify benchmark accounting without an Apple runtime."""
import errno
import io
import json
import queue
import time
import unittest
from types import SimpleNamespace
from unittest.mock import Mock, patch
from pathlib import Path
from tempfile import TemporaryDirectory

import benchmark_x86sim as bench


class BenchmarkTest(unittest.TestCase):
    @patch.object(bench, "cli")
    def test_release_both_counters_before_installing_demo(self, cli):
        agent = Mock()
        calls = []
        cli.side_effect = lambda *args: calls.append(args)

        def stop_at_install(*args, **kwargs):
            calls.append(args)
            raise RuntimeError("End of setup test")

        agent.call.side_effect = stop_at_install
        with self.assertRaisesRegex(RuntimeError, "End of setup test"):
            bench.scroll_demo(agent, ["a", "b"], ["left", "right"], Path("demo.ipa"))
        self.assertEqual(calls, [
            ("--phone", "left", "terminate", bench.APP),
            ("--phone", "right", "terminate", bench.APP),
            ("a", "install"),
        ])

    def test_require_named_benchmark_scope_for_reclaim(self):
        for path in ["/", "/x86sim.slice/other.scope", "/user.slice/mr-x86sim-run.scope",
                     "/../x86sim.slice/mr-x86sim-run.scope"]:
            with self.subTest(path=path), patch.object(Path, "read_text", return_value=f"0::{path}\n"), \
                    self.assertRaises(RuntimeError):
                bench.benchmark_slice()
        with patch.object(Path, "read_text", return_value="0::/x86sim.slice/mr-x86sim-run.scope\n"), \
                patch.object(bench.os, "access", return_value=True):
            self.assertEqual(bench.benchmark_slice(), Path("/sys/fs/cgroup/x86sim.slice"))

    def test_reclaim_reports_partial_release_without_allowing_swap(self):
        with TemporaryDirectory() as tmp, patch.object(bench, "emit") as emit:
            root = Path(tmp)
            (root / "memory.stat").write_text("file 2097152\nworkingset_refault_file 45\n")
            (root / "memory.events").write_text("oom 0\n")
            (root / "memory.pressure").write_text("full avg10=0.00\n")
            bench.reclaim_cache(root, 1, "single")
            self.assertEqual((root / "memory.reclaim").read_text(), "1M swappiness=0\n")
            self.assertFalse(emit.call_args.kwargs["partial"])
            with patch.object(Path, "write_text", side_effect=OSError(errno.EAGAIN, "partial")):
                bench.reclaim_cache(root, 1, "pair")
            self.assertTrue(emit.call_args.kwargs["partial"])
            with patch.object(Path, "write_text", side_effect=PermissionError), \
                    self.assertRaises(PermissionError):
                bench.reclaim_cache(root, 1, "pair")

    def setUp(self):
        self.client = object.__new__(bench.Counter)
        self.client.seq = 0
        self.client.replies = queue.Queue()
        self.client.proc = SimpleNamespace(stdin=io.BytesIO())

    def reply(self, seq, target, ok=True):
        row = dict(target=target, completed=2 if ok else 1, ok=ok)
        report = dict(ok=ok, results=[row])
        content = [dict(type="text", text=json.dumps(report))]
        self.client.replies.put((time.perf_counter(), json.dumps(dict(id=seq, result=dict(content=content)))))

    def test_out_of_order_targets_have_independent_labels(self):
        counts = {"a": 21, "b": 0}
        self.reply(2, "b")
        self.reply(1, "a")
        self.client.increment(counts, counts)
        self.assertEqual(counts, {"a": 22, "b": 1})
        requests = [json.loads(line) for line in self.client.proc.stdin.getvalue().splitlines()]
        for request, (name, value) in zip(requests, counts.items(), strict=True):
            args = request["params"]["arguments"]
            self.assertEqual(args["targets"], [name])
            self.assertEqual([s["arguments"]["label"] for s in args["steps"]],
                             [f"Count {value - 1}", f"Count {value}"])

    def test_unverified_tap_is_never_retried(self):
        counts = {"a": 1}
        self.reply(1, "a", False)
        with self.assertRaises(RuntimeError):
            self.client.increment(counts, counts)
        self.assertEqual(len(self.client.proc.stdin.getvalue().splitlines()), 1)
        self.assertEqual(counts, {"a": 1})

    def test_reject_misrouted_reply(self):
        self.reply(1, "b")
        with self.assertRaises(RuntimeError):
            self.client.increment({"a": 1}, ["a"])

    @patch.object(bench, "cli")
    def test_refuse_a_running_device_before_setup(self, cli):
        cli.return_value = json.dumps(dict(phones=[dict(name="qa", state="running", installed=True)]))
        with self.assertRaises(RuntimeError):
            bench.check_off(["qa"])

    def test_p95_nearest_rank(self):
        self.assertEqual(bench.timings(range(1, 21)), dict(n=20, median_ms=10.5, p95_ms=19))

    @patch.object(bench, "emit")
    @patch.object(time, "time_ns", return_value=6500 * 1_000_000)
    def test_budget_checks_both_reserves_and_accepts_the_exact_boundary(self, clock, emit):
        with TemporaryDirectory() as directory:
            path = Path(directory) / "host.csv"
            header = "unix_ms,available_mib,commit_free_mib,wsl_working_set_mib\n"
            for ram, commit in [(2240, 2304), (2239, 2304), (2240, 2303)]:
                path.write_text(header + f"3000,{ram},4000,3416\n5000,3500,{commit},3416\n")
                ok = ram == 2240 and commit == 2304
                if ok:
                    bench.check_headroom(path, 1536, budget=(704, 768), target="b")
                else:
                    with self.assertRaisesRegex(bench.MemoryAbort, "Skipped b"):
                        bench.check_headroom(path, 1536, budget=(704, 768), target="b")
                self.assertEqual(emit.call_args.args, ("boot_budget",))
                self.assertEqual(emit.call_args.kwargs["admitted"], ok)
                self.assertEqual(emit.call_args.kwargs["projected_ram_mib"], ram - 704)
                self.assertEqual(emit.call_args.kwargs["projected_commit_mib"], commit - 768)

    @patch.object(bench, "emit")
    @patch.object(bench, "sample", return_value={})
    @patch.object(bench, "measure", return_value=1200)
    @patch.object(bench, "cli", return_value="container-a")
    @patch.object(bench, "windows_snapshot")
    def test_declined_budget_never_starts_that_profile(self, snapshot, cli, measure, sample, emit):
        args = SimpleNamespace(phones=["first", "second"], windows_csv=Path("host.csv"),
                               min_windows_mib=1536, start_budget_mib=(3712, 3584),
                               second_budget_mib=(704, 768), reclaim_mib=0, ipa=Path("counter.ipa"),
                               rounds=20)
        low = dict(min_available_mib=2100, min_commit_free_mib=4100, max_gap_ms=1100)
        high = dict(min_available_mib=5500, min_commit_free_mib=6100, max_gap_ms=1100)
        for initial, targets in [(low, []), (high, ["a"])]:
            snapshot.side_effect = [initial, low, low]
            agent = Mock()
            with self.assertRaises(bench.MemoryAbort):
                bench.run(agent, args)
            self.assertEqual([call.args[0] for call in agent.call.call_args_list
                              if call.args[1] == "start_ios"], targets)

    @patch.object(bench, "emit")
    @patch.object(time, "sleep")
    def test_only_initial_catalog_read_is_repeated(self, sleep, emit):
        agent = Mock()
        agent.call.side_effect = [RuntimeError("x86Sim snapshot: a: no app answers"), None]
        bench.wait_for_catalog(agent, "a")
        self.assertEqual(len(agent.call.call_args_list), 2)
        for request in agent.call.call_args_list:
            self.assertEqual(request.args, ("a", "wait_for"))
            self.assertEqual(request.kwargs["label"], "Sauce Labs Backpack - Black")
            self.assertTrue(0 < request.kwargs["timeout_ms"] <= 60000)
        sleep.assert_called_once()
        emit.assert_called_once_with("catalog_pending", target="a")

    @patch.object(time, "monotonic", side_effect=[0, 0, 61])
    @patch.object(time, "sleep")
    @patch.object(bench, "emit")
    def test_catalog_wait_is_bounded(self, emit, sleep, clock):
        agent = Mock()
        agent.call.side_effect = RuntimeError("x86Sim snapshot: a: no app answers")
        with self.assertRaises(TimeoutError):
            bench.wait_for_catalog(agent, "a")
        agent.call.assert_called_once()

    def test_catalog_errors_are_visible(self):
        agent = Mock()
        agent.call.side_effect = RuntimeError("unrecognized label")
        with self.assertRaisesRegex(RuntimeError, "unrecognized label"):
            bench.wait_for_catalog(agent, "a")
        agent.call.assert_called_once()

    @patch.object(time, "time_ns", return_value=6500 * 1_000_000)
    def test_pair_requires_fresh_samples_above_floor_when_enabled(self, clock):
        bench.check_headroom(None, 0)
        with TemporaryDirectory() as directory:
            path = Path(directory) / "host.csv"
            header = "unix_ms,available_mib,commit_free_mib,wsl_working_set_mib\n"
            path.write_text(header + "2000,2400,2900,1000\n")
            with self.assertRaisesRegex(RuntimeError, "stale"):
                bench.check_headroom(path, 1536)
            path.write_text(header + "3000,1500,2900,1000\n5000,2400,2700,1100\n")
            with self.assertRaisesRegex(RuntimeError, "below"):
                bench.check_headroom(path, 1536)
            bench.check_headroom(path, 1500)

    @patch.object(time, "time_ns", return_value=6500 * 1_000_000)
    def test_memory_window_excludes_old_and_incomplete_rows(self, clock):
        with TemporaryDirectory() as directory:
            path = Path(directory) / "host.csv"
            path.write_bytes(b"unix_ms,available_mib,commit_free_mib,wsl_working_set_mib\r\n"
                             b"500,400,300,1200\r\n2000,2400,2900,\r\n"
                             b"6000,2100,3000,3500\r\n6500,100,100,1")
            self.assertEqual(bench.windows_snapshot(path, 1000), dict(
                samples=2, min_available_mib=2100, min_commit_free_mib=2900, max_gap_ms=4000))
            self.assertIsNone(bench.windows_snapshot(path, 6200))

    @patch.object(time, "time_ns", return_value=6500 * 1_000_000)
    def test_abort_requires_three_distinct_consecutive_fresh_samples(self, clock):
        with TemporaryDirectory() as directory:
            path = Path(directory) / "host.csv"

            def write(samples):
                path.write_text("unix_ms,available_mib,commit_free_mib,wsl_working_set_mib\n"
                                + "".join(f"{stamp},{mib},1200,\n" for stamp, mib in samples))

            write([(1000, 100), (2000, 100), (3000, 100), (7000, 3000)])
            with self.assertRaisesRegex(RuntimeError, "stale"):
                bench.check_emergency(path, 512)
            write([(4000, 100), (4500, 512), (5000, 100), (6000, 100), (6000, 100)])
            bench.check_emergency(path, 512)
            write([(4000, 100), (5000, 100), (6000, 100), (7000, 3000)])
            with self.assertRaisesRegex(RuntimeError, "three consecutive"):
                bench.check_emergency(path, 512)
            path.write_text("unix_ms,available_mib,commit_free_mib,wsl_working_set_mib\n"
                            "4000,3000,350,1200\n5000,3000,200,1200\n6000,3000,175,1200\n")
            with self.assertRaisesRegex(bench.MemoryAbort, "commit capacity"):
                bench.check_emergency(path, 512)

    @patch.object(bench, "check_emergency", side_effect=[None, RuntimeError("low RAM")])
    def test_watch_interrupts_pending_call_without_replay(self, check):
        with self.assertRaisesRegex(RuntimeError, "low RAM"):
            with bench.watch_memory(self.client, Path("host.csv"), 512):
                self.client.batch_calls({"a": ("start_ios", {})}, timeout=5)
        self.assertEqual(check.call_count, 2)
        with self.assertRaisesRegex(RuntimeError, "low RAM"):
            self.client.batch_calls({"b": ("start_ios", {})}, timeout=0)
        self.assertEqual(len(self.client.proc.stdin.getvalue().splitlines()), 1)

    @patch.object(bench, "emit")
    @patch.object(bench, "check_off", return_value=("model", "runtime"))
    @patch.object(bench, "cli", return_value="fixture")
    @patch.object(bench.subprocess, "Popen")
    @patch.object(bench, "Counter")
    @patch.object(bench, "run")
    def test_abort_allows_runner_to_finish_an_inflight_boot(self, run, counter, popen,
                                                          cli, check_off, emit):
        args = SimpleNamespace(phones=["qa"], runner=Path("runner"), windows_csv=None, abort_windows_mib=0)
        proc = popen.return_value.__enter__.return_value
        proc.returncode = 0
        error = bench.MemoryAbort("low RAM")
        counter.return_value.memory_error = error
        run.side_effect = error
        with patch.dict(bench.os.environ, {"MOBILE_X86SIM_BOOT_TIMEOUT_SECS": "720"}), \
                self.assertRaises(bench.MemoryAbort):
            bench.execute(args)
        proc.stdin.close.assert_called_once()
        proc.wait.assert_called_once_with(timeout=810)
        proc.terminate.assert_not_called()
        proc.kill.assert_not_called()
        self.assertEqual(check_off.call_count, 2)

    def test_boot_deadline_matches_the_driver_and_includes_shutdown_time(self):
        with patch.dict(bench.os.environ, {}, clear=True):
            self.assertEqual(bench.ios_call_timeout(), 360)
            for value in ("0", "1801", "invalid"):
                with patch.dict(bench.os.environ, {"MOBILE_X86SIM_BOOT_TIMEOUT_SECS": value}), \
                        self.assertRaises(ValueError):
                    bench.ios_call_timeout()

    @patch.object(bench, "emit")
    @patch.object(bench, "sample", return_value={"pss_mib": None})
    @patch.dict(bench.os.environ, MOBILE_X86SIM_BIN="fixture")
    def test_failed_phase_uses_its_own_host_window(self, sample, emit):
        agent = Mock()
        agent.increment.side_effect = TimeoutError("no response")
        with TemporaryDirectory() as directory:
            path = Path(directory) / "host.csv"
            path.write_text("unix_ms,available_mib,commit_free_mib,wsl_working_set_mib\n"
                            "1000,100,100,\n3000,900,1200,\n5000,200,300,\n")
            with patch.object(time, "time_ns", side_effect=[2_000_000_000, 4_000_000_000]):
                with self.assertRaisesRegex(TimeoutError, "no response"):
                    bench.measure(agent, {"a": 0, "b": 0}, ["one", "two"], "pair", 1,
                                  windows_csv=path)
            emit.assert_called_with("phase_failed", phase="pair", error="TimeoutError",
                                    windows=dict(samples=1, max_gap_ms=1000, min_available_mib=900,
                                                 min_commit_free_mib=1200))
            sample.assert_called_with(["one", "two"], "fixture", mappings=True)
            self.assertNotIn("summary", [call.args[0] for call in emit.call_args_list])

    @patch.object(bench, "emit")
    def test_missing_sampler_keeps_original_exception(self, emit):
        with TemporaryDirectory() as directory:
            with self.assertRaisesRegex(RuntimeError, "startup failed"):
                with bench.phase_window(Path(directory) / "missing.csv", "setup_b"):
                    raise RuntimeError("startup failed")
        emit.assert_called_once_with("phase_failed", phase="setup_b", error="RuntimeError",
                                     windows=None, sampling_error="FileNotFoundError")

    @patch.dict(bench.os.environ, MOBILE_X86SIM_BIN="fixture")
    @patch.object(bench, "emit")
    @patch.object(bench, "sample", return_value=dict(idle_ticks=0, cpu_ticks=0, pss_mib=200))
    def test_progress_does_not_change_endurance_accounting(self, sample, emit):
        elapsed = 0

        def sleep(seconds):
            nonlocal elapsed
            elapsed += seconds

        agent = Mock()
        agent.increment.return_value = {"a": 300, "b": 400}
        with patch.object(time, "monotonic", lambda: elapsed), patch.object(time, "sleep", sleep):
            bench.measure(agent, {"a": 0, "b": 0}, ["one", "two"], "endurance", 0,
                          duration=5, progress_seconds=3)
        progress, = [c.kwargs for c in emit.call_args_list if c.args[0] == "progress"]
        self.assertEqual(progress["seconds"], 4)
        self.assertEqual(progress["iteration"], 3)
        self.assertEqual(progress["by_target"], emit.call_args.kwargs["by_target"])
        self.assertEqual(agent.increment.call_count, 3)

    @patch.dict(bench.os.environ, MOBILE_X86SIM_BIN="fixture")
    @patch.object(bench, "emit")
    @patch.object(bench, "check_off")
    @patch.object(bench, "cli", return_value="fixture")
    @patch.object(bench.subprocess, "Popen")
    @patch.object(bench, "Counter")
    @patch.object(bench, "sample", return_value={})
    def test_host_spans_wait_failure_eof_and_cleanup(self, sample, counter, popen, cli, check_off, emit):
        now = 1000

        def fail_wait(*args, **kwargs):
            nonlocal now
            now = 3000
            raise TimeoutError("guest stalled")

        def wait_exit(timeout):
            nonlocal now
            proc.stdin.close.assert_called_once()
            now = 5000

        def check(phones):
            nonlocal now
            if now == 1000:
                now = 2000
                return "phone", "runtime"
            now = 7000
            raise RuntimeError("cleanup failed")

        counter.return_value.call.side_effect = fail_wait
        counter.return_value.memory_error = None
        proc = popen.return_value.__enter__.return_value
        proc.wait.side_effect = wait_exit
        proc.returncode = 0
        check_off.side_effect = check
        with TemporaryDirectory() as directory:
            path = Path(directory) / "host.csv"
            path.write_text("unix_ms,available_mib,commit_free_mib,wsl_working_set_mib\n"
                            "500,100,1200,\n2500,900,1200,\n4500,400,1200,\n6500,600,1200,\n")
            argv = ["bench", "runner", str(path), "qa", "--windows-csv", str(path)]
            with patch.object(bench.sys, "argv", argv), patch.object(bench.sys, "stderr", io.StringIO()), \
                    patch.object(time, "time_ns", lambda: now * 1_000_000):
                with self.assertRaisesRegex(TimeoutError, "guest stalled"):
                    bench.main()
        failures = [c.kwargs for c in emit.call_args_list if c.args[0] == "phase_failed"]
        self.assertEqual([(r["phase"], r["windows"]["min_available_mib"]) for r in failures],
                         [("setup_a", 900), ("cleanup", 600)])
        emit.assert_called_with("host", windows=dict(samples=3, max_gap_ms=2000,
                                                     min_available_mib=400, min_commit_free_mib=1200))
        proc.wait.assert_called_once_with(timeout=60)
        proc.terminate.assert_not_called()
        proc.kill.assert_not_called()


if __name__ == "__main__":
    unittest.main()
