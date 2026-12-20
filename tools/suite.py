"""Discover behavioral checks without importing or executing them."""
import ast
from dataclasses import dataclass
import json
import os
from pathlib import Path
import subprocess
import sys
import tempfile

ROOT = Path(__file__).resolve().parents[1] / "conformance"
OUTCOMES = {"observed", "handoff_requested", "confirmed", "dispatched", "queued", "streamed"}


@dataclass(frozen=True)
class Case:
    path: Path
    members: tuple
    requires: tuple
    events: bool = False

    @property
    def namespace(self):
        return self.path.parent.name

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
        if name in ("MEMBERS", "EVENTS", "REQUIRES"):
            values = ast.literal_eval(node.value)
            if (name in meta or not isinstance(values, list) or not values
                    or not all(isinstance(v, str) and v for v in values) or len(values) != len(set(values))):
                raise ValueError(f"{path}: invalid {name}")
            meta[name] = tuple(values)
    if ("MEMBERS" in meta) == ("EVENTS" in meta):
        raise ValueError(f"{path}: declare either MEMBERS or EVENTS")
    requires = meta.get("REQUIRES", ())
    if set(requires) - {"sdk", "account", "child"} or ("child" in requires and "account" not in requires):
        raise ValueError(f"{path}: invalid prerequisites")
    return Case(path, meta.get("MEMBERS") or meta["EVENTS"], requires, "EVENTS" in meta)


def discover(harness, interfaces, root=ROOT, *, bindings=None):
    cases = []
    for path in sorted((root / harness).glob("*/*.py")):
        case = declarations(path)
        unknown = set(case.members) - interfaces.get(case.namespace, {}).keys()
        if unknown:
            raise ValueError(f"{path}: unknown inventory members {sorted(unknown)}")
        if bindings is not None:
            bound = bindings.get(case.namespace, {}).keys()
            invalid = set(case.members) & bound if case.events else set(case.members) - bound
            if invalid:
                raise ValueError(f"{path}: expected {'native events' if case.events else 'bindings'} for {sorted(invalid)}")
        cases.append(case)
    return cases


def check_trace(lines, harness, namespace, reference, expected):
    seen = set()
    for line in lines:
        record = json.loads(line)
        if record["harness"] != harness:
            raise ValueError("wrong harness in trace")
        if record["namespace"] != namespace:
            continue
        if "event" in record:
            if record["event"] in reference or "binding" in record:
                raise ValueError("native event cannot stand in for a binding")
            seen.add(record["event"])
            continue
        if record["outcome"] not in OUTCOMES:
            continue
        key = record["binding"]
        owner = reference[key]
        if owner["parameter"] is not None or owner["implementation"]["id"] != record["implementation"]:
            raise ValueError(f"invalid command receipt for {key}")
        seen.add(key)
        for control in record.get("controls", []):
            parameter = reference[control]
            if (not parameter["parameter"] or parameter["command"] != owner["command"]
                    or parameter["implementation"]["id"] != record["implementation"]):
                raise ValueError(f"{control} is not a parameter of {key}")
            seen.add(control)
    if missing := set(expected) - seen:
        raise ValueError(f"check did not exercise {sorted(missing)}")


def execute(case, harness, revision, binary, reference, sdk, child):
    with tempfile.TemporaryDirectory() as tmp:
        trace = Path(tmp) / "trace"
        trace.touch(mode=0o600)
        cmd = [sys.executable, "-B", case.path, binary, trace]
        if "sdk" in case.requires:
            cmd.append(sdk)
        if "child" in case.requires:
            cmd.extend(child)
        paths = (case.path.parent.parent, case.path.parents[2], ROOT / harness, ROOT)
        env = dict(os.environ, PYTHONPATH=os.pathsep.join(map(str, paths)))
        env["HARNCTL_TARGET_REVISION"] = revision
        env.pop("PYTHONOPTIMIZE", None)
        subprocess.run(cmd, check=True, env=env, cwd=ROOT.parent, timeout=180, stdout=sys.stderr)
        check_trace(trace.read_text().splitlines(), harness, case.namespace, reference, case.members)


def coverage(scope, bindings, selected, results):
    """Count each scoped member once. All its selected checks must pass."""
    checks = {}
    for case in selected:
        for key in case.members:
            checks.setdefault((case.namespace, key), []).append(case.name)
    rows, gaps = {}, []
    counts = dict(known=0, implemented=0, bindings_with_checks=0, bindings_passed=0,
                  events_with_checks=0, events_passed=0)
    for namespace, keys in scope.items():
        entries = rows[namespace] = {}
        for key in sorted(keys):
            names = checks.get((namespace, key), [])
            states = {results[name] for name in names}
            status = next((v for v in ("failed", "skipped", "not-run", "passed") if v in states), "unchecked")
            bound = key in bindings.get(namespace, {})
            kind = "binding" if bound else "event" if names else "unbound"
            entries[key] = dict(kind=kind, checks=names, result=status)
            counts["known"] += 1
            counts["implemented"] += bound
            if bound and not names:
                gaps.append(f"{namespace}/{key}")
            if names:
                counts[f"{kind}s_with_checks"] += 1
                counts[f"{kind}s_passed"] += status == "passed"
    return rows, gaps, counts


def exit_status(results, gaps, *, run, strict, explicit):
    states = set(results.values())
    if "failed" in states or (run and "passed" not in states):
        return 1
    if "skipped" in states and (strict or explicit):
        return 1
    if strict and gaps:
        return 1
    return 0
