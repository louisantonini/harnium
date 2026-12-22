"""Exercise derived behavior with the same native fixture."""

MEMBERS = ['subagents.observe']

import runpy

runpy.run_module('verification.fixtures.claude.scenarios.runtime.observe', run_name="__main__")
