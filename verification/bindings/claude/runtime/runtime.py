"""Exercise derived behavior with the same native fixture."""

MEMBERS = ['model.choices']

import runpy

runpy.run_module('verification.fixtures.claude.scenarios.runtime.runtime', run_name="__main__")
