"""Read development inventories and compare them with runtime discovery."""
import json
import os
from pathlib import Path
import subprocess
import tempfile

ROOT = Path(__file__).resolve().parents[1]
INVENTORY = ROOT / "inventory"


def unique(pairs):
    result = {}
    for key, value in pairs:
        if key in result:
            raise ValueError(f"duplicate inventory key {key}")
        result[key] = value
    return result


def load(harness, base=INVENTORY):
    directory = base / harness
    target = json.loads((directory / "target.json").read_text(), object_pairs_hook=unique)
    if not target["revision"] or not target["platform"] or type(target["complete"]) is not bool:
        raise ValueError(f"invalid target for {harness}")
    interfaces = {}
    for file in sorted(directory.glob("*.json")):
        if file.stem == "target":
            continue
        if file.stem in {"discovery", "process"}:
            raise ValueError(f"{file}: reserved non-harness interface")
        entries = json.loads(file.read_text(), object_pairs_hook=unique)
        for key, spec in entries.items():
            if not key or not spec["source"].strip() or not spec["description"].strip():
                raise ValueError(f"{file}: invalid declaration for {key}")
        interfaces[file.stem] = entries
    if not interfaces:
        raise ValueError(f"empty inventory for {harness}")
    return target, interfaces


def report(binary, harness):
    with tempfile.TemporaryDirectory() as home:
        env = dict(PATH=os.environ["PATH"], HOME=home, CLAUDE_CONFIG_DIR=home,
                   CODEX_HOME=home, XDG_CONFIG_HOME=home, DISABLE_AUTOUPDATER="1",
                   CLAUDE_CODE_DISABLE_NONESSENTIAL_TRAFFIC="1", ANTHROPIC_BASE_URL="http://127.0.0.1:1")
        raw = subprocess.check_output([binary, harness, "bindings"], cwd=home, env=env,
                                      stdin=subprocess.DEVNULL, timeout=20)
    result = json.loads(raw, object_pairs_hook=unique)["result"]
    if result["harness"] != harness:
        raise ValueError(f"expected {harness} report")
    return result


def validate_interface(namespace, members, bindings):
    commands = {}
    for key, binding in bindings.items():
        if binding["namespace"] != namespace or "native_member" not in binding:
            raise ValueError(f"undeclared binding origin {namespace}/{key}")
        native = binding["native_member"]
        if native is None:
            if key in members:
                raise ValueError(f"derived binding shadows native member {namespace}/{key}")
        elif native != key or key not in members:
            raise ValueError(f"undeclared binding {namespace}/{key}")
        path = binding["command"]
        prefix = "discovery" if path == "bindings" else path.partition(" ")[0]
        route = binding["implementation"]
        if (prefix != namespace or not route or not route.get("id") or not route.get("mechanism")
                or "interface" in binding or "interface" in route):
            raise ValueError(f"invalid interface for {namespace}/{key}")
        if binding["parameter"] is None:
            if path in commands or binding["contract"]["command"] != path:
                raise ValueError(f"invalid command {path}")
            commands[path] = key
    # A parameter can have stricter runtime prerequisites than its parent command.
    def implementation(entry):
        return {k: v for k, v in entry["implementation"].items() if k not in ("available", "reason")}

    inputs = set()
    for key, binding in bindings.items():
        param = binding["parameter"]
        if param is None:
            continue
        path = binding["command"]
        owner = bindings.get(commands.get(path))
        if (not owner or binding["contract"] is not None or (path, param) in inputs
                or implementation(owner) != implementation(binding)
                or not any(i["name"] == param for i in owner["contract"]["inputs"])):
            raise ValueError(f"invalid parameter {namespace}/{key}")
        inputs.add((path, param))
    return commands


def partition(bindings):
    """Split validated, interface-local bindings without inferring origin from access."""
    native, derived = {}, {}
    for namespace, entries in bindings.items():
        for key, binding in entries.items():
            bucket = derived if binding["native_member"] is None else native
            bucket.setdefault(namespace, {})[key] = binding
    return native, derived


def validate(target, interfaces, caps):
    if target["revision"] != caps["reference_version"]:
        raise ValueError("binary and inventory target different revisions")
    requirements = caps["compatibility"]
    if requirements.keys() != caps["interfaces"].keys():
        raise ValueError("revision requirements differ from registered interfaces")
    commands = {}
    for namespace, bindings in caps["interfaces"].items():
        gate = requirements[namespace]
        package = target.get(namespace)
        if isinstance(package, dict):
            expected = {"check": "package", "revision": package["revision"]}
        elif gate["check"] == "cli":
            expected = {"check": "cli", "revision": target["revision"]}
        else:
            expected = {"check": "none"}
        if gate != expected:
            raise ValueError(f"invalid revision requirement for {namespace}")
        commands.update(validate_interface(namespace, interfaces.get(namespace, {}), bindings))
    if commands != caps["commands"]:
        raise ValueError("command index differs from interface declarations")
