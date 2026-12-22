"""Export and validate parser declarations from Rust."""
from functools import cache
import json
import os
from pathlib import Path
import shutil
import subprocess
import tempfile

ROOT = Path(__file__).resolve().parents[1]


def unique(pairs):
    result = {}
    for key, value in pairs:
        if key in result:
            raise ValueError(f"duplicate contract key {key}")
        result[key] = value
    return result


@cache
def declarations():
    """Export the current Rust declarations once per development process."""
    with tempfile.TemporaryDirectory() as tmp:
        path = Path(tmp) / "contracts.json"
        env = dict(os.environ, HARNCTL_CONTRACTS_OUTPUT=str(path))
        local = ROOT / ".toolchain"
        if not shutil.which("cargo") and (local / "cargo/bin/cargo").is_file():
            env.update(CARGO_HOME=str(local / "cargo"), RUSTUP_HOME=str(local / "rustup"),
                       PATH=f"{local}/cargo/bin:{env['PATH']}")
        subprocess.run(["cargo", "test", "--locked", "--quiet", "--bin", "harnctl", "cli::contracts::export",
                        "--", "--ignored", "--exact"], cwd=ROOT, check=True, stdout=subprocess.DEVNULL,
                       env=env)
        loaded = json.loads(path.read_text(), object_pairs_hook=unique)
        for caps in loaded.values():
            validate_contracts(caps)
        return loaded


def contracts(harness):
    """Return exported parser declarations for a harness without version probing."""
    return declarations()[harness]


def validate_bindings(namespace, bindings):
    """Check command paths and parameter bindings within an interface."""
    commands = {}
    for key, binding in bindings.items():
        if binding["namespace"] != namespace:
            raise ValueError(f"undeclared binding {namespace}/{key}")
        path = binding["command"]
        if path.partition(" ")[0] != namespace:
            raise ValueError(f"invalid interface for {namespace}/{key}")
        if binding["parameter"] is None:
            if path in commands or binding["contract"]["command"] != path:
                raise ValueError(f"invalid command {path}")
            commands[path] = key
    inputs = set()
    for key, binding in bindings.items():
        param = binding["parameter"]
        if param is None:
            continue
        path = binding["command"]
        owner = bindings.get(commands.get(path))
        if (not owner or binding["contract"] is not None or (path, param) in inputs
                or not any(i["name"] == param for i in owner["contract"]["inputs"])):
            raise ValueError(f"invalid parameter {namespace}/{key}")
        inputs.add((path, param))
    return commands


def validate_contracts(caps):
    """Validate parser bindings and command index consistency for a harness."""
    commands = {}
    for namespace, bindings in caps["interfaces"].items():
        commands.update(validate_bindings(namespace, bindings))
    if commands != caps["commands"]:
        raise ValueError("command index differs from interface declarations")
