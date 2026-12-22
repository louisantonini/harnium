"""Authenticated native hook checks in disposable AGY workspaces."""

EVENTS = ["SessionStart.injectSteps", "PreInvocation.injectSteps"]
REQUIRES = ["account"]

import json
from pathlib import Path
import runpy
import sys

runpy.run_module("verification.fixtures.antigravity.scenarios.hooks.delivery", run_name="__main__")

trace_arg = Path(sys.argv[2]).resolve() if len(sys.argv) > 2 else None
if trace_arg:
    with trace_arg.open("a") as out:
        for event in EVENTS:
            print(json.dumps(dict(harness="antigravity", namespace="hooks", event=event)), file=out)
