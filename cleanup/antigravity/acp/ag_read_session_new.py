"""Check disposable ACP child and workspace lifetime for session new."""
MEMBERS = ["acp.session.new"]
REQUIRES = ["account"]

from context_fixture import check

check(["acp", "session", "new"], " acp")
