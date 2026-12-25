import json
import sys
import tempfile
import unittest
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]

from verification.catalog import load
from verification.contracts import contracts
from verification.checks import property_report
from verification.suite import Case, discover, execute


class Cleanup(unittest.TestCase):
    def setUp(self):
        self.scope = {"cli": {"launch", "resume"}, "sdk": {"launch"}}
        self.bindings = {ns: dict.fromkeys(keys) for ns, keys in self.scope.items()}
        self.cases = [Case(Path("cli/normal.py"), ("launch",), ()),
                      Case(Path("cli/killed.py"), ("launch",), ()),
                      Case(Path("sdk/normal.py"), ("launch",), ("sdk",))]

    def test_claude_native_usage_cache_is_narrowly_scoped(self):
        from verification.fixtures.claude.native_write_fixture import without_usage_cache

        store = Path("cfg/plugins/store")
        cache = store / "cc-plugin-agents-md_builtin-b049b47b3618.json"
        tmp = cache.with_suffix(".json.tmp.abcdef12")
        row = {"usage-rows-queued": "12345678-1234-1234-abcd-0123456789ab claude-md-or-agents-md ok"}
        data = (1, 0o600, 0, json.dumps(row).encode())
        other = store / "unrelated.json"
        self.assertEqual(without_usage_cache({cache: data, other: data}, "cfg"), {other: data})
        self.assertEqual(without_usage_cache({tmp: data}, "cfg"), {})
        for invalid in ({**row, "extra": True}, {"usage-rows-queued": "unexpected"}):
            with self.assertRaises(AssertionError):
                without_usage_cache({cache: (1, 0o600, 0, json.dumps(invalid).encode())}, "cfg")

    def test_require_every_check_and_keep_namespaces_independent(self):
        rows, gaps, counts = property_report(self.scope, self.bindings, self.cases, {
            "cli/normal": "passed", "cli/killed": "failed", "sdk/normal": "passed"})
        self.assertEqual(counts, {"verified": 1, "failing": 1, "unknown": 1})
        self.assertEqual(rows["cli"]["launch"]["result"], "failing")
        self.assertEqual(rows["sdk"]["launch"]["result"], "verified")
        self.assertEqual(gaps, ["cli/resume"])

    def test_partial_run_and_missing_prerequisites_cannot_verify(self):
        rows, _, counts = property_report(self.scope, self.bindings, self.cases, {
            "cli/normal": "passed", "sdk/normal": "skipped"})
        self.assertEqual(counts["unknown"], 3)
        self.assertEqual(rows["cli"]["launch"]["result"], "unknown")

    def test_lifetime_checks_are_separate(self):
        for harness, case in [("claude", "sdk/lifetime"), ("codex", "app-server/skill_lifetime"),
                              ("antigravity", "cli/acp_lifetime")]:
            _, interfaces, _ = load(harness)
            bindings = contracts(harness)["interfaces"]
            checks = discover(harness, bindings, ROOT / "verification" / "cleanup", bindings=bindings)
            self.assertIn(case, [c.name for c in checks])
            self.assertNotIn(case, [c.name for c in discover(harness, interfaces)])

    def test_cleanup_execute_preserves_grouped_controls_and_rejects_bad_outcome(self):
        cli_bindings = contracts("claude")["interfaces"]["cli"]
        valid = dict(harness="claude", namespace="cli", binding="launch",
                     controls=["model", "effort"], outcome="handoff_requested")
        invalid = dict(valid, outcome="observed")
        with tempfile.TemporaryDirectory() as work:
            case_path = Path(work) / "claude" / "cli" / "probe.py"
            case_path.parent.mkdir(parents=True)
            case = Case(case_path, ("launch", "model", "effort"), ())

            case_path.write_text(
                "import json, sys\nfrom pathlib import Path\n"
                f"Path(sys.argv[2]).write_text(json.dumps({json.dumps(valid)}) + '\\n')\n"
            )
            execute(case, "claude", "1", Path(sys.executable), cli_bindings, None, None)

            case_path.write_text(
                "import json, sys\nfrom pathlib import Path\n"
                f"Path(sys.argv[2]).write_text(json.dumps({json.dumps(invalid)}) + '\\n')\n"
            )
            with self.assertRaises(ValueError):
                execute(case, "claude", "1", Path(sys.executable), cli_bindings, None, None)
