MEMBERS = ['hooks.pre_compact.veto']

import runpy

runpy.run_module("verification.fixtures.codex.scenarios.hooks.hook_compact", run_name="__main__")
