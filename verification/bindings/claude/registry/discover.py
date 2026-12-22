"""Exercise derived behavior with the same native fixture."""

MEMBERS = ['session.discover']

import runpy

runpy.run_module('verification.fixtures.claude.scenarios.registry.discover', run_name="__main__")
