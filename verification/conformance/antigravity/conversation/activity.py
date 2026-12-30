"""Compare a real parent's metadata and latest activity with its recorded steps."""
MEMBERS = ['session.activity']
REQUIRES = ["account", "child"]

import runpy

runpy.run_module("verification.fixtures.antigravity.scenarios.conversation.activity", run_name="__main__")
