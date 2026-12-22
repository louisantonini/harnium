"""Observe a live Codex writer before and after the same process exits."""
MEMBERS = ["thread.writer.owner"]

import json
from pathlib import Path
import subprocess
import sys
import threading
from verification.fixtures.codex.codex_fixture import CodexFixture, text_response

cli = [Path(sys.argv[1]).resolve(), "codex", *([f"--trace={Path(sys.argv[2]).resolve()}"] if len(sys.argv) > 2 else [])]
started = threading.Event()
release = threading.Event()


def respond(_):
    started.set()
    assert release.wait(25)
    return text_response("writer-ok")


with CodexFixture(responder=respond) as fx:
    def writers(tid):
        result = fx.run_cmd([*cli, "process", "thread", "writer", "--codex-home", fx.codex_home, "--thread", tid])
        assert result.returncode == 0, result.stderr
        return json.loads(result.stdout)["result"]

    assert not writers("019d0000-0000-7000-8000-000000000001")["exists"]
    with subprocess.Popen(["codex", "exec", "--strict-config", "--skip-git-repo-check", "--json", "writer-probe"],
                          cwd=fx.project, env=fx.env, stdin=subprocess.DEVNULL,
                          stdout=subprocess.PIPE, stderr=subprocess.PIPE) as proc:
        try:
            assert started.wait(15)
            path, = (fx.codex_home / "thread-writer-locks").glob("????????-????-????-????-????????????.lock")
            assert writers(path.stem)["holder_pids"] == [proc.pid]
        finally:
            release.set()
            out, err = proc.communicate(timeout=20)
        assert proc.returncode == 0, err
        assert any(json.loads(line).get("thread_id") == path.stem for line in out.splitlines())
        assert writers(path.stem)["holder_pids"] == []
