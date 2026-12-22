import json
import sys
import tempfile
import unittest
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]

from tools.catalog import load, report
from verification.checks import invariant_report
from verification.suite import Case, discover, execute


class Cleanup(unittest.TestCase):
    def setUp(self):
        self.scope = {"cli": {"launch", "resume"}, "sdk": {"launch"}}
        self.bindings = {ns: dict.fromkeys(keys) for ns, keys in self.scope.items()}
        self.cases = [Case(Path("cli/normal.py"), ("launch",), ()),
                      Case(Path("cli/killed.py"), ("launch",), ()),
                      Case(Path("sdk/normal.py"), ("launch",), ("sdk",))]

    def test_require_every_check_and_keep_namespaces_independent(self):
        rows, gaps, counts = invariant_report(self.scope, self.bindings, self.cases, {
            "cli/normal": "passed", "cli/killed": "failed", "sdk/normal": "passed"})
        self.assertEqual(counts, {"verified": 1, "failing": 1, "unverified": 1})
        self.assertEqual(rows["cli"]["launch"]["result"], "failing")
        self.assertEqual(rows["sdk"]["launch"]["result"], "verified")
        self.assertEqual(gaps, ["cli/resume"])

    def test_partial_run_and_missing_prerequisites_cannot_verify(self):
        rows, _, counts = invariant_report(self.scope, self.bindings, self.cases, {
            "cli/normal": "passed", "sdk/normal": "skipped"})
        self.assertEqual(counts["unverified"], 3)
        self.assertEqual(rows["cli"]["launch"]["result"], "unverified")

    def test_lifetime_checks_are_separate(self):
        for harness, case in [("claude", "sdk/lifetime"), ("codex", "app-server/skill_lifetime"),
                              ("antigravity", "cli/acp_lifetime")]:
            _, interfaces, _ = load(harness)
            bindings = report(ROOT / "target/debug/harnctl", harness)["interfaces"]
            checks = discover(harness, bindings, ROOT / "verification" / "cleanup", bindings=bindings)
            self.assertIn(case, [c.name for c in checks])
            self.assertNotIn(case, [c.name for c in discover(harness, interfaces)])

    def test_cleanup_execute_preserves_grouped_controls_and_rejects_bad_outcome(self):
        cli_bindings = report(ROOT / "target/debug/harnctl", "claude")["interfaces"]["cli"]
        valid = dict(harness="claude", namespace="cli", binding="launch", implementation="cli",
                     controls=["cli.model", "cli.effort"], outcome="handoff_requested")
        invalid = dict(valid, outcome="observed")
        with tempfile.TemporaryDirectory() as work:
            case_path = Path(work) / "claude" / "cli" / "probe.py"
            case_path.parent.mkdir(parents=True)
            case = Case(case_path, ("launch", "cli.model", "cli.effort"), ())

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
