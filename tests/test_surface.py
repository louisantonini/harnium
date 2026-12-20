import sys
import unittest
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parents[1] / "tools"))
from surface import select


class Surface(unittest.TestCase):
    def test_selects_runtime_effects_without_assuming_implementation(self):
        members = {"launch": {}, "interactive.panel": {}, "interactive.rename": {"runtime": "Changes saved title"},
                   "draft": {"interface_only": "Composer state"}, "hook.SessionEnd": {}}
        result = select(members, {"launch": {"command": "cli launch"}})
        self.assertEqual(result["counts"], dict(known=3, implemented=1, excluded=2))
        self.assertEqual(set(result["excluded"]), {"draft", "interactive.panel"})
        self.assertFalse(result["members"]["interactive.rename"]["implemented"])

    def test_redundant_exceptions_fail(self):
        with self.assertRaises(ValueError):
            select({"interactive.panel": {"interface_only": "UI"}}, {})


if __name__ == "__main__":
    unittest.main()
