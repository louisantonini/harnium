"""Exercise derived behavior with the same native fixture."""
MEMBERS = ['protocol.approval.pending']

import runpy

runpy.run_module("verification.fixtures.codex.scenarios.app_server.decisions_daemon", run_name="__main__")
