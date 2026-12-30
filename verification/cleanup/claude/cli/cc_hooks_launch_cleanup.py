"""Cleanup verification for Claude cli launch hooks (--on, --settings, --setting-sources, --resume, --fork-session)."""

MEMBERS = [
    "launch",
    "launch.on",
    "launch.session-context",
    "settings",
    "settings.sources",
    "resume",
    "fork",
    "session-id",
]

import errno
import fcntl
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
import json
import os
from pathlib import Path
import pty
import secrets
import select
import shutil
import signal
import struct
import subprocess
import sys
import tempfile
import termios
import threading
import time
import uuid

from verification.fixtures.filesystem_fixture import snapshot
from verification.fixtures.claude.fixture import is_title_request
from verification.fixtures.claude.process_fixture import descendants_of, ps_info

sys.dont_write_bytecode = True

BINARY = Path(sys.argv[1]).resolve(strict=True)
TRACE_ARG = Path(sys.argv[2]).resolve() if len(sys.argv) > 2 else None
CLAUDE_BIN = shutil.which("claude")
if not CLAUDE_BIN:
    raise RuntimeError("native claude binary not found in PATH")

SCRIPT_DEADLINE_S = 150
READY_TIMEOUT_S = 20.0
EXIT_TIMEOUT_S = 10.0



def is_gone(pid: int) -> bool:
    info = ps_info(pid)
    if info is None:
        return True
    if info["stat"].startswith("Z"):
        return False
    return False


def reap_verified(expected: dict) -> None:
    pid = expected["pid"]
    cur = ps_info(pid, include_identity=True)
    if cur is None:
        return
    if expected.get("lstart") and cur.get("lstart") != expected["lstart"]:
        return
    if expected.get("args") and cur.get("args") != expected["args"]:
        return
    for sig, wait_s in ((signal.SIGTERM, 1.0), (signal.SIGKILL, 0.5)):
        try:
            os.kill(pid, sig)
        except ProcessLookupError:
            return
        deadline = time.monotonic() + wait_s
        while time.monotonic() < deadline:
            if is_gone(pid):
                return
            time.sleep(0.05)


class _ReusableThreadingHTTPServer(ThreadingHTTPServer):
    allow_reuse_address = True
    daemon_threads = True


class HookMessagesServer:
    """Loopback Anthropic Messages SSE server with optional gating and Read tool probe."""

    def __init__(self):
        self.lock = threading.Lock()
        self.requests: list[dict] = []
        self.other_reqs: list[str] = []
        self.gate_prompt: str | None = None
        self.gate_arrived = threading.Event()
        self.gate_release = threading.Event()
        self.gate_release.set()
        self.read_target: Path | None = None
        outer = self

        class Handler(BaseHTTPRequestHandler):
            protocol_version = "HTTP/1.1"

            def log_message(self, *args):
                pass

            def do_POST(self):
                length = int(self.headers.get("Content-Length", "0"))
                raw = self.rfile.read(length)
                path = self.path.split("?")[0]
                if path == "/v1/messages/count_tokens":
                    resp = json.dumps({"input_tokens": 10}).encode()
                    self.send_response(200)
                    self.send_header("Content-Type", "application/json")
                    self.send_header("Content-Length", str(len(resp)))
                    self.end_headers()
                    self.wfile.write(resp)
                    return
                if path != "/v1/messages":
                    with outer.lock:
                        outer.other_reqs.append(path)
                    self.send_response(404)
                    self.send_header("Content-Length", "0")
                    self.end_headers()
                    return

                body = json.loads(raw)
                title = is_title_request(body)
                with outer.lock:
                    if not title:
                        outer.requests.append(body)
                    idx = len(outer.requests)
                msg_blob = json.dumps(body.get("messages", []))

                if not title and outer.gate_prompt and outer.gate_prompt in msg_blob:
                    outer.gate_arrived.set()
                    outer.gate_release.wait(timeout=20.0)

                use_read = (
                    not title and outer.read_target is not None
                    and "tool-probe" in msg_blob
                    and "tool_result" not in msg_blob
                )
                try:
                    self.send_response(200)
                    self.send_header("Content-Type", "text/event-stream")
                    self.send_header("Cache-Control", "no-cache")
                    self.send_header("Connection", "close")
                    self.end_headers()

                    def emit(kind: str, **fields):
                        payload = json.dumps({"type": kind, **fields})
                        self.wfile.write(f"event: {kind}\ndata: {payload}\n\n".encode("utf-8"))
                        self.wfile.flush()

                    emit(
                        "message_start",
                        message={
                            "id": f"msg_{idx}",
                            "type": "message",
                            "role": "assistant",
                            "model": body["model"],
                            "content": [],
                            "usage": {"input_tokens": 8, "output_tokens": 0},
                        },
                    )
                    if use_read:
                        emit(
                            "content_block_start",
                            index=0,
                            content_block={
                                "type": "tool_use",
                                "id": "toolu_read_1",
                                "name": "Read",
                                "input": {},
                            },
                        )
                        emit(
                            "content_block_delta",
                            index=0,
                            delta={
                                "type": "input_json_delta",
                                "partial_json": json.dumps({"file_path": str(outer.read_target)}),
                            },
                        )
                        emit("content_block_stop", index=0)
                        emit(
                            "message_delta",
                            delta={"stop_reason": "tool_use", "stop_sequence": None},
                            usage={"output_tokens": 8},
                        )
                    else:
                        emit("content_block_start", index=0, content_block={"type": "text", "text": ""})
                        emit("content_block_delta", index=0, delta={"type": "text_delta", "text": '{"title":"Test"}' if title else f"local-ok-{idx}"})
                        emit("content_block_stop", index=0)
                        emit(
                            "message_delta",
                            delta={"stop_reason": "end_turn", "stop_sequence": None},
                            usage={"output_tokens": 1},
                        )
                    emit("message_stop")
                except (BrokenPipeError, ConnectionResetError, OSError):
                    pass

        self._server = _ReusableThreadingHTTPServer(("127.0.0.1", 0), Handler)
        self.port = self._server.server_address[1]
        self._thread = threading.Thread(target=self._server.serve_forever, daemon=True)

    def __enter__(self):
        self._thread.start()
        return self

    def __exit__(self, exc_type, exc, tb):
        self.gate_release.set()
        self._server.shutdown()
        self._server.server_close()

    def snap(self) -> int:
        with self.lock:
            return len(self.requests)

    def since(self, idx: int) -> list[dict]:
        with self.lock:
            return list(self.requests[idx:])


def drain_ready(master: int, output: bytearray) -> bool:
    if not select.select([master], [], [], 0.05)[0]:
        return True
    try:
        chunk = os.read(master, 8192)
    except OSError as exc:
        if exc.errno == errno.EIO:
            return False
        raise
    if not chunk:
        return False
    output.extend(chunk)
    if b"\x1b[6n" in chunk:
        try:
            os.write(master, b"\x1b[1;1R")
        except OSError:
            pass
    return True


def read_jsonl(path: Path) -> list[dict]:
    if not path.exists():
        return []
    return [json.loads(line) for line in path.read_text(encoding="utf-8").splitlines() if line.strip()]


def make_hook_script(path: Path, log_path: Path, tag: str, *, context_prefix: str = "") -> Path:
    path.write_text(
        f"""#!/usr/bin/env python3
import json, sys
from pathlib import Path

event = json.load(sys.stdin)
name = event["hook_event_name"]
with Path({str(log_path)!r}).open("a", encoding="utf-8") as fh:
    fh.write(json.dumps({{"tag": {tag!r}, "event": name, "sid": event.get("session_id"), "cwd": event.get("cwd")}}) + "\\n")
if {bool(context_prefix)!r} and name in ("SessionStart", "UserPromptSubmit", "PostToolUse"):
    print(json.dumps({{"hookSpecificOutput": {{"hookEventName": name, "additionalContext": f"{context_prefix}_{{name}}"}}}}))
""",
        encoding="utf-8",
    )
    path.chmod(0o700)
    return path


def resolve_revision(env: dict, cwd: Path) -> str:
    return os.environ["HARNCTL_TARGET_REVISION"]


class PtySession:
    """Managed interactive PTY session for concurrent sibling checks."""

    def __init__(self, cmd: list[str], *, cwd: Path, env: dict):
        self.cmd = cmd
        self.cwd = cwd
        self.env = env
        self.master = -1
        self.proc = None
        self.output = bytearray()

    def __enter__(self):
        master, slave = pty.openpty()
        fcntl.ioctl(slave, termios.TIOCSWINSZ, struct.pack("HHHH", 36, 110, 0, 0))
        self.proc = subprocess.Popen(
            self.cmd,
            cwd=self.cwd,
            env=self.env,
            stdin=slave,
            stdout=slave,
            stderr=slave,
            start_new_session=True,
        )
        os.close(slave)
        self.master = master
        deadline = time.monotonic() + READY_TIMEOUT_S
        prompt_marker = "❯".encode("utf-8")
        while time.monotonic() < deadline and self.proc.poll() is None:
            if not drain_ready(self.master, self.output):
                break
            if prompt_marker in self.output:
                return self
        raise AssertionError(
            f"sibling PTY did not become ready: rc={self.proc.poll()} tail={self.output[-300:]!r}"
        )

    def send_turn(self, prompt: str, srv: HookMessagesServer) -> list[dict]:
        start_idx = srv.snap()
        before_len = len(self.output)
        os.write(self.master, prompt.encode("utf-8"))
        time.sleep(0.15)
        os.write(self.master, b"\r")
        deadline = time.monotonic() + READY_TIMEOUT_S
        while time.monotonic() < deadline and self.proc.poll() is None:
            drain_ready(self.master, self.output)
            reqs = srv.since(start_idx)
            if reqs and f"local-ok-{start_idx + 1}".encode() in self.output[before_len:]:
                return reqs
        raise AssertionError(f"sibling turn {prompt!r} timed out; tail={self.output[-300:]!r}")

    def close(self, mode: str = "exit") -> int:
        assert self.proc is not None
        if mode == "exit" and self.master >= 0:
            os.write(self.master, b"/exit")
            time.sleep(0.15)
            os.write(self.master, b"\r")
            time.sleep(0.15)
            os.write(self.master, b"\r")
        elif mode == "disconnect" and self.master >= 0:
            os.close(self.master)
            self.master = -1
        deadline = time.monotonic() + EXIT_TIMEOUT_S
        while time.monotonic() < deadline and self.proc.poll() is None:
            if self.master >= 0:
                if not drain_ready(self.master, self.output):
                    time.sleep(0.05)
            else:
                time.sleep(0.05)
        rc = self.proc.poll()
        assert rc is not None, f"PTY session failed to exit on {mode}"
        return rc

    def __exit__(self, exc_type, exc, tb):
        if self.proc is not None and self.proc.poll() is None:
            try:
                os.killpg(self.proc.pid, signal.SIGKILL)
            except ProcessLookupError:
                pass
            self.proc.wait(timeout=5)
        if self.master >= 0:
            os.close(self.master)
            self.master = -1


def main() -> None:
    def _on_alarm(signum, frame):
        raise TimeoutError(f"cc_hooks_launch_cleanup exceeded {SCRIPT_DEADLINE_S}s deadline")

    signal.signal(signal.SIGALRM, _on_alarm)
    signal.alarm(SCRIPT_DEADLINE_S)
    try:
        with (
            tempfile.TemporaryDirectory(prefix="harnctl-cu-cchooks-") as tmp,
            HookMessagesServer() as srv,
        ):
            root = Path(tmp).resolve()
            project = root / "project"
            project.mkdir()
            read_target = project / "read_target.txt"
            read_target.write_text("target-file-content\n", encoding="utf-8")
            srv.read_target = read_target
            home = root / "home"
            home.mkdir()
            config = root / ".claude"
            config.mkdir()
            tmp_dir = root / "tmp"
            tmp_dir.mkdir()

            trace_file = TRACE_ARG if TRACE_ARG is not None else root / "trace.jsonl"
            if not trace_file.exists():
                trace_file.touch(mode=0o600)

            env = {
                "PATH": os.environ["PATH"],
                "HOME": str(home),
                "XDG_CONFIG_HOME": str(home),
                "XDG_CACHE_HOME": str(home),
                "CLAUDE_CONFIG_DIR": str(config),
                "TMPDIR": str(tmp_dir),
                "ANTHROPIC_AUTH_TOKEN": "local-test",
                "ANTHROPIC_BASE_URL": f"http://127.0.0.1:{srv.port}",
                "DISABLE_AUTOUPDATER": "1",
                "CLAUDE_CODE_DISABLE_NONESSENTIAL_TRAFFIC": "1",
                "TERM": "xterm-256color",
            }
            revision = resolve_revision(env, project)
            (config / ".claude.json").write_text(
                json.dumps(
                    {
                        "hasCompletedOnboarding": True,
                        "theme": "dark",
                        "lastOnboardingVersion": revision,
                        "projects": {str(project): {"hasTrustDialogAccepted": True}},
                    }
                ),
                encoding="utf-8",
            )
            cli = [str(BINARY), "claude", f"--trace={trace_file}"]
            cli_notrace = [str(BINARY), "claude"]

            # Pre-existing user-scope and project-scope settings with hooks that must stay untouched.
            user_marker = f"USER_SCOPE_{secrets.token_hex(4)}"
            proj_marker = f"PROJ_SCOPE_{secrets.token_hex(4)}"
            on_marker = f"ON_HOOK_{secrets.token_hex(4)}"
            settings_marker = f"SET_HOOK_{secrets.token_hex(4)}"

            hook_log = root / "hooks.jsonl"
            user_hook = make_hook_script(root / "user_hook.py", hook_log, "user", context_prefix=user_marker)
            proj_hook = make_hook_script(root / "proj_hook.py", hook_log, "project", context_prefix=proj_marker)
            on_hook = make_hook_script(root / "on_hook.py", hook_log, "on", context_prefix=on_marker)
            set_hook = make_hook_script(root / "set_hook.py", hook_log, "settings", context_prefix=settings_marker)

            user_settings = config / "settings.json"
            user_settings.write_text(
                json.dumps(
                    {
                        "env": {"USER_PRESERVE": "1"},
                        "hooks": {"UserPromptSubmit": [{"hooks": [{"type": "command", "command": str(user_hook)}]}]},
                    }
                ),
                encoding="utf-8",
            )
            proj_claude = project / ".claude"
            proj_claude.mkdir()
            proj_settings = proj_claude / "settings.json"
            proj_settings.write_text(
                json.dumps(
                    {
                        "hooks": {"UserPromptSubmit": [{"hooks": [{"type": "command", "command": str(proj_hook)}]}]},
                    }
                ),
                encoding="utf-8",
            )
            user_settings_bytes = user_settings.read_bytes()
            proj_settings_bytes = proj_settings.read_bytes()
            proj_before = snapshot(project)

            def assert_config_and_project_untouched():
                assert user_settings.read_bytes() == user_settings_bytes, "user settings.json mutated"
                assert proj_settings.read_bytes() == proj_settings_bytes, "project settings.json mutated"
                assert snapshot(project) == proj_before, "project tree mutated"
                assert not list(proj_claude.glob("settings.local*.json")), list(proj_claude.iterdir())
                assert not list(config.glob("settings.local*.json")), list(config.iterdir())

            # 1. Start concurrent sibling PTY session in the same project (suppressed sources).
            with PtySession([*cli_notrace, "cli", "launch", "--setting-sources", ""], cwd=project, env=env) as sibling:
                sib_base = sibling.send_turn("sibling-baseline", srv)
                assert all(
                    m not in json.dumps(sib_base) for m in (user_marker, proj_marker, on_marker, settings_marker)
                )

                # 2. Target cli launch --on across full lifecycle while sibling is live.
                req_idx = srv.snap()
                res_on = subprocess.run(
                    [
                        *cli,
                        "cli",
                        "launch",
                        "--setting-sources",
                        "",
                        "--on",
                        "SessionStart",
                        str(on_hook),
                        "--on",
                        "UserPromptSubmit",
                        str(on_hook),
                        "--on",
                        "PreToolUse",
                        str(on_hook),
                        "--on",
                        "PostToolUse",
                        str(on_hook),
                        "--on",
                        "Stop",
                        str(on_hook),
                        "--on",
                        "SessionEnd",
                        str(on_hook),
                        "--",
                        "-p",
                        "--output-format",
                        "json",
                        "--no-session-persistence",
                        "--tools",
                        "Read",
                        "--allowedTools",
                        "Read",
                        "--",
                        "tool-probe",
                    ],
                    cwd=project,
                    env=env,
                    stdin=subprocess.DEVNULL,
                    capture_output=True,
                    text=True,
                    timeout=30,
                )
                assert res_on.returncode == 0, (res_on.returncode, res_on.stderr, res_on.stdout)
                on_reqs = srv.since(req_idx)
                assert len(on_reqs) == 2, len(on_reqs)
                req1_blob = json.dumps(on_reqs[0]["messages"])
                req2_blob = json.dumps(on_reqs[1]["messages"])
                assert f"{on_marker}_SessionStart" in req1_blob and f"{on_marker}_UserPromptSubmit" in req1_blob
                assert f"{on_marker}_PostToolUse" in req2_blob
                for leaked in (user_marker, proj_marker, settings_marker):
                    assert leaked not in req2_blob, f"unexpected hook marker {leaked}"

                on_events = [r["event"] for r in read_jsonl(hook_log)]
                assert on_events == [
                    "SessionStart",
                    "UserPromptSubmit",
                    "PreToolUse",
                    "PostToolUse",
                    "Stop",
                    "SessionEnd",
                ], on_events
                assert_config_and_project_untouched()
                on_sid = json.loads(res_on.stdout)["session_id"]
                assert not any(p.stem == on_sid for p in (config / "projects").glob("*/*.jsonl")), (
                    f"--no-session-persistence unexpectedly persisted {on_sid}"
                )

                # Sibling turn in same project sees zero leakage from --on target.
                hook_count_pre_sib = len(read_jsonl(hook_log))
                sib_after_on = sibling.send_turn("sibling-after-on", srv)
                sib_blob = json.dumps(sib_after_on)
                assert all(
                    m not in sib_blob for m in (user_marker, proj_marker, on_marker, settings_marker)
                ), sib_blob
                assert len(read_jsonl(hook_log)) == hook_count_pre_sib

                # 3. cli.settings with hook JSON file + cli.settings.sources isolation while sibling is live.
                override_settings = root / "override-hooks.json"
                override_settings.write_text(
                    json.dumps(
                        {
                            "hooks": {
                                "UserPromptSubmit": [{"hooks": [{"type": "command", "command": str(set_hook)}]}]
                            }
                        }
                    ),
                    encoding="utf-8",
                )
                override_bytes = override_settings.read_bytes()
                req_idx = srv.snap()
                res_set = subprocess.run(
                    [
                        *cli,
                        "cli",
                        "launch",
                        "--settings",
                        str(override_settings),
                        "--setting-sources",
                        "",
                        "--",
                        "-p",
                        "--output-format",
                        "json",
                        "--no-session-persistence",
                        "--",
                        "settings-hook-probe",
                    ],
                    cwd=project,
                    env=env,
                    stdin=subprocess.DEVNULL,
                    capture_output=True,
                    text=True,
                    timeout=30,
                )
                assert res_set.returncode == 0, res_set.stderr
                set_blob = json.dumps(srv.since(req_idx)[-1]["messages"])
                assert f"{settings_marker}_UserPromptSubmit" in set_blob, set_blob
                assert user_marker not in set_blob and proj_marker not in set_blob and on_marker not in set_blob
                assert override_settings.read_bytes() == override_bytes
                assert_config_and_project_untouched()

                # Sibling remains uncontaminated after --settings hook.
                hook_count_pre_sib2 = len(read_jsonl(hook_log))
                sib_after_set = sibling.send_turn("sibling-after-settings", srv)
                assert all(
                    m not in json.dumps(sib_after_set)
                    for m in (user_marker, proj_marker, on_marker, settings_marker)
                )
                assert len(read_jsonl(hook_log)) == hook_count_pre_sib2

                # --setting-sources user includes user hook and suppresses project hook.
                req_idx = srv.snap()
                res_user = subprocess.run(
                    [
                        *cli,
                        "cli",
                        "launch",
                        "--setting-sources",
                        "user",
                        "--",
                        "-p",
                        "--output-format",
                        "json",
                        "--no-session-persistence",
                        "--",
                        "user-source-probe",
                    ],
                    cwd=project,
                    env=env,
                    stdin=subprocess.DEVNULL,
                    capture_output=True,
                    text=True,
                    timeout=30,
                )
                assert res_user.returncode == 0, res_user.stderr
                user_blob = json.dumps(srv.since(req_idx)[-1]["messages"])
                assert f"{user_marker}_UserPromptSubmit" in user_blob and proj_marker not in user_blob

                assert sibling.close("exit") == 0

            # 4. Intentional persistence vs non-persistence of hook registrations across --resume and --fork-session.
            persist_marker = f"PERSIST_{secrets.token_hex(4)}"
            persist_hook = make_hook_script(
                root / "persist_hook.py", hook_log, "persist", context_prefix=persist_marker
            )
            req_idx = srv.snap()
            res_seed = subprocess.run(
                [
                    *cli,
                    "cli",
                    "launch",
                    "--setting-sources",
                    "",
                    "--on",
                    "SessionStart",
                    str(persist_hook),
                    "--on",
                    "UserPromptSubmit",
                    str(persist_hook),
                    "--",
                    "-p",
                    "--output-format",
                    "json",
                    "--",
                    "seed-persist-turn",
                ],
                cwd=project,
                env=env,
                stdin=subprocess.DEVNULL,
                capture_output=True,
                text=True,
                timeout=30,
            )
            assert res_seed.returncode == 0, res_seed.stderr
            seed_sid = json.loads(res_seed.stdout)["session_id"]
            seed_reqs = srv.since(req_idx)
            assert f"{persist_marker}_UserPromptSubmit" in json.dumps(seed_reqs[-1]["messages"])
            tmap = {p.stem: p for p in (config / "projects").glob("*/*.jsonl")}
            assert seed_sid in tmap, tmap
            seed_path = tmap[seed_sid]

            count_before_resume = len(read_jsonl(hook_log))
            req_idx = srv.snap()
            res_resume = subprocess.run(
                [
                    *cli,
                    "cli",
                    "launch",
                    "--setting-sources",
                    "",
                    "--resume",
                    seed_sid,
                    "--",
                    "-p",
                    "--output-format",
                    "json",
                    "--",
                    "resumed-unhooked-turn",
                ],
                cwd=project,
                env=env,
                stdin=subprocess.DEVNULL,
                capture_output=True,
                text=True,
                timeout=30,
            )
            assert res_resume.returncode == 0, res_resume.stderr
            # Hook registration from --on did NOT persist into resumed launch.
            assert len(read_jsonl(hook_log)) == count_before_resume
            resume_blob = json.dumps(srv.since(req_idx)[-1]["messages"])
            # Intentional persistence: Turn 1 prompt and Turn 1 UserPromptSubmit context appear once in history; Turn 2 did not re-run hook.
            assert "seed-persist-turn" in resume_blob and "resumed-unhooked-turn" in resume_blob
            assert resume_blob.count(f"{persist_marker}_UserPromptSubmit") == 1, resume_blob
            assert resume_blob.count(f"{persist_marker}_SessionStart") == 1, resume_blob

            seed_bytes_before_fork = seed_path.read_bytes()
            fork_sid = str(uuid.uuid4())
            req_idx = srv.snap()
            res_fork = subprocess.run(
                [
                    *cli,
                    "cli",
                    "launch",
                    "--setting-sources",
                    "",
                    "--resume",
                    seed_sid,
                    "--fork-session",
                    "--session-id",
                    fork_sid,
                    "--",
                    "-p",
                    "--output-format",
                    "json",
                    "--",
                    "forked-unhooked-turn",
                ],
                cwd=project,
                env=env,
                stdin=subprocess.DEVNULL,
                capture_output=True,
                text=True,
                timeout=30,
            )
            assert res_fork.returncode == 0, res_fork.stderr
            assert len(read_jsonl(hook_log)) == count_before_resume
            assert seed_path.read_bytes() == seed_bytes_before_fork, "source transcript modified by --fork-session"
            tmap2 = {p.stem: p for p in (config / "projects").glob("*/*.jsonl")}
            assert fork_sid in tmap2, tmap2

            # A fresh SessionStart registration must reach the first interactive request on resume or fork.
            resume_marker = f"RESUME_{secrets.token_hex(6)}"
            context_marker = f"CONTEXT_{secrets.token_hex(6)}"
            fork_marker = f"FORK_{secrets.token_hex(6)}"
            resume_hook = make_hook_script(root / "resume.py", hook_log, "resume", context_prefix=resume_marker)
            interactive_fork = str(uuid.uuid4())
            for sid, target, controls, marker in (
                (seed_sid, seed_sid, ["--on", "SessionStart", str(resume_hook)], f"{resume_marker}_SessionStart"),
                (fork_sid, interactive_fork, ["--session-context", str(BINARY)], fork_marker),
                (fork_sid, fork_sid, ["--session-context", str(BINARY)], context_marker),
            ):
                assert marker not in tmap2[sid].read_text()
                fork = ["--fork-session", "--session-id", target] if target != sid else []
                prompt = f"interactive-resume-{target}"
                req_idx = srv.snap()
                with PtySession(
                    [*cli, "cli", "launch", "--setting-sources", "", "--resume", sid, *fork, *controls],
                    cwd=project, env=dict(env, HARNCTL_SESSION_CONTEXT=fork_marker if fork else context_marker),
                ) as resumed:
                    resumed.send_turn(prompt, srv)
                    assert resumed.close("exit") == 0
                request, = srv.since(req_idx)
                messages = json.dumps(request["messages"])
                assert "seed-persist-turn" in messages and prompt in messages
                assert ("forked-unhooked-turn" in messages) == (sid == fork_sid)
                assert messages.count(marker) == 1, f"expected one {marker} in first request for {target}"
                assert (fork_marker in messages) == (target == interactive_fork)
                assert (context_marker in messages) == (target == fork_sid)
                transcript, = (config / "projects").glob(f"*/{target}.jsonl")
                assert prompt in transcript.read_text()
                assert_config_and_project_untouched()
            added = read_jsonl(hook_log)[count_before_resume:]
            assert [(r["tag"], r["event"], r["sid"]) for r in added] == [("resume", "SessionStart", seed_sid)]

            # 5. Abnormal exit while hook subprocess (with descendant) is actively executing:
            #    SIGTERM and PTY disconnect cleanly terminate both the active hook and its child.
            for mode in ("sigterm", "pty_disconnect"):
                pid_file = root / f"active_{mode}.pids"
                slow_hook = root / f"slow_{mode}.py"
                slow_hook.write_text(
                    f"""#!/usr/bin/env python3
import os, subprocess, sys, time
from pathlib import Path
child = subprocess.Popen([sys.executable, "-c", "import time; time.sleep(20)"])
Path({str(pid_file)!r}).write_text(json.dumps({{"h": os.getpid(), "c": child.pid}}) if False else f"{{os.getpid()}} {{child.pid}}\\n")
time.sleep(20)
""",
                    encoding="utf-8",
                )
                slow_hook.chmod(0o700)
                tracked: list[dict] = []
                proc = None
                master = -1
                try:
                    if mode == "sigterm":
                        proc = subprocess.Popen(
                            [
                                *cli,
                                "cli",
                                "launch",
                                "--setting-sources",
                                "",
                                "--on",
                                "UserPromptSubmit",
                                str(slow_hook),
                                "--",
                                "-p",
                                "--no-session-persistence",
                                "slow-sigterm",
                            ],
                            cwd=project,
                            env=env,
                            stdin=subprocess.DEVNULL,
                            stdout=subprocess.PIPE,
                            stderr=subprocess.PIPE,
                            text=True,
                            start_new_session=True,
                        )
                    else:
                        master, slave = pty.openpty()
                        fcntl.ioctl(slave, termios.TIOCSWINSZ, struct.pack("HHHH", 36, 110, 0, 0))
                        proc = subprocess.Popen(
                            [
                                *cli,
                                "cli",
                                "launch",
                                "--setting-sources",
                                "",
                                "--on",
                                "SessionStart",
                                str(slow_hook),
                            ],
                            cwd=project,
                            env=env,
                            stdin=slave,
                            stdout=slave,
                            stderr=slave,
                            start_new_session=True,
                        )
                        os.close(slave)

                    dl = time.monotonic() + 10.0
                    while time.monotonic() < dl and not pid_file.exists():
                        if master >= 0:
                            drain_ready(master, bytearray())
                        else:
                            time.sleep(0.05)
                    assert pid_file.exists(), f"{mode}: slow hook did not start"
                    h_pid, c_pid = map(int, pid_file.read_text().split())
                    for p in (h_pid, c_pid):
                        if info := ps_info(p, include_identity=True):
                            tracked.append(info)

                    if mode == "sigterm":
                        os.kill(proc.pid, signal.SIGTERM)
                    else:
                        os.close(master)
                        master = -1
                    rc = proc.wait(timeout=EXIT_TIMEOUT_S)
                    assert rc is not None
                    settle = time.monotonic() + 2.0
                    while time.monotonic() < settle and any(not is_gone(p["pid"]) for p in tracked):
                        time.sleep(0.05)
                    survivors = [p for p in tracked if not is_gone(p["pid"])]
                    assert not survivors, f"{mode}: abandoned active hook/child survived: {survivors}"
                finally:
                    if master >= 0:
                        os.close(master)
                    if proc is not None and proc.poll() is None:
                        proc.kill()
                        proc.wait(timeout=5)
                    for p in tracked:
                        reap_verified(p)

            # 6. SIGKILL after --on hook fires (gated on API request) leaves zero leakage in fresh session.
            gate_token = f"GATE_KILL_{secrets.token_hex(4)}"
            srv.gate_prompt = gate_token
            srv.gate_arrived.clear()
            srv.gate_release.clear()
            kill_proc = subprocess.Popen(
                [
                    *cli_notrace,
                    "cli",
                    "launch",
                    "--setting-sources",
                    "",
                    "--on",
                    "UserPromptSubmit",
                    str(on_hook),
                    "--",
                    "-p",
                    "--no-session-persistence",
                    gate_token,
                ],
                cwd=project,
                env=env,
                stdin=subprocess.DEVNULL,
                stdout=subprocess.PIPE,
                stderr=subprocess.PIPE,
                text=True,
                start_new_session=True,
            )
            try:
                assert srv.gate_arrived.wait(timeout=15.0), "gated --on request never arrived"
                os.kill(kill_proc.pid, signal.SIGKILL)
                assert kill_proc.wait(timeout=EXIT_TIMEOUT_S) == -signal.SIGKILL
            finally:
                srv.gate_prompt = None
                srv.gate_release.set()
                if kill_proc.poll() is None:
                    kill_proc.kill()
                    kill_proc.wait(timeout=5)

            assert_config_and_project_untouched()

            # 7. Fresh baseline launch after all hooked runs (normal, persisted, SIGTERM, PTY disconnect, SIGKILL).
            hook_count_pre_fresh = len(read_jsonl(hook_log))
            req_idx = srv.snap()
            res_fresh = subprocess.run(
                [
                    *cli_notrace,
                    "cli",
                    "launch",
                    "--setting-sources",
                    "",
                    "--",
                    "-p",
                    "--output-format",
                    "json",
                    "--no-session-persistence",
                    "fresh-baseline-check",
                ],
                cwd=project,
                env=env,
                stdin=subprocess.DEVNULL,
                capture_output=True,
                text=True,
                timeout=30,
            )
            assert res_fresh.returncode == 0, res_fresh.stderr
            fresh_blob = json.dumps(srv.since(req_idx)[-1]["messages"])
            temporary_markers = (on_marker, settings_marker, persist_marker, resume_marker, context_marker, fork_marker)
            for leaked in (*temporary_markers, user_marker, proj_marker):
                assert leaked not in fresh_blob, f"leaked marker {leaked} in fresh session"
            assert len(read_jsonl(hook_log)) == hook_count_pre_fresh
            assert_config_and_project_untouched()

            # 7b. Interactive --on with preexisting user+project settings active (normal exit, PTY disconnect, gated SIGKILL, fresh baseline).
            hook_count_pre_coexist = len(read_jsonl(hook_log))
            with PtySession(
                [*cli, "cli", "launch", "--on", "UserPromptSubmit", str(on_hook), "--", "--permission-mode", "acceptEdits"],
                cwd=project,
                env=env,
            ) as coexist_sess:
                coexist_reqs = coexist_sess.send_turn("interactive-coexist-on", srv)
                assert len(coexist_reqs) == 1, len(coexist_reqs)
                coexist_blob = json.dumps(coexist_reqs[0]["messages"])
                assert coexist_blob.count(f"{user_marker}_UserPromptSubmit") == 1, coexist_blob
                assert coexist_blob.count(f"{proj_marker}_UserPromptSubmit") == 1, coexist_blob
                assert coexist_blob.count(f"{on_marker}_UserPromptSubmit") == 1, coexist_blob
                assert coexist_sess.close("exit") == 0
            added_coexist = [r["tag"] for r in read_jsonl(hook_log)[hook_count_pre_coexist:]]
            assert sorted(added_coexist) == ["on", "project", "user"], added_coexist
            assert_config_and_project_untouched()

            with PtySession(
                [*cli_notrace, "cli", "launch", "--on", "UserPromptSubmit", str(on_hook), "--", "--permission-mode", "acceptEdits"],
                cwd=project,
                env=env,
            ) as disc_sess:
                disc_reqs = disc_sess.send_turn("interactive-coexist-disconnect", srv)
                assert len(disc_reqs) == 1, len(disc_reqs)
                assert disc_sess.close("disconnect") in (0, 129, -signal.SIGHUP)
            assert_config_and_project_untouched()

            gate_coexist = f"GATE_COEXIST_{secrets.token_hex(4)}"
            srv.gate_prompt = gate_coexist
            srv.gate_arrived.clear()
            srv.gate_release.clear()
            tracked_coexist: list[dict] = []
            try:
                with PtySession(
                    [*cli_notrace, "cli", "launch", "--on", "UserPromptSubmit", str(on_hook), "--", "--permission-mode", "acceptEdits"],
                    cwd=project,
                    env=env,
                ) as kill_sess:
                    assert kill_sess.proc is not None
                    os.write(kill_sess.master, gate_coexist.encode("utf-8"))
                    time.sleep(0.15)
                    os.write(kill_sess.master, b"\r")
                    assert srv.gate_arrived.wait(timeout=15.0), "gated interactive --on request never arrived"
                    for p in [
                        ps_info(kill_sess.proc.pid, include_identity=True),
                        *descendants_of(kill_sess.proc.pid, include_identity=True),
                    ]:
                        if p is not None:
                            tracked_coexist.append(p)
                    os.kill(kill_sess.proc.pid, signal.SIGKILL)
                    assert kill_sess.proc.wait(timeout=EXIT_TIMEOUT_S) == -signal.SIGKILL
                    settle = time.monotonic() + 2.0
                    while time.monotonic() < settle and any(not is_gone(p["pid"]) for p in tracked_coexist):
                        time.sleep(0.05)
                    survivors = [
                        p for p in tracked_coexist
                        if not is_gone(p["pid"])
                        and not (os.path.basename(p["comm"]) == "caffeinate" and p.get("args") == "caffeinate -i -t 300")
                    ]
                    assert not survivors, f"interactive --on SIGKILL left survivors: {survivors}"
            finally:
                srv.gate_prompt = None
                srv.gate_release.set()
                for p in tracked_coexist:
                    reap_verified(p)
            assert_config_and_project_untouched()

            hook_count_pre_fresh_i = len(read_jsonl(hook_log))
            with PtySession(
                [*cli_notrace, "cli", "launch", "--", "--permission-mode", "acceptEdits"],
                cwd=project,
                env=dict(env, HARNCTL_SESSION_CONTEXT=context_marker),
            ) as fresh_sess:
                fresh_reqs = fresh_sess.send_turn("interactive-fresh-default-sources", srv)
                assert len(fresh_reqs) == 1, len(fresh_reqs)
                fresh_i_blob = json.dumps(fresh_reqs[0]["messages"])
                assert fresh_i_blob.count(f"{user_marker}_UserPromptSubmit") == 1, fresh_i_blob
                assert fresh_i_blob.count(f"{proj_marker}_UserPromptSubmit") == 1, fresh_i_blob
                for leaked in temporary_markers:
                    assert leaked not in fresh_i_blob, f"leaked marker {leaked} in fresh interactive session"
                assert fresh_sess.close("exit") == 0
            added_fresh = [r["tag"] for r in read_jsonl(hook_log)[hook_count_pre_fresh_i:]]
            assert sorted(added_fresh) == ["project", "user"], added_fresh
            assert_config_and_project_untouched()

            # 8. Negative pre-launch rejections fail closed without spawning Claude or touching files.
            req_before_bad = srv.snap()
            for bad in (
                ["--on", "SessionStart", str(root / "missing-hook")],
                ["--on", "Bad-Event", str(on_hook)],
                ["--on", "SessionStart", str(on_hook), "--settings", str(override_settings)],
                ["--on", "SessionStart", str(on_hook), "--", "--settings={}"],
            ):
                res_bad = subprocess.run(
                    [*cli_notrace, "cli", "launch", *bad],
                    cwd=project,
                    env=env,
                    stdin=subprocess.DEVNULL,
                    capture_output=True,
                    text=True,
                    timeout=10,
                )
                assert res_bad.returncode != 0 and not res_bad.stdout, bad
            assert srv.snap() == req_before_bad
            assert_config_and_project_untouched()
            assert not srv.other_reqs, f"unexpected endpoints hit: {srv.other_reqs}"

            # 9. Trace receipts cover every member in MEMBERS and recorded --on hooks.
            receipts = [
                rec
                for rec in read_jsonl(trace_file)
                if rec.get("harness") == "claude"
                and rec.get("namespace") == "cli"
                and rec.get("binding") == "launch"
                and rec.get("outcome") == "handoff_requested"
            ]
            assert receipts, "missing launch receipts"
            seen_controls = {c for r in receipts for c in r.get("controls", [])}
            missing = (set(MEMBERS) - {"launch"}) - seen_controls
            assert not missing, f"missing controls in receipts: {sorted(missing)}"
            seen_hooks = {h for r in receipts for h in r.get("hooks", [])}
            assert {"SessionStart", "UserPromptSubmit", "PreToolUse", "PostToolUse", "Stop", "SessionEnd"}.issubset(
                seen_hooks
            ), seen_hooks
    finally:
        signal.alarm(0)


if __name__ == "__main__":
    main()
