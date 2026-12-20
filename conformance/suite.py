"""Discover behavioral checks without importing or executing them."""
import ast
from dataclasses import dataclass
import json
import os
from pathlib import Path
import subprocess
import sys
import tempfile

ROOT = Path(__file__).resolve().parent
OUTCOMES = {"observed", "handoff_requested", "confirmed", "dispatched", "queued", "streamed"}


@dataclass(frozen=True)
class Case:
    path: Path
    members: tuple
    requires: tuple

    @property
    def name(self):
        return f"{self.path.parent.name}/{self.path.stem}"


def declarations(path):
    tree = ast.parse(path.read_text(), filename=str(path))
    meta = {}
    for node in tree.body:
        if not isinstance(node, ast.Assign) or len(node.targets) != 1:
            continue
        name = getattr(node.targets[0], "id", None)
        if name in ("MEMBERS", "REQUIRES"):
            values = ast.literal_eval(node.value)
            if (name in meta or not isinstance(values, list) or not values
                    or not all(isinstance(v, str) and v for v in values) or len(values) != len(set(values))):
                raise ValueError(f"{path}: invalid {name}")
            meta[name] = tuple(values)
    if "MEMBERS" not in meta:
        raise ValueError(f"{path}: missing MEMBERS")
    requires = meta.get("REQUIRES", ())
    if set(requires) - {"sdk", "account", "child"} or ("child" in requires and "account" not in requires):
        raise ValueError(f"{path}: invalid prerequisites")
    return Case(path, meta["MEMBERS"], requires)


def discover(harness, members, root=ROOT):
    cases = []
    for path in sorted((root / harness).glob("*/*.py")):
        case = declarations(path)
        unknown = set(case.members) - members.keys()
        if unknown:
            raise ValueError(f"{path}: unknown inventory members {sorted(unknown)}")
        if not any(members[key]["namespace"] == path.parent.name for key in case.members):
            raise ValueError(f"{path}: no member of this interface")
        cases.append(case)
    return cases


def check_trace(lines, harness, reference, expected):
    seen = set()
    for line in lines:
        record = json.loads(line)
        if record["harness"] != harness:
            raise ValueError("wrong harness in trace")
        if record["outcome"] not in OUTCOMES:
            continue
        for key in [record["capability"], *record.get("controls", [])]:
            if reference[key]["implementation"]["id"] != record["implementation"]:
                raise ValueError(f"unexpected implementation for {key}")
            seen.add(key)
        if harness == "claude" and record["capability"] == "launch":
            seen.update("hook." + name for name in record.get("hooks", []))
    if missing := set(expected) - seen:
        raise ValueError(f"check did not exercise {sorted(missing)}")


def execute(case, harness, binary, reference, sdk):
    with tempfile.TemporaryDirectory() as tmp:
        trace = Path(tmp) / "trace"
        trace.touch(mode=0o600)
        cmd = [sys.executable, "-B", case.path, binary, trace]
        if "sdk" in case.requires:
            cmd.append(sdk)
        env = dict(os.environ, PYTHONPATH=str(case.path.parent.parent))
        env.pop("PYTHONOPTIMIZE", None)
        subprocess.run(cmd, check=True, env=env, cwd=ROOT.parent, timeout=180, stdout=sys.stderr)
        check_trace(trace.read_text().splitlines(), harness, reference, case.members)


def exit_status(results, gaps, *, run, strict, explicit):
    states = set(results.values())
    if "failed" in states or (run and "passed" not in states):
        return 1
    if "skipped" in states and (strict or explicit):
        return 1
    if strict and gaps:
        return 1
    return 0
