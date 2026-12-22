"""Verify Codex PreCompact hook registration, trust gating, observation, and veto over isolated stdio app-server."""

EVENTS = ['hooks.pre_compact.veto']

import json
from pathlib import Path
import runpy
import sys

runpy.run_module("verification.fixtures.codex.scenarios.hooks.hook_compact", run_name="__main__")

trace_arg = Path(sys.argv[2]).resolve() if len(sys.argv) > 2 else None
if trace_arg:
    with trace_arg.open("a") as out:
        for event in EVENTS:
            print(json.dumps(dict(harness="codex", namespace="hooks", event=event)), file=out)
