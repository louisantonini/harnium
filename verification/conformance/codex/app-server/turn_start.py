"""Scoped Codex live turn start verification over an owned temporary isolated daemon with fake local Responses."""

MEMBERS = ['protocol.turn.start']

import runpy

runpy.run_module("verification.fixtures.codex.scenarios.app_server.turn_start", run_name="__main__")
