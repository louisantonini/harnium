"""Read a real local thread."""
import json
from pathlib import Path
import sys
from verification.fixtures.codex.temp_hooks_fixture import TempHooksFixture

MEMBERS = ["session.index", "session.text"]

with TempHooksFixture(default_text="local-answer") as fixture:
    fx = fixture.fx
    def read(*args):
        p = fx.run_cmd([Path(sys.argv[1]).resolve(), "codex", f"--trace={Path(sys.argv[2]).resolve()}", "app-server", *args])
        assert p.returncode == 0, p.stderr
        return json.loads(p.stdout)["result"]

    clean, alive, _ = fixture.run_pty_launch(Path(sys.argv[1]).resolve(),
        ["codex", "cli", "launch", "--inline", "--", "--no-daemon", "local-question"],
        expect_bytes=(b"local-answer",), wait_for_requests=1)
    assert alive and fixture.server.requests, clean[-400:]
    page = read("session", "index", "--project", fx.project)
    row, = page["rows"]
    assert row["path"] == str(fx.project) and row["updated"] > 0
    assert row["id"] in [r["id"] for r in read("session", "index", "--all-projects")["rows"]]
    result = read("session", "text", "--session", row["id"], "--project", fx.project,
                  "--limit", "24", "--max-frame-bytes", "16777216")
    assert result["messages"] == [{"user": True, "text": "local-question"}, {"user": False, "text": "local-answer"}], result
    assert not result["partial"]
    assert row["preview"] == "local-question" and row["summary"] is None, row
