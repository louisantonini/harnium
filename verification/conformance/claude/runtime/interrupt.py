"""Disposable Claude macOS PTY integration test for guarded turn cancellation."""

MEMBERS = ['turn.cancel']

import runpy

runpy.run_module('verification.fixtures.claude.scenarios.runtime.interrupt', run_name="__main__")
