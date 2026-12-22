"""Opt-in authenticated AGY checks. Creates conversations and uses model quota."""

MEMBERS = ['session.fork', 'session.list', 'session.load', 'session.mode', 'session.model', 'session.set-model', 'session.new', 'session.resume', 'session.thought-level', 'system-prompt.append', 'turn.prompt', 'session.mode.config-option', 'turn.text', 'usage']
REQUIRES = ["account"]

import runpy

runpy.run_module("verification.fixtures.antigravity.scenarios.acp.account", run_name="__main__")
