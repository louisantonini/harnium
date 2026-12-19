"""Compare SDK metadata with a real, isolated Claude print session."""
import json
import os
from pathlib import Path
import subprocess
import sys
import tempfile
import threading
from http.server import ThreadingHTTPServer

sys.dont_write_bytecode = True
from fixture import Messages, harnctl


def check(home, port, package):
    config = home / ".claude"
    config.mkdir()
    env = dict(PATH=os.environ["PATH"], HOME=str(home), TMPDIR=str(home),
               CLAUDE_CONFIG_DIR=str(config), ANTHROPIC_AUTH_TOKEN="local-test",
               ANTHROPIC_BASE_URL=f"http://127.0.0.1:{port}",
               DISABLE_AUTOUPDATER="1", CLAUDE_CODE_DISABLE_NONESSENTIAL_TRAFFIC="1")

    def run(*cmd):
        return subprocess.run(cmd, stdin=subprocess.DEVNULL, env=env, cwd=home, timeout=20,
                              text=True, capture_output=True)

    def cli(*args):
        p = run(*harnctl, *args)
        assert p.returncode == 0, (args, p.stderr)
        record = json.loads(p.stdout)
        if args[0] == "session":
            assert record["meta"]["implementation"] == "sdk"
        return record["result"]

    assert cli("capabilities")["reference"]["session.info"]["available"] is None
    caps = cli("capabilities", "--sdk", package)
    assert caps["reference"]["session.info"]["available"] is True
    args = ["--project", home, "--sdk", package]
    assert cli("session", "list", *args) == []
    result = run("claude", "-p", "--output-format", "json", "sdk-test-orchid")
    assert result.returncode == 0, result.stderr
    sid = json.loads(result.stdout)["session_id"]
    row, = cli("session", "list", *args)
    assert row["sessionId"] == sid and "sdk-test-orchid" in row["summary"]
    info = cli("session", "info", sid, *args)
    assert info["sessionId"] == sid and info["summary"] == row["summary"]
    other = home / "other"
    other.mkdir()
    assert cli("session", "list", "--sdk", package, "--project", other) == []
    assert run(*harnctl, "session", "info", sid, "--sdk", package, "--project", other).returncode
    for bad in ("../not-an-id", "99999999-1111-4333-8444-555555555555"):
        assert run(*harnctl, "session", "info", bad, *args).returncode
    (other / "package.json").write_text((package / "package.json").read_text())
    (other / "sdk.mjs").write_text('import {writeFileSync} from "node:fs";writeFileSync("unexpected","ran")')
    assert cli("capabilities", "--sdk", other)["reference"]["sessions.list"]["available"] is False
    assert run(*harnctl, "session", "list", "--sdk", other, "--project", home).returncode
    assert not (home / "unexpected").exists()
    print("Agent SDK matched session ID and summary, project isolation and package checks passed.")


if __name__ == "__main__":
    with tempfile.TemporaryDirectory() as tmp, ThreadingHTTPServer(("127.0.0.1", 0), Messages) as server:
        threading.Thread(target=server.serve_forever, daemon=True).start()
        try:
            check(Path(tmp).resolve(), server.server_port, Path(sys.argv[3]).resolve(strict=True))
        finally:
            server.shutdown()
