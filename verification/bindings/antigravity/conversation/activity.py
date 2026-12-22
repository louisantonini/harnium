"""Exercise derived behavior with the same native fixture."""
MEMBERS = ['session.metadata']
REQUIRES = ["account", "child"]

import runpy

runpy.run_module("verification.fixtures.antigravity.scenarios.conversation.activity", run_name="__main__")
