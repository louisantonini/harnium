import json
from pathlib import Path
import sys
import tempfile
import unittest

ROOT = Path(__file__).resolve().parents[1]
sys.path[:0] = [str(ROOT / "tools"), str(ROOT / "conformance")]
from inventory import INVENTORY, load, partition, validate
from suite import Case, check_trace, coverage, discover, exit_status


class Correspondence(unittest.TestCase):
    def test_package_revision_is_independent_of_cli(self):
        target = dict(revision="1", sdk={"revision": "2"})
        caps = dict(reference_version="1", interfaces={"sdk": {}}, commands={},
                    compatibility={"sdk": {"check": "package", "revision": "2"}})
        validate(target, {"sdk": {}}, caps)
        caps["compatibility"]["sdk"]["revision"] = "1"
        with self.assertRaisesRegex(ValueError, "revision requirement"):
            validate(target, {"sdk": {}}, caps)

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
            self.assertEqual(discover("example", {"sdk": {"list": {}}}, root)[0].name, "sdk/list")
            for members in [{}, {"cli": {"list": {}}}]:
                with self.assertRaises(ValueError):
                    discover("example", members, root)

    def test_host_and_discovery_interfaces_cannot_enter_inventory(self):
        with tempfile.TemporaryDirectory() as work:
            root = Path(work)
            (root / "target.json").write_text('{"revision":"1","platform":"test","complete":false}')
            for name in ("discovery", "process"):
                path = root / f"{name}.json"
                path.write_text('{}')
                with self.assertRaisesRegex(ValueError, "non-harness"):
                    load(".", root)
                path.unlink()

    def test_duplicate_inventory_key_is_an_error(self):
        with tempfile.TemporaryDirectory() as work:
            root = Path(work)
            (root / "target.json").write_text('{"revision":"1","platform":"test","complete":false}')
            (root / "cli.json").write_text('{"launch": {}, "launch": {}}')
            with self.assertRaisesRegex(ValueError, "duplicate"):
                load(".", root)

    def test_missing_bindings_are_allowed_but_unknown_bindings_are_not(self):
        caps = dict(reference_version="1", compatibility={"cli": {"check": "none"}},
                    interfaces={"cli": {}}, commands={})
        target = dict(revision="1")
        validate(target, {"new": {}}, caps)
        with self.assertRaises(ValueError):
            validate(dict(revision="2"), {}, caps)
        caps["interfaces"]["cli"]["stale"] = {"namespace": "cli"}
        with self.assertRaisesRegex(ValueError, "undeclared"):
            validate(target, {}, caps)

    def test_dropped_binding_cannot_become_a_native_event(self):
        with tempfile.TemporaryDirectory() as work:
            root = Path(work)
            path = root / "example" / "hooks" / "stop.py"
            path.parent.mkdir(parents=True)
            inventory = {"hooks": {"stop": {}}}
            path.write_text("MEMBERS = ['stop']")
            with self.assertRaisesRegex(ValueError, "expected bindings"):
                discover("example", inventory, root, bindings={})
            path.write_text("EVENTS = ['stop']")
            self.assertTrue(discover("example", inventory, root, bindings={})[0].events)
            with self.assertRaisesRegex(ValueError, "expected native events"):
                discover("example", inventory, root, bindings=inventory)
            path.write_text("EVENTS = ['stop']\nMEMBERS = ['stop']")
            with self.assertRaisesRegex(ValueError, "either"):
                discover("example", inventory, root)

    def test_coverage_separates_registration_events_and_current_execution(self):
        scope = {"cli": {"send", "missing", "unknown"}, "hooks": {"send"}}
        bindings = {"cli": {"send": {}, "missing": {}}}
        cases = [Case(Path(name + ".py"), ("send",), (), name.startswith("hooks/"))
                 for name in ("cli/direct", "cli/resume", "hooks/event")]
        results = {case.name: "not-run" for case in cases}
        rows, gaps, counts = coverage(scope, bindings, cases, results)
        self.assertEqual(gaps, ["cli/missing"])
        self.assertEqual(rows["hooks"]["send"]["kind"], "event")
        self.assertEqual(rows["cli"]["unknown"]["kind"], "unbound")
        self.assertEqual(counts, dict(known=4, implemented=2, bindings_with_checks=1,
                                      bindings_passed=0, events_with_checks=1, events_passed=0))
        results.update({"cli/direct": "passed", "hooks/event": "passed"})
        for state in ("skipped", "failed", "passed"):
            results["cli/resume"] = state
            rows, _, counts = coverage(scope, bindings, cases, results)
            self.assertEqual(rows["cli"]["send"]["result"], state)
            self.assertEqual(counts["bindings_passed"], int(state == "passed"))
            self.assertEqual(counts["events_passed"], 1)

    def test_strict_check_coverage_is_independent_of_execution(self):
        for gaps, expected in [([], 0), (["missing"], 1)]:
            self.assertEqual(exit_status({"a": "not-run"}, gaps, run=False, strict=True, explicit=False), expected)
        self.assertEqual(exit_status({"a": "not-run"}, ["missing"], run=False, strict=False, explicit=False), 0)
        for state in ["skipped", "failed"]:
            self.assertEqual(exit_status({"a": state, "b": "passed"}, [], run=True, strict=True, explicit=False), 1)

    def test_receipts_must_match_harness_member_and_implementation(self):
        ref = {k: dict(implementation={"id": "cli"}, command="cli launch", parameter=param)
               for k, param in [("launch", None), ("model", "model")]}
        ref["other"] = dict(ref["model"], command="cli exec")
        row = dict(harness="sample", namespace="cli", binding="launch", implementation="cli", controls=["model"], outcome="handoff_requested")
        check_trace([json.dumps(row)], "sample", "cli", ref, ["launch", "model"])
        for change in [dict(harness="other"), dict(namespace="sdk"), dict(controls=[]), dict(controls=["model", "other"]), dict(binding="model"), dict(implementation="sdk"), dict(outcome="unknown")]:
            with self.assertRaises(ValueError):
                check_trace([json.dumps(row | change)], "sample", "cli", ref, ["model"])

    def test_access_belongs_to_the_command_implementation(self):
        target = dict(revision="1")
        route = dict(id="local", mechanism="stdio")
        command = dict(native_member="send", namespace="rpc", command="rpc send", parameter=None, implementation=route,
                       contract={"command": "rpc send", "inputs": [{"name": "text"}]})
        text = dict(command, native_member="send.text", parameter="text", contract=None)
        members = {"rpc": {"send": {}, "send.text": {}}}
        caps = dict(reference_version="1", commands={"rpc send": "send"}, compatibility={"rpc": {"check": "none"}},
                    interfaces={"rpc": {"send": command, "send.text": text}})
        validate(target, members, caps)
        text["native_member"] = None
        with self.assertRaisesRegex(ValueError, "shadows"):
            validate(target, members, caps)
        del members["rpc"]["send.text"]
        validate(target, members, caps)
        native, derived = partition(caps["interfaces"])
        self.assertEqual(native, {"rpc": {"send": command}})
        self.assertEqual(derived, {"rpc": {"send.text": text}})
        text["native_member"] = "send"
        with self.assertRaisesRegex(ValueError, "undeclared"):
            validate(target, members, caps)
        text["native_member"] = None
        text["implementation"] = dict(route, available=None, reason="requires runtime access")
        validate(target, members, caps)
        for invalid in [dict(id="local"), dict(route, interface="RPC over stdio"), dict(route, mechanism="unix-socket")]:
            text["implementation"] = invalid
            with self.assertRaises(ValueError):
                validate(target, members, caps)

    def test_equal_ids_across_interfaces_stay_independent(self):
        with tempfile.TemporaryDirectory() as work:
            root = Path(work)
            (root / "target.json").write_text('{"revision":"1","platform":"test","complete":false}')
            for ns in ("sdk", "cli"):
                (root / f"{ns}.json").write_text('{"list":{"source":"native","description":"List sessions"}}')
            target, interfaces = load(".", root)
            self.assertEqual(set(interfaces), {"sdk", "cli"})
            entry = dict(native_member="list", namespace="cli", command="cli list", contract={"command": "cli list"},
                         parameter=None, implementation={"id": "shared", "mechanism": "command"})
            caps = dict(reference_version="1", compatibility={"cli": {"check": "none"}},
                        interfaces={"cli": {"list": entry}}, commands={"cli list": "list"})
            validate(target, interfaces, caps)
            with self.assertRaises(ValueError):
                validate(target, {"sdk": interfaces["sdk"]}, caps)
            cli = dict(harness="example", namespace="cli", binding="list", implementation="shared", outcome="observed")
            sdk = dict(cli, namespace="sdk")
            ref = {"list": dict(entry, namespace="sdk", command="sdk list")}
            with self.assertRaises(ValueError):
                check_trace([json.dumps(cli)], "example", "sdk", ref, ["list"])
            check_trace(list(map(json.dumps, [cli, sdk])), "example", "sdk", ref, ["list"])

    def test_mixed_case_rejected_even_with_a_local_member(self):
        with tempfile.TemporaryDirectory() as work:
            root = Path(work)
            case = root / "example" / "sdk" / "list.py"
            case.parent.mkdir(parents=True)
            case.write_text("MEMBERS = ['list', 'launch']")
            with self.assertRaisesRegex(ValueError, "launch"):
                discover("example", {"sdk": {"list": {}}, "cli": {"launch": {}}}, root)

    def test_launch_cannot_establish_hook_delivery(self):
        launch = dict(harness="claude", namespace="cli", binding="launch", hooks=["Stop"], outcome="handoff_requested")
        event = dict(harness="claude", namespace="hooks", event="hook.Stop")
        with self.assertRaises(ValueError):
            check_trace([json.dumps(launch)], "claude", "hooks", {}, ["hook.Stop"])
        check_trace(list(map(json.dumps, [launch, event])), "claude", "hooks", {}, ["hook.Stop"])
        with self.assertRaises(ValueError):
            check_trace([json.dumps(event)], "claude", "hooks", {"hook.Stop": {}}, ["hook.Stop"])


if __name__ == "__main__":
    unittest.main()
