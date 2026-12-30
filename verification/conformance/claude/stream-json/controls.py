"""Pipe control requests to an existing native Claude process."""
MEMBERS = ["reload_skills", "apply_flag_settings"]

from verification.fixtures.claude.query_fixture import exercise

exercise()
