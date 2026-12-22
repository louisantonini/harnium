import sqlite3
import unittest
from contextlib import closing

from verification.catalog import CATALOG, ROOT, harness_names, load, validate_interface
from verification.contracts import validate_bindings, validate_contracts


class Surface(unittest.TestCase):
    def test_roadmap_versions_match_catalog(self):
        roadmap = (ROOT / "ROADMAP.md").read_text()
        rows = [line for line in roadmap.splitlines() if "](catalog.sqlite3)" in line]
        expected = []
        for harness in harness_names():
            target, _, _ = load(harness)
            sdk = target.get("sdk", {}).get("revision", "—")
            label = {"claude": "Claude Code"}.get(harness, harness.title())
            expected.append(f"| [{label}](catalog.sqlite3) | {target['revision']} | {sdk} | {target['platform']} |")
        self.assertCountEqual(rows, expected)

    def test_coverage_counts_only_bound_non_tui_operations(self):
        with closing(sqlite3.connect(CATALOG.as_uri() + "?mode=ro", uri=True)) as db:
            self.assertEqual(db.execute(
                "SELECT sum(known), sum(implemented), sum(derived), sum(excluded) FROM coverage"
            ).fetchone(), (941, 209, 43, 399))
            self.assertEqual(db.execute(
                "SELECT known, implemented, coverage_pct FROM interface_coverage "
                "WHERE harness = 'codex' AND interface = 'cli'"
            ).fetchone(), (116, 15, 12.9))
            for ns in ("process", "tui"):
                rows = db.execute(
                    "SELECT known, implemented, coverage_pct, derived, excluded FROM interface_coverage "
                    "WHERE interface = ?", (ns,)
                ).fetchall()
                self.assertTrue(rows)
                for known, implemented, percent, derived, excluded in rows:
                    self.assertEqual((known, implemented, percent), (0, 0, None))
                    self.assertGreater(derived if ns == "process" else excluded, 0)

    @staticmethod
    def _cmd(namespace, path, inputs=()):
        return {
            "namespace": namespace,
            "command": path,
            "parameter": None,
            "contract": {"command": path, "inputs": [{"name": name} for name in inputs]},
        }

    @staticmethod
    def _param(namespace, path, param):
        return {
            "namespace": namespace,
            "command": path,
            "parameter": param,
            "contract": None,
        }

    def test_validate_interface_preserves_strict_checks_without_blocking_unbound_siblings(self):
        members = {
            "cli.exec": {},
            "cli.exec.ephemeral": {},
            "cli.exec.output_schema": {},
        }
        bindings = {
            "cli.exec": self._cmd("cli", "cli exec", inputs=("ephemeral", "output-schema")),
        }
        # Unbound native siblings do not block strict membership validation.
        validate_interface("cli", members, bindings)

        # Declared-binding membership validation remains strict.
        with self.assertRaisesRegex(ValueError, "undeclared binding"):
            validate_interface("cli", members, dict(bindings, **{"cli.exec.on": self._param("cli", "cli exec", "ephemeral")}))

        with_derived_param = dict(bindings, **{"cli.exec.on": self._param("cli", "cli exec", "ephemeral")})
        validate_interface("cli", members, with_derived_param, ("cli.exec.on",))

        with self.assertRaisesRegex(ValueError, "unimplemented derived declarations"):
            validate_interface("cli", members, bindings, ("cli.exec.on",))

        with self.assertRaisesRegex(ValueError, "ambiguous catalog declaration"):
            validate_interface("cli", members, bindings, ("cli.exec",))

        with self.assertRaisesRegex(ValueError, "duplicate derived declarations"):
            validate_interface("cli", members, bindings, ("cli.exec.on", "cli.exec.on"))

    def test_validate_bindings_and_contracts_enforce_parser_and_command_index(self):
        bindings = {
            "cli.exec": self._cmd("cli", "cli exec", inputs=("ephemeral", "output-schema")),
        }
        self.assertEqual(validate_bindings("cli", bindings), {"cli exec": "cli.exec"})

        bad_input = dict(bindings, **{"cli.exec.ephemeral": self._param("cli", "cli exec", "unknown")})
        with self.assertRaisesRegex(ValueError, "invalid parameter"):
            validate_bindings("cli", bad_input)

        duplicate_param = dict(bindings, **{
            "cli.exec.ephemeral": self._param("cli", "cli exec", "ephemeral"),
            "cli.exec.output_schema": self._param("cli", "cli exec", "ephemeral"),
        })
        with self.assertRaisesRegex(ValueError, "invalid parameter"):
            validate_bindings("cli", duplicate_param)

        caps = {"interfaces": {"cli": bindings}, "commands": {"cli exec": "cli.exec"}}
        validate_contracts(caps)

        bad_index = {"interfaces": {"cli": bindings}, "commands": {"cli exec": "cli.other"}}
        with self.assertRaisesRegex(ValueError, "command index differs"):
            validate_contracts(bad_index)


if __name__ == "__main__":
    unittest.main()
