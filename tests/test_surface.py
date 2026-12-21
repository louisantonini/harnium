import io
import json
import sys
import unittest
from contextlib import redirect_stdout
from pathlib import Path
from unittest.mock import patch

sys.path.insert(0, str(Path(__file__).resolve().parents[1] / "tools"))
import surface
from catalog import CATALOG, ROOT, load, validate_interface
from surface import interface_rows, parameter_advisories, select


class Surface(unittest.TestCase):
    def test_roadmap_versions_match_catalog(self):
        roadmap = (ROOT / "ROADMAP.md").read_text()
        rows = [line for line in roadmap.splitlines() if line.startswith("| ") and "/target.json)" in line]
        expected = []
        for folder in CATALOG.iterdir():
            if folder.is_dir():
                target, _, _ = load(folder.name)
                sdk = target.get("sdk", {}).get("revision", "—")
                expected.append(f"catalog/{folder.name}/target.json) | {target['revision']} | {sdk} | {target['platform']} |")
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

    @staticmethod
    def _cmd(namespace, path, key, inputs=(), native=True):
        return {
            "namespace": namespace,
            "native_member": key if native else None,
            "command": path,
            "parameter": None,
            "implementation": {"id": namespace, "mechanism": "command"},
            "contract": {"command": path, "inputs": [{"name": name} for name in inputs]},
        }

    @staticmethod
    def _param(namespace, path, param, native_member):
        return {
            "namespace": namespace,
            "native_member": native_member,
            "command": path,
            "parameter": param,
            "implementation": {"id": namespace, "mechanism": "command"},
            "contract": None,
        }

    def test_validate_interface_preserves_strict_checks_without_blocking_unbound_siblings(self):
        members = {
            "cli.exec": {},
            "cli.exec.ephemeral": {},
            "cli.exec.output_schema": {},
        }
        bindings = {
            "cli.exec": self._cmd("cli", "cli exec", "cli.exec", inputs=("ephemeral", "output-schema")),
        }
        # Unbound native siblings do not block strict validation.
        self.assertEqual(validate_interface("cli", members, bindings), {"cli exec": "cli.exec"})

        # Declared-binding validation remains strict.
        shadowing = dict(bindings, **{"cli.exec.ephemeral": self._param("cli", "cli exec", "ephemeral", None)})
        with self.assertRaisesRegex(ValueError, "derived binding shadows native member"):
            validate_interface("cli", members, shadowing)

        with self.assertRaisesRegex(ValueError, "undeclared derived binding"):
            validate_interface("cli", members, dict(bindings, **{"cli.exec.on": self._param("cli", "cli exec", "ephemeral", None)}))

        with_derived_param = dict(bindings, **{"cli.exec.on": self._param("cli", "cli exec", "ephemeral", None)})
        self.assertEqual(validate_interface("cli", members, with_derived_param, ("cli.exec.on",)), {"cli exec": "cli.exec"})

        with self.assertRaisesRegex(ValueError, "unimplemented derived declarations"):
            validate_interface("cli", members, bindings, ("cli.exec.on",))

        with self.assertRaisesRegex(ValueError, "native binding conflicts with derived declaration"):
            validate_interface("cli", members, dict(bindings, **{"cli.exec.on": self._param("cli", "cli exec", "ephemeral", "cli.exec.on")}), ("cli.exec.on",))

        with self.assertRaisesRegex(ValueError, "ambiguous catalog declaration"):
            validate_interface("cli", members, bindings, ("cli.exec",))

        with self.assertRaisesRegex(ValueError, "duplicate derived declarations"):
            validate_interface("cli", members, bindings, ("cli.exec.on", "cli.exec.on"))

        bad_input = dict(bindings, **{"cli.exec.ephemeral": self._param("cli", "cli exec", "unknown", "cli.exec.ephemeral")})
        with self.assertRaisesRegex(ValueError, "invalid parameter"):
            validate_interface("cli", members, bad_input)

        duplicate_param = dict(bindings, **{
            "cli.exec.ephemeral": self._param("cli", "cli exec", "ephemeral", "cli.exec.ephemeral"),
            "cli.exec.output_schema": self._param("cli", "cli exec", "ephemeral", "cli.exec.output_schema"),
        })
        with self.assertRaisesRegex(ValueError, "invalid parameter"):
            validate_interface("cli", members, duplicate_param)

    def test_parameter_advisories_detects_missing_mappings_without_affecting_coverage(self):
        interfaces = {
            "cli": {
                "cli.exec": {},
                "cli.exec.ephemeral": {"description": "Short cli alias text must not suppress matching"},
                "cli.exec.output_schema": {},
                "cli.exec.unrelated": {},
            }
        }
        bindings = {
            "cli": {
                "cli.exec": self._cmd("cli", "cli exec", "cli.exec", inputs=("ephemeral", "output-schema", "on")),
                "cli.exec.on": self._param("cli", "cli exec", "on", None),
            }
        }
        result = select(interfaces, bindings)
        self.assertEqual(result["counts"], dict(known=4, implemented=1, excluded=0, derived=1))
        self.assertFalse(result["interfaces"]["cli"]["cli.exec.ephemeral"]["implemented"])
        self.assertFalse(result["interfaces"]["cli"]["cli.exec.output_schema"]["implemented"])
        self.assertEqual(result["advisories"], [
            {
                "interface": "cli",
                "command": "cli exec",
                "command_member": "cli.exec",
                "input": "ephemeral",
                "member": "cli.exec.ephemeral",
            },
            {
                "interface": "cli",
                "command": "cli exec",
                "command_member": "cli.exec",
                "input": "output-schema",
                "member": "cli.exec.output_schema",
            },
        ])

        # Registering both native parameters clears advisories.
        complete = {
            "cli": dict(bindings["cli"], **{
                "cli.exec.ephemeral": self._param("cli", "cli exec", "ephemeral", "cli.exec.ephemeral"),
                "cli.exec.output_schema": self._param("cli", "cli exec", "output-schema", "cli.exec.output_schema"),
            })
        }
        self.assertEqual(select(interfaces, complete)["advisories"], [])

        # Removing a native parameter mapping triggers a synthetic regression advisory.
        regressed = {"cli": {k: v for k, v in complete["cli"].items() if k != "cli.exec.output_schema"}}
        self.assertEqual(
            [item["member"] for item in select(interfaces, regressed)["advisories"]],
            ["cli.exec.output_schema"],
        )

    def test_parameter_advisories_avoids_false_positives(self):
        interfaces = {
            "cli": {
                "cli.print": {},
                "cli.print.stream": {},
                "cli.print.group": {},
                "cli.print.group.leaf": {},
                "cli.print.foo_bar_baz": {},
                "cli.print.foo-bar-baz": {},
                "cli.session": {},
                "cli.other.flag": {},
            },
            "sdk": {
                "cli.print.cross_interface": {},
            },
            "tui": {
                "cli.print.panel": {},
            },
        }
        bindings = {
            "cli": {
                "cli.print": self._cmd(
                    "cli",
                    "cli print",
                    "cli.print",
                    inputs=("on", "session", "flag", "stream", "group", "foo_bar-baz", "cross_interface", "panel"),
                ),
                "cli.print.stream": self._cmd("cli", "cli print stream", "cli.print.stream", inputs=()),
                "cli.print.on": self._param("cli", "cli print", "on", None),
                "cli.session": self._param("cli", "cli print", "session", "cli.session"),
                "cli.other.flag": self._param("cli", "cli print", "flag", "cli.other.flag"),
                "cli.derived": self._cmd("cli", "cli derived", "cli.derived", inputs=("group",), native=False),
            }
        }
        self.assertEqual(parameter_advisories(interfaces, bindings), [])

    def test_surface_main_reports_non_blocking_advisories_in_text_and_json(self):
        target = {"revision": "1.0.0", "platform": "test", "complete": True}
        interfaces = {
            "cli": {
                "cli.exec": {"source": "s", "description": "d"},
                "cli.exec.ephemeral": {"source": "s", "description": "d"},
            }
        }
        caps = {
            "reference_version": "1.0.0",
            "installed_version": "1.0.0",
            "compatibility": {"cli": {"check": "cli", "revision": "1.0.0"}},
            "commands": {"cli exec": "cli.exec"},
            "interfaces": {
                "cli": {
                    "cli.exec": self._cmd("cli", "cli exec", "cli.exec", inputs=("ephemeral",)),
                }
            },
        }
        with patch.object(surface, "load", return_value=(target, interfaces, {})), \
             patch.object(surface, "report", return_value=caps):
            json_out = io.StringIO()
            with patch.object(sys, "argv", ["surface.py", "--harness", "codex", "--json"]), redirect_stdout(json_out):
                surface.main()
            payload = json.loads(json_out.getvalue())
            self.assertEqual(payload["codex"]["counts"], dict(derived=0, known=2, excluded=0, implemented=1))
            self.assertEqual(len(payload["codex"]["advisories"]), 1)
            self.assertEqual(payload["codex"]["advisories"][0]["member"], "cli.exec.ephemeral")

            text_out = io.StringIO()
            with patch.object(sys, "argv", ["surface.py", "--harness", "codex"]), redirect_stdout(text_out):
                surface.main()
            rendered = text_out.getvalue()
            self.assertIn("non-exhaustive", rendered)
            self.assertIn("cli: cli.exec.ephemeral (cli exec input ephemeral)", rendered)

    def test_surface_totals_match_catalog_and_binary(self):
        binary = ROOT / "target/debug/harnctl"
        totals = dict(known=0, implemented=0, derived=0)
        for folder in sorted(CATALOG.iterdir()):
            if not folder.is_dir():
                continue
            target, native, derived = load(folder.name)
            caps = surface.report(binary, folder.name)
            surface.validate(target, native, derived, caps)
            counts = select(native, caps["interfaces"])["counts"]
            for key in totals:
                totals[key] += counts[key]
        self.assertEqual(totals, dict(known=941, implemented=209, derived=46))


if __name__ == "__main__":
    unittest.main()
