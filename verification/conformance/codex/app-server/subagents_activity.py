"""Scoped Codex bounded subagent activity observation verification over an owned temporary isolated daemon."""

MEMBERS = ['subagents.protocol.observe-activity', 'protocol.turn.start', 'session.thread.read']

import runpy

runpy.run_module("verification.fixtures.codex.scenarios.app_server.subagents_activity", run_name="__main__")
