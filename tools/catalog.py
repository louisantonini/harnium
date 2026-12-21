"""Read development catalogs and compare them with runtime discovery."""
import json
import os
from pathlib import Path
import subprocess
import tempfile

ROOT = Path(__file__).resolve().parents[1]
CATALOG = ROOT / "catalog"


def unique(pairs):
    result = {}
    for key, value in pairs:
        if key in result:
            raise ValueError(f"duplicate catalog key {key}")
        result[key] = value
    return result


def _load_target(directory, harness):
    path = directory / "target.json"
    if not path.is_file():
        raise ValueError(f"missing target for {harness}")
    target = json.loads(path.read_text(), object_pairs_hook=unique)
    if (not isinstance(target, dict)
            or not isinstance(target.get("revision"), str) or not target["revision"].strip()
            or not isinstance(target.get("platform"), str) or not target["platform"].strip()
            or type(target.get("complete")) is not bool):
        raise ValueError(f"invalid target for {harness}")
    return target


def _load_native(directory, harness):
    native_dir = directory / "native"
    if not native_dir.is_dir():
        raise ValueError(f"missing native catalog for {harness}")
    native = {}
    for file in sorted(native_dir.glob("*.json")):
        if file.stem in {"discovery", "process", "target"}:
            raise ValueError(f"{file}: reserved non-harness interface")
        entries = json.loads(file.read_text(), object_pairs_hook=unique)
        if not isinstance(entries, dict):
            raise ValueError(f"{file}: native catalog must be an object")
        for key, spec in entries.items():
            if (not isinstance(key, str) or not key or key != key.strip()
                    or not isinstance(spec, dict)
                    or not isinstance(spec.get("source"), str) or not spec["source"].strip()
                    or not isinstance(spec.get("description"), str) or not spec["description"].strip()):
                raise ValueError(f"{file}: invalid declaration for {key}")
        native[file.stem] = entries
    if not native:
        raise ValueError(f"empty native catalog for {harness}")
    return native


def _load_derived(directory, harness, native):
    path = directory / "derived.json"
    if not path.is_file():
        raise ValueError(f"missing derived catalog for {harness}")
    raw = json.loads(path.read_text(), object_pairs_hook=unique)
    if not isinstance(raw, dict):
        raise ValueError(f"{path}: derived catalog must be an object")
    derived = {}
    for namespace, ids in raw.items():
        if not isinstance(namespace, str) or not namespace or namespace != namespace.strip():
            raise ValueError(f"{path}: invalid interface {namespace!r}")
        if not isinstance(ids, list):
            raise ValueError(f"{path}: derived entries for {namespace} must be a list")
        seen = set()
        native_members = native.get(namespace, {})
        for key in ids:
            if not isinstance(key, str) or not key or key != key.strip():
                raise ValueError(f"{path}: invalid derived key {key!r} in {namespace}")
            if key in seen:
                raise ValueError(f"{path}: duplicate derived key {namespace}/{key}")
            if key in native_members:
                raise ValueError(f"{path}: derived declaration shadows native member {namespace}/{key}")
            seen.add(key)
        derived[namespace] = tuple(ids)
    return derived


def load(harness, base=CATALOG):
    directory = base / harness
    if not directory.is_dir():
        raise ValueError(f"missing catalog for {harness}")
    extra_json = sorted(f.name for f in directory.glob("*.json") if f.name not in {"target.json", "derived.json"})
    if extra_json:
        raise ValueError(f"{directory}: unexpected root catalog files {extra_json}")
    extra_dirs = sorted(p.name for p in directory.iterdir() if p.is_dir() and p.name != "native")
    if extra_dirs:
        raise ValueError(f"{directory}: unexpected catalog directories {extra_dirs}")
    target = _load_target(directory, harness)
    native = _load_native(directory, harness)
    derived = _load_derived(directory, harness, native)
    return target, native, derived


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


def validate_interface(namespace, native_members, bindings, derived_members=()):
    derived_list = list(derived_members)
    derived_set = set(derived_list)
    if len(derived_list) != len(derived_set):
        raise ValueError(f"duplicate derived declarations in {namespace}")
    if overlap := sorted(set(native_members) & derived_set):
        raise ValueError(f"ambiguous catalog declaration in {namespace}: {overlap}")
    commands = {}
    for key, binding in bindings.items():
        if binding["namespace"] != namespace or "native_member" not in binding:
            raise ValueError(f"undeclared binding origin {namespace}/{key}")
        native = binding["native_member"]
        if native is None:
            if key in native_members:
                raise ValueError(f"derived binding shadows native member {namespace}/{key}")
            if key not in derived_set:
                raise ValueError(f"undeclared derived binding {namespace}/{key}")
        else:
            if key in derived_set:
                raise ValueError(f"native binding conflicts with derived declaration {namespace}/{key}")
            if native != key or key not in native_members:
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
    missing_derived = sorted(derived_set - bindings.keys())
    if missing_derived:
        raise ValueError(f"unimplemented derived declarations in {namespace}: {missing_derived}")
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


def validate(target, native, derived, caps):
    if target["revision"] != caps["reference_version"]:
        raise ValueError("binary and catalog target different revisions")
    requirements = caps["compatibility"]
    if requirements.keys() != caps["interfaces"].keys():
        raise ValueError("revision requirements differ from registered interfaces")
    for namespace in sorted(set(derived) - set(caps["interfaces"])):
        if derived[namespace]:
            raise ValueError(f"unimplemented derived declarations in {namespace}: {sorted(derived[namespace])}")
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
        commands.update(validate_interface(namespace, native.get(namespace, {}), bindings, derived.get(namespace, ())))
    if commands != caps["commands"]:
        raise ValueError("command index differs from interface declarations")
