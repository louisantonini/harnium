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
    members = {}
    for file in sorted(directory.glob("*.json")):
        if file.stem == "target":
            continue
        entries = json.loads(file.read_text(), object_pairs_hook=unique)
        for key, spec in entries.items():
            if key in members:
                raise ValueError(f"{file}: duplicate member {key}")
            if not key or not spec["source"].strip() or not spec["description"].strip():
                raise ValueError(f"{file}: invalid declaration for {key}")
            members[key] = dict(spec, namespace=file.stem)
    if not members:
        raise ValueError(f"empty inventory for {harness}")
    return target, members


def report(binary, harness):
    with tempfile.TemporaryDirectory() as home:
        env = dict(PATH=os.environ["PATH"], HOME=home, CLAUDE_CONFIG_DIR=home,
                   CODEX_HOME=home, XDG_CONFIG_HOME=home, DISABLE_AUTOUPDATER="1",
                   CLAUDE_CODE_DISABLE_NONESSENTIAL_TRAFFIC="1", ANTHROPIC_BASE_URL="http://127.0.0.1:1")
        raw = subprocess.check_output([binary, harness, "capabilities"], cwd=home, env=env,
                                      stdin=subprocess.DEVNULL, timeout=20)
    result = json.loads(raw)["result"]
    if result["harness"] != harness:
        raise ValueError(f"expected {harness} report")
    return result


def validate(target, members, caps):
    if target["revision"] != caps["reference_version"]:
        raise ValueError("binary and inventory target different revisions")
    for key, binding in caps["reference"].items():
        if key not in members or members[key]["namespace"] != binding["namespace"]:
            raise ValueError(f"undeclared binding {binding['namespace']}/{key}")
        if not binding["implementation"] or caps["commands"].get(binding["command"]) is None:
            raise ValueError(f"unbound runtime entry {key}")
        owner = caps["reference"][caps["commands"][binding["command"]]]
        if binding["parameter"] and not any(i["name"] == binding["parameter"] for i in owner["contract"]["inputs"]):
            raise ValueError(f"unknown parameter for {key}")
