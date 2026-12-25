"""Verify session identity and trusted context against a local Codex turn."""
import json
from pathlib import Path
import socket
import subprocess
import tempfile
import sys
from verification.fixtures.codex.temp_hooks_fixture import TempHooksFixture, assert_markers_in_request

MEMBERS = ["launch.control.session_context", "launch.control.session_socket", "launch.control.status_fields"]
binary = Path(sys.argv[1]).resolve()
args = ["codex", f"--trace={Path(sys.argv[2]).resolve()}", "cli", "launch", "--inline"]
marker = "private-session-instructions"
for context, identity, trust in [(True, False, False), (True, False, True), (False, True, True), (True, True, True)]:
    with TempHooksFixture(default_text="local-answer") as fx, socket.socket(socket.AF_UNIX) as channel:
        controls = ["--status-fields", "model-name,current-dir"]
        if context:
            fx.pty_env["HARNCTL_SESSION_CONTEXT"] = marker
            controls.extend(["--session-context", str(binary)])
        if identity:
            path = str(fx.root / "s")
            channel.bind(path)
            channel.listen()
            channel.settimeout(3)
            controls.extend(["--session-socket", path, str(binary)])
        if trust:
            controls.append("--trust-hooks")
        clean, alive, _ = fx.run_pty_launch(binary, [*args, *controls, "--", "--no-daemon", "local-question"],
            expect_bytes=(b"local-answer",) if trust else (b"Hooks need review", b"local-answer"),
            send_when_seen=None if trust else (b"enter confirm", (b"3", b"\r")),
            wait_for_requests=1)
        assert alive and fx.server.requests, clean[-500:]
        assert_markers_in_request(fx.server.requests[0], present=(marker,) if context and trust else (), absent=() if context and trust else (marker,))
        if identity:
            events = []
            for _ in range(2 if context else 1):
                with channel.accept()[0] as peer:
                    events.append(json.loads(peer.makefile("rb").read()))
            if context:
                events.remove({"context_emitted": True})
            assert len(events) == 1 and list(events[0]) == ["session_id"] and len(events[0]["session_id"]) == 36


# An absent role must never produce a positive report or leak the event body.
with socket.socket(socket.AF_UNIX) as channel:
    with tempfile.TemporaryDirectory(dir="/tmp") as directory:
        path = str(Path(directory) / "s")
        channel.bind(path)
        channel.listen()
        channel.settimeout(3)
        failed = subprocess.run([binary, "__terminal-callback", "context", path], env={},
                                input=b'{"private":"not for the host"}', capture_output=True, timeout=5)
        assert failed.returncode != 0 and not failed.stdout
        with channel.accept()[0] as peer:
            assert json.loads(peer.makefile("rb").read()) == {"context_emitted": False}
