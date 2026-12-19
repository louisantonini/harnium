import sys
import unittest
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parents[1] / "tools"))
from fundamentals import column


def entry(*routes):
    return dict(source="fixture", contract={"inputs": [{"name": "model"}]}, implementations=list(routes))


class Fundamentals(unittest.TestCase):
    def setUp(self):
        self.caps = dict(installed_version="1", reference_version="1", version_match=True,
                         counts_provisional=False, commands={"launch": "launch"},
                         reference={"launch": entry(dict(id="cli", verified=True, available=None)),
                                    "missing": entry(), "hook.SessionStart": entry()})

    def cell(self, mapping):
        return column(self.caps, {"interactive": mapping})["cells"]["interactive"]

    def test_eligibility_is_independent(self):
        current = self.cell("launch")
        self.assertEqual(current["status"], "verified")
        self.assertIsNone(current["available"])
        self.caps.update(installed_version="2", version_match=False)
        self.assertEqual(self.cell("launch")["status"], "unverified")

    def test_input_does_not_inherit_launch_evidence(self):
        self.assertEqual(self.cell("launch#model")["status"], "unverified")
        self.assertEqual(self.cell(["launch", "launch#model"])["status"], "partial")

    def test_separate_hook_evidence(self):
        self.caps["hook_checks"] = [dict(event="SessionStart", command="launch", implementation="cli",
                                         verified=False, scope="startup")]
        self.assertEqual(self.cell("hook.SessionStart")["status"], "unverified")
        self.caps["hook_checks"][0]["verified"] = True
        self.assertEqual(self.cell("hook.SessionStart")["status"], "verified")
        self.caps["version_match"] = False
        self.assertEqual(self.cell("hook.SessionStart")["status"], "unverified")

    def test_limits_and_gaps(self):
        limited = self.cell(dict(operations=["launch"], limited_to="Terminal"))
        self.assertEqual(limited["status"], "partial")
        mixed = self.cell(["launch", "missing"])
        self.assertEqual(mixed["status"], "partial")
        self.assertFalse(mixed["available"])
        self.assertEqual(self.cell("missing")["status"], "gap")
        self.assertEqual(column(self.caps, {})["cells"]["interactive"]["status"], "unmapped")

    def test_stale_mappings_fail(self):
        with self.assertRaises(ValueError):
            column(self.caps, {"typo": "launch"})
        with self.assertRaises(KeyError):
            self.cell("removed")
        with self.assertRaises(ValueError):
            self.cell("launch#removed")


if __name__ == "__main__":
    unittest.main()
