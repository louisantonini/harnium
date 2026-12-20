"""Check the installed adapter's interface index in an empty home."""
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
        assert result["interfaces"]["adapter"]["bindings"]["available"]
        assert result["counts"]["implemented"] == sum(map(len, result["interfaces"].values()))
        assert result["counts"]["commands"] == len(result["commands"])
