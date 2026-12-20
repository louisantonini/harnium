MEMBERS = ['hooks.subagent_start.observe', 'hooks.subagent_stop.observe']

from binding_fixture import exercise

exercise(__file__, "hooks")
