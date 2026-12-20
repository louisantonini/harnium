"""Exercise derived behavior with the same native fixture."""
MEMBERS = ['actions', 'draft.edit', 'draft.insert', 'prompt.hold', 'prompt.hold.backspace']

from binding_fixture import exercise

exercise(__file__)
