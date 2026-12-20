"""Check disposable ACP child and workspace lifetime for turn start, model, and system prompt append."""
MEMBERS = ["acp.turn.prompt", "acp.turn.model", "acp.system-prompt.append"]
REQUIRES = ["account"]

from context_fixture import check

check(["acp", "turn", "start", "--model", "gemini-4-hydrogen", "--effort", "low",
       "--append-system-prompt", "Reply with OK only.", "--text", "Hi. No tools."], " acp")
