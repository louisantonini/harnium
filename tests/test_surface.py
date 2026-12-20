import sys
import unittest
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parents[1] / "tools"))
from surface import select


class Surface(unittest.TestCase):
    def setUp(self):
        names = ["launch", "interactive.panel", "interactive.rename", "draft", "hook.SessionEnd"]
        ref = {k: dict(namespace="cli", group="test", source=k, contract=None, implementation=None) for k in names}
        ref["launch"]["implementation"] = dict(id="cli", access="global", available=True, verified=True)
        self.caps = dict(reference=ref, commands={"launch": "launch"}, reference_version="1",
                         installed_version="1", version_match=True, counts_provisional=True,
                         hook_checks=[dict(event="SessionEnd", command="launch", implementation="cli", verified=True)])
        self.rules = dict(interface_only={"draft": "Composer state"},
                          runtime={"interactive.rename": "Changes saved title"})

    def test_selects_independent_effects_and_counts_hook_evidence_once(self):
        r = select(self.caps, self.rules)
        self.assertEqual(r["counts"], dict(known=3, implemented=2, verified=2, excluded=2))
        self.assertEqual(set(r["excluded"]), {"draft", "interactive.panel"})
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
