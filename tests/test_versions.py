"""Isolated unit tests for verification.versions."""

import os
from pathlib import Path
import subprocess
import tempfile
import unittest
from unittest.mock import patch

from verification import checks, contracts, versions


class TestVersions(unittest.TestCase):
    def _make_fake_exe(self, directory: str, harness: str) -> Path:
        exe_name = "agy" if harness == "antigravity" else harness
        fake_exe = Path(directory) / exe_name
        fake_exe.write_text("#!/bin/sh\n")
        fake_exe.chmod(0o755)
        return fake_exe

    def test_unsupported_harness_fails_closed(self):
        with self.assertRaisesRegex(ValueError, "unsupported harness"):
            versions.installed_version("unknown")

    def test_missing_executable_fails_closed(self):
        with tempfile.TemporaryDirectory() as tmp, patch.dict(os.environ, {"PATH": tmp}):
            with self.assertRaises(FileNotFoundError):
                versions.installed_version("claude")

    def test_interactive_launch_and_verification_agree_on_supported_releases(self):
        cases = [
            ("antigravity", ["1.5.31", "1.6.4", "1.6.7"], ["1.5.30", "1.6.8"]),
            ("claude", ["2.1.352", "2.1.358"], ["2.1.351", "2.1.359"]),
            ("codex", ["0.178.0", "0.180.0"], ["0.177.0", "0.181.0-alpha.1"]),
        ]
        with tempfile.TemporaryDirectory() as tmp:
            for harness, supported, rejected in cases:
                exe = self._make_fake_exe(tmp, harness)
                for version in supported + rejected:
                    with self.subTest(harness=harness, version=version):
                        exe.write_text(
                            f'#!/bin/sh\nif [ "$1" = --version ]; then echo {version}; else echo launched; fi\n'
                        )
                        result = subprocess.run(
                            [contracts.harnctl_binary(), harness, "cli", "launch"],
                            cwd=tmp, env={"PATH": tmp, "HOME": tmp},
                            capture_output=True, text=True, timeout=10,
                        )
                        allowed = version in supported
                        self.assertEqual(checks.verify_installed_version(harness, version), allowed)
                        self.assertEqual(result.returncode == 0, allowed, result.stderr)
                        self.assertEqual(result.stdout, "launched\n" if allowed else "")

    def test_parses_supported_version_outputs(self):
        cases = [
            ("claude", "2.1.358\n", "2.1.358"),
            ("claude", "2.1.358 (Claude Code)\n", "2.1.358"),
            ("codex", "codex-cli 0.179.0\n", "0.179.0"),
            ("codex", "codex 0.179.0\n", "0.179.0"),
            ("codex", "0.179.0\n", "0.179.0"),
            ("antigravity", "1.5.31\n", "1.5.31"),
        ]
        for harness, stdout, expected in cases:
            with self.subTest(harness=harness, stdout=stdout):
                with tempfile.TemporaryDirectory() as tmp:
                    fake_exe = self._make_fake_exe(tmp, harness)
                    env_patch = {
                        "PATH": tmp,
                        "OPENAI_API_KEY": "secret",
                        "ANTHROPIC_API_KEY": "secret",
                    }
                    captured = {}

                    def fake_check_output(cmd, **kwargs):
                        captured["cmd"] = cmd
                        captured["kwargs"] = kwargs
                        return stdout

                    with (
                        patch.dict(os.environ, env_patch),
                        patch.object(versions.subprocess, "check_output", side_effect=fake_check_output),
                    ):
                        self.assertEqual(versions.installed_version(harness), expected)

                    self.assertEqual(captured["cmd"], [str(fake_exe), "--version"])
                    env = captured["kwargs"]["env"]
                    home = captured["kwargs"]["cwd"]
                    self.assertEqual(env["HOME"], home)
                    self.assertEqual(env["CLAUDE_CONFIG_DIR"], home)
                    self.assertEqual(env["CODEX_HOME"], home)
                    self.assertEqual(env["XDG_CONFIG_HOME"], home)
                    self.assertNotIn("OPENAI_API_KEY", env)
                    self.assertNotIn("ANTHROPIC_API_KEY", env)
                    self.assertEqual(captured["kwargs"]["timeout"], 20)

    def test_relative_path_resolved_to_absolute_before_cwd(self):
        captured = {}

        def fake_check_output(cmd, **kwargs):
            captured["cmd"] = cmd
            return "2.1.358\n"

        with (
            patch.object(versions.shutil, "which", return_value="bin/claude"),
            patch.object(versions.subprocess, "check_output", side_effect=fake_check_output),
        ):
            self.assertEqual(versions.installed_version("claude"), "2.1.358")

        self.assertEqual(captured["cmd"], [os.path.abspath("bin/claude"), "--version"])

    def test_malformed_or_empty_output_fails_closed(self):
        cases = [
            ("claude", ""),
            ("claude", "   \n"),
            ("claude", "Claude Code"),
            ("claude", "1.2.3 arbitrary garbage\n"),
            ("claude", "2.1.358\n (Claude Code)"),
            ("codex", ""),
            ("codex", "codex-cli"),
            ("codex", "other 0.179.0"),
            ("codex", "codex-cli\n0.179.0"),
            ("antigravity", ""),
            ("antigravity", "agy 1.5.31"),
        ]
        for harness, stdout in cases:
            with self.subTest(harness=harness, stdout=stdout):
                with tempfile.TemporaryDirectory() as tmp:
                    self._make_fake_exe(tmp, harness)
                    with (
                        patch.dict(os.environ, {"PATH": tmp}),
                        patch.object(versions.subprocess, "check_output", return_value=stdout),
                    ):
                        with self.assertRaises(ValueError):
                            versions.installed_version(harness)

    def test_subprocess_error_and_timeout_fail_closed(self):
        with tempfile.TemporaryDirectory() as tmp:
            fake_exe = self._make_fake_exe(tmp, "claude")
            with patch.dict(os.environ, {"PATH": tmp}):
                with patch.object(
                    versions.subprocess,
                    "check_output",
                    side_effect=subprocess.CalledProcessError(1, [str(fake_exe), "--version"]),
                ):
                    with self.assertRaises(subprocess.CalledProcessError):
                        versions.installed_version("claude")

                with patch.object(
                    versions.subprocess,
                    "check_output",
                    side_effect=subprocess.TimeoutExpired([str(fake_exe), "--version"], 20),
                ):
                    with self.assertRaises(subprocess.TimeoutExpired):
                        versions.installed_version("claude")

    def test_contracts_returns_declarations_without_probing_installed_version(self):
        with (
            patch.object(contracts, "declarations", return_value={"claude": {"interfaces": {}, "commands": {}}}),
            patch.object(versions, "installed_version", side_effect=AssertionError("must not probe")),
        ):
            result = contracts.contracts("claude")
        self.assertEqual(result, {"interfaces": {}, "commands": {}})

    def test_verify_installed_version_handles_exit_codes(self):
        cmd = ["cargo", "run", "--locked", "--quiet", "--example", "compatible", "--", "claude", "2.1.358"]
        with patch.object(
            checks,
            "run_cargo_example",
            return_value=subprocess.CompletedProcess(cmd, 0),
        ) as mock_run:
            self.assertTrue(checks.verify_installed_version("claude", "2.1.358"))
            mock_run.assert_called_once_with("compatible", ["claude", "2.1.358"], check=False)

        with patch.object(
            checks,
            "run_cargo_example",
            return_value=subprocess.CompletedProcess(cmd, 1),
        ):
            self.assertFalse(checks.verify_installed_version("claude", "2.1.358"))

        for code in (2, 101):
            with self.subTest(returncode=code):
                with patch.object(
                    checks,
                    "run_cargo_example",
                    return_value=subprocess.CompletedProcess(cmd, code),
                ):
                    with self.assertRaises(subprocess.CalledProcessError) as ctx:
                        checks.verify_installed_version("unknown", "1.0.0")
                    self.assertEqual(ctx.exception.returncode, code)

    def test_run_cargo_example_invokes_locked_example(self):
        with patch.object(contracts.subprocess, "run") as mock_run:
            contracts.run_cargo_example("compatible", ["claude", "2.1.358"], check=False)
        args, kwargs = mock_run.call_args
        self.assertEqual(
            args[0],
            ["cargo", "run", "--locked", "--quiet", "--example", "compatible", "--", "claude", "2.1.358"],
        )
        self.assertEqual(kwargs["cwd"], contracts.ROOT)
        self.assertFalse(kwargs["check"])
        self.assertEqual(kwargs["stdout"], subprocess.DEVNULL)
