"""Check the installed Codex App Server method inventory against its generated schemas."""
import argparse
import json
import re
import subprocess
import tempfile
from pathlib import Path

from surface import ROOT, report


def methods(directory):
    for kind in ("ClientRequest", "ClientNotification", "ServerRequest", "ServerNotification"):
        schema = json.loads((directory / f"{kind}.json").read_text())
        direction = "client->server" if kind.startswith("Client") else "server->client"
        for variant in schema["oneOf"]:
            method, = variant["properties"]["method"]["enum"]
            yield direction, kind, method


def missing(caps, directory):
    declared = set()
    for entry in caps["reference"].values():
        declared.update(re.findall(r"(client->server|server->client) (?:notification )?([^;\s]+)", entry["source"]))
    return [(kind, method) for direction, kind, method in methods(directory)
            if (direction, method) not in declared]


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("binary", nargs="?", type=Path, default=ROOT / "target/debug/harnctl")
    args = parser.parse_args()
    caps = report(args.binary.resolve(), "codex")
    if not caps["version_match"]:
        parser.error("installed Codex revision differs from the inventory")
    with tempfile.TemporaryDirectory() as work:
        subprocess.run(["codex", "app-server", "generate-json-schema", "--experimental", "--out", work],
                       cwd=work, check=True, timeout=30)
        gaps = missing(caps, Path(work))
        if gaps:
            parser.error(f"missing App Server declarations: {gaps}")
        print(f"Codex {caps['reference_version']}: {len(list(methods(Path(work))))} method declarations accounted for")


if __name__ == "__main__":
    main()
