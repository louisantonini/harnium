import sys
import unittest
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(ROOT / "tools"))

from checks import cleanup_report
from inventory import load, report
from suite import Case, discover


class Cleanup(unittest.TestCase):
    def setUp(self):
        self.scope = {"cli": {"launch", "resume"}, "sdk": {"launch"}}
        self.bindings = {ns: dict.fromkeys(keys) for ns, keys in self.scope.items()}
        self.cases = [Case(Path("cli/normal.py"), ("launch",), ()),
                      Case(Path("cli/killed.py"), ("launch",), ()),
                      Case(Path("sdk/normal.py"), ("launch",), ("sdk",))]

    def test_require_every_check_and_keep_namespaces_independent(self):
        rows, gaps, counts = cleanup_report(self.scope, self.bindings, self.cases, {
            "cli/normal": "passed", "cli/killed": "failed", "sdk/normal": "passed"})
        self.assertEqual(counts, {"verified": 1, "failing": 1, "unverified": 1})
        self.assertEqual(rows["cli"]["launch"]["result"], "failing")
        self.assertEqual(rows["sdk"]["launch"]["result"], "verified")
        self.assertEqual(gaps, ["cli/resume"])

    def test_partial_run_and_missing_prerequisites_cannot_verify(self):
        rows, _, counts = cleanup_report(self.scope, self.bindings, self.cases, {
            "cli/normal": "passed", "sdk/normal": "skipped"})
        self.assertEqual(counts["unverified"], 3)
        self.assertEqual(rows["cli"]["launch"]["result"], "unverified")

    def test_lifetime_checks_are_separate(self):
        for harness, case in [("claude", "sdk/lifetime"), ("codex", "app-server/skill_lifetime"),
                              ("antigravity", "cli/acp_lifetime")]:
            _, interfaces = load(harness)
            bindings = report(ROOT / "target/debug/harnctl", harness)["interfaces"]
            checks = discover(harness, bindings, ROOT / "cleanup", bindings=bindings)
            self.assertIn(case, [c.name for c in checks])
            self.assertNotIn(case, [c.name for c in discover(harness, interfaces)])
