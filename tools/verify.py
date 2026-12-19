"""Reproduce the installed adapter's scoped verification claims in disposable fixtures."""
import argparse
import concurrent.futures
import json
import os
from pathlib import Path
import subprocess
import sys
import tempfile

ROOT = Path(__file__).resolve().parents[1]


def verify(test, expected, binary, extra, harness):
    path = (ROOT / test).resolve(strict=True)
    if path.parent != ROOT / "tests" or path.suffix != ".py":
        raise ValueError(f"Invalid test {test}")
    with tempfile.TemporaryDirectory() as tmp:
        trace = Path(tmp) / "trace"
        trace.touch(mode=0o600)
        subprocess.run([sys.executable, "-B", path, binary, trace, *extra], cwd=ROOT, timeout=180, check=True)
        seen = set()
        for line in trace.read_text().splitlines():
            record = json.loads(line)
            if record.get("harness") != harness:
                raise RuntimeError(f"{test} emitted evidence for a different harness")
            if record["outcome"] in ("observed", "handoff_requested", "confirmed", "dispatched", "queued", "streamed"):
                for key in [record["capability"], *record.get("controls", [])]:
                    seen.add((key, record["implementation"]))
                for event in record.get("hooks", []):
                    seen.add(("hook." + event, record["implementation"]))
        if missing := expected - seen:
            raise RuntimeError(f"{test} did not exercise {sorted(missing)}")
        print(f"{test} passed ({len(expected)} claims)")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--harness", choices=("claude", "codex", "antigravity"), default="claude")
    parser.add_argument("binary", type=Path)
    parser.add_argument("tests", nargs="*", help="Limit verification to named test paths")
    parser.add_argument("--sdk", type=Path, help="Local Claude Agent SDK package directory")
    parser.add_argument("--agy-account", action="store_true",
                        help="Include authenticated Antigravity checks that create sessions and consume model quota")
    parser.add_argument("--agy-child", action="store_true",
                        help="Also run the authenticated single-child Hydrogen lifecycle fixture with --agy-account")
    args = parser.parse_args()
    if args.agy_child and (args.harness != "antigravity" or not args.agy_account):
        parser.error("--agy-child requires --harness antigravity --agy-account")
    binary = args.binary.resolve(strict=True)
    if args.harness == "claude":
        subprocess.run([sys.executable, "-B", ROOT / "tests/contracts.py", binary], check=True)
    with tempfile.TemporaryDirectory() as home:
        env = dict(PATH=os.environ["PATH"], HOME=home, CLAUDE_CONFIG_DIR=home,
                   DISABLE_AUTOUPDATER="1", CLAUDE_CODE_DISABLE_NONESSENTIAL_TRAFFIC="1",
                   ANTHROPIC_BASE_URL="http://127.0.0.1:1")
        if args.harness == "codex":
            env = dict(PATH=os.environ["PATH"], HOME=home, CODEX_HOME=home)
        caps = json.loads(subprocess.check_output([binary, args.harness, "capabilities"],
                          cwd=home, env=env, timeout=20))["result"]
    by_test = {}
    sdk_tests = set()
    for key, entry in caps["reference"].items():
        for route in entry["implementations"]:
            if route["verified"]:
                if route["access"] == "sdk_package":
                    sdk_tests.add(route["test"])
                by_test.setdefault(route["test"], set()).add((key, route["id"]))
    for hook in caps.get("hook_checks", []):
        if hook["verified"]:
            by_test.setdefault(hook["test"], set()).add(("hook." + hook["event"], hook["implementation"]))
    if not by_test or not caps["version_match"]:
        parser.error("No applicable checks for installed version and platform")
    if unknown := set(args.tests) - by_test.keys():
        parser.error(f"No verification claims for {sorted(unknown)}")
    with concurrent.futures.ThreadPoolExecutor(max_workers=3) as pool:
        jobs = []
        for test in args.tests or by_test:
            if args.harness == "antigravity" and test != "tests/antigravity.py" and not args.agy_account:
                if args.tests:
                    parser.error(f"{test} requires --agy-account")
                print(f"Skipped {test} without --agy-account")
                continue
            if test == "tests/antigravity_subagents.py" and not args.agy_child:
                if args.tests:
                    parser.error(f"{test} requires --agy-child")
                print(f"Skipped {test} without --agy-child")
                continue
            if test in sdk_tests and not args.sdk:
                if args.tests:
                    parser.error(f"{test} requires --sdk PACKAGE_DIR")
                print(f"Skipped {test} without --sdk PACKAGE_DIR")
                continue
            extra = [args.sdk.resolve(strict=True)] if test in sdk_tests else []
            jobs.append(pool.submit(verify, test, by_test[test], binary, extra, args.harness))
        for job in jobs:
            job.result()


if __name__ == "__main__":
    main()
