"""List native binding and check coverage. Only --run executes behavioral checks."""
import argparse
from concurrent.futures import ThreadPoolExecutor
import json
from pathlib import Path
import platform
import subprocess
import sys
import tempfile

from suite import ROOT, discover, execute, exit_status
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
    target, interfaces = load(harness)
    caps = report(binary, harness)
    validate(target, interfaces, caps)
    cases = discover(harness, interfaces)
    if args.interface and args.interface not in interfaces:
        parser.error("unknown interface")
    scope = {ns: set(entries) for ns, entries in interfaces.items() if not args.interface or ns == args.interface}
    selected = [c for c in cases if c.namespace in scope]
    if args.case:
        if unknown := set(args.case) - {c.name for c in selected}:
            parser.error(f"unknown cases {sorted(unknown)}")
        selected = [c for c in selected if c.name in args.case]
        scope = {}
        for case in selected:
            scope.setdefault(case.namespace, set()).update(case.members)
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
            execute(case, harness, target["revision"], binary, caps["interfaces"].get(case.namespace, {}), sdk, child)
        except (OSError, ValueError, KeyError, subprocess.SubprocessError) as error:
            print(f"{case.name} failed: {error}", file=sys.stderr)
            return "failed"
        return "passed"

    with tempfile.TemporaryDirectory() as work:
        child = None
        if args.run and args.agy_child and any("child" in c.requires for c in selected):
            from antigravity.child import live
            child = live([binary, "antigravity"], Path(work).resolve())
        with ThreadPoolExecutor(max_workers=3) as pool:
            results = dict(zip((c.name for c in selected), pool.map(run, selected)))
    rows, gaps = {}, []
    for namespace, keys in scope.items():
        bindings = caps["interfaces"].get(namespace, {})
        entries = rows[namespace] = {}
        for key in sorted(keys):
            checks = [c.name for c in selected if c.namespace == namespace and key in c.members]
            states = {results[name] for name in checks}
            status = next((v for v in ("failed", "skipped", "not-run", "passed") if v in states), "unchecked")
            entries[key] = dict(implemented=key in bindings, checks=checks, result=status)
            if key in bindings and not checks:
                gaps.append(f"{namespace}/{key}")
    all_rows = [v for entries in rows.values() for v in entries.values()]
    counts = dict(known=len(all_rows), implemented=sum(v["implemented"] for v in all_rows),
                  checked=sum(bool(v["checks"]) for v in all_rows),
                  passed=sum(v["result"] == "passed" for v in all_rows))
    if args.json:
        print(json.dumps(dict(harness=harness, target=target, installed=caps["installed_version"],
                              counts=counts, missing_checks=gaps, cases=results, interfaces=rows), indent=2))
    else:
        print(f"{harness} {target['revision']} (installed {caps['installed_version']})")
        for namespace, entries in rows.items():
            for key, row in entries.items():
                if row["implemented"] or row["checks"] or args.interface:
                    print(f"{namespace:12} {key:55} {'bound' if row['implemented'] else 'unbound':8} {row['result']}")
        print("  ".join(f"{key} {count}" for key, count in counts.items()))
        if not target["complete"]:
            print("Inventory incomplete.")
    return exit_status(results, gaps, run=args.run, strict=args.strict, explicit=bool(args.case))


if __name__ == "__main__":
    try:
        sys.exit(main())
    except (OSError, ValueError, KeyError, SyntaxError, subprocess.SubprocessError) as error:
        sys.exit(str(error))
