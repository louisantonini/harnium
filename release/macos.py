"""Developer ID signing and online ticket verification for standalone commands."""

import json
from pathlib import Path
import re
import subprocess
import tempfile
import zipfile


def run(*args):
    return subprocess.check_output(args, text=True).strip()


def sign(folder, team, profile):
    if not re.fullmatch(r"[A-Z0-9]{10}", team):
        raise ValueError("Invalid Developer ID team")
    identities = run("security", "find-identity", "-v", "-p", "codesigning")
    matches = [line.split()[1] for line in identities.splitlines()
               if '"Developer ID Application: ' in line and f'({team})"' in line]
    if len(matches) != 1:
        raise RuntimeError("Expected one valid Developer ID Application identity for this team")
    with tempfile.TemporaryDirectory() as tmp:
        submission = Path(tmp) / "harnium.zip"
        with zipfile.ZipFile(submission, "w", zipfile.ZIP_DEFLATED) as archive:
            for tool in ("harnium-host", "harnctl"):
                path = folder / tool
                run("codesign", "--force", "--timestamp", "--options", "runtime",
                    "--identifier", f"com.louisantonini.harnium.{tool}", "--sign", matches[0], path)
                archive.write(path, tool)
        result = json.loads(run("xcrun", "notarytool", "submit", submission, "--keychain-profile",
                                profile, "--wait", "--output-format", "json"))
        print("Notarization", result["id"], result["status"], flush=True)
        if result["status"] != "Accepted":
            raise RuntimeError("Apple did not accept the binaries")


def verify(folder, team):
    if not re.fullmatch(r"[A-Z0-9]{10}", team):
        raise ValueError("Invalid Developer ID team")
    for tool in ("harnium-host", "harnctl"):
        path = folder / tool
        requirement = ('notarized and anchor apple generic and certificate leaf[field.1.2.840.113635.100.6.1.13] exists '
                       f'and certificate leaf[subject.OU] = "{team}" '
                       f'and identifier "com.louisantonini.harnium.{tool}"')
        run("codesign", "--verify", "--strict", "--check-notarization", "-R=" + requirement, path)
