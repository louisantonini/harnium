"""Exercise derived behavior with the same native fixture."""
MEMBERS = ['protocol.turn.status']

import runpy

runpy.run_module("verification.fixtures.codex.scenarios.app_server.status", run_name="__main__")
