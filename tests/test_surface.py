import sys
import unittest
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parents[1] / "tools"))
from surface import interface_rows, select


class Surface(unittest.TestCase):
    def test_interface_coverage_counts_only_native_members(self):
        members = {"cli": {"list": {}, "send": {}, "get": {}}, "sdk": {"list": {}},
                   "empty": {}, "tui": {"panel": {}}}
        result = select(members, {"cli": {"list": {"native_member": "list"},
                                          "summary": {"native_member": None}}})
        rows = [row.split() for row in interface_rows(result["interfaces"])]
        self.assertEqual(rows, [["cli", "3", "1", "33.3%"], ["sdk", "1", "0", "0.0%"],
                                ["empty", "0", "0", "n/a"]])

    def test_uses_declared_interface_only(self):
        members = {"runtime": {"interactive.rename": {}, "list": {}}, "tui": {"panel": {}},
                   "cli": {"list": {}}}
        result = select(members, {"cli": {"list": {"command": "cli list", "native_member": "list"}},
                                  "process": {"list": {"command": "process list", "native_member": None}}})
        self.assertEqual(result["counts"], dict(known=3, implemented=1, excluded=1, derived=1))
        self.assertEqual(set(result["derived"]), {"process"})
        self.assertNotIn("process", result["interfaces"])
        self.assertEqual(set(result["excluded"]), {"panel"})
        self.assertFalse(result["interfaces"]["runtime"]["interactive.rename"]["implemented"])
        self.assertFalse(result["interfaces"]["runtime"]["list"]["implemented"])
        self.assertTrue(result["interfaces"]["cli"]["list"]["implemented"])


if __name__ == "__main__":
    unittest.main()
