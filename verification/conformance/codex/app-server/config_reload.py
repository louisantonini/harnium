"""Refresh a loaded thread after registering a trusted prompt hook separately."""
MEMBERS = ["protocol.config.batch_write"]

import json
from pathlib import Path
import secrets
import shlex
import sys
from verification.fixtures.codex.daemon_fixture import isolated_daemon

with isolated_daemon() as daemon:
    thread = daemon.thread()
    marker = secrets.token_hex(12)
    assert marker not in daemon.turn(thread, "initial turn")
    hook = daemon.fx.root / "prompt.py"
    payload = dict(hookSpecificOutput=dict(hookEventName="UserPromptSubmit", additionalContext=marker))
    hook.write_text(f"print({json.dumps(payload)!r})\n")
    registered = daemon.fx.run_cmd([
        Path(sys.argv[1]).resolve(), "codex", "app-server", "hooks", "user-prompt-submit",
        "--codex-home", daemon.fx.codex_home, "--project", daemon.fx.project,
        "--command", shlex.join([sys.executable, str(hook)]), "--trust",
    ])
    assert registered.returncode == 0, registered.stderr
    assert marker not in daemon.turn(thread, "before reload")
    config = daemon.fx.codex_home / "config.toml"
    before = config.read_bytes()
    result = daemon.cli("config reload")
    assert result["status"] == "ok" and result["version"], result
    assert config.read_bytes() == before
    assert marker in daemon.turn(thread, "after reload")
