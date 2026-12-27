"""Exercise managed selectors against Appium fixtures. No SDK or live devices.

Run python tests/selector_flow.py PATH_TO_BINARY.
"""
import json
import threading
import unittest

from protocol import Agent, LoopbackServer, Remote

GESTURE = {"x": 20, "y": 120, "to_x": 20, "to_y": 40}


def screen(status):
    return (
        '<App><Button type="XCUIElementTypeButton" x="0" y="0" width="50" height="20" '
        'name="first" label="Delete"/><Button type="XCUIElementTypeButton" '
        'name="locked" label="Locked" enabled="false" x="10" y="60" width="20" height="10"/>'
        + '<Text name="unrelated"/>' * 254
        + '<Button type="XCUIElementTypeButton" x="30" y="100" width="20" height="10" '
        'name="second" label="Delete"/><Text type="XCUIElementTypeStaticText" '
        f'name="status" label="{status}"/></App>'
    )


class Tree(Remote):
    def do_POST(self):
        if not self.path.endswith("/execute/sync"):
            return super().do_POST()
        body = json.loads(self.rfile.read(int(self.headers["Content-Length"])))
        if body["script"] == "mobile: deviceScreenInfo":
            return self.reply({"scale": 2})
        if body["script"] == "mobile: dragFromToForDuration":
            self.server.swipes.append(body["args"][0])
        elif body["script"] == "mobile: tap":
            self.server.taps.append((self.path, body["args"][0]))
        else:
            return self.send_error(400)
        self.reply(None)

    def do_GET(self):
        if not self.path.endswith("/source"):
            self.send_error(404)
            return
        self.server.reads += 1
        self.reply(self.server.frames.pop(0) if len(self.server.frames) > 1 else self.server.frames[0])


class SelectorFlow(unittest.TestCase):
    def setUp(self):
        fixture = self.fixture = LoopbackServer(("127.0.0.1", 0), Tree)
        fixture.taps, fixture.closed, fixture.created = [], [], []
        fixture.fail_close = False
        fixture.swipes = []
        fixture.reads = 0
        fixture.frames = [screen("Cart")]
        threading.Thread(target=fixture.serve_forever, daemon=True).start()
        self.addCleanup(fixture.server_close)
        self.addCleanup(fixture.shutdown)
        self.agent = Agent("--studio", {"MOBILE_APPIUM_URL": f"http://127.0.0.1:{fixture.server_port}"})
        self.addCleanup(self.agent.close)
        self.url = self.agent.studio_url()
        self.ok("connect_ios", device="fixture")

    def ok(self, name, **args):
        reply = self.agent.tool(name, **args)
        self.assertNotIn("isError", reply)
        value = json.loads(reply["content"][0]["text"])
        self.assertEqual(reply["structuredContent"], value)
        return value

    def test_guarded_tap_rejects_a_changed_page_and_uses_one_fresh_tree_for_the_hit(self):
        session = json.loads(self.agent.tool("sessions")["content"][0]["text"])[0]["session"]
        projection = {"selector": {"role": "button"}, "offset": 1, "limit": 2}
        page = self.ok("snapshot", session=session, **projection)
        self.assertIn("second", [row["id"] for row in page["elements"]])
        before = self.fixture.reads
        args = dict(selector={"id": "second"}, session=session, if_tag=page["tag"], snapshot=projection,
                    expect={"visible": {"label": "Saved ✓ 東京"}}, timeout_ms=0)
        self.fixture.frames = [screen("Cart").replace('x="30"', 'x="44"')]
        failure = self.agent.tool("tap_and_observe", **args)
        self.assertTrue(failure["isError"])
        self.assertEqual(failure["structuredContent"]["error"]["code"], "SNAPSHOT_CHANGED")
        self.assertEqual(self.fixture.taps, [])
        self.assertEqual(self.fixture.reads, before + 1)
        self.fixture.frames = [screen("Cart"), screen("Saved ✓ 東京")]
        receipt = self.ok("tap_and_observe", **args)
        self.assertTrue(receipt["tapped"] and receipt["matched"])
        self.assertFalse(receipt["changed"])
        self.assertEqual(self.fixture.reads, before + 3)
        self.assertEqual(len(self.fixture.taps), 1)

    def test_guarded_tap_never_uses_an_unseen_match_or_an_unpinned_session(self):
        session = json.loads(self.agent.tool("sessions")["content"][0]["text"])[0]["session"]
        page = self.ok("snapshot", limit=1)
        args = dict(selector={"id": "second"}, if_tag=page["tag"], snapshot={"limit": 1})
        previous_reads = self.fixture.reads
        for changes in ({"session": session + 1}, {}, {"session": session, "if_tag": "BAD"},
                        {"session": session, "if_tag": None}, {"session": session, "selector": None, "x": 1, "y": 2},
                        {"session": session, "snapshot": {"previous": "ffffffffffffffff"}}):
            reply = self.agent.tool("tap_and_observe", **{**args, **changes})
            self.assertTrue(reply.get("isError"), reply)
        step = {"name": "tap_and_observe", "arguments": args}
        for pins in ({}, {"sessions": {}}):
            reply = self.agent.tool("run_matrix", targets=["main"], steps=[step], **pins)
            self.assertTrue(reply.get("isError"), reply)
        self.assertEqual(self.fixture.reads, previous_reads)
        result = self.ok("run_matrix", targets=["main"], steps=[step], sessions={"main": session})
        self.assertEqual(result["results"][0]["code"], "ELEMENT_OUTSIDE_SNAPSHOT")
        self.assertEqual(self.fixture.reads, previous_reads + 1)
        self.assertEqual(self.fixture.taps, [])

    def test_guarded_tap_checks_the_requested_occurrence_even_when_rows_are_identical(self):
        session = json.loads(self.agent.tool("sessions")["content"][0]["text"])[0]["session"]
        row = '<Button type="XCUIElementTypeButton" name="item" x="30" y="12" width="10" height="10"/>'
        self.fixture.frames = [f"<App>{row}{row}</App>"]
        view = {"selector": {"id": "item"}, "offset": 1, "limit": 1}
        page = self.ok("snapshot", session=session, **view)
        self.assertEqual(len(page["elements"]), 1)
        args = dict(session=session, if_tag=page["tag"], snapshot=dict(view, previous=page["tag"]), timeout_ms=0)
        error = self.agent.tool("tap_and_observe", selector={"id": "item", "occurrence": 0}, **args)
        self.assertEqual(error["structuredContent"]["error"]["code"], "ELEMENT_OUTSIDE_SNAPSHOT")
        self.assertEqual(self.fixture.taps, [])
        result = self.ok("tap_and_observe", selector={"id": "item", "occurrence": 1}, **args)
        self.assertTrue(result["tapped"])
        self.assertEqual(len(self.fixture.taps), 1)

    def test_invalid_guard_on_a_later_step_prevents_the_entire_matrix(self):
        session = json.loads(self.agent.tool("sessions")["content"][0]["text"])[0]["session"]
        earlier = {"name": "tap", "arguments": {"x": 1, "y": 2}}
        for tag in (None, "BAD", "CAFEBABEABCDABCD"):
            guarded = {"name": "tap_and_observe", "arguments": {"if_tag": tag, "selector": {"id": "second"}}}
            reply = self.agent.tool("run_matrix", targets=["main"], sessions={"main": session},
                                    steps=[earlier, guarded], preflight=False)
            self.assertTrue(reply.get("isError"), reply)
        self.assertEqual(self.fixture.reads, 0)
        self.assertEqual(self.fixture.taps, [])

    def test_strict_across_pages_and_explicit_occurrence(self):
        error = self.agent.tool("snapshot", limit=0)
        self.assertEqual(error["structuredContent"]["error"]["code"], "INVALID_ARGUMENT")
        duplicate = self.agent.tool("tap_element", selector={"label": "Delete", "role": "button"})
        self.assertTrue(duplicate.get("isError"))
        self.assertEqual(duplicate["structuredContent"]["error"]["code"], "AMBIGUOUS_SELECTOR")
        self.assertIn("2 visible elements", duplicate["content"][0]["text"])
        for selector in ({"id": "locked"}, {"id": "missing"}, {"id": "second", "occurrence": 1}):
            self.assertTrue(self.agent.tool("tap_element", selector=selector).get("isError"))
        self.assertEqual(self.fixture.taps, [])
        self.ok("tap_element", selector={"label": "Delete", "occurrence": 1})
        self.assertEqual([p for _, p in self.fixture.taps], [{"x": 40, "y": 105}])
        self.assertEqual(self.ok("snapshot", selector={"label": "Delete"}, offset=1)["elements"][0]["id"],
                         "second")

    def test_unrelated_frame_does_not_complete_an_expected_tap(self):
        self.fixture.frames = [screen("Cart"), screen("Loading"), screen("Saved ✓ 東京")]
        result = self.ok("tap_and_observe", selector={"id": "second", "strict": True},
                         snapshot={"limit": 1}, expect={"visible": {"label": "Saved ✓ 東京"}})
        self.assertTrue(result["tapped"] and result["matched"])
        self.assertFalse(result["timed_out"] or result["changed"])
        self.assertEqual(result["observation"]["element"]["id"], "status")
        self.assertTrue(result["snapshot"]["unchanged"])
        self.assertEqual(self.fixture.reads, 3)
        self.assertEqual(len(self.fixture.taps), 1)

    def test_wait_and_timeout_do_not_replay_the_action(self):
        for expect in ({"absent": {"label": "Loading"}}, {"disabled": {"id": "locked"}},
                       {"enabled": {"id": "second"}}):
            self.assertTrue(self.ok("wait_for", expect=expect, timeout_ms=0)["matched"])
        self.assertTrue(self.agent.tool("wait_for", expect={"absent": {"id": "second"}},
                                        timeout_ms=0).get("isError"))
        result = self.ok("tap_and_observe", x=1, y=2, timeout_ms=0, expect={"enabled": {"id": "locked"}})
        self.assertTrue(result["tapped"] and result["timed_out"])
        self.assertFalse(result["matched"])
        self.assertIn("timed out", result["observation_error"])
        self.assertEqual(len(self.fixture.taps), 1)
        self.fixture.frames = [screen("Cart"), "broken xml"]
        failed = self.ok("tap_and_observe", selector={"id": "second"}, expect={"visible": {"id": "ok"}})
        self.assertTrue(failed["tapped"])
        self.assertFalse(failed["matched"])
        self.assertIn("observation_error", failed)
        self.assertEqual(len(self.fixture.taps), 2)

    def test_invalid_queries_rejected_before_source_or_tap(self):
        for args in ({"selector": {}}, {"label": "Delete", "selector": {"id": "first"}},
                     {"selector": {"id": "first", "strict": True, "occurrence": 1}},
                     {"selector": {"id": "first", "typo": 1}}, {"x": 1, "y": 2, "expect": {"absent": {}}},
                     {"x": 1, "y": 2, "expect": {"visible": {"label": "A"}, "absent": {"label": "B"}}}):
            self.assertTrue(self.agent.tool("tap_and_observe", **args).get("isError"), args)
        self.assertEqual(self.fixture.taps, [])
        self.assertEqual(self.fixture.reads, 0)

    def test_matrix_stops_after_unmet_expectation(self):
        step = {"name": "tap_and_observe", "arguments": {
            "selector": {"id": "second"}, "timeout_ms": 0, "expect": {"visible": {"id": "done"}},
        }}
        result = self.ok("run_matrix", targets=["main"], steps=[step, step])
        self.assertFalse(result["ok"])
        self.assertIn("do not replay", result["results"][0]["error"])
        self.assertEqual(len(self.fixture.taps), 1)

    def test_matrix_reuses_only_the_matching_frame(self):
        self.fixture.frames = [screen("Saved ✓ 東京"), screen("Next")]
        step = {"name": "wait_for", "arguments": {
            "expect": {"visible": {"label": "Saved ✓ 東京"}}, "timeout_ms": 0,
        }}
        page = {"selector": {"id": "status"}, "limit": 1}
        row = self.ok("run_matrix", targets=["main"], steps=[step], snapshot=page)["results"][0]
        self.assertEqual(row["snapshot"]["elements"][0]["label"], "Saved ✓ 東京")
        self.assertNotIn("observation", row["snapshot"])
        self.assertEqual(self.fixture.reads, 1)
        fresh = self.ok("snapshot", **page)
        self.assertEqual(fresh["elements"][0]["label"], "Next")
        self.assertEqual(self.fixture.reads, 2)

        step["arguments"]["expect"] = {"visible": {"label": "Next"}}
        row = self.ok("run_matrix", targets=["main"], steps=[step],
                      snapshot={**page, "previous": fresh["tag"]})["results"][0]
        self.assertEqual(row["snapshot"], {"unchanged": True, "tag": fresh["tag"]})
        self.assertEqual(self.fixture.reads, 3)

    def test_matrix_intervening_tap_requires_a_fresh_snapshot(self):
        self.fixture.frames = [screen("Cart"), screen("Deleted")]
        steps = [
            {"name": "wait_for", "arguments": {"expect": {"visible": {"label": "Cart"}}}},
            {"name": "tap", "arguments": {"x": 1, "y": 2}},
        ]
        result = self.ok("run_matrix", targets=["main"], steps=steps,
                         snapshot={"selector": {"id": "status"}})
        self.assertEqual(result["results"][0]["snapshot"]["elements"][0]["label"], "Deleted")
        self.assertEqual((self.fixture.reads, len(self.fixture.taps)), (2, 1))

    def test_matrix_tap_projects_the_matched_frame_for_its_caller(self):
        self.fixture.frames = [screen("Cart"), screen("Saved ✓ 東京"), screen("Later")]
        step = {"name": "tap_and_observe", "arguments": {
            "selector": {"id": "second"}, "snapshot": {"limit": 1},
            "expect": {"visible": {"label": "Saved ✓ 東京"}}, "timeout_ms": 0,
        }}
        result = self.ok("run_matrix", targets=["main"], steps=[step],
                         snapshot={"selector": {"id": "status"}})
        element = result["results"][0]["snapshot"]["elements"][0]
        self.assertEqual((element["id"], element["label"]), ("status", "Saved ✓ 東京"))
        self.assertEqual((self.fixture.reads, len(self.fixture.taps)), (2, 1))

    def test_matrix_change_detection_keeps_its_own_baseline(self):
        step = {"name": "tap_and_observe", "arguments": {
            "x": 1, "y": 2, "snapshot": {"limit": 1}, "timeout_ms": 0,
        }}
        # An unchanged first row still belongs in the requested full reply.
        result = self.ok("run_matrix", targets=["main"], steps=[step], snapshot={"limit": 1})
        self.assertEqual(result["results"][0]["snapshot"]["elements"][0]["id"], "first")
        self.assertEqual((self.fixture.reads, len(self.fixture.taps)), (2, 1))
        # A change-only tap cannot compare tags from different projections.
        result = self.ok("run_matrix", targets=["main"], steps=[step],
                         snapshot={"selector": {"id": "status"}})
        self.assertEqual(result["results"][0]["snapshot"]["elements"][0]["id"], "status")
        self.assertEqual((self.fixture.reads, len(self.fixture.taps)), (5, 2))

    def test_scroll_inspects_first_and_never_taps(self):
        row = self.ok("scroll_until", selector={"id": "second"}, **GESTURE)
        self.assertEqual((row["found"], row["reason"], row["swipes"]), (True, "matched", 0))
        self.assertEqual(row["observation"]["element"]["label"], "Delete")
        self.assertEqual(self.fixture.swipes, [])
        self.fixture.frames = [screen("Cart"), screen("Cart"), screen("Next ✓ 東京")]
        row = self.ok("scroll_until", selector={"label": "Next ✓ 東京"}, **GESTURE)
        self.assertEqual((row["found"], row["reason"], row["swipes"]), (True, "matched", 1))
        self.assertEqual(row["observation"]["element"]["id"], "status")
        self.assertEqual(self.fixture.swipes, [
            {"fromX": 10, "fromY": 60, "toX": 10, "toY": 20, "duration": 0.3}
        ])
        self.assertEqual(self.fixture.taps, [])

    def test_scroll_stops_when_stationary_and_honors_the_gesture_cap(self):
        args = dict(selector={"label": "Missing"}, **GESTURE)
        row = self.ok("scroll_until", **args)
        self.assertEqual((row["found"], row["reason"], row["swipes"]), (False, "unchanged", 1))
        self.assertEqual(len(self.fixture.swipes), 1)
        # The displayed page stays identical. Only later rows change.
        self.fixture.frames = [screen("Cart"), screen("Next"), screen("Next"), screen("Last")]
        row = self.ok("scroll_until", max_swipes=2, **args)
        self.assertEqual((row["found"], row["reason"], row["swipes"]), (False, "max_swipes", 2))
        self.assertEqual(len(self.fixture.swipes), 3)
        self.assertEqual(self.ok("scroll_until", timeout_ms=0, **args)["reason"], "timeout")
        self.assertEqual(self.ok("scroll_until", max_swipes=0, **args)["reason"], "max_swipes")
        self.assertEqual(len(self.fixture.swipes), 3)

    def test_scroll_rejects_bad_inputs_and_stops_on_lost_observation(self):
        args = dict(selector={"label": "Missing"}, **GESTURE)
        for bad in ({"selector": {}}, {"duration_ms": 19}, {"max_swipes": 21}, {"timeout_ms": 60001},
                    {"to_y": 120}, {"x": -1}, {"unknown": "flag"}, {"selector": {"value": ""}}):
            self.assertTrue(self.agent.tool("scroll_until", **{**args, **bad}).get("isError"), bad)
        self.assertEqual(self.fixture.reads, 0)
        self.assertEqual(self.fixture.swipes, [])
        self.fixture.frames = [screen("Cart"), "broken xml"]
        row = self.ok("scroll_until", **args)
        self.assertEqual((row["found"], row["reason"], row["swipes"]), (False, "observation_error", 1))
        self.assertIn("observation_error", row)
        self.assertEqual(len(self.fixture.swipes), 1)
        self.assertEqual(self.fixture.taps, [])


if __name__ == "__main__":
    unittest.main()
