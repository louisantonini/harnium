"""Check disposable ACP child and workspace lifetime."""
MEMBERS = ["acp.turn.steer"]
REQUIRES = ["account"]

from verification.fixtures.antigravity.context_fixture import check

check(["acp", "turn", "steer", "--model", "gemini-4-hydrogen", "--effort", "low",
       "--text", "List ten trees. No tools.", "--steer", "Stop and reply done. No tools."], " acp")
