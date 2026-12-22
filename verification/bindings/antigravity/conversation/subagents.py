"""Exercise derived behavior with the same native fixture."""
MEMBERS = ['subagents.activity']
REQUIRES = ["account", "child"]

import runpy

runpy.run_module("verification.fixtures.antigravity.scenarios.conversation.subagents", run_name="__main__")
