import os
from pathlib import Path
import re
import stat
import subprocess
import sys
import tempfile
import unittest

sys.path.insert(0, str(Path(__file__).resolve().parents[1] / "tools"))
from catalog import CATALOG, ROOT, report

BINARY = Path(os.environ.get("HARNCTL_BIN", ROOT / "target/debug/harnctl"))
PLACEHOLDER_TOKENS = frozenset({"todo", "tbd", "fixme", "xxx", "placeholder"})
EXACT_PLACEHOLDERS = frozenset({"n/a", "na", "none", "null", "description", "help", "pending", "unknown"})
ARTICLES = frozenset({"a", "an", "the"})
RELATIONSHIP_FIELDS = ("conflicts", "requires", "required_unless_present_any", "required_unless_present_all")


def _norm_ws(text):
    return " ".join(text.split())


def _tokens(text):
    return re.findall(r"[a-z0-9]+", text.lower())


def _meaningful_reason(text, *, identifiers=(), command=None):
    if not isinstance(text, str) or not text.strip():
        return "missing or empty description"
    stripped = text.strip()
    words = _tokens(stripped)
    if len(words) < 2:
        return f"too short ({stripped!r})"
    if stripped.lower() in EXACT_PLACEHOLDERS or (set(words) & PLACEHOLDER_TOKENS):
        return f"placeholder text ({stripped!r})"
    meaningful = set(words) - ARTICLES
    id_tokens = set()
    for ident in identifiers:
        if ident:
            id_tokens.update(_tokens(ident))
    if id_tokens and meaningful <= id_tokens:
        return f"restates identifier ({stripped!r})"
    if command and meaningful <= set(_tokens(command)):
        return f"restates command ({stripped!r})"
    return None


def _usage_section(help_text):
    lines = []
    in_usage = False
    for line in help_text.splitlines():
        if line.startswith("Usage:"):
            in_usage = True
        elif in_usage and not line.strip():
            break
        if in_usage:
            lines.append(line)
    return _norm_ws(" ".join(lines))


def _create_poisoned_bin(bin_dir, sentinel, harnesses):
    for name in (*harnesses, "agy"):
        stub = bin_dir / name
        stub.write_text(f"#!/bin/sh\nprintf '%s\\n' \"$0 $*\" >> {str(sentinel)!r}\nexit 99\n")
        stub.chmod(stub.stat().st_mode | stat.S_IXUSR)
    return f"{bin_dir}:/usr/bin:/bin"


class CliQuality(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        cls.harnesses = sorted(p.name for p in CATALOG.iterdir() if p.is_dir())
        if not cls.harnesses:
            raise RuntimeError("no harnesses discovered in catalog")
        cls._tmp = tempfile.TemporaryDirectory()
        tmp_path = Path(cls._tmp.name)
        cls.cwd = tmp_path / "work"
        cls.cwd.mkdir()
        cls.sentinel = tmp_path / "harness_invoked.log"
        stub_bin = tmp_path / "bin"
        stub_bin.mkdir()
        poisoned_path = _create_poisoned_bin(stub_bin, cls.sentinel, cls.harnesses)
        cls._help_env = {
            "PATH": poisoned_path,
            "HOME": str(cls.cwd),
            "CLAUDE_CONFIG_DIR": str(cls.cwd),
            "CODEX_HOME": str(cls.cwd),
            "XDG_CONFIG_HOME": str(cls.cwd),
            "DISABLE_AUTOUPDATER": "1",
            "CLAUDE_CODE_DISABLE_NONESSENTIAL_TRAFFIC": "1",
            "ANTHROPIC_BASE_URL": "http://127.0.0.1:1",
        }

        cls.reports = {h: report(BINARY, h) for h in cls.harnesses}
        cls.help_calls = []
        cls.leaf_help = {}

        def run_help(args):
            proc = subprocess.run(
                [BINARY, *args],
                cwd=cls.cwd,
                env=cls._help_env,
                stdin=subprocess.DEVNULL,
                capture_output=True,
                text=True,
                timeout=20,
            )
            cls.help_calls.append((args, proc.returncode, proc.stdout, proc.stderr))
            return proc

        run_help(["--help"])
        for harness in cls.harnesses:
            run_help([harness, "--help"])
            seen_groups = set()
            seen_commands = set()
            for entries in cls.reports[harness]["interfaces"].values():
                for binding in entries.values():
                    if binding["contract"] is None:
                        continue
                    cmd = binding["command"]
                    if cmd in seen_commands:
                        continue
                    seen_commands.add(cmd)
                    tokens = cmd.split()
                    if len(tokens) > 1 and tokens[0] not in seen_groups:
                        seen_groups.add(tokens[0])
                        run_help([harness, tokens[0], "--help"])
                    proc = run_help([harness, *tokens, "--help"])
                    if proc.returncode == 0:
                        cls.leaf_help[(harness, cmd)] = proc.stdout

    @classmethod
    def tearDownClass(cls):
        cls._tmp.cleanup()

    def test_help_never_invokes_harnesses(self):
        self.assertFalse(
            self.sentinel.exists(),
            f"help invoked harness binary: {self.sentinel.read_text() if self.sentinel.exists() else ''}",
        )
        failures = [
            f"{' '.join(args)}: rc={rc} stderr={err.strip()!r}"
            for args, rc, out, err in self.help_calls
            if rc != 0 or "Usage:" not in out
        ]
        self.assertEqual(failures, [], "\n".join(failures))

    def test_description_quality_rejects_placeholders_and_restatement(self):
        self.assertIsNotNone(_meaningful_reason("", identifiers=["model"]))
        self.assertIsNotNone(_meaningful_reason("TODO", identifiers=["model"]))
        self.assertIsNotNone(_meaningful_reason("Placeholder text", identifiers=["model"]))
        self.assertIsNotNone(_meaningful_reason("Thread ID", identifiers=["thread-id", "THREAD_ID"]))
        self.assertIsNotNone(_meaningful_reason("The session ID", identifiers=["session-id"]))
        self.assertIsNotNone(_meaningful_reason("Cli launch", command="cli launch"))
        self.assertIsNone(_meaningful_reason("Set the session ID", identifiers=["session-id"], command="cli launch"))
        self.assertIsNone(_meaningful_reason("Select the initial model", identifiers=["model"], command="cli launch"))

    def test_contract_inputs_and_controls_have_meaningful_descriptions(self):
        failures = []
        for harness in self.harnesses:
            for ns, entries in self.reports[harness]["interfaces"].items():
                commands = {}
                for key, binding in entries.items():
                    contract = binding["contract"]
                    if contract is None:
                        continue
                    cmd = binding["command"]
                    commands[cmd] = contract
                    about = binding["usage"].split("  ", 1)[-1]
                    if reason := _meaningful_reason(about, command=cmd):
                        failures.append(f"{harness} {ns}/{key} ({cmd}) command usage: {reason}")
                    seen_inputs = set()
                    for inp in contract["inputs"]:
                        name = inp["name"]
                        if name in seen_inputs:
                            failures.append(f"{harness} {ns}/{key} ({cmd}) duplicate input {name}")
                            continue
                        seen_inputs.add(name)
                        identifiers = [name, inp.get("long"), inp.get("short"), *inp.get("values", ())]
                        if reason := _meaningful_reason(inp.get("description"), identifiers=identifiers, command=cmd):
                            failures.append(f"{harness} {ns}/{key} ({cmd}) input {name}: {reason}")
                for key, binding in entries.items():
                    param = binding["parameter"]
                    if param is None:
                        continue
                    cmd = binding["command"]
                    if reason := _meaningful_reason(binding["usage"], identifiers=[param], command=cmd):
                        failures.append(f"{harness} {ns}/{key} ({cmd}) control {param} usage: {reason}")
                    parent = commands.get(cmd)
                    if not parent or not any(i["name"] == param for i in parent["inputs"]):
                        failures.append(f"{harness} {ns}/{key} ({cmd}) control {param} missing from parent inputs")
        self.assertEqual(failures, [], "\n".join(failures))

    def test_leaf_help_consistency_and_semantics(self):
        failures = []
        for harness in self.harnesses:
            for ns, entries in self.reports[harness]["interfaces"].items():
                for key, binding in entries.items():
                    contract = binding["contract"]
                    if contract is None:
                        continue
                    cmd = binding["command"]
                    help_text = self.leaf_help.get((harness, cmd))
                    if help_text is None:
                        failures.append(f"{harness} {ns}/{key} ({cmd}): missing leaf --help output")
                        continue
                    norm_help = _norm_ws(help_text)
                    usage_line = _usage_section(help_text)
                    if cmd not in usage_line:
                        failures.append(f"{harness} {ns}/{key} ({cmd}): command missing from Usage: {usage_line!r}")
                    expected_about = _norm_ws(binding["usage"].split("  ", 1)[-1])
                    if expected_about not in norm_help:
                        failures.append(f"{harness} {ns}/{key} ({cmd}): about missing from --help: {expected_about!r}")
                    for inp in contract["inputs"]:
                        name = inp["name"]
                        desc = inp.get("description")
                        if isinstance(desc, str) and desc.strip():
                            norm_desc = _norm_ws(desc)
                            if norm_desc not in norm_help:
                                failures.append(f"{harness} {ns}/{key} ({cmd}) input {name}: description missing from --help: {norm_desc!r}")
                        long_name = inp.get("long")
                        short_name = inp.get("short")
                        if long_name and f"--{long_name}" not in norm_help:
                            failures.append(f"{harness} {ns}/{key} ({cmd}) input {name}: --{long_name} missing from --help")
                        if long_name and inp.get("required") and f"--{long_name}" not in usage_line:
                            failures.append(f"{harness} {ns}/{key} ({cmd}) input {name}: required --{long_name} missing from Usage")
                        if short_name and f"-{short_name}" not in norm_help:
                            failures.append(f"{harness} {ns}/{key} ({cmd}) input {name}: -{short_name} missing from --help")
                        if not long_name and not short_name:
                            vname = inp["values"][0] if inp.get("values") else name
                            token = f"<{vname}>" if inp["required"] else f"[{vname}]"
                            if token not in usage_line:
                                failures.append(f"{harness} {ns}/{key} ({cmd}) input {name}: positional {token} missing from Usage")
                            if inp.get("after_separator"):
                                sep = re.search(r"(?:^|[\s\[])--\s", usage_line)
                                if not sep or sep.start() > usage_line.index(token):
                                    failures.append(f"{harness} {ns}/{key} ({cmd}) input {name}: positional missing after '--' in Usage")
                            if inp.get("max") is None or inp["max"] > 1:
                                if f"{token}..." not in norm_help:
                                    failures.append(f"{harness} {ns}/{key} ({cmd}) input {name}: repeatable {token}... missing from --help")
                        else:
                            for val in inp.get("values", ()):
                                optional_single = inp.get("min") == 0 and inp.get("max") == 1
                                if f"<{val}>" not in norm_help and not (optional_single and f"[{val}]" in norm_help):
                                    failures.append(f"{harness} {ns}/{key} ({cmd}) input {name}: value placeholder {val} missing from --help")
                        choices = inp.get("choices", ())
                        if choices:
                            if "[possible values:" not in norm_help or any(c not in norm_help for c in choices):
                                failures.append(f"{harness} {ns}/{key} ({cmd}) input {name}: choices {choices} missing from --help")
        self.assertEqual(failures, [], "\n".join(failures))

    def test_input_relationships_reference_valid_peers(self):
        failures = []
        for harness in self.harnesses:
            for ns, entries in self.reports[harness]["interfaces"].items():
                for key, binding in entries.items():
                    contract = binding["contract"]
                    if contract is None:
                        continue
                    cmd = binding["command"]
                    by_name = {i["name"]: i for i in contract["inputs"]}
                    for inp in contract["inputs"]:
                        name = inp["name"]
                        for rel in RELATIONSHIP_FIELDS:
                            if rel not in inp:
                                continue
                            peers = inp[rel]
                            if not isinstance(peers, list) or not peers or len(peers) != len(set(peers)):
                                failures.append(f"{harness} {ns}/{key} ({cmd}) input {name}: malformed {rel}={peers!r}")
                                continue
                            for peer in peers:
                                if peer == name or peer not in by_name:
                                    failures.append(f"{harness} {ns}/{key} ({cmd}) input {name}: invalid {rel} peer {peer!r}")
                        for peer in inp.get("conflicts", ()):
                            if peer in by_name and name not in by_name[peer].get("conflicts", ()):
                                failures.append(f"{harness} {ns}/{key} ({cmd}) input {name}: asymmetric conflict with {peer!r}")
                        overlap = sorted(set(inp.get("conflicts", ())) & set(inp.get("requires", ())))
                        if overlap:
                            failures.append(f"{harness} {ns}/{key} ({cmd}) input {name}: conflicts and requires overlap {overlap}")
        self.assertEqual(failures, [], "\n".join(failures))


if __name__ == "__main__":
    unittest.main()
