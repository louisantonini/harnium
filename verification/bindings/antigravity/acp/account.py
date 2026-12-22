"""Exercise derived behavior with the same native fixture."""
MEMBERS = ['acp.turn.model']
REQUIRES = ["account"]

import runpy

runpy.run_module("verification.fixtures.antigravity.scenarios.acp.account", run_name="__main__")
