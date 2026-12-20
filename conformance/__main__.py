"""List native binding and check coverage. Only --run executes behavioral checks."""
import argparse
from concurrent.futures import ThreadPoolExecutor
import json
from pathlib import Path
import platform
import subprocess
import sys

from suite import ROOT, discover, execute
sys.path.insert(0, str(ROOT.parent / "tools"))
from inventory import INVENTORY, load, report, validate


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("harness", choices=sorted(p.name for p in INVENTORY.iterdir() if p.is_dir()))
    parser.add_argument("interface", nargs="?")
    parser.add_argument("--binary", type=Path, default=ROOT.parent / "target/debug/harnctl")
    parser.add_argument("--run", action="store_true")
    parser.add_argument("--case", action="append", help="interface/script without .py")
    parser.add_argument("--strict", action="store_true", help="fail on missing checks or skipped execution")
    parser.add_argument("--sdk", type=Path, help="Claude Agent SDK package directory")
    parser.add_argument("--agy-account", action="store_true", help="create AGY sessions and consume model quota")
    parser.add_argument("--agy-child", action="store_true", help="also start one isolated Hydrogen child")
    parser.add_argument("--json", action="store_true")
    args = parser.parse_args()
    if args.agy_child and not args.agy_account:
        parser.error("--agy-child requires --agy-account")
    harness = args.harness
    binary = args.binary.resolve(strict=True)
    target, members = load(harness)
    caps = report(binary, harness)
    validate(target, members, caps)
    ref = caps["reference"]
    cases = discover(harness, members)
    scope = {k for k, v in members.items() if not args.interface or v["namespace"] == args.interface}
    if not scope:
        parser.error("unknown interface")
    selected = [c for c in cases if scope.intersection(c.members)]
    if args.case:
        if unknown := set(args.case) - {c.name for c in selected}:
            parser.error(f"unknown cases {sorted(unknown)}")
        selected = [c for c in selected if c.name in args.case]
        scope.intersection_update(k for c in selected for k in c.members)
    if args.run:
        if not selected:
            parser.error("no checks in scope")
        if not caps["version_match"] or caps["installed_version"] != target["revision"]:
            parser.error(f"requires installed {harness} {target['revision']}")
        if f"{sys.platform}-{platform.machine()}" != target["platform"]:
            parser.error(f"requires {target['platform']}")
    sdk = args.sdk.resolve(strict=True) if args.sdk else None
    enabled = {"sdk": sdk, "account": args.agy_account, "child": args.agy_child}

    def run(case):
        if not args.run:
            return "not-run"
        if missing := [key for key in case.requires if not enabled[key]]:
            print(f"{case.name} skipped, requires {missing}", file=sys.stderr)
            return "skipped"
        try:
            execute(case, harness, binary, ref, sdk)
        except (OSError, ValueError, KeyError, subprocess.SubprocessError) as error:
            print(f"{case.name} failed: {error}", file=sys.stderr)
            return "failed"
        return "passed"

    with ThreadPoolExecutor(max_workers=3) as pool:
        results = dict(zip((c.name for c in selected), pool.map(run, selected)))
    rows = {}
    for key in sorted(scope):
        checks = [case.name for case in selected if key in case.members]
        states = {results[name] for name in checks}
        status = next((v for v in ("failed", "skipped", "not-run", "passed") if v in states), "unchecked")
        rows[key] = dict(interface=members[key]["namespace"], implemented=key in ref, checks=checks, result=status)
    gaps = [k for k, v in rows.items() if v["implemented"] and not v["checks"]]
    counts = dict(known=len(rows), implemented=sum(v["implemented"] for v in rows.values()),
                  checked=sum(bool(v["checks"]) for v in rows.values()),
                  passed=sum(v["result"] == "passed" for v in rows.values()))
    if args.json:
        print(json.dumps(dict(harness=harness, target=target, installed=caps["installed_version"],
                              counts=counts, missing_checks=gaps, cases=results, members=rows), indent=2))
    else:
        print(f"{harness} {target['revision']} (installed {caps['installed_version']})")
        for key, row in rows.items():
            if row["implemented"] or row["checks"] or args.interface:
                print(f"{key:55} {'bound' if row['implemented'] else 'unbound':8} {row['result']}")
        print("  ".join(f"{key} {count}" for key, count in counts.items()))
        if not target["complete"]:
            print("Inventory incomplete.")
    failed = "failed" in results.values()
    skipped = "skipped" in results.values()
    return int(failed or (args.run and "passed" not in results.values()) or ((args.strict or args.case) and skipped)
               or (args.strict and gaps))


if __name__ == "__main__":
    try:
        sys.exit(main())
    except (OSError, ValueError, KeyError, SyntaxError, subprocess.SubprocessError) as error:
        sys.exit(str(error))
