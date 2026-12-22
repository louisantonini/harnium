"""List native binding and check coverage. Only --run executes behavioral checks."""
import argparse
from concurrent.futures import ThreadPoolExecutor
import json
from pathlib import Path
import platform
import subprocess
import sys
import tempfile

from tools.catalog import CATALOG, load, partition, report, validate
from verification.suite import coverage, discover, execute, exit_status

ROOT = Path(__file__).resolve().parent


def main(*, suite):
    invariant_suite = suite in ("cleanup", "transparency")
    derived_suite = suite == "bindings"
    descriptions = {
        "cleanup": "Check binding cleanup independently of conformance.",
        "transparency": "Check binding transparency independently of conformance.",
        "bindings": "Check harnctl-defined bindings.",
    }
    parser = argparse.ArgumentParser(description=descriptions.get(suite, __doc__))
    parser.add_argument("harness", choices=sorted(p.name for p in CATALOG.iterdir() if p.is_dir()))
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
    target, native_catalog, derived_catalog = load(harness)
    caps = report(binary, harness)
    validate(target, native_catalog, derived_catalog, caps)
    all_bindings = caps["interfaces"]
    native_bindings, derived_bindings = partition(all_bindings)
    root = ROOT / suite
    if invariant_suite:
        bindings, members = all_bindings, all_bindings
    elif derived_suite:
        bindings, members = derived_bindings, derived_catalog
    else:
        bindings, members = native_bindings, native_catalog
    cases = discover(harness, members, root, bindings=bindings)
    if args.interface and args.interface not in members:
        parser.error(f"unknown {suite} interface")
    scope = {ns: set(entries) for ns, entries in members.items() if not args.interface or ns == args.interface}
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
            execute(case, harness, target["revision"], binary, all_bindings.get(case.namespace, {}), sdk, child)
        except (OSError, ValueError, KeyError, subprocess.SubprocessError) as error:
            print(f"{case.name} failed: {error}", file=sys.stderr)
            return "failed"
        return "passed"

    with tempfile.TemporaryDirectory() as work:
        child = None
        if args.run and args.agy_child and any("child" in c.requires for c in selected):
            from verification.fixtures.antigravity.child import live
            child = live([binary, "antigravity"], Path(work).resolve())
        with ThreadPoolExecutor(max_workers=3) as pool:
            results = dict(zip((c.name for c in selected), pool.map(run, selected)))
    if invariant_suite:
        rows, gaps, counts = invariant_report(scope, bindings, cases, results)
    else:
        rows, gaps, counts = coverage(scope, bindings, selected, results)
        if derived_suite:
            counts = dict(derived=counts["implemented"], with_checks=counts["bindings_with_checks"],
                          passed=counts["bindings_passed"])
    if args.json:
        print(json.dumps(dict(suite=suite, harness=harness, target=target, installed=caps["installed_version"],
                              counts=counts, missing_checks=gaps, cases=results, interfaces=rows), indent=2))
    elif derived_suite:
        print(f"{harness} {target['revision']} derived bindings (installed {caps['installed_version']})")
        for namespace, entries in rows.items():
            for key, row in entries.items():
                print(f"{namespace:12} {key:55} {row['result']}")
        print("Derived {derived}  With checks {with_checks}  Passed {passed}".format(**counts))
    elif invariant_suite:
        print(f"{harness} {target['revision']} {suite} (installed {caps['installed_version']})")
        for namespace, entries in rows.items():
            for key, row in entries.items():
                print(f"{namespace:12} {key:55} {row['result']}")
        print("Verified {verified}  Failing {failing}  Unverified {unverified}".format(**counts))
    else:
        print(f"{harness} {target['revision']} (installed {caps['installed_version']})")
        for namespace, entries in rows.items():
            for key, row in entries.items():
                if row["kind"] != "unbound" or args.interface:
                    print(f"{namespace:12} {key:55} {row['kind']:8} {row['result']}")
        print("Native catalog members {known}  Bindings {implemented}  With checks {bindings_with_checks}  "
              "Passed {bindings_passed}".format(**counts))
        print("Native events with checks {events_with_checks}  Passed {events_passed}".format(**counts))
        if not args.run:
            print("Listing only. No checks executed.")
        if not target["complete"]:
            print("Catalog incomplete.")
    if invariant_suite and args.strict and counts["unverified"]:
        return 1
    if derived_suite and gaps and not args.case:
        return 1
    return exit_status(results, gaps, run=args.run, strict=args.strict, explicit=bool(args.case))


def invariant_report(scope, bindings, cases, results):
    # A filtered run cannot verify a binding whose other invariant cases did not run.
    statuses = {case.name: results.get(case.name, "not-run") for case in cases}
    rows, gaps, _ = coverage(scope, bindings, cases, statuses)
    counts = dict(verified=0, failing=0, unverified=0)
    for entries in rows.values():
        for row in entries.values():
            state = {"passed": "verified", "failed": "failing"}.get(row["result"], "unverified")
            row["result"] = state
            counts[state] += 1
    return rows, gaps, counts


def run_cli(*, suite):
    try:
        sys.exit(main(suite=suite))
    except (OSError, ValueError, KeyError, SyntaxError, subprocess.SubprocessError) as error:
        sys.exit(str(error))
