"""List native binding and check coverage. Only --run executes behavioral checks."""
import argparse
from concurrent.futures import ThreadPoolExecutor
import json
from pathlib import Path
import platform
import subprocess
import sys
import tempfile

from verification.catalog import harness_names, load, partition, record_outcomes, validate
from verification.contracts import contracts, run_cargo_example
from verification.versions import installed_version
from verification.suite import coverage, discover, execute, exit_status

ROOT = Path(__file__).resolve().parent


def verify_installed_version(harness, version):
    """Evaluate observed CLI version against Rust compatibility requirements."""
    result = run_cargo_example("compatible", [harness, version], check=False)
    if result.returncode == 0:
        return True
    if result.returncode == 1:
        return False
    raise subprocess.CalledProcessError(result.returncode, result.args)


def main(*, suite):
    property_suite = suite in ("cleanup", "transparency")
    derived_suite = suite == "bindings"
    descriptions = {
        "cleanup": "Check binding cleanup independently of conformance.",
        "transparency": "Check binding transparency independently of conformance.",
        "bindings": "Check harnctl-defined bindings.",
    }
    parser = argparse.ArgumentParser(description=descriptions.get(suite, __doc__))
    parser.add_argument("harness", choices=harness_names())
    parser.add_argument("interface", nargs="?")
    parser.add_argument("--binary", type=Path, default=ROOT.parent / "target/debug/harnctl")
    parser.add_argument("--run", action="store_true",
                        help="run checks and update catalog/bindings.csv" if property_suite else "run checks")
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
    decls = contracts(harness)
    validate(target, native_catalog, derived_catalog, decls)
    installed = None
    all_bindings = decls["interfaces"]
    native_bindings, derived_bindings = partition(all_bindings, native_catalog)
    root = ROOT / suite
    if property_suite:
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
        installed = installed_version(harness)
        if not verify_installed_version(harness, installed):
            parser.error(f"installed {harness} {installed} does not satisfy {target['requirement']}")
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
            execute(case, harness, installed, binary, all_bindings.get(case.namespace, {}), sdk, child)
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
    if property_suite:
        rows, gaps, counts = property_report(scope, bindings, cases, results)
        if args.run:
            record_outcomes(harness, suite, rows)
    else:
        rows, gaps, counts = coverage(scope, bindings, selected, results)
        if derived_suite:
            counts = dict(derived=counts["implemented"], with_checks=counts["bindings_with_checks"],
                          passed=counts["bindings_passed"])
    installed_label = f"installed {installed}" if installed is not None else "installed not checked"
    if args.json:
        print(json.dumps(dict(suite=suite, harness=harness, target=target, installed=installed,
                              counts=counts, missing_checks=gaps, cases=results, interfaces=rows), indent=2))
    elif derived_suite:
        print(f"{harness} {target['requirement']} derived bindings ({installed_label})")
        for namespace, entries in rows.items():
            for key, row in entries.items():
                print(f"{namespace:12} {key:55} {row['result']}")
        print("Derived {derived}  With checks {with_checks}  Passed {passed}".format(**counts))
    elif property_suite:
        print(f"{harness} {target['requirement']} {suite} ({installed_label})")
        for namespace, entries in rows.items():
            for key, row in entries.items():
                print(f"{namespace:12} {key:55} {row['result']}")
        print("Verified {verified}  Failing {failing}  Unknown {unknown}".format(**counts))
    else:
        print(f"{harness} {target['requirement']} ({installed_label})")
        for namespace, entries in rows.items():
            for key, row in entries.items():
                if row["kind"] != "unbound" or args.interface:
                    print(f"{namespace:12} {key:55} {row['kind']:8} {row['result']}")
        print("Native catalog members {known}  Bindings {implemented}  With checks {bindings_with_checks}  "
              "Passed {bindings_passed}".format(**counts))
        print("Native events with checks {events_with_checks}  Passed {events_passed}".format(**counts))
        if not args.run:
            print("Listing only. No checks executed.")
    if property_suite and args.strict and counts["unknown"]:
        return 1
    if derived_suite and gaps and not args.case:
        return 1
    return exit_status(results, gaps, run=args.run, strict=args.strict, explicit=bool(args.case))


def property_report(scope, bindings, cases, results):
    # A filtered run cannot verify a binding whose other property checks did not run.
    statuses = {case.name: results.get(case.name, "not-run") for case in cases}
    rows, gaps, _ = coverage(scope, bindings, cases, statuses)
    counts = dict(verified=0, failing=0, unknown=0)
    for entries in rows.values():
        for row in entries.values():
            state = {"passed": "verified", "failed": "failing"}.get(row["result"], "unknown")
            row["result"] = state
            counts[state] += 1
    return rows, gaps, counts


def run_cli(*, suite):
    try:
        sys.exit(main(suite=suite))
    except (OSError, ValueError, KeyError, SyntaxError, subprocess.SubprocessError) as error:
        sys.exit(str(error))
