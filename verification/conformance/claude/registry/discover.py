"""Focused isolated Claude integration test for interactive session discovery."""

MEMBERS = ['session.peer.features']

import runpy

runpy.run_module('verification.fixtures.claude.scenarios.registry.discover', run_name="__main__")
