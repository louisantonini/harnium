MEMBERS = ['hooks.subagent_start.observe', 'hooks.subagent_stop.observe']

import runpy

runpy.run_module("verification.fixtures.codex.scenarios.hooks.hook_agents", run_name="__main__")
