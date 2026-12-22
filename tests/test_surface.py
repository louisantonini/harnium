from concurrent.futures import ThreadPoolExecutor
import shutil
import sys
import tempfile
import unittest
from pathlib import Path

import duckdb

from verification.catalog import CATALOG, ROOT, _connect, harness_names, load, record_outcomes, validate_interface
from verification.contracts import contracts, validate_bindings, validate_contracts


def roadmap_version_rows():
    rendered = []
    for harness in harness_names():
        target, _, _ = load(harness)
        label = {"claude": "Claude Code"}.get(harness, harness.title())
        sdk = target["sdk"]["requirement"] if "sdk" in target else "—"
        rendered.append(f"| [{label}](catalog/dependencies.csv) | {target['requirement']} | {sdk} | {target['platform']} |")
    return rendered


def update_roadmap_versions():
    path = ROOT / "ROADMAP.md"
    lines = path.read_text().splitlines()
    start = next(i for i, line in enumerate(lines) if "](catalog/dependencies.csv)" in line)
    end = start
    while end < len(lines) and "](catalog/dependencies.csv)" in lines[end]:
        end += 1
    lines[start:end] = roadmap_version_rows()
    path.write_text("\n".join(lines) + "\n")


class Surface(unittest.TestCase):
    def test_cli_launch_and_prompt_controls_have_parameter_bindings(self):
        for harness in harness_names():
            cli = contracts(harness)["interfaces"]["cli"]
            for command in cli.values():
                path = command["command"]
                if command["parameter"] or path not in {"cli launch", "cli exec", "cli print", "cli print stream"}:
                    continue
                with self.subTest(harness=harness, command=path):
                    self.assertCountEqual(
                        [arg["name"] for arg in command["contract"]["inputs"]
                         if not arg["after_separator"] and not arg["required"]],
                        [b["parameter"] for b in cli.values() if b["command"] == path and b["parameter"]],
                    )

    def test_roadmap_versions_match_catalog(self):
        roadmap = (ROOT / "ROADMAP.md").read_text()
        rows = [line for line in roadmap.splitlines() if "](catalog/dependencies.csv)" in line]
        self.assertEqual(rows, roadmap_version_rows())

    def test_coverage_counts_only_bound_non_tui_operations(self):
        with _connect() as db:
            self.assertEqual(db.execute(
                "SELECT sum(known), sum(implemented), sum(derived), sum(excluded) FROM coverage"
            ).fetchone(), (960, 228, 45, 399))
            self.assertEqual(db.execute(
                "SELECT known, implemented, coverage_pct FROM interface_coverage "
                "WHERE harness = 'codex' AND interface = 'cli'"
            ).fetchone(), (119, 18, 15.1))
            for ns in ("process", "tui"):
                rows = db.execute(
                    "SELECT known, implemented, coverage_pct, derived, excluded FROM interface_coverage "
                    "WHERE interface = ?", [ns]
                ).fetchall()
                self.assertTrue(rows)
                for known, implemented, percent, derived, excluded in rows:
                    self.assertEqual((known, implemented, percent), (0, 0, None))
                    self.assertGreater(derived if ns == "process" else excluded, 0)

    def test_property_runs_merge_independently_and_preserve_known_outcomes(self):
        with tempfile.TemporaryDirectory() as work:
            root, dst = self._copy_catalog(work)
            path = dst / "bindings.csv"
            path.write_text("key,transparency,cleanup\n"
                            "claude.cli.launch,unknown,unknown\n"
                            "claude.cli.launch.on,verified,failing\n"
                            "codex.cli.launch.interactive,unknown,verified\n")
            with ThreadPoolExecutor(max_workers=2) as pool:
                results = [pool.submit(record_outcomes, "claude", suite, {"cli": {
                    "launch": {"result": outcome}, "launch.on": {"result": "unknown"},
                }}, dst) for suite, outcome in [("cleanup", "verified"), ("transparency", "failing")]]
                for result in results:
                    result.result()
            with _connect(root) as db:
                self.assertEqual(db.execute(
                    "SELECT key, transparency, cleanup FROM catalog WHERE bound ORDER BY key"
                ).fetchall(), [
                    ("claude.cli.launch", "failing", "verified"),
                    ("claude.cli.launch.on", "verified", "failing"),
                    ("codex.cli.launch.interactive", "unknown", "verified"),
                ])
            before = path.stat().st_ino
            record_outcomes("claude", "cleanup", {"cli": {"launch": {"result": "verified"}}}, dst)
            self.assertEqual(before, path.stat().st_ino)
            record_outcomes("claude", "transparency", {"cli": {"launch": {"result": "verified"}}}, dst)
            self.assertIn("claude.cli.launch,verified,verified", path.read_text())

    def test_invalid_outcome_rejected(self):
        with tempfile.TemporaryDirectory() as work:
            root, dst = self._copy_catalog(work)
            (dst / "bindings.csv").write_text("key,transparency,cleanup\nclaude.cli.launch,yes,unknown\n")
            with self.assertRaises(duckdb.Error):
                with _connect(root):
                    pass

    def _copy_catalog(self, tmpdir):
        dst = Path(tmpdir) / "catalog"
        shutil.copytree(CATALOG, dst)
        return Path(tmpdir), dst

    def test_duplicate_and_invalid_keys_rejected(self):
        # Duplicate key in bindings.csv
        with tempfile.TemporaryDirectory() as tmpdir:
            root, dst = self._copy_catalog(tmpdir)
            bindings = dst / "bindings.csv"
            lines = bindings.read_text().splitlines()
            bindings.write_text("\n".join(lines + [lines[1]]) + "\n")
            with self.assertRaisesRegex(duckdb.ConstraintException, r"duplicate key"):
                with _connect(root):
                    pass

        # Duplicate key in members.csv
        with tempfile.TemporaryDirectory() as tmpdir:
            root, dst = self._copy_catalog(tmpdir)
            members = dst / "members.csv"
            lines = members.read_text().splitlines()
            members.write_text("\n".join(lines + [lines[1]]) + "\n")
            with self.assertRaisesRegex(duckdb.ConstraintException, r"duplicate key"):
                with _connect(root):
                    pass

        # Invalid key in members.csv (too few segments)
        with tempfile.TemporaryDirectory() as tmpdir:
            root, dst = self._copy_catalog(tmpdir)
            members = dst / "members.csv"
            members.write_text(members.read_text() + "codex.cli,src,desc\n")
            with self.assertRaises(duckdb.ConstraintException):
                with _connect(root):
                    pass

        # Invalid key in bindings.csv (interface == first member segment)
        with tempfile.TemporaryDirectory() as tmpdir:
            root, dst = self._copy_catalog(tmpdir)
            bindings = dst / "bindings.csv"
            bindings.write_text(bindings.read_text() + "codex.cli.cli,unknown,unknown\n")
            with self.assertRaises(duckdb.ConstraintException):
                with _connect(root):
                    pass

    def test_one_platform_declaration_per_harness(self):
        with tempfile.TemporaryDirectory() as tmpdir:
            root, dst = self._copy_catalog(tmpdir)
            with (dst / "dependencies.csv").open("a") as rows:
                rows.write("claude.extra,=1.0.0,,darwin-arm64\n")
            with self.assertRaisesRegex(duckdb.Error, "exactly one CLI platform"):
                with _connect(root):
                    pass

    def test_unknown_harness_rejected(self):
        with self.assertRaisesRegex(ValueError, r"unknown harness"):
            load("unknown_harness")

    def test_inferred_classification_by_exact_matching(self):
        with _connect() as db:
            bound_native_key = db.execute(
                "SELECT key FROM catalog WHERE kind = 'native' AND bound = true ORDER BY key LIMIT 1"
            ).fetchone()[0]

        with tempfile.TemporaryDirectory() as tmpdir:
            root, dst = self._copy_catalog(tmpdir)
            members = dst / "members.csv"
            lines = members.read_text().splitlines()
            prefix = f"{bound_native_key},"
            filtered = [line for line in lines if not line.startswith(prefix)]
            self.assertEqual(len(filtered), len(lines) - 1)
            members.write_text("\n".join(filtered) + "\n")
            with _connect(root) as db:
                row = db.execute(
                    "SELECT kind, bound FROM catalog WHERE key = ?",
                    [bound_native_key],
                ).fetchone()
                self.assertEqual(row, ("derived", True))

    def test_derived_only_interfaces(self):
        with _connect() as db:
            kinds = db.execute(
                "SELECT DISTINCT kind FROM catalog WHERE interface = 'process'"
            ).fetchall()
            self.assertEqual(kinds, [("derived",)])
            ifaces = {row[0] for row in db.execute("SELECT key FROM interfaces").fetchall()}
            self.assertTrue(any(k.endswith(".process") for k in ifaces))

    def test_hierarchy_implicit_grouping(self):
        with _connect() as db:
            rows = db.execute(
                "SELECT key, parent, is_member, bound FROM hierarchy"
            ).fetchall()
            self.assertTrue(rows)
            for key, parent, is_member, bound in rows:
                self.assertIsInstance(is_member, bool)
                self.assertIsInstance(bound, bool)
                if parent is not None:
                    self.assertTrue(
                        key.startswith(parent + ".") and "." not in key[len(parent) + 1:],
                        f"unexpected parent {parent!r} for key {key!r}",
                    )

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
            "exec": {},
            "exec.ephemeral": {},
            "exec.output_schema": {},
        }
        bindings = {
            "exec": self._cmd("cli", "cli exec", inputs=("ephemeral", "output-schema")),
        }
        # Unbound native siblings do not block strict membership validation.
        validate_interface("cli", members, bindings)

        # Declared-binding membership validation remains strict.
        with self.assertRaisesRegex(ValueError, "undeclared binding"):
            validate_interface("cli", members, dict(bindings, **{"exec.on": self._param("cli", "cli exec", "ephemeral")}))

        with_derived_param = dict(bindings, **{"exec.on": self._param("cli", "cli exec", "ephemeral")})
        validate_interface("cli", members, with_derived_param, ("exec.on",))

        with self.assertRaisesRegex(ValueError, "unimplemented derived declarations"):
            validate_interface("cli", members, bindings, ("exec.on",))

        with self.assertRaisesRegex(ValueError, "ambiguous catalog declaration"):
            validate_interface("cli", members, bindings, ("exec",))

        with self.assertRaisesRegex(ValueError, "duplicate derived declarations"):
            validate_interface("cli", members, bindings, ("exec.on", "exec.on"))

    def test_validate_bindings_and_contracts_enforce_parser_and_command_index(self):
        bindings = {
            "exec": self._cmd("cli", "cli exec", inputs=("ephemeral", "output-schema")),
        }
        self.assertEqual(validate_bindings("cli", bindings), {"cli exec": "exec"})

        bad_input = dict(bindings, **{"exec.ephemeral": self._param("cli", "cli exec", "unknown")})
        with self.assertRaisesRegex(ValueError, "invalid parameter"):
            validate_bindings("cli", bad_input)

        duplicate_param = dict(bindings, **{
            "exec.ephemeral": self._param("cli", "cli exec", "ephemeral"),
            "exec.output_schema": self._param("cli", "cli exec", "ephemeral"),
        })
        with self.assertRaisesRegex(ValueError, "invalid parameter"):
            validate_bindings("cli", duplicate_param)

        caps = {"interfaces": {"cli": bindings}, "commands": {"cli exec": "exec"}}
        validate_contracts(caps)

        bad_index = {"interfaces": {"cli": bindings}, "commands": {"cli exec": "other"}}
        with self.assertRaisesRegex(ValueError, "command index differs"):
            validate_contracts(bad_index)


if __name__ == "__main__":
    if sys.argv[1:] == ["--update-roadmap"]:
        update_roadmap_versions()
    else:
        unittest.main()
