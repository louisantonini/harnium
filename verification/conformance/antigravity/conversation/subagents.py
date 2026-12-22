REQUIRES = ["account", "child"]
MEMBERS = ['subagents.list']

import runpy

runpy.run_module("verification.fixtures.antigravity.scenarios.conversation.subagents", run_name="__main__")
