"""Disposable Claude macOS PTY integration test for live queue and subagent observation."""

MEMBERS = ['queue.observe']

import runpy

runpy.run_module('verification.fixtures.claude.scenarios.runtime.observe', run_name="__main__")
