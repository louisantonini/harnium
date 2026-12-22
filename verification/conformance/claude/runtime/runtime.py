"""Disposable Claude macOS PTY integration test for read-only model choices and effort inspection."""

MEMBERS = ['effort']

import runpy

runpy.run_module('verification.fixtures.claude.scenarios.runtime.runtime', run_name="__main__")
