"""Check the installed harness's discovery interface index in an empty home."""
import json
import os
from pathlib import Path
import subprocess
import sys
import tempfile


def check(harness):
    with tempfile.TemporaryDirectory() as home:
        report = subprocess.check_output(
            [sys.argv[1], harness, f"--trace={sys.argv[2]}", "bindings"],
            cwd=home, env=dict(PATH=os.environ["PATH"], HOME=home, XDG_CONFIG_HOME=home, CODEX_HOME=home,
                               CLAUDE_CONFIG_DIR=home, DISABLE_AUTOUPDATER="1", CLAUDE_CODE_DISABLE_NONESSENTIAL_TRAFFIC="1"),
            timeout=20)
        result = json.loads(report)["result"]
        assert result["version_match"] and result["harness"] == harness
        assert result["interfaces"]["discovery"]["bindings"]["available"]
        assert result["interfaces"]["discovery"]["bindings"]["native_member"] is None
        entries = [entry for group in result["interfaces"].values() for entry in group.values()]
        counts = result["counts"]
        assert counts["derived"] == sum(entry["native_member"] is None for entry in entries)
        assert counts["implemented"] == counts["native"] + counts["derived"] == len(entries)
        assert result["counts"]["commands"] == len(result["commands"])
