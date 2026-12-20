import json
from pathlib import Path
import sys
import tempfile
import unittest

ROOT = Path(__file__).resolve().parents[1]
sys.path[:0] = [str(ROOT / "tools"), str(ROOT / "conformance")]
from inventory import INVENTORY, load, validate
from suite import check_trace, discover, exit_status


class Correspondence(unittest.TestCase):
    def test_all_declarations_are_addressable(self):
        for folder in INVENTORY.iterdir():
            if folder.is_dir():
                _, members = load(folder.name)
                self.assertTrue(discover(folder.name, members))

    def test_discovery_does_not_execute_cases_and_rejects_stale_members(self):
        with tempfile.TemporaryDirectory() as work:
            root = Path(work)
            case = root / "example" / "sdk" / "list.py"
            case.parent.mkdir(parents=True)
            case.write_text("MEMBERS = ['list']\nraise RuntimeError('executed')")
            self.assertEqual(discover("example", {"list": {"namespace": "sdk"}}, root)[0].name, "sdk/list")
            for members in [{}, {"list": {"namespace": "cli"}}]:
                with self.assertRaises(ValueError):
                    discover("example", members, root)

    def test_duplicate_inventory_key_is_an_error(self):
        with tempfile.TemporaryDirectory() as work:
            root = Path(work)
            (root / "target.json").write_text('{"revision":"1","platform":"test","complete":false}')
            (root / "cli.json").write_text('{"launch": {}, "launch": {}}')
            with self.assertRaisesRegex(ValueError, "duplicate"):
                load(".", root)

    def test_missing_bindings_are_allowed_but_unknown_bindings_are_not(self):
        caps = dict(reference_version="1", reference={})
        target = dict(revision="1")
        validate(target, {"new": {}}, caps)
        with self.assertRaises(ValueError):
            validate(dict(revision="2"), {}, caps)
        caps["reference"]["stale"] = {"namespace": "cli"}
        with self.assertRaisesRegex(ValueError, "undeclared"):
            validate(target, {}, caps)

    def test_strict_check_coverage_is_independent_of_execution(self):
        for gaps, expected in [([], 0), (["missing"], 1)]:
            self.assertEqual(exit_status({"a": "not-run"}, gaps, run=False, strict=True, explicit=False), expected)
        self.assertEqual(exit_status({"a": "not-run"}, ["missing"], run=False, strict=False, explicit=False), 0)
        for state in ["skipped", "failed"]:
            self.assertEqual(exit_status({"a": state, "b": "passed"}, [], run=True, strict=True, explicit=False), 1)

    def test_receipts_must_match_harness_member_and_implementation(self):
        ref = {k: {"implementation": {"id": "cli"}} for k in ["launch", "model"]}
        row = dict(harness="sample", capability="launch", implementation="cli", controls=["model"], outcome="handoff_requested")
        check_trace([json.dumps(row)], "sample", ref, ["launch", "model"])
        for change in [dict(harness="other"), dict(controls=[]), dict(implementation="sdk"), dict(outcome="unknown")]:
            with self.assertRaises(ValueError):
                check_trace([json.dumps(row | change)], "sample", ref, ["model"])


if __name__ == "__main__":
    unittest.main()
