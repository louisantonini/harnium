"""Report non-TUI operations from each adapter's inventory and scope exceptions."""
import argparse
import json
from pathlib import Path
import subprocess
import os
import tempfile

ROOT = Path(__file__).resolve().parents[1]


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


def select(caps, rules):
    ref = caps["reference"]
    excluded, retained = rules["interface_only"], rules["runtime"]
    for exceptions, interactive in ((excluded, False), (retained, True)):
        for name, reason in exceptions.items():
            if name not in ref or name.startswith("interactive.") != interactive or not reason.strip():
                raise ValueError(f"Invalid surface exception for {name}")

    included, omitted = {}, {}
    checks = {}
    for check in caps.get("hook_checks", []):
        owner = ref[caps["commands"][check["command"]]]
        binding = owner["implementation"]
        if not binding or binding["id"] != check["implementation"]:
            raise ValueError(f"Unknown hook implementation for {check['event']}")
        checks.setdefault("hook." + check["event"], []).append(dict(binding, verified=check["verified"]))
    for key, entry in ref.items():
        if key in excluded or (key.startswith("interactive.") and key not in retained):
            omitted[key] = excluded.get(key, "Interactive interface")
            continue
        routes = [entry["implementation"]] if entry["implementation"] else checks.get(key, [])
        included[key] = dict(namespace=entry["namespace"], group=entry["group"], source=entry["source"],
                             command=entry.get("command"), implemented=bool(routes),
                             verified=caps["version_match"] and any(r["verified"] for r in routes),
                             access=sorted({r["access"] for r in routes}))
        if key in retained:
            included[key]["reason"] = retained[key]

    counts = dict(known=len(included), excluded=len(omitted),
                  implemented=sum(v["implemented"] for v in included.values()),
                  verified=sum(v["verified"] for v in included.values()))
    return dict(reference_version=caps["reference_version"], installed_version=caps["installed_version"],
                counts_provisional=caps["counts_provisional"], counts=counts,
                operations=included, excluded=omitted)


def main():
    rules = {p.parent.name: p for p in (ROOT / "src/harnesses").glob("*/surface.json")}
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("binary", nargs="?", type=Path, default=ROOT / "target/debug/harnctl")
    parser.add_argument("--harness", choices=sorted(rules), action="append")
    parser.add_argument("--json", action="store_true")
    args = parser.parse_args()
    results = {}
    for name in args.harness or sorted(rules):
        try:
            caps = report(args.binary.resolve(), name)
            results[name] = select(caps, json.loads(rules[name].read_text()))
        except (OSError, KeyError, ValueError, subprocess.SubprocessError) as error:
            parser.error(f"{name} surface failed for {error}")
    if args.json:
        print(json.dumps(results, indent=2))
        return
    print("Harness    Reference   Installed   Known   Implemented   Verified   Excluded")
    for name, result in results.items():
        c = result["counts"]
        print(f"{name:10} {result['reference_version']:11} {result['installed_version']:11}"
              f" {c['known']:5} {c['implemented']:13} {c['verified']:10} {c['excluded']:10}")
    if any(v["counts_provisional"] for v in results.values()):
        print("Provisional inventory. Verification applies within recorded scopes.")


if __name__ == "__main__":
    main()
