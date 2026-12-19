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


def verify(test, expected, binary):
    path = (ROOT / test).resolve(strict=True)
    if path.parent != ROOT / "tests" or path.suffix != ".py":
        raise ValueError(f"Invalid test {test}")
    with tempfile.TemporaryDirectory() as tmp:
        trace = Path(tmp) / "trace"
        trace.touch(mode=0o600)
        subprocess.run([sys.executable, "-B", path, binary, trace], cwd=ROOT, timeout=180, check=True)
        seen = set()
        for line in trace.read_text().splitlines():
            record = json.loads(line)
            if record["outcome"] in ("observed", "handoff_requested", "confirmed", "dispatched", "streamed"):
                for key in [record["capability"], *record.get("controls", [])]:
                    seen.add((key, record["implementation"]))
                for event in record.get("hooks", []):
                    seen.add(("hook." + event, record["implementation"]))
        if missing := expected - seen:
            raise RuntimeError(f"{test} did not exercise {sorted(missing)}")
        print(f"{test} passed ({len(expected)} claims)")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("binary", type=Path)
    parser.add_argument("tests", nargs="*", help="Limit verification to named test paths")
    args = parser.parse_args()
    binary = args.binary.resolve(strict=True)
    subprocess.run([sys.executable, "-B", ROOT / "tests/contracts.py", binary], check=True)
    with tempfile.TemporaryDirectory() as home:
        env = dict(PATH=os.environ["PATH"], HOME=home, CLAUDE_CONFIG_DIR=home,
                   DISABLE_AUTOUPDATER="1", CLAUDE_CODE_DISABLE_NONESSENTIAL_TRAFFIC="1",
                   ANTHROPIC_BASE_URL="http://127.0.0.1:1")
        caps = json.loads(subprocess.check_output([binary, "claude", "capabilities"],
                          cwd=home, env=env, timeout=20))["result"]
    by_test = {}
    for key, entry in caps["reference"].items():
        for route in entry["implementations"]:
            if route["verified"]:
                by_test.setdefault(route["test"], set()).add((key, route["id"]))
    for hook in caps["hook_checks"]:
        if hook["verified"]:
            by_test.setdefault(hook["test"], set()).add(("hook." + hook["event"], hook["implementation"]))
    if not by_test or not caps["version_match"]:
        parser.error("No applicable checks for installed version and platform")
    if unknown := set(args.tests) - by_test.keys():
        parser.error(f"No verification claims for {sorted(unknown)}")
    with concurrent.futures.ThreadPoolExecutor(max_workers=3) as pool:
        jobs = [pool.submit(verify, test, by_test[test], binary) for test in args.tests or by_test]
        for job in jobs:
            job.result()


if __name__ == "__main__":
    main()
