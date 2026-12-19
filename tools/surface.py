"""Report non-TUI operations from each adapter's inventory and scope exceptions."""
import argparse
import json
from pathlib import Path
import subprocess

from fundamentals import ROOT, operation, report


def select(caps, rules):
    ref = caps["reference"]
    excluded, retained = rules["interface_only"], rules["runtime"]
    for exceptions, interactive in ((excluded, False), (retained, True)):
        for name, reason in exceptions.items():
            if name not in ref or name.startswith("interactive.") != interactive or not reason.strip():
                raise ValueError(f"Invalid surface exception for {name}")

    included, omitted = {}, {}
    for key in ref:
        if key in excluded or (key.startswith("interactive.") and key not in retained):
            omitted[key] = excluded.get(key, "Interactive interface")
            continue
        entry = operation(caps, key)
        included[key] = dict(group=ref[key]["group"], source=entry["source"],
                             implemented=entry["implemented"], verified=entry["verified"],
                             access=sorted({r["access"] for r in entry["implementations"]}))
        if key in retained:
            included[key]["reason"] = retained[key]

    overlaps = []
    for pair in caps.get("unresolved_overlaps", []):
        a, b = pair["operations"]
        if a not in ref or b not in ref:
            raise ValueError(f"Stale overlap {a}, {b}")
        if a in included and b in included:
            overlaps.append(pair)
    counts = dict(known=len(included), excluded=len(omitted),
                  implemented=sum(v["implemented"] for v in included.values()),
                  verified=sum(v["verified"] for v in included.values()))
    return dict(reference_version=caps["reference_version"], installed_version=caps["installed_version"],
                counts_provisional=bool(overlaps or caps["counts_provisional"]), counts=counts,
                operations=included, excluded=omitted, unresolved_overlaps=overlaps)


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
    print("Harness    Reference   Installed   Known   Implemented   Verified   Excluded   Open pairs")
    for name, result in results.items():
        c = result["counts"]
        print(f"{name:10} {result['reference_version']:11} {result['installed_version']:11}"
              f" {c['known']:5} {c['implemented']:13} {c['verified']:10} {c['excluded']:10}"
              f" {len(result['unresolved_overlaps']):12}")
    if any(v["counts_provisional"] for v in results.values()):
        print("Provisional inventory. Verification applies within recorded scopes.")


if __name__ == "__main__":
    main()
