"""Check disposable ACP child and workspace lifetime for available commands."""
MEMBERS = ["acp.session.available-commands"]
REQUIRES = ["account"]

from context_fixture import check

check(["acp", "session", "commands"], " acp")
