"""Scoped Codex live requestUserInput observe and exact-ID reply verification over an owned temporary isolated daemon."""

MEMBERS = ['protocol.tool.request_user_input']

import runpy

runpy.run_module("verification.fixtures.codex.scenarios.app_server.user_input_daemon", run_name="__main__")
