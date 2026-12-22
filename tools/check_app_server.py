"""Check the installed Codex App Server method catalog against its generated schemas."""
import argparse
import json
import re
import subprocess
import tempfile
from pathlib import Path

if __package__:
    from tools.catalog import load
else:
    from catalog import load


def methods(directory):
    for kind in ("ClientRequest", "ClientNotification", "ServerRequest", "ServerNotification"):
        schema = json.loads((directory / f"{kind}.json").read_text())
        direction = "client->server" if kind.startswith("Client") else "server->client"
        for variant in schema["oneOf"]:
            method, = variant["properties"]["method"]["enum"]
            yield direction, kind, method


def missing(members, directory):
    declared = set()
    for entry in members.values():
        declared.update(re.findall(r"(client->server|server->client) (?:notification )?([^;\s]+)", entry["source"]))
    return [(kind, method) for direction, kind, method in methods(directory)
            if (direction, method) not in declared]


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.parse_args()
    target, interfaces, _ = load("codex")
    version = subprocess.check_output(["codex", "--version"], text=True).split()[-1]
    if version != target["revision"]:
        parser.error("installed Codex revision differs from the catalog")
    with tempfile.TemporaryDirectory() as work:
        subprocess.run(["codex", "app-server", "generate-json-schema", "--experimental", "--out", work],
                       cwd=work, check=True, timeout=30)
        gaps = missing(interfaces["app-server"], Path(work))
        if gaps:
            parser.error(f"missing App Server declarations: {gaps}")
        print(f"Codex {version}: {len(list(methods(Path(work))))} method declarations accounted for")


if __name__ == "__main__":
    main()
