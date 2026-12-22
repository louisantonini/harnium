"""List non-TUI native catalog members and corresponding runtime bindings."""
import argparse
import json
from pathlib import Path

if __package__:
    from tools.catalog import CATALOG, ROOT, load, partition, report, validate
else:
    from catalog import CATALOG, ROOT, load, partition, report, validate


def _match_unmapped_parameter(command_key, param, members, bindings):
    """Return an unmapped native parameter key matching command_key and param, or None."""
    exact = f"{command_key}.{param}"
    if exact in members:
        candidates = [exact]
    else:
        variants = {f"{command_key}.{param.replace('-', '_')}", f"{command_key}.{param.replace('_', '-')}"}
        candidates = sorted(key for key in variants if key in members)
    if len(candidates) != 1:
        return None
    matched = candidates[0]
    if matched in bindings:
        return None
    if any(key.startswith(f"{matched}.") for key in members):
        return None
    return matched


def parameter_advisories(interfaces, all_bindings):
    """Return non-exhaustive advisories for likely unmapped native parameter bindings."""
    advisories = []
    for namespace, members in sorted(interfaces.items()):
        if namespace == "tui":
            continue
        bindings = all_bindings.get(namespace, {})
        mapped_inputs = {
            (entry.get("command"), entry.get("parameter"))
            for entry in bindings.values()
            if entry.get("parameter") is not None
        }
        for command_key, owner in sorted(bindings.items()):
            if owner.get("parameter") is not None or owner.get("native_member") is None:
                continue
            contract = owner.get("contract") or {}
            path = owner.get("command")
            for inp in contract.get("inputs") or ():
                param = inp["name"]
                if (path, param) in mapped_inputs:
                    continue
                matched = _match_unmapped_parameter(command_key, param, members, bindings)
                if matched is not None:
                    advisories.append({
                        "interface": namespace,
                        "command": path,
                        "command_member": command_key,
                        "input": param,
                        "member": matched,
                    })
    return sorted(advisories, key=lambda item: (item["interface"], item["command"], item["input"], item["member"]))


def select(interfaces, implemented):
    advisories = parameter_advisories(interfaces, implemented)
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
    return dict(counts=counts, interfaces=included, derived=derived, excluded=list(interfaces.get("tui", {})),
                advisories=advisories)


def coverage(native, known):
    return f"{native / known:.1%}" if known else "n/a"


def interface_rows(interfaces):
    for name, members in interfaces.items():
        native = sum(member["implemented"] for member in members.values())
        known = len(members)
        yield f"{name:23} {known:5} {native:7} {coverage(native, known):>9}"


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    harnesses = sorted(p.name for p in CATALOG.iterdir() if p.is_dir())
    parser.add_argument("binary", nargs="?", type=Path, default=ROOT / "target/debug/harnctl")
    parser.add_argument("--harness", choices=harnesses, action="append")
    parser.add_argument("--json", action="store_true")
    args = parser.parse_args()
    results = {}
    for name in args.harness or harnesses:
        target, native, derived = load(name)
        caps = report(args.binary.resolve(), name)
        validate(target, native, derived, caps)
        results[name] = dict(target=target, installed=caps["installed_version"],
                             **select(native, caps["interfaces"]))
    if args.json:
        print(json.dumps(results, indent=2))
        return
    print(f"{'Harness':12} {'Reference':11} {'Installed':11} Known  Native  Coverage  Derived  TUI excluded")
    for name, result in results.items():
        c = result["counts"]
        print(f"{name:12} {result['target']['revision']:11} {result['installed']:11}"
              f" {c['known']:5} {c['implemented']:7} {coverage(c['implemented'], c['known']):>9}"
              f" {c['derived']:8} {c['excluded']:13}")
    for name, result in results.items():
        print(f"\n{name + ' interface':23} Known  Native  Coverage")
        for row in interface_rows(result["interfaces"]):
            print(row)
        if result["advisories"]:
            print(f"{name} advisory (likely missing native parameter mappings; same-command heuristic, non-exhaustive):")
            for item in result["advisories"]:
                print(f"  {item['interface']}: {item['member']} ({item['command']} input {item['input']})")
    if any(not entry["target"]["complete"] for entry in results.values()):
        print("Provisional catalog.")


if __name__ == "__main__":
    main()
