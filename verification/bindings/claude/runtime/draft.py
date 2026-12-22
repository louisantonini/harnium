"""Exercise derived behavior with the same native fixture."""

MEMBERS = ['actions', 'draft.edit', 'draft.insert', 'prompt.hold', 'prompt.hold.backspace']

import runpy

runpy.run_module('verification.fixtures.claude.scenarios.runtime.draft', run_name="__main__")
