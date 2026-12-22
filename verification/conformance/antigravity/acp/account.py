"""Opt-in authenticated AGY checks. Creates conversations and uses model quota."""

MEMBERS = ['acp.session.fork', 'acp.session.list', 'acp.session.load', 'acp.session.mode', 'acp.session.model', 'acp.session.set-model', 'acp.session.new', 'acp.session.resume', 'acp.session.thought-level', 'acp.system-prompt.append', 'acp.turn.prompt', 'acp.session.mode.config-option', 'acp.turn.text', 'acp.usage']
REQUIRES = ["account"]

import runpy

runpy.run_module("verification.fixtures.antigravity.scenarios.acp.account", run_name="__main__")
