#!/usr/bin/env python3
"""Rules of tools/check-wire-contract.py: what keeps the API version and what
needs a new one. Run: python3 tools/test_check_wire_contract.py"""

from __future__ import annotations

import copy
import importlib.util
import unittest
from pathlib import Path

SPEC = importlib.util.spec_from_file_location(
    "check_wire_contract", Path(__file__).with_name("check-wire-contract.py")
)
check = importlib.util.module_from_spec(SPEC)
SPEC.loader.exec_module(check)


def contract() -> dict:
    return {
        "api_version": "0.1",
        "commands": {
            "send": {"args": {"$ref": "#/inputs/Send"}, "reply": {"$ref": "#/outputs/Sent"}},
            "avatar": {"args": {"$ref": "#/inputs/Avatar"}, "reply": "bytes"},
        },
        "events": {"step": {"$ref": "#/outputs/Step"}},
        "inputs": {
            "Send": {
                "type": "object",
                "properties": {
                    "text": {"type": "string"},
                    "method": {"type": "string", "enum": ["direct", "propagated"]},
                },
                "required": ["text"],
            },
            "Avatar": {"type": "object", "properties": {}},
        },
        "outputs": {
            "Sent": {
                "type": "object",
                "properties": {
                    "id": {"type": "string"},
                    "peer": {"anyOf": [{"$ref": "#/outputs/Peer"}, {"type": "null"}]},
                },
                "required": ["id"],
            },
            "Peer": {
                "type": "object",
                "properties": {"hash": {"type": "string"}},
                "required": ["hash"],
            },
            "Step": {
                "type": "object",
                "properties": {"state": {"type": "string", "enum": ["sent", "delivered"]}},
                "required": ["state"],
                "additionalProperties": False,
            },
        },
    }


def breaks(change) -> list[str]:
    old = contract()
    new = copy.deepcopy(old)
    change(new)
    return check.breaking_changes(old, new)


class Additions(unittest.TestCase):
    def test_breaks_need_a_major_from_1_0(self):
        self.assertTrue(check.allows_breaks((0, 8), (1, 0)))
        self.assertTrue(check.allows_breaks((0, 7), (0, 8)))
        self.assertFalse(check.allows_breaks((1, 0), (1, 1)), "N-1: a minor only adds")
        self.assertFalse(check.allows_breaks((1, 3), (1, 3)))
        self.assertTrue(check.allows_breaks((1, 3), (2, 0)))

    def test_unchanged(self):
        self.assertEqual(breaks(lambda c: None), [])

    def test_new_command_and_event(self):
        def change(c):
            c["commands"]["ping"] = {"args": {"type": "object"}, "reply": {"type": "null"}}
            c["events"]["pong"] = {"type": "null"}
        self.assertEqual(breaks(change), [])

    def test_new_optional_argument(self):
        self.assertEqual(breaks(lambda c: c["inputs"]["Send"]["properties"].update(title={"type": "string"})), [])

    def test_new_reply_field(self):
        self.assertEqual(breaks(lambda c: c["outputs"]["Sent"]["properties"].update(at={"type": "number"})), [])

    def test_new_field_inside_an_optional_reply_type(self):
        self.assertEqual(breaks(lambda c: c["outputs"]["Peer"]["properties"].update(name={"type": "string"})), [])

    def test_new_argument_value(self):
        self.assertEqual(breaks(lambda c: c["inputs"]["Send"]["properties"]["method"]["enum"].append("opportunistic")), [])

    def test_documentation(self):
        self.assertEqual(breaks(lambda c: c["outputs"]["Sent"].update(description="What was sent.")), [])


class Breaks(unittest.TestCase):
    def assert_breaks(self, change, fragment):
        found = breaks(change)
        self.assertTrue(any(fragment in line for line in found), found)

    def test_removed_command_and_event(self):
        self.assert_breaks(lambda c: c["commands"].pop("send"), "command send: removed")
        self.assert_breaks(lambda c: c["events"].pop("step"), "event step: removed")

    def test_new_required_argument(self):
        def change(c):
            c["inputs"]["Send"]["properties"]["to"] = {"type": "string"}
            c["inputs"]["Send"]["required"].append("to")
        self.assert_breaks(change, "new required argument")

    def test_argument_now_required(self):
        self.assert_breaks(lambda c: c["inputs"]["Send"]["required"].append("method"), "now required")

    def test_removed_argument_value(self):
        self.assert_breaks(lambda c: c["inputs"]["Send"]["properties"]["method"]["enum"].remove("propagated"), "no longer accepts")

    def test_removed_reply_field(self):
        self.assert_breaks(lambda c: c["outputs"]["Sent"]["properties"].pop("id"), "reply.id: removed")

    def test_reply_field_no_longer_always_sent(self):
        self.assert_breaks(lambda c: c["outputs"]["Sent"]["required"].remove("id"), "no longer always sent")

    def test_new_value_the_host_may_send(self):
        self.assert_breaks(lambda c: c["outputs"]["Step"]["properties"]["state"]["enum"].append("failed"), "may now send")

    def test_reply_may_now_be_null(self):
        self.assert_breaks(lambda c: c["outputs"]["Peer"]["properties"]["hash"].update(type=["string", "null"]), "type")

    def test_new_field_where_apps_reject_unknown_ones(self):
        self.assert_breaks(lambda c: c["outputs"]["Step"]["properties"].update(at={"type": "number"}), "reject unknown")

    def test_bytes_and_json_swapped(self):
        self.assert_breaks(lambda c: c["commands"]["avatar"].update(reply={"type": "null"}), "swapped")

    def test_wider_integer_out(self):
        old = contract()
        old["outputs"]["Sent"]["properties"]["count"] = {"type": "integer", "format": "uint8"}
        new = copy.deepcopy(old)
        new["outputs"]["Sent"]["properties"]["count"]["format"] = "uint16"
        self.assertTrue(check.breaking_changes(old, new))


if __name__ == "__main__":
    unittest.main()
