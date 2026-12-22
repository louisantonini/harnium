"""Scoped Codex live ordinary approval observe and once-only decision verification over an owned temporary isolated daemon."""

MEMBERS = ['protocol.approval.command', 'protocol.approval.file_change']

import runpy

runpy.run_module("verification.fixtures.codex.scenarios.app_server.decisions_daemon", run_name="__main__")
