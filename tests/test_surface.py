import sys
import unittest
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parents[1] / "tools"))
from surface import select


class Surface(unittest.TestCase):
    def setUp(self):
        names = ["launch", "interactive.panel", "interactive.rename", "draft", "hook.SessionEnd"]
        ref = {k: dict(group="test", source=k, contract=None, implementations=[]) for k in names}
        ref["launch"]["implementations"] = [dict(id="cli", access="global", available=True, verified=True)]
        self.caps = dict(reference=ref, commands={"launch": "launch"}, reference_version="1",
                         installed_version="1", version_match=True, counts_provisional=True,
                         hook_checks=[dict(event="SessionEnd", command="launch", implementation="cli", verified=True)],
                         unresolved_overlaps=[dict(operations=["launch", k]) for k in names[1:3]])
        self.rules = dict(interface_only={"draft": "Composer state"},
                          runtime={"interactive.rename": "Changes saved title"})

    def test_selects_independent_effects_and_counts_hook_evidence_once(self):
        r = select(self.caps, self.rules)
        self.assertEqual(r["counts"], dict(known=3, implemented=2, verified=2, excluded=2))
        self.assertEqual(set(r["excluded"]), {"draft", "interactive.panel"})
        self.assertEqual(r["unresolved_overlaps"], [self.caps["unresolved_overlaps"][1]])
        self.assertFalse(r["operations"]["interactive.rename"]["implemented"])
        self.assertEqual(len(self.caps["reference"]), 5)
        self.caps["version_match"] = False
        self.assertEqual(select(self.caps, self.rules)["counts"]["verified"], 0)

    def test_stale_or_redundant_exceptions_fail(self):
        for key in ["missing", "interactive.panel"]:
            with self.assertRaises(ValueError):
                select(self.caps, dict(interface_only={key: "UI"}, runtime={}))


if __name__ == "__main__":
    unittest.main()
