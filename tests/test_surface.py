import sys
import unittest
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parents[1] / "tools"))
from inventory import INVENTORY, ROOT, load
from surface import interface_rows, select


class Surface(unittest.TestCase):
    def test_roadmap_versions_match_inventory(self):
        roadmap = (ROOT / "ROADMAP.md").read_text()
        rows = [line for line in roadmap.splitlines() if line.startswith("| ") and "/target.json)" in line]
        expected = []
        for folder in INVENTORY.iterdir():
            if folder.is_dir():
                target, _ = load(folder.name)
                sdk = target.get("sdk", {}).get("revision", "—")
                expected.append(f"inventory/{folder.name}/target.json) | {target['revision']} | {sdk} | {target['platform']} |")
        self.assertCountEqual([row.split("](", 1)[1] for row in rows], expected)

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
