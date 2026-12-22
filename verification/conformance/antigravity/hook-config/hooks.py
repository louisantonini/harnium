"""Check registration receipts during the live hook scenario."""
MEMBERS = ['hooks.PostInvocation', 'hooks.PostToolUse', 'hooks.PreInvocation', 'hooks.PreToolUse', 'hooks.SessionStart', 'hooks.Stop', 'hooks.register.config']
REQUIRES = ["account"]

import runpy

runpy.run_module("verification.fixtures.antigravity.scenarios.hooks.delivery", run_name="__main__")
