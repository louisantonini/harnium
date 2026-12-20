"""Exercise derived behavior with the same native fixture."""
MEMBERS = ['subagents.activity']
REQUIRES = ["account", "child"]

from binding_fixture import exercise

exercise(__file__)
