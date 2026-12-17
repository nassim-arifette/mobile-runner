"""Check the vphone benchmark's safety and fallback without a device."""
from types import SimpleNamespace
import unittest
from unittest.mock import Mock, call, patch

import benchmark_vphone as bench


@patch.object(bench, "emit")
@patch.object(bench, "visual_check")
class VphoneTest(unittest.TestCase):
    def setUp(self):
        self.args = SimpleNamespace(phone="template", ipa="counter.ipa", ready_seconds=120,
                                    rounds=2, visual_check=True)
        self.agent = Mock()
        self.events = []

        def request(name, **kwargs):
            self.events.append(name)
            if name == "boot_vphone":
                return {"engine": "vphone", "disposable": True}
            if name == "sessions":
                return []

        self.agent.request.side_effect = request

    def test_refuse_non_disposable(self, visual, emit):
        self.agent.request.side_effect = [{"engine": "vphone"}, {}, []]
        with self.assertRaisesRegex(RuntimeError, "disposable"):
            bench.run(self.agent, self.args)
        self.assertEqual(self.agent.request.call_args_list, [
            call("boot_vphone", path="template", disposable=True),
            call("stop", timeout=60), call("sessions", timeout=15),
        ])
        visual.assert_not_called()

    def test_visual_result_is_not_a_latency_trial(self, visual, emit):
        self.agent.request.side_effect = [
            {"engine": "vphone", "disposable": True}, {}, {}, {},
            RuntimeError("Unknown method"), {}, [],
        ]
        with self.assertRaisesRegex(RuntimeError, "Unknown method"):
            bench.run(self.agent, self.args)
        visual.assert_called_once_with(self.agent)
        self.agent.increment.assert_not_called()
        self.assertEqual([c.args[0] for c in emit.call_args_list],
                         ["starting", "unverified", "stopped"])

    def test_no_visual_tap_after_lost_reply(self, visual, emit):
        self.agent.increment.side_effect = TimeoutError("Lost tap result")
        with self.assertRaisesRegex(TimeoutError, "Lost tap result"):
            bench.run(self.agent, self.args)
        visual.assert_not_called()
        self.agent.increment.assert_called_once()
        self.assertEqual(self.events[-2:], ["stop", "sessions"])

    def test_guest_error_code_survives_visual_check(self, visual, emit):
        self.agent.request.side_effect = [
            {"engine": "vphone", "disposable": True}, {}, {}, {},
            RuntimeError("vphoned HTTP 400: AX element query failed (-25215)"), {}, [],
        ]
        with self.assertRaisesRegex(RuntimeError, "-25215"):
            bench.run(self.agent, self.args)
        event, = [c.kwargs for c in emit.call_args_list if c.args[0] == "unverified"]
        self.assertEqual(event["ax_code"], -25215)
        self.assertFalse(event["comparable"])
        self.assertEqual(event["verified_rounds"], 0)
        visual.assert_called_once_with(self.agent)

    def test_success_excludes_warmup(self, visual, emit):
        self.agent.increment.side_effect = [{"a": 300}, {"a": 20}, {"a": 10}]
        bench.run(self.agent, self.args)
        summary, = [c.kwargs for c in emit.call_args_list if c.args[0] == "summary"]
        self.assertEqual(summary["by_target"]["a"], dict(n=2, median_ms=15, p95_ms=20))
        visual.assert_not_called()


if __name__ == "__main__":
    unittest.main()
