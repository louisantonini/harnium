"""Publish a local notarized macOS archive and the same tag's tested Linux archives."""

import hashlib
import json
import os
from pathlib import Path
import shutil
import subprocess
import sys
import tempfile

from package import output, smoke

REPO = "louisantonini/harnium"


def main(run_id):
    run = json.loads(output("gh", "api", f"repos/{REPO}/actions/runs/{run_id}"))
    tag = run["head_branch"]
    if (run["path"] != ".github/workflows/release.yml" or run["event"] != "push"
            or run["conclusion"] != "success" or not tag.startswith("v")
            or run["head_sha"] != output("git", "rev-parse", "HEAD")
            or run["head_sha"] != output("git", "rev-parse", f"refs/tags/{tag}^{{commit}}")
            or output("git", "status", "--porcelain")):
        raise SystemExit("Expected a successful release run for this clean tagged checkout")
    version = tag[1:]
    team = os.environ.get("TEAM")
    if not team:
        raise SystemExit("Set TEAM to the Developer ID team")
    build = Path(os.environ.get("CARGO_TARGET_DIR", "target"))
    with tempfile.TemporaryDirectory() as tmp:
        folder = Path(tmp)
        name = f"harnium-{version}-darwin-arm64"
        mac = folder / f"{name}.tar.gz"
        shutil.copyfile(build / "notarized" / mac.name, mac)
        smoke(mac, name, version, team)
        files = [mac]
        for platform in ("linux-arm64", "linux-x86_64"):
            target = folder / platform
            subprocess.run(["gh", "run", "download", run_id, "--repo", REPO,
                            "--name", platform, "--dir", target], check=True)
            files.append(target / f"harnium-{version}-{platform}.tar.gz")
        checksums = folder / "SHA256SUMS"
        checksums.write_text("".join(f"{hashlib.sha256(p.read_bytes()).hexdigest()}  {p.name}\n" for p in files))
        notes = f"""Each archive contains Harnium Host, harnctl, the MIT licence and third-party notices.
Extract the archive and run `./harnium-host install` from its directory, or use `./harnctl` on its own.

[Installation and removal](https://github.com/{REPO}/blob/{tag}/host/README.md) · [Native client compatibility](https://github.com/{REPO}/blob/{tag}/catalog/dependencies.csv)

Both macOS executables are Developer ID signed and notarized by Apple. Linux builds use Ubuntu 24.04 with glibc.
Harnesses are installed separately. Linux host builds do not imply verified Linux harness support."""
        subprocess.run(["gh", "release", "create", tag, "--repo", REPO, "--verify-tag", "--draft",
                        "--title", f"Harnium {version}", "--notes", notes, *files, checksums], check=True)
        subprocess.run(["gh", "release", "edit", tag, "--repo", REPO, "--draft=false"], check=True)


if __name__ == "__main__":
    if len(sys.argv) != 2 or not sys.argv[1].isdecimal():
        raise SystemExit("Usage: python3 release/publish.py RUN_ID")
    main(sys.argv[1])
