"""Exercise derived behavior with the same native fixture."""
MEMBERS = ['acp.turn.model']
REQUIRES = ["account"]

from binding_fixture import exercise

exercise(__file__)
