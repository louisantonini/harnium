"""List non-TUI inventory members and corresponding runtime bindings."""
import argparse
import json
from pathlib import Path

from inventory import INVENTORY, ROOT, load, report, validate


def select(members, reference):
    included, omitted = {}, {}
    for key, entry in members.items():
        interactive = key.startswith("interactive.")
        if "runtime" in entry and not interactive or "interface_only" in entry and interactive:
            raise ValueError(f"invalid surface exception for {key}")
        if "interface_only" in entry or (interactive and "runtime" not in entry):
            omitted[key] = entry.get("interface_only", "Interactive interface")
            continue
        included[key] = dict(entry, implemented=key in reference, command=reference.get(key, {}).get("command"))
    counts = dict(known=len(included), excluded=len(omitted),
                  implemented=sum(v["implemented"] for v in included.values()))
    return dict(counts=counts, members=included, excluded=omitted)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    harnesses = sorted(p.name for p in INVENTORY.iterdir() if p.is_dir())
    parser.add_argument("binary", nargs="?", type=Path, default=ROOT / "target/debug/harnctl")
    parser.add_argument("--harness", choices=harnesses, action="append")
    parser.add_argument("--json", action="store_true")
    args = parser.parse_args()
    results = {}
    for name in args.harness or harnesses:
        target, members = load(name)
        caps = report(args.binary.resolve(), name)
        validate(target, members, caps)
        results[name] = dict(target=target, installed=caps["installed_version"],
                             **select(members, caps["reference"]))
    if args.json:
        print(json.dumps(results, indent=2))
        return
    print("Harness    Reference   Installed   Known   Implemented   Excluded")
    for name, result in results.items():
        c = result["counts"]
        print(f"{name:10} {result['target']['revision']:11} {result['installed']:11}"
              f" {c['known']:5} {c['implemented']:13} {c['excluded']:10}")
    if any(not entry["target"]["complete"] for entry in results.values()):
        print("Provisional inventory.")


if __name__ == "__main__":
    main()
