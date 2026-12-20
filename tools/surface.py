"""List non-TUI inventory members and corresponding runtime bindings."""
import argparse
import json
from pathlib import Path

from inventory import INVENTORY, ROOT, load, partition, report, validate


def select(interfaces, implemented):
    implemented, derived = partition(implemented)
    included = {}
    for namespace, members in interfaces.items():
        if namespace == "tui":
            continue
        bindings = implemented.get(namespace, {})
        included[namespace] = {
            key: dict(entry, implemented=key in bindings, command=bindings.get(key, {}).get("command"))
            for key, entry in members.items()
        }
    counts = dict(derived=sum(map(len, derived.values())), known=sum(map(len, included.values())), excluded=len(interfaces.get("tui", {})),
                  implemented=sum(v["implemented"] for entries in included.values() for v in entries.values()))
    return dict(counts=counts, interfaces=included, derived=derived, excluded=list(interfaces.get("tui", {})))


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    harnesses = sorted(p.name for p in INVENTORY.iterdir() if p.is_dir())
    parser.add_argument("binary", nargs="?", type=Path, default=ROOT / "target/debug/harnctl")
    parser.add_argument("--harness", choices=harnesses, action="append")
    parser.add_argument("--json", action="store_true")
    args = parser.parse_args()
    results = {}
    for name in args.harness or harnesses:
        target, interfaces = load(name)
        caps = report(args.binary.resolve(), name)
        validate(target, interfaces, caps)
        results[name] = dict(target=target, installed=caps["installed_version"],
                             **select(interfaces, caps["interfaces"]))
    if args.json:
        print(json.dumps(results, indent=2))
        return
    print("Harness    Reference   Installed   Known   Native   Derived   Excluded")
    for name, result in results.items():
        c = result["counts"]
        print(f"{name:10} {result['target']['revision']:11} {result['installed']:11}"
              f" {c['known']:5} {c['implemented']:8} {c['derived']:9} {c['excluded']:10}")
    if any(not entry["target"]["complete"] for entry in results.values()):
        print("Provisional inventory.")


if __name__ == "__main__":
    main()
