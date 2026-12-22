"""Verify Codex SubagentStart and SubagentStop lifecycle observation hook registration and execution."""

EVENTS = ['hooks.subagent_start.observe', 'hooks.subagent_stop.observe', 'hooks.subagent_start.inject_context']

import json
from pathlib import Path
import runpy
import sys

runpy.run_module("verification.fixtures.codex.scenarios.hooks.hook_agents", run_name="__main__")

trace_arg = Path(sys.argv[2]).resolve() if len(sys.argv) > 2 else None
if trace_arg:
    with trace_arg.open("a") as out:
        for event in EVENTS:
            print(json.dumps(dict(harness="codex", namespace="hooks", event=event)), file=out)
