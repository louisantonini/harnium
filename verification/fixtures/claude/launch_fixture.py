"""Matched Claude interactive launches against a disposable Messages endpoint."""

import json
import os
from pathlib import Path
import secrets
import signal
import tempfile
import time

from verification.fixtures.claude.inspector_fixture import (
    HARNCTL_RAW, LoopbackMessagesServer, REVISION, TRACE_ARG, harnctl_with_trace, invoke_json, managed_tui,
)

SCRIPT_DEADLINE_S = 90
TURN_TIMEOUT_S = 15.0


def _wait_until(timeout: float, fn, msg: str):
    deadline = time.monotonic() + timeout
    while time.monotonic() < deadline:
        val = fn()
        if val:
            return val
        time.sleep(0.05)
    raise AssertionError(msg)


def prepare_workspace(root: Path, srv: LoopbackMessagesServer, marker: str, settings: dict) -> dict:
    root.mkdir(mode=0o700, exist_ok=True)
    os.chmod(root, 0o700)
    home, project, config, tmp_dir = (root / d for d in ("home", "project", "config", "tmp"))
    for d in (home, project, config, tmp_dir):
        d.mkdir(mode=0o700)
    (project / "CLAUDE.md").write_text(f"{marker}\n", encoding="utf-8")
    settings_path = config / "settings.json"
    settings_path.write_text(json.dumps(settings, indent=2) + "\n", encoding="utf-8")
    (config / ".claude.json").write_text(json.dumps({
        "hasCompletedOnboarding": True, "theme": "dark", "lastOnboardingVersion": REVISION,
        "projects": {str(project): {"hasTrustDialogAccepted": True}},
    }), encoding="utf-8")
    env = {
        "PATH": os.environ["PATH"], "HOME": str(home), "XDG_CONFIG_HOME": str(home), "XDG_CACHE_HOME": str(home),
        "TMPDIR": str(tmp_dir), "CLAUDE_CONFIG_DIR": str(config), "ANTHROPIC_AUTH_TOKEN": "local-test",
        "ANTHROPIC_BASE_URL": srv.base_url, "DISABLE_AUTOUPDATER": "1",
        "CLAUDE_CODE_DISABLE_NONESSENTIAL_TRAFFIC": "1", "TERM": "xterm-256color",
    }
    return {"project": project, "config": config, "settings_path": settings_path,
            "settings_bytes": settings_path.read_bytes(), "env": env}


def _extract_transcript(config: Path, session_id: str) -> dict | None:
    files = list((config / "projects").rglob(f"{session_id}.jsonl"))
    if not files:
        return None
    assert len(files) == 1, f"expected 1 transcript for {session_id}, got {files}"
    modes, users, assistants, last_prompt = [], [], [], None
    for rec in (json.loads(l) for l in files[0].read_text(encoding="utf-8").splitlines() if l.strip()):
        rt, msg = rec.get("type"), rec.get("message", {})
        if rt == "permission-mode":
            modes.append(rec.get("permissionMode", ""))
        elif rt == "user":
            c = msg.get("content", "")
            users.append(c if isinstance(c, str) else "".join(b.get("text", "") for b in c if isinstance(b, dict)))
        elif rt == "assistant":
            text = "".join(b.get("text", "") for b in msg.get("content", []) if isinstance(b, dict) and b.get("type") == "text")
            assistants.append({"role": msg.get("role"), "text": text, "stop_reason": msg.get("stop_reason")})
        elif rt == "last-prompt":
            last_prompt = rec.get("lastPrompt")
    return {"permission_modes": modes, "user_texts": users, "assistant_entries": assistants, "last_prompt": last_prompt}


def _normalize_requests(reqs: list[dict], *, prompt: str, marker: str) -> list[dict]:
    out = []
    for b in reqs:
        msgs = b.get("messages", [])
        sys_txt, msg_txt = json.dumps(b.get("system", "")), json.dumps(msgs)
        out.append({
            "model": b.get("model"), "stream": b.get("stream"), "output_config": b.get("output_config"),
            "thinking": b.get("thinking"), "max_tokens": b.get("max_tokens"),
            "tool_names": [t.get("name") for t in b.get("tools", []) if isinstance(t, dict)],
            "message_roles": [m.get("role") for m in msgs if isinstance(m, dict)],
            "prompt_delivered": prompt in msg_txt, "claude_md_delivered": marker in msg_txt or marker in sys_txt,
            "system_nonempty": bool(b.get("system")),
        })
    return out


def run_session(cmd: list[str], *, ws: dict, srv: LoopbackMessagesServer, prompt: str, marker: str, sock: Path | None = None) -> dict:
    project, config, env = ws["project"], ws["config"], ws["env"]
    req_start = srv.snapshot_len()
    srv.turn_entered.clear()
    srv.turn_release.clear()
    with managed_tui(project, env, sock=sock, cmd=cmd) as (proc, master, _, _):
        if sock is not None:
            idle = invoke_json(project, env, "runtime", "inspect", "turn.active", "--socket", str(sock))
            assert idle["active"] is False and idle["submit_count"] == 0 and idle["generation"] == 0, idle
        os.write(master, f"{prompt}\r".encode("utf-8"))
        assert srv.turn_entered.wait(timeout=TURN_TIMEOUT_S), "typed turn did not reach loopback /v1/messages"
        try:
            if sock is not None:
                active, status = _wait_until(5.0, lambda: (
                    lambda a, s: (a, s) if a["active"] and s["query_active"] and s["loading"] else None
                )(invoke_json(project, env, "runtime", "inspect", "turn.active", "--socket", str(sock)),
                  invoke_json(project, env, "runtime", "inspect", "turn.status", "--socket", str(sock))),
                    "inspector did not observe active turn")
                assert active["submit_count"] >= 1 and status["submit_count"] >= 1, (active, status)
        finally:
            srv.turn_release.set()
        if sock is not None:
            settled = _wait_until(8.0, lambda: (lambda a: a if not a["active"] else None)(
                invoke_json(project, env, "runtime", "inspect", "turn.active", "--socket", str(sock))), "turn did not settle")
            assert settled["submit_count"] >= 1, settled
        session_file = config / "sessions" / f"{proc.pid}.json"
        session_raw = _wait_until(8.0, lambda: (
            lambda r: r if (_extract_transcript(config, r["sessionId"]) or {}).get("assistant_entries") else None
        )(json.loads(session_file.read_text(encoding="utf-8"))) if session_file.exists() else None,
            "loopback reply did not reach native client transcript")
        os.write(master, b"/exit\r")
        exit_code = proc.wait(timeout=8)
    transcript = _extract_transcript(config, session_raw["sessionId"])
    obs = {
        "exit_code": exit_code, "settings_preserved": ws["settings_path"].read_bytes() == ws["settings_bytes"],
        "requests": _normalize_requests(srv.since(req_start), prompt=prompt, marker=marker),
        "session_meta": {"kind": session_raw.get("kind"), "entrypoint": session_raw.get("entrypoint"),
                         "version": session_raw.get("version"), "cwd_matches": Path(session_raw["cwd"]).resolve() == project.resolve()},
        "transcript": transcript,
    }
    assert obs["exit_code"] == 0 and obs["settings_preserved"] and len(obs["requests"]) == 1, obs
    r0 = obs["requests"][0]
    assert r0["prompt_delivered"] and r0["claude_md_delivered"] and r0["system_nonempty"] and r0["tool_names"], r0
    assert obs["session_meta"]["version"] == REVISION and prompt in obs["transcript"]["user_texts"], obs
    assert any(e["text"] == "local-ok" for e in obs["transcript"]["assistant_entries"]), obs["transcript"]
    return obs


def compare_observations(native: dict, wrapped: dict) -> None:
    assert set(wrapped) == set(native), f"key mismatch: {set(wrapped)} != {set(native)}"
    for key in native:
        assert wrapped[key] == native[key], f"transparency mismatch on {key}: {wrapped[key]!r} != {native[key]!r}"


def compare_launch(*, inspect: bool) -> None:
    signal.signal(signal.SIGALRM, lambda *_: (_ for _ in ()).throw(TimeoutError("interactive launch comparison timed out")))
    signal.alarm(SCRIPT_DEADLINE_S)
    try:
        prompt, marker = f"lifetime-hold-turn-{secrets.token_hex(4)}", f"TR_CC_RULE_{secrets.token_hex(4)}"
        settings = {"effortLevel": "low", "cleanupPeriodDays": 30}
        # Exercise a child process in an existing user hook, independently of --on.
        command = 'claude --version >child.out 2>child.err; echo $? >child.status'
        settings["hooks"] = {"UserPromptSubmit": [{"hooks": [{"type": "command", "command": command}]}]}
        with tempfile.TemporaryDirectory(dir="/tmp", prefix="harnctl-tp-cc-") as tmp, LoopbackMessagesServer() as srv:
            os.chmod(tmp, 0o700)
            root = Path(tmp).resolve()
            ws_native = prepare_workspace(root / "native", srv, marker, settings)
            ws_wrapped = prepare_workspace(root / "wrapped", srv, marker, settings)
            sock = root / "wrapped" / "inspect.sock" if inspect else None
            options = ["--inspect-socket", str(sock)] if sock else []
            native_obs = run_session(["claude", "--permission-mode", "acceptEdits"], ws=ws_native, srv=srv, prompt=prompt, marker=marker)
            prefix = harnctl_with_trace(TRACE_ARG) if TRACE_ARG is not None else HARNCTL_RAW
            wrapped_obs = run_session([*prefix, "cli", "launch", *options, "--", "--permission-mode", "acceptEdits"],
                                       ws=ws_wrapped, srv=srv, prompt=prompt, marker=marker, sock=sock)
            compare_observations(native_obs, wrapped_obs)
            for label, ws in (("native", ws_native), ("wrapped", ws_wrapped)):
                project = ws["project"]
                status = (project / "child.status").read_text().strip()
                assert status == "0", f"{label} child claude --version exited {status}: {(project / 'child.err').read_text()[:600]}"
                assert REVISION in (project / "child.out").read_text()
    finally:
        signal.alarm(0)
