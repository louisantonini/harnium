"""Exercise derived behavior with the same native fixture."""
MEMBERS = ['protocol.tool.request_user_input.pending']

import runpy

runpy.run_module("verification.fixtures.codex.scenarios.app_server.user_input_daemon", run_name="__main__")
