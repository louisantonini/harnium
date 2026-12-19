"""Compare fundamental capabilities from installed harness reports."""
import argparse
import json
import os
from pathlib import Path
import subprocess
import tempfile

ROOT = Path(__file__).resolve().parents[1]
GROUPS = {
    "Launch": {
        "interactive": "Native interactive launch",
        "initial_prompt": "Initial prompt",
        "model": "Select model",
        "effort": "Select reasoning effort",
        "resume": "Resume session",
        "fork": "Fork session",
        "instructions": "Inject system instructions",
        "tools": "Configure tools and permissions",
    },
    "Discover": {
        "instances": "Discover running instances",
        "capabilities": "Identify capabilities",
        "sessions": "List persisted sessions",
    },
    "Inspect and control": {
        "history": "Read conversation history",
        "submit": "Submit a new turn",
        "steer": "Steer an active turn",
        "interrupt": "Interrupt execution",
        "state": "Inspect execution state",
        "output": "Observe live output",
        "permissions": "Answer permission requests",
        "questions": "Answer agent questions",
        "context": "Inspect context consumption",
        "switch_model": "Change model during session",
        "agents": "Discover subagents",
        "agent_activity": "Inspect subagent activity",
        "quota": "Inspect account allowance",
    },
    "Lifecycle": {
        "session_events": "Observe session lifecycle",
        "turn_events": "Observe turn lifecycle",
        "tool_interception": "Intercept tool execution",
        "context_injection": "Inject context at lifecycle events",
        "compaction": "Observe or intercept compaction",
        "agent_events": "Observe subagent lifecycle",
    },
}


def report(binary, harness):
    with tempfile.TemporaryDirectory() as home:
        env = dict(PATH=os.environ["PATH"], HOME=home, CLAUDE_CONFIG_DIR=home,
                   CODEX_HOME=home, XDG_CONFIG_HOME=home, DISABLE_AUTOUPDATER="1",
                   CLAUDE_CODE_DISABLE_NONESSENTIAL_TRAFFIC="1", ANTHROPIC_BASE_URL="http://127.0.0.1:1")
        raw = subprocess.check_output([binary, harness, "capabilities"], cwd=home, env=env,
                                      stdin=subprocess.DEVNULL, timeout=20)
    result = json.loads(raw)["result"]
    if result["harness"] != harness:
        raise ValueError(f"Expected {harness} report")
    return result


def operation(caps, key):
    name, _, parameter = key.partition("#")
    entry = caps["reference"][name]
    routes = entry["implementations"]
    contract = entry["contract"]
    if parameter:
        # A typed input establishes support, but a launch check cannot verify its effect.
        if not any(i["name"] == parameter for i in contract["inputs"]):
            raise ValueError(f"Unknown input {key}")
        routes = [dict(r, verified=False, test=None, scope=None) for r in routes]
    elif entry.get("parameter"):
        contract = caps["reference"][caps["commands"][entry["command"]]]["contract"]

    for check in caps.get("hook_checks", []):
        if key == "hook." + check["event"]:
            parent = caps["reference"][caps["commands"][check["command"]]]
            route = {r["id"]: r for r in parent["implementations"]}[check["implementation"]]
            routes = [*routes, {**route, **check}]
            contract = parent["contract"]

    routes = [dict(r, verified=bool(caps["version_match"] and r["verified"])) for r in routes]
    eligibility = [r["available"] for r in routes]
    return dict(source=entry["source"], contract=contract, implementations=routes,
                implemented=bool(routes), verified=any(r["verified"] for r in routes),
                available=True if True in eligibility else None if None in eligibility else False)


def column(caps, mapping):
    keys = [key for group in GROUPS.values() for key in group]
    if unknown := mapping.keys() - set(keys):
        raise ValueError(f"Unknown fundamentals {sorted(unknown)}")
    result = {k: caps[k] for k in ("installed_version", "reference_version", "version_match", "counts_provisional")}
    operations = result["operations"] = {}
    cells = result["cells"] = {}
    for key in keys:
        spec = mapping.get(key, [])
        limit = None
        if isinstance(spec, dict):
            limit = spec["limited_to"]
            spec = spec["operations"]
        ids = [spec] if isinstance(spec, str) else spec
        if not isinstance(ids, list) or (key in mapping and not ids):
            raise ValueError(f"Invalid mapping for {key}")
        for name in ids:
            if name not in operations:
                operations[name] = operation(caps, name)
        entries = [operations[name] for name in ids]
        implemented = bool(entries) and all(e["implemented"] for e in entries)
        verified = implemented and all(e["verified"] for e in entries)
        availability = [e["available"] for e in entries]
        if not entries:
            status = "unmapped"
        elif not any(e["implemented"] for e in entries):
            status = "gap"
        elif limit or not implemented or (not verified and any(e["verified"] for e in entries)):
            status = "partial"
        else:
            status = "verified" if verified else "unverified"
        cells[key] = dict(status=status, operations=ids, limited_to=limit, implemented=implemented,
                          verified=verified, available=False if False in availability else
                          None if not entries or None in availability else True)
    return result


def display(columns):
    def line(label, values):
        print(f"{label:36}" + "".join(f"{value:>14}" for value in values))

    line("Harness", columns)
    for field in ("reference_version", "installed_version"):
        line(field, [c[field] or "unknown" for c in columns.values()])
    for title, group in GROUPS.items():
        print(f"\n{title}")
        for key, label in group.items():
            line(label, [c["cells"][key]["status"] for c in columns.values()])
    print("\nVerification applies within recorded scopes. See --json for limits, access and evidence.")
    for name, c in columns.items():
        if not c["version_match"]:
            print(f"{name} has no matching installed revision. Verification withheld.")


def main():
    mappings = {p.parent.name: p for p in (ROOT / "src/harnesses").glob("*/fundamentals.json")}
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("binary", type=Path, default=ROOT / "target/debug/harnctl", nargs="?")
    parser.add_argument("--harness", choices=sorted(mappings), action="append")
    parser.add_argument("--json", action="store_true")
    args = parser.parse_args()
    columns = {}
    for name in args.harness or sorted(mappings):
        try:
            caps = report(args.binary.resolve(), name)
            columns[name] = column(caps, json.loads(mappings[name].read_text()))
        except (KeyError, ValueError, OSError, subprocess.SubprocessError) as error:
            parser.error(f"{name} coverage failed for {error}")
    if args.json:
        print(json.dumps(dict(groups=GROUPS, harnesses=columns), indent=2))
    else:
        display(columns)


if __name__ == "__main__":
    main()
