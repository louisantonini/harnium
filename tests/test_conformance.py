from contextlib import redirect_stdout
import io
import json
import os
from pathlib import Path
import subprocess
import sys
import tempfile
import unittest
from unittest.mock import patch

ROOT = Path(__file__).resolve().parents[1]
from verification.catalog import harness_names, load, partition, validate
from verification.contracts import contracts, validate_contracts
from verification import checks
from verification.suite import OUTCOMES, Case, check_trace, coverage, discover, execute, exit_status


class Correspondence(unittest.TestCase):
    def test_package_revision_is_independent_of_cli(self):
        target = dict(revision="1", sdk={"revision": "2"})
        caps = dict(reference_version="1", interfaces={"sdk": {}}, commands={},
                    compatibility={"sdk": {"check": "package", "revision": "2"}})
        validate(target, {"sdk": {}}, {}, caps)
        caps["compatibility"]["sdk"]["revision"] = "1"
        with self.assertRaisesRegex(ValueError, "revision requirement"):
            validate(target, {"sdk": {}}, {}, caps)

    def test_all_declarations_are_addressable(self):
        for harness in harness_names():
            target, native, derived = load(harness)
            self.assertTrue(discover(harness, native))
            bindings_cases = discover(harness, derived, ROOT / "verification" / "bindings", bindings=derived)
            _, gaps, _ = coverage(derived, derived, bindings_cases, {c.name: "not-run" for c in bindings_cases})
            self.assertEqual(gaps, [])
            validate(target, native, derived, contracts(harness))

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

    def test_missing_bindings_are_allowed_but_unknown_bindings_and_stale_derived_are_not(self):
        caps = dict(reference_version="1", compatibility={"cli": {"check": "none"}},
                    interfaces={"cli": {}}, commands={})
        target = dict(revision="1")
        validate(target, {"new": {"unbound": {}}}, {}, caps)
        with self.assertRaises(ValueError):
            validate(dict(revision="2"), {}, {}, caps)
        with self.assertRaisesRegex(ValueError, "unimplemented derived"):
            validate(target, {}, {"cli": ("stale",)}, caps)
        with self.assertRaisesRegex(ValueError, "unimplemented derived"):
            validate(target, {}, {"other": ("stale",)}, caps)
        caps["interfaces"]["cli"]["stale"] = {"namespace": "cli"}
        with self.assertRaisesRegex(ValueError, "undeclared"):
            validate(target, {}, {}, caps)
        caps["interfaces"]["cli"]["stale"] = {
            "namespace": "cli",

            "command": "cli stale",
            "parameter": None,
            "contract": {"command": "cli stale"},
        }
        with self.assertRaisesRegex(ValueError, "undeclared binding"):
            validate(target, {}, {}, caps)

    def test_dropped_binding_cannot_become_a_native_event(self):
        with tempfile.TemporaryDirectory() as work:
            root = Path(work)
            path = root / "example" / "hooks" / "stop.py"
            path.parent.mkdir(parents=True)
            native = {"hooks": {"stop": {}}}
            path.write_text("MEMBERS = ['stop']")
            with self.assertRaisesRegex(ValueError, "expected bindings"):
                discover("example", native, root, bindings={})
            path.write_text("EVENTS = ['stop']")
            self.assertTrue(discover("example", native, root, bindings={})[0].events)
            with self.assertRaisesRegex(ValueError, "expected native events"):
                discover("example", native, root, bindings=native)
            path.write_text("EVENTS = ['stop']\nMEMBERS = ['stop']")
            with self.assertRaisesRegex(ValueError, "either"):
                discover("example", native, root)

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

    def test_receipts_must_match_harness_member_and_controls(self):
        launch_contract = {
            "command": "cli launch",
            "effect": "launch",
            "inputs": [{"name": "model"}],
            "output": {"mode": "handoff"},
        }
        ref = {
            "launch": dict(command="cli launch", parameter=None, contract=launch_contract),
            "model": dict(command="cli launch", parameter="model", contract=None),
            "other": dict(command="cli exec", parameter="model", contract=None),
        }
        row = dict(harness="sample", namespace="cli", binding="launch", controls=["model"], outcome="handoff_requested")
        check_trace([json.dumps(row)], "sample", "cli", ref, ["launch", "model"])
        for change in [dict(harness="other"), dict(namespace="sdk"), dict(controls=[]), dict(controls=["model", "other"]), dict(binding="model"), dict(outcome="unknown")]:
            with self.assertRaises(ValueError):
                check_trace([json.dumps(row | change)], "sample", "cli", ref, ["model"])

    def test_catalog_classifies_parameter_independently(self):
        target = dict(revision="1")
        command = dict(namespace="rpc", command="rpc send", parameter=None,
                       contract={"command": "rpc send", "inputs": [{"name": "text"}]})
        text = dict(command, parameter="text", contract=None)
        members = {"rpc": {"send": {}, "send.text": {}}}
        caps = dict(reference_version="1", commands={"rpc send": "send"}, compatibility={"rpc": {"check": "none"}},
                    interfaces={"rpc": {"send": command, "send.text": text}})
        validate_contracts(caps)
        validate(target, members, {}, caps)
        del members["rpc"]["send.text"]
        with self.assertRaisesRegex(ValueError, "undeclared binding"):
            validate(target, members, {}, caps)
        derived_decls = {"rpc": ("send.text",)}
        validate(target, members, derived_decls, caps)
        native, derived = partition(caps["interfaces"], members)
        self.assertEqual(native, {"rpc": {"send": command}})
        self.assertEqual(derived, {"rpc": {"send.text": text}})

    def test_equal_ids_across_interfaces_stay_independent(self):
        target = {"revision": "1"}
        native = {"sdk": {"list": {}}, "cli": {"list": {}}}
        derived = {"hooks": ("list",)}
        entry = dict(namespace="cli", command="cli list",
                     contract={"command": "cli list", "effect": "read", "output": {"mode": "json"}},
                     parameter=None)
        hooks_derived = dict(namespace="hooks", command="hooks list",
                             contract={"command": "hooks list", "effect": "read", "output": {"mode": "json"}},
                             parameter=None)
        caps = dict(reference_version="1",
                    compatibility={"cli": {"check": "none"}, "hooks": {"check": "none"}},
                    interfaces={"cli": {"list": entry}, "hooks": {"list": hooks_derived}},
                    commands={"cli list": "list", "hooks list": "list"})
        validate(target, native, derived, caps)
        with self.assertRaises(ValueError):
            validate(target, {"sdk": native["sdk"]}, derived, caps)
        with self.assertRaisesRegex(ValueError, "unimplemented derived"):
            validate(target, native, {"sdk": ("list",), "hooks": ("list",)}, caps)
        cli = dict(harness="example", namespace="cli", binding="list", outcome="observed")
        sdk = dict(cli, namespace="sdk")
        ref = {"list": dict(entry, namespace="sdk", command="sdk list",
                            contract={"command": "sdk list", "effect": "read", "output": {"mode": "json"}})}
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
            check_trace([json.dumps(launch)], "claude", "hooks", {}, ["hook.Stop"], events=True)
        check_trace(list(map(json.dumps, [launch, event])), "claude", "hooks", {}, ["hook.Stop"], events=True)
        with self.assertRaises(ValueError):
            check_trace([json.dumps(event)], "claude", "hooks", {"hook.Stop": {}}, ["hook.Stop"], events=True)

    @staticmethod
    def _command_binding(command, mode, effect, inputs=()):
        return {
            "command": command,
            "parameter": None,
            "contract": {
                "command": command,
                "effect": effect,
                "inputs": [{"name": name} for name in inputs],
                "output": {"mode": mode},
            },
        }

    @staticmethod
    def _param_binding(command, param):
        return {
            "command": command,
            "parameter": param,
            "contract": None,
        }

    def _run_execute_trace(self, records, harness, namespace, members, reference, *, events=False):
        with tempfile.TemporaryDirectory() as work:
            case_path = Path(work) / harness / namespace / "case.py"
            case_path.parent.mkdir(parents=True)
            payload = repr([json.dumps(record) for record in records])
            case_path.write_text(
                "import sys\n"
                "from pathlib import Path\n"
                f"Path(sys.argv[2]).write_text('\\n'.join({payload}) + '\\n')\n"
            )
            case = Case(case_path, tuple(members), (), events=events)
            execute(case, harness, "1", Path(sys.executable), reference, None, None)

    def test_outcome_validated_against_output_mode_and_effect(self):
        cases = [
            ("handoff", "launch", {"handoff_requested"}),
            ("handoff", "read", {"handoff_requested"}),
            ("handoff", "attach", {"handoff_requested"}),
            ("handoff", "stop", {"handoff_requested"}),
            ("ndjson", "encode", {"streamed"}),
            ("ndjson", "intercept", {"streamed"}),
            ("ndjson", "observe", {"streamed"}),
            ("ndjson", "submit", {"streamed"}),
            ("json", "read", {"observed"}),
            ("json", "observe", {"observed"}),
            ("json", "stop", {"confirmed"}),
            ("json", "attach", {"confirmed"}),
            ("json", "queue", {"queued"}),
            ("json", "edit", {"confirmed", "observed"}),
            ("json", "submit", {"dispatched", "confirmed"}),
        ]
        for mode, effect, allowed in cases:
            ref = {
                "target": self._command_binding("cli target", mode, effect),
                "other": self._command_binding("cli other", mode, effect),
            }
            valid_outcome = sorted(allowed)[0]
            valid_other = dict(harness="sample", namespace="cli", binding="other",
                               outcome=valid_outcome)
            for outcome in sorted(allowed):
                with self.subTest(mode=mode, effect=effect, outcome=outcome, valid=True):
                    row = dict(harness="sample", namespace="cli", binding="target",
                               outcome=outcome)
                    check_trace([json.dumps(row)], "sample", "cli", ref, ["target"])
            for outcome in sorted(OUTCOMES - allowed):
                with self.subTest(mode=mode, effect=effect, outcome=outcome, valid=False):
                    bad = dict(harness="sample", namespace="cli", binding="target",
                               outcome=outcome)
                    with self.assertRaises(ValueError):
                        check_trace([json.dumps(bad)], "sample", "cli", ref, ["target"])
                    with self.assertRaises(ValueError):
                        check_trace([json.dumps(valid_other), json.dumps(bad)],
                                    "sample", "cli", ref, ["other"])

    def test_malformed_outcome_strings_are_rejected(self):
        ref = {"status": self._command_binding("cli status", "json", "read")}
        valid = dict(harness="sample", namespace="cli", binding="status",
                     outcome="observed")
        for bad_outcome in ("", "bogus", "error", "OBSERVED", "observed ", "unknown ", "handoff_requested\n", "null"):
            with self.subTest(outcome=bad_outcome):
                bad = dict(valid, outcome=bad_outcome)
                with self.assertRaises(ValueError):
                    check_trace([json.dumps(bad)], "sample", "cli", ref, ["status"])
                with self.assertRaises(ValueError):
                    check_trace([json.dumps(valid), json.dumps(bad)], "sample", "cli", ref, ["status"])

    def test_unknown_error_outcome_is_non_credit_and_preserved(self):
        ref = {
            "launch": self._command_binding("cli launch", "handoff", "launch", inputs=("model",)),
            "model": self._param_binding("cli launch", "model"),
            "setup": self._command_binding("cli setup", "json", "read"),
        }
        unknown_launch = dict(harness="sample", namespace="cli", binding="launch",
                              controls=["model"], outcome="unknown")
        unknown_setup = dict(harness="sample", namespace="cli", binding="setup",
                             outcome="unknown")
        valid_launch = dict(harness="sample", namespace="cli", binding="launch",
                            controls=["model"], outcome="handoff_requested")

        with self.assertRaises(ValueError):
            check_trace([json.dumps(unknown_launch)], "sample", "cli", ref, ["launch"])
        with self.assertRaises(ValueError):
            check_trace([json.dumps(unknown_launch)], "sample", "cli", ref, ["model"])

        check_trace([json.dumps(unknown_launch), json.dumps(valid_launch)],
                    "sample", "cli", ref, ["launch", "model"])
        check_trace([json.dumps(unknown_setup), json.dumps(valid_launch)],
                    "sample", "cli", ref, ["launch", "model"])

    def test_valid_paths_handoff_streaming_grouped_controls_and_setup_traces(self):
        ref = {
            "launch": self._command_binding("cli launch", "handoff", "launch", inputs=("model", "effort")),
            "launch.interactive": self._command_binding("cli launch.interactive", "handoff", "launch"),
            "model": self._param_binding("cli launch", "model"),
            "effort": self._param_binding("cli launch", "effort"),
            "print.stream": self._command_binding("cli print.stream", "ndjson", "submit", inputs=("effort",)),
            "print.stream.effort": self._param_binding("cli print.stream", "effort"),
            "other.effort": self._param_binding("cli exec", "effort"),
        }
        setup_other_ns = dict(harness="sample", namespace="sdk", binding="query",
                              outcome="handoff_requested")
        setup_same_ns = dict(harness="sample", namespace="cli", binding="launch.interactive",
                             outcome="handoff_requested")
        grouped_handoff = dict(harness="sample", namespace="cli", binding="launch",
                               controls=["model", "effort"], outcome="handoff_requested")
        grouped_stream = dict(harness="sample", namespace="cli", binding="print.stream",
                              controls=["print.stream.effort"], outcome="streamed")

        check_trace(list(map(json.dumps, [setup_other_ns, setup_same_ns, grouped_handoff])),
                    "sample", "cli", ref, ["effort"])
        self._run_execute_trace([setup_other_ns, setup_same_ns, grouped_handoff],
                                "sample", "cli", ["launch", "model", "effort"], ref, events=False)
        self._run_execute_trace([grouped_stream],
                                "sample", "cli", ["print.stream", "print.stream.effort"], ref, events=False)

        for bad_controls in (["other.effort"], ["launch.interactive"]):
            bad = dict(grouped_handoff, controls=bad_controls)
            with self.assertRaises(ValueError):
                check_trace([json.dumps(bad)], "sample", "cli", ref, ["launch"])

    def test_execute_rejects_event_binding_spoofing_in_both_directions(self):
        ref = {
            "subagents.events": self._command_binding("hooks subagents", "ndjson", "observe"),
        }
        valid_binding = dict(harness="sample", namespace="hooks", binding="subagents.events",
                             outcome="streamed")
        valid_event = dict(harness="sample", namespace="hooks", event="SessionStart.injectSteps")
        cross_ns_setup = dict(harness="sample", namespace="cli", binding="launch",
                              outcome="handoff_requested")

        # Valid EVENTS check with cross-namespace setup binding receipt.
        self._run_execute_trace([cross_ns_setup, valid_event],
                                "sample", "hooks", ["SessionStart.injectSteps"], ref, events=True)

        # Direction 1: event record inside a MEMBERS case (both binding-named and non-binding event names).
        spoof_binding_as_event = dict(harness="sample", namespace="hooks", event="subagents.events")
        for records in ([spoof_binding_as_event], [valid_binding, valid_event]):
            with self.subTest(direction="event_in_members", records=records):
                with self.assertRaises(ValueError):
                    self._run_execute_trace(records, "sample", "hooks", ["subagents.events"], ref, events=False)

        # Direction 2: binding receipt inside an EVENTS case (both event-named and valid-binding receipts).
        spoof_event_as_binding = dict(harness="sample", namespace="hooks", binding="SessionStart.injectSteps",
                                      outcome="observed")
        for records in ([spoof_event_as_binding], [valid_event, valid_binding]):
            with self.subTest(direction="binding_in_events", records=records):
                with self.assertRaises(ValueError):
                    self._run_execute_trace(records, "sample", "hooks", ["SessionStart.injectSteps"], ref, events=True)

    def test_real_binary_contracts_accept_cross_harness_variants_and_reject_invalid_outcomes(self):
        codex_app = contracts("codex")["interfaces"]["app-server"]
        agy_acp = contracts("antigravity")["interfaces"]["acp"]
        agy_hooks = contracts("antigravity")["interfaces"]["hooks"]

        # Codex protocol.turn.settings.update (json/edit) allows both confirmed and observed (targetUnavailable).
        for outcome in ("confirmed", "observed"):
            row = dict(harness="codex", namespace="app-server", binding="protocol.turn.settings.update",
                       outcome=outcome)
            check_trace([json.dumps(row)], "codex", "app-server", codex_app, ["protocol.turn.settings.update"])
        with self.assertRaises(ValueError):
            bad = dict(harness="codex", namespace="app-server", binding="protocol.turn.settings.update",
                       outcome="dispatched")
            check_trace([json.dumps(bad)], "codex", "app-server", codex_app, ["protocol.turn.settings.update"])

        # Antigravity acp.turn.prompt (json/submit) emits confirmed.
        prompt_row = dict(harness="antigravity", namespace="acp", binding="acp.turn.prompt",
                          outcome="confirmed")
        check_trace([json.dumps(prompt_row)], "antigravity", "acp", agy_acp, ["acp.turn.prompt"])
        with self.assertRaises(ValueError):
            bad = dict(prompt_row, outcome="observed")
            check_trace([json.dumps(bad)], "antigravity", "acp", agy_acp, ["acp.turn.prompt"])

        # Antigravity hooks has both bindings (subagents.events) and native events (SessionStart.injectSteps).
        event_row = dict(harness="antigravity", namespace="hooks", event="SessionStart.injectSteps")
        binding_row = dict(harness="antigravity", namespace="hooks", binding="subagents.events",
                           outcome="streamed")
        self._run_execute_trace([binding_row], "antigravity", "hooks", ["subagents.events"], agy_hooks, events=False)
        self._run_execute_trace([event_row], "antigravity", "hooks", ["SessionStart.injectSteps"], agy_hooks, events=True)
        with self.assertRaises(ValueError):
            self._run_execute_trace([event_row, binding_row], "antigravity", "hooks",
                                    ["SessionStart.injectSteps"], agy_hooks, events=True)
        with self.assertRaises(ValueError):
            self._run_execute_trace([binding_row, event_row], "antigravity", "hooks",
                                    ["subagents.events"], agy_hooks, events=False)

    def test_bindings_suite_validation_enforces_complete_derived_coverage(self):
        with tempfile.TemporaryDirectory() as work:
            root = Path(work)
            derived = {"discovery": ("bindings",), "cli": ("extra",)}
            bindings = {
                "discovery": {
                    "bindings": {
                        "namespace": "discovery",

                        "command": "discovery index",
                        "parameter": None,
                        "contract": {"command": "discovery index"},
                    }
                },
                "cli": {
                    "extra": {
                        "namespace": "cli",

                        "command": "cli extra",
                        "parameter": None,
                        "contract": {"command": "cli extra"},
                    }
                },
            }
            caps = {
                "reference_version": "1",
                "compatibility": {"discovery": {"check": "none"}, "cli": {"check": "none"}},
                "commands": {"discovery index": "bindings", "cli extra": "extra"},
                "interfaces": bindings,
            }
            target = {"revision": "1", "platform": "test"}
            fake_verification = root / "verification"
            bindings_dir = fake_verification / "bindings" / "claude"
            (bindings_dir / "discovery").mkdir(parents=True)
            (bindings_dir / "discovery" / "bindings.py").write_text("MEMBERS = ['bindings']\n")
            (root / "harnctl").write_text("")
            with patch.object(checks, "ROOT", fake_verification), \
                 patch.object(checks, "load", return_value=(target, {}, derived)), \
                 patch.object(checks, "contracts", return_value=caps), \
                 patch.object(checks, "installed_version", return_value="1"), \
                 patch.object(sys, "argv", ["verification.bindings", "claude", "--binary", str(root / "harnctl"), "--json"]):
                with redirect_stdout(io.StringIO()):
                    self.assertEqual(checks.main(suite="bindings"), 1)
                (bindings_dir / "cli").mkdir(parents=True)
                (bindings_dir / "cli" / "extra.py").write_text("MEMBERS = ['extra']\n")
                with redirect_stdout(io.StringIO()):
                    self.assertEqual(checks.main(suite="bindings"), 0)
                (bindings_dir / "cli" / "extra.py").write_text("EVENTS = ['extra']\n")
                with self.assertRaisesRegex(ValueError, "expected native events"):
                    checks.main(suite="bindings")

    def test_verification_suites_and_runner_pythonpath(self):
        for suite in ("conformance", "bindings", "cleanup", "transparency"):
            with self.subTest(suite=suite):
                res = subprocess.run(
                    [sys.executable, "-B", "-m", f"verification.{suite}", "claude", "--json"],
                    cwd=ROOT, capture_output=True, text=True, check=False,
                )
                self.assertEqual(res.returncode, 0, res.stderr)
                payload = json.loads(res.stdout)
                self.assertEqual(payload["suite"], suite)
                self.assertTrue(payload["cases"])

        ref = {"status": self._command_binding("cli status", "json", "read")}
        record = dict(harness="sample", namespace="cli", binding="status", outcome="observed")
        with tempfile.TemporaryDirectory() as work:
            case_path = Path(work) / "sample" / "cli" / "env_check.py"
            case_path.parent.mkdir(parents=True)
            case_path.write_text(
                "import json, os, sys\n"
                "from pathlib import Path\n"
                f"assert os.environ.get('PYTHONPATH') == {str(ROOT)!r}, os.environ.get('PYTHONPATH')\n"
                f"assert Path.cwd() == Path({str(ROOT)!r}), Path.cwd()\n"
                f"Path(sys.argv[2]).write_text(json.dumps({json.dumps(record)}) + '\\n')\n"
            )
            execute(Case(case_path, ("status",), ()), "sample", "1", Path(sys.executable), ref, None, None)


if __name__ == "__main__":
    unittest.main()
