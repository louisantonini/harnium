"""Disposable Claude macOS PTY integration test for draft inspection."""

MEMBERS = ['draft', 'draft.cursor', 'prompt.submit', 'queue', 'turn.observe', 'turn.status']

import runpy

runpy.run_module('verification.fixtures.claude.scenarios.runtime.draft', run_name="__main__")
