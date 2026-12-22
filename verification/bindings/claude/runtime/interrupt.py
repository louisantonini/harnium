"""Exercise derived behavior with the same native fixture."""

MEMBERS = ['turn.active']

import runpy

runpy.run_module('verification.fixtures.claude.scenarios.runtime.interrupt', run_name="__main__")
