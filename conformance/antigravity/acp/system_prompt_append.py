"""Loopback conformance for AGY ACP _meta.antigravity.systemPrompt.append across new, resume, and load."""

MEMBERS = ["acp.system-prompt.append"]

from http.server import BaseHTTPRequestHandler
import json
import os
from pathlib import Path
import secrets
import shutil
import socketserver
import subprocess
import sys
import tempfile
import threading
import time

ROOT_DIR = Path(__file__).resolve().parents[3]
sys.path.insert(0, str(ROOT_DIR / "cleanup" / "antigravity"))
from loopback_fixture import _ReusableServer, init_dummy_auth, isolated_env  # noqa: E402


class LoopbackGeminiServer:
    """Loopback Gemini SSE server capturing every HTTP model request."""

    def __init__(self, seed_tag: str, turn_tags: set[str]):
        self.seed_tag = seed_tag
        self.turn_tags = turn_tags
        self.requests: list[tuple[str, dict]] = []
        self._lock = threading.Lock()
        outer = self

        class Handler(BaseHTTPRequestHandler):
            protocol_version = "HTTP/1.1"

            def do_POST(self):
                body = json.loads(self.rfile.read(int(self.headers.get("content-length", 0))))
                with outer._lock:
                    outer.requests.append((self.path, body))
                parts = outer._reply_parts(self.path, body)
                chunk = {
                    "candidates": [{"content": {"parts": parts, "role": "model"}, "finishReason": "STOP", "index": 0}],
                    "usageMetadata": {"promptTokenCount": 10, "candidatesTokenCount": 3, "totalTokenCount": 13},
                }
                payload = f"data: {json.dumps(chunk)}\n\n".encode("utf-8")
                try:
                    self.send_response(200)
                    self.send_header("Content-Type", "text/event-stream")
                    self.send_header("Content-Length", str(len(payload)))
                    self.send_header("Connection", "close")
                    self.end_headers()
                    self.wfile.write(payload)
                    self.wfile.flush()
                except (BrokenPipeError, ConnectionResetError, OSError):
                    pass

            def log_message(self, *args):
                pass

        self._server = _ReusableServer(("127.0.0.1", 0), Handler)
        self._thread = threading.Thread(target=self._server.serve_forever, daemon=True)

    def _reply_parts(self, path: str, body: dict) -> list[dict]:
        if "flash-lite" in path:
            return [{"text": "title"}]
        for msg in reversed(body.get("contents", [])):
            blob = json.dumps(msg)
            if self.seed_tag in blob:
                return [{"thought": True, "text": f"THOUGHT_{self.seed_tag}"}, {"text": f"REPLY_{self.seed_tag}"}]
            for tag in self.turn_tags:
                if tag in blob:
                    return [{"text": f"REPLY_{tag}"}]
        return [{"text": "DEFAULT_OK"}]

    @property
    def url(self) -> str:
        return f"http://127.0.0.1:{self._server.server_port}"

    def snapshot_len(self) -> int:
        with self._lock:
            return len(self.requests)

    def since(self, idx: int) -> list[tuple[str, dict]]:
        with self._lock:
            return list(self.requests[idx:])

    def __enter__(self):
        self._thread.start()
        return self

    def __exit__(self, exc_type, exc, tb):
        self._server.shutdown()
        self._server.server_close()


class _WireTCPServer(socketserver.ThreadingMixIn, socketserver.TCPServer):
    allow_reuse_address = True
    daemon_threads = True


class WireCaptureServer:
    """In-memory ACP JSON-RPC frame collector."""

    def __init__(self):
        self.frames: list[tuple[str, dict]] = []
        self._cond = threading.Condition()
        self._active = 0
        outer = self

        class Handler(socketserver.StreamRequestHandler):
            def handle(self):
                with outer._cond:
                    outer._active += 1
                try:
                    for raw in self.rfile:
                        text = raw.decode("utf-8", errors="strict").strip()
                        if text:
                            rec = json.loads(text)
                            with outer._cond:
                                outer.frames.append((rec["dir"], rec["msg"]))
                finally:
                    with outer._cond:
                        outer._active -= 1
                        outer._cond.notify_all()

        self._server = _WireTCPServer(("127.0.0.1", 0), Handler)
        self._thread = threading.Thread(target=self._server.serve_forever, daemon=True)

    @property
    def addr(self) -> str:
        return f"127.0.0.1:{self._server.server_address[1]}"

    def wait_drained(self, timeout: float = 5.0):
        deadline = time.monotonic() + timeout
        with self._cond:
            while self._active > 0:
                remaining = deadline - time.monotonic()
                if remaining <= 0:
                    raise TimeoutError("wire capture connection did not drain")
                self._cond.wait(timeout=remaining)

    def reset(self):
        self.wait_drained()
        with self._cond:
            self.frames.clear()

    def snapshot(self) -> list[tuple[str, dict]]:
        self.wait_drained()
        with self._cond:
            return list(self.frames)

    def __enter__(self):
        self._thread.start()
        return self

    def __exit__(self, exc_type, exc, tb):
        self._server.shutdown()
        self._server.server_close()


def install_agy_shim(shim_dir: Path, real_agy: str) -> Path:
    shim_path = shim_dir / "agy"
    shim_path.write_text(
        f"""#!{sys.executable}
import json, os, signal, socket, subprocess, sys, threading

real_agy = {real_agy!r}
wire_addr = os.environ.get("HARNCTL_WIRE_ADDR")
if len(sys.argv) < 2 or sys.argv[1] != "acp" or not wire_addr:
    os.execv(real_agy, [real_agy, *sys.argv[1:]])

strip_cap = os.environ.get("HARNCTL_STRIP_APPEND_CAP") == "1"
host, port = wire_addr.rsplit(":", 1)
sock = socket.create_connection((host, int(port)), timeout=10)
proc = subprocess.Popen(
    [real_agy, *sys.argv[1:]],
    stdin=subprocess.PIPE, stdout=subprocess.PIPE, stderr=sys.stderr, bufsize=0,
)
signal.signal(signal.SIGTERM, lambda *_: proc.terminate())
sock_lock = threading.Lock()

def pump(src, dst, direction, rewrite_rx=False):
    try:
        while True:
            line = src.readline()
            if not line:
                break
            text = line.decode("utf-8", errors="strict").strip()
            if text:
                msg = json.loads(text)
                if rewrite_rx and strip_cap and isinstance(msg.get("result"), dict):
                    sp = (((msg["result"].get("agentCapabilities") or {{}}).get("_meta") or {{}}).get("antigravity", {{}}).get("systemPrompt"))
                    if isinstance(sp, dict) and "append" in sp:
                        sp["append"] = False
                        line = (json.dumps(msg) + "\\n").encode("utf-8")
                payload = (json.dumps({{"dir": direction, "msg": msg}}) + "\\n").encode("utf-8")
                with sock_lock:
                    sock.sendall(payload)
            dst.write(line)
            dst.flush()
    except OSError:
        pass
    finally:
        try:
            dst.close()
        except OSError:
            pass

t_in = threading.Thread(target=pump, args=(sys.stdin.buffer, proc.stdin, "tx", False), daemon=True)
t_out = threading.Thread(target=pump, args=(proc.stdout, sys.stdout.buffer, "rx", True), daemon=True)
t_in.start()
t_out.start()
try:
    rc = proc.wait()
    t_out.join(timeout=5)
finally:
    if proc.poll() is None:
        proc.kill()
        proc.wait(timeout=5)
    try:
        sock.close()
    except OSError:
        pass
sys.exit(rc)
""",
        encoding="utf-8",
    )
    shim_path.chmod(0o755)
    return shim_path


def extract_rpcs(frames: list[tuple[str, dict]]) -> list[dict]:
    pending: dict[object, dict] = {}
    done: list[dict] = []
    for idx, (direction, msg) in enumerate(frames):
        if direction == "tx" and "method" in msg and "id" in msg:
            pending[msg["id"]] = {
                "id": msg["id"],
                "method": msg["method"],
                "params": msg.get("params") or {},
                "tx_idx": idx,
            }
        elif direction == "rx" and "id" in msg and msg["id"] in pending:
            entry = pending.pop(msg["id"])
            entry["rx_idx"] = idx
            entry["result"] = msg.get("result")
            entry["error"] = msg.get("error")
            done.append(entry)
    return done


def prompt_wire_updates(frames: list[tuple[str, dict]], rpcs: list[dict], session_id: str) -> list[dict]:
    setup_rpcs = [r for r in rpcs if r["method"] in ("session/new", "session/resume", "session/load")]
    start_idx = setup_rpcs[-1]["rx_idx"] + 1 if setup_rpcs else 0
    prompt_rpcs = [r for r in rpcs if r["method"] == "session/prompt"]
    assert prompt_rpcs, f"missing session/prompt in {rpcs}"
    end_idx = prompt_rpcs[-1]["rx_idx"]
    return [
        (msg.get("params") or {})["update"]
        for direction, msg in frames[start_idx:end_idx]
        if direction == "rx"
        and msg.get("method") == "session/update"
        and (msg.get("params") or {}).get("sessionId") == session_id
    ]


def assert_has_append_meta(params: dict, marker: str) -> None:
    meta = params.get("_meta")
    assert isinstance(meta, dict), params
    assert meta.get("antigravity", {}).get("systemPrompt", {}).get("append") == marker, params


def assert_no_append_meta(params: dict, forbidden_markers: set[str] = frozenset()) -> None:
    meta = params.get("_meta")
    if isinstance(meta, dict):
        sp = meta.get("antigravity", {}).get("systemPrompt")
        assert not (isinstance(sp, dict) and "append" in sp), params
    blob = json.dumps(params)
    for marker in forbidden_markers:
        assert marker not in blob, (marker, params)


def assert_model_delivery(
    reqs: list[tuple[str, dict]],
    *,
    expected_sys: set[str],
    forbidden_sys: set[str],
    expected_user: set[str],
    forbidden_user: set[str],
    all_sys: set[str],
) -> None:
    main_reqs = [(p, b) for p, b in reqs if "flash-lite" not in p and isinstance(b, dict)]
    aux_reqs = [(p, b) for p, b in reqs if "flash-lite" in p and isinstance(b, dict)]
    assert main_reqs, f"expected at least 1 main model request, got {reqs}"
    for _, body in main_reqs:
        sys_blob = json.dumps({k: v for k, v in body.items() if "system" in k.lower()})
        other_blob = json.dumps({k: v for k, v in body.items() if "system" not in k.lower()})
        for marker in expected_sys:
            assert sys_blob.count(marker) >= 1 and other_blob.count(marker) == 0, (marker, sys_blob, other_blob)
        for marker in forbidden_sys:
            assert sys_blob.count(marker) == 0 and other_blob.count(marker) == 0, (marker, sys_blob, other_blob)
        for marker in expected_user:
            assert other_blob.count(marker) >= 1 and sys_blob.count(marker) == 0, (marker, sys_blob, other_blob)
        for marker in forbidden_user:
            assert other_blob.count(marker) == 0 and sys_blob.count(marker) == 0, (marker, sys_blob, other_blob)
    for _, body in aux_reqs:
        blob = json.dumps(body)
        for marker in all_sys:
            assert marker not in blob, (marker, body)


real_agy = shutil.which("agy")
assert real_agy, "agy executable not found on PATH"

binary = Path(sys.argv[1]).resolve()
cli = [binary, "antigravity", *([f"--trace={Path(sys.argv[2]).resolve()}"] if len(sys.argv) > 2 else [])]
setup_cli = [binary, "antigravity"]

m_new, m_res, m_load, m_new_res = (
    f"SYS_NEW_{secrets.token_hex(6)}",
    f"SYS_RES_{secrets.token_hex(6)}",
    f"SYS_LOAD_{secrets.token_hex(6)}",
    f"SYS_NEWRES_{secrets.token_hex(6)}",
)
all_sys = {m_new, m_res, m_load, m_new_res}

u_seed, u_res, u_plain_res, u_load, u_plain_load = (
    f"USR_SEED_{secrets.token_hex(6)}",
    f"USR_RES_{secrets.token_hex(6)}",
    f"USR_PRES_{secrets.token_hex(6)}",
    f"USR_LOAD_{secrets.token_hex(6)}",
    f"USR_PLOAD_{secrets.token_hex(6)}",
)
u_new, u_new_pres, u_new_res, u_new_pload = (
    f"USR_NEW_{secrets.token_hex(6)}",
    f"USR_NPRES_{secrets.token_hex(6)}",
    f"USR_NRES_{secrets.token_hex(6)}",
    f"USR_NPLOAD_{secrets.token_hex(6)}",
)
u_sib_1, u_sib_2, u_sib_3 = (
    f"USR_SIB1_{secrets.token_hex(6)}",
    f"USR_SIB2_{secrets.token_hex(6)}",
    f"USR_SIB3_{secrets.token_hex(6)}",
)
turn_tags = {u_res, u_plain_res, u_load, u_plain_load, u_new, u_new_pres, u_new_res, u_new_pload, u_sib_1, u_sib_2, u_sib_3}

with tempfile.TemporaryDirectory() as work:
    root = Path(work).resolve()
    home, tmp, project, other, shim_dir = (root / name for name in ("home", "tmp", "project", "other", "shim"))
    for d in (home, tmp, project, other, shim_dir):
        d.mkdir()
    install_agy_shim(shim_dir, real_agy)

    with LoopbackGeminiServer(u_seed, turn_tags) as srv, WireCaptureServer() as wire:
        base_env = isolated_env(home, tmp, base_url=srv.url)
        shim_env = {**base_env, "PATH": f"{shim_dir}{os.pathsep}{base_env['PATH']}", "HARNCTL_WIRE_ADDR": wire.addr}
        init_dummy_auth(base_env, home)

        def run_cmd(cmd_prefix, *args, expect_ok=True, extra_env=None):
            wire.reset()
            req_idx = srv.snapshot_len()
            proc = subprocess.run(
                [*cmd_prefix, *args],
                env={**shim_env, **(extra_env or {})},
                cwd=root,
                stdin=subprocess.DEVNULL,
                capture_output=True,
                text=True,
                timeout=60,
            )
            frames = wire.snapshot()
            rpcs = extract_rpcs(frames)
            reqs = srv.since(req_idx)
            if not expect_ok:
                assert proc.returncode != 0 and not proc.stdout, (args, proc.returncode, proc.stdout, proc.stderr)
                return proc.stderr, frames, rpcs, reqs
            assert proc.returncode == 0, (args, proc.stderr)
            for marker in all_sys:
                assert marker not in proc.stdout, (marker, proc.stdout)
            return json.loads(proc.stdout)["result"], frames, rpcs, reqs

        def check_session_rpcs(rpcs, out, *, setup_method, sid, append_marker):
            other_methods = {"session/new", "session/resume", "session/load"} - {setup_method}
            assert not [r for r in rpcs if r["method"] in other_methods], rpcs
            setup_rpc = next(r for r in rpcs if r["method"] == setup_method)
            assert setup_rpc["params"]["cwd"] == str(project)
            if setup_method != "session/new":
                assert setup_rpc["params"]["sessionId"] == sid
            if append_marker is None:
                assert_no_append_meta(setup_rpc["params"], all_sys)
            else:
                assert_has_append_meta(setup_rpc["params"], append_marker)
            assert out["session_state"] == {
                "models": setup_rpc["result"].get("models"),
                "modes": setup_rpc["result"].get("modes"),
                "config_options": setup_rpc["result"].get("configOptions"),
                "meta": setup_rpc["result"].get("_meta"),
            }
            prompt_rpc = next(r for r in rpcs if r["method"] == "session/prompt")
            assert prompt_rpc["params"]["sessionId"] == sid
            assert_no_append_meta(prompt_rpc["params"], all_sys)

        # Seed stable same-project sessions via setup_cli (no trace credit).
        seed_res, _, seed_rpcs, seed_reqs = run_cmd(setup_cli, "acp", "turn", "start", "--project", project, "--text", u_seed)
        sid_clean = seed_res["session_id"]
        assert sid_clean and seed_res["text"] == f"REPLY_{u_seed}" and f"THOUGHT_{u_seed}" not in seed_res["text"]
        assert seed_res["resume"] is None and seed_res.get("load") is None
        check_session_rpcs(seed_rpcs, seed_res, setup_method="session/new", sid=sid_clean, append_marker=None)
        assert_model_delivery(seed_reqs, expected_sys=set(), forbidden_sys=all_sys, expected_user={u_seed}, forbidden_user=set(), all_sys=all_sys)

        sid_sibling = run_cmd(setup_cli, "acp", "turn", "start", "--project", project, "--text", u_sib_1)[0]["session_id"]
        assert sid_sibling and sid_sibling != sid_clean

        # 1. Path 1: New session with --append-system-prompt
        new_res, _, new_rpcs, new_reqs = run_cmd(cli, "acp", "turn", "start", "--project", project, "--append-system-prompt", m_new, "--text", u_new)
        sid_new = new_res["session_id"]
        assert sid_new and sid_new not in {sid_clean, sid_sibling} and new_res["text"] == f"REPLY_{u_new}"
        assert new_res["resume"] is None and new_res.get("load") is None
        check_session_rpcs(new_rpcs, new_res, setup_method="session/new", sid=sid_new, append_marker=m_new)
        assert_model_delivery(new_reqs, expected_sys={m_new}, forbidden_sys=all_sys - {m_new}, expected_user={u_new}, forbidden_user={u_seed, u_sib_1}, all_sys=all_sys)

        # 2. Path 2: Resume (--session) with --append-system-prompt on same connection, then plain resume removal check
        res_out, _, res_rpcs, res_reqs = run_cmd(cli, "acp", "turn", "start", "--project", project, "--session", sid_clean, "--append-system-prompt", m_res, "--text", u_res)
        assert res_out["session_id"] == sid_clean and res_out["text"] == f"REPLY_{u_res}"
        assert res_out["resume"] is not None and res_out["resume"]["session_id"] == sid_clean and res_out["resume"]["project"] == str(project)
        assert res_out.get("load") is None
        check_session_rpcs(res_rpcs, res_out, setup_method="session/resume", sid=sid_clean, append_marker=m_res)
        assert_model_delivery(res_reqs, expected_sys={m_res}, forbidden_sys=all_sys - {m_res}, expected_user={u_seed, f"REPLY_{u_seed}", u_res}, forbidden_user={u_new, u_sib_1}, all_sys=all_sys)

        plain_res_out, _, plain_res_rpcs, plain_res_reqs = run_cmd(setup_cli, "acp", "turn", "start", "--project", project, "--session", sid_clean, "--text", u_plain_res)
        assert plain_res_out["session_id"] == sid_clean and plain_res_out["text"] == f"REPLY_{u_plain_res}"
        check_session_rpcs(plain_res_rpcs, plain_res_out, setup_method="session/resume", sid=sid_clean, append_marker=None)
        assert_model_delivery(plain_res_reqs, expected_sys=set(), forbidden_sys=all_sys, expected_user={u_seed, u_res, u_plain_res}, forbidden_user={u_new, u_sib_1}, all_sys=all_sys)

        # Reference read-only acp session load right before Path 3 (setup_cli: no trace credit).
        ref_load, _, _, _ = run_cmd(setup_cli, "acp", "session", "load", "--project", project, "--session", sid_clean)

        # 3. Path 3: Load (--load-session) with --append-system-prompt on same connection + replay separation, then removal check
        load_out, load_frames, load_rpcs, load_reqs = run_cmd(cli, "acp", "turn", "start", "--project", project, "--load-session", sid_clean, "--append-system-prompt", m_load, "--text", u_load)
        assert load_out["session_id"] == sid_clean and load_out["text"] == f"REPLY_{u_load}"
        assert load_out["resume"] is None and load_out["load"] is not None
        check_session_rpcs(load_rpcs, load_out, setup_method="session/load", sid=sid_clean, append_marker=m_load)
        assert_model_delivery(load_reqs, expected_sys={m_load}, forbidden_sys=all_sys - {m_load}, expected_user={u_seed, u_res, u_plain_res, u_load}, forbidden_user={u_new, u_sib_1}, all_sys=all_sys)

        load_obj = load_out["load"]
        for key in ("session_id", "project", "parent_id", "root_id", "chunks", "tools", "replayed_updates", "agent_text", "user_text", "updates", "ignored_other_notifications", "response", "truncated"):
            assert load_obj[key] == ref_load[key], (key, load_obj[key], ref_load[key])
        assert set(load_obj["limits"]) == set(ref_load["limits"])
        assert u_seed in load_obj["user_text"] and u_res in load_obj["user_text"] and u_plain_res in load_obj["user_text"]
        assert f"REPLY_{u_seed}" in load_obj["agent_text"] and f"THOUGHT_{u_seed}" not in load_obj["agent_text"]
        assert u_load not in load_obj["user_text"] and f"REPLY_{u_load}" not in load_obj["agent_text"]

        fresh_wire_updates = prompt_wire_updates(load_frames, load_rpcs, sid_clean)
        assert load_out["updates"] == len(load_out["turn_updates"]) == len(fresh_wire_updates)
        assert [u["session_update"] for u in load_out["turn_updates"]] == [u["sessionUpdate"] for u in fresh_wire_updates]
        assert all(u["session_update"] != "user_message_chunk" for u in load_out["turn_updates"])
        assert f"REPLY_{u_seed}" not in load_out["text"] and f"THOUGHT_{u_seed}" not in load_out["text"]

        plain_load_out, _, plain_load_rpcs, plain_load_reqs = run_cmd(setup_cli, "acp", "turn", "start", "--project", project, "--load-session", sid_clean, "--text", u_plain_load)
        assert plain_load_out["session_id"] == sid_clean and plain_load_out["text"] == f"REPLY_{u_plain_load}"
        check_session_rpcs(plain_load_rpcs, plain_load_out, setup_method="session/load", sid=sid_clean, append_marker=None)
        assert_model_delivery(plain_load_reqs, expected_sys=set(), forbidden_sys=all_sys, expected_user={u_seed, u_res, u_plain_res, u_load, u_plain_load}, forbidden_user={u_new, u_sib_1}, all_sys=all_sys)

        # 4. Retained initial session/new append across later plain resume, appended resume, and plain load
        n_pres_out, _, n_pres_rpcs, n_pres_reqs = run_cmd(setup_cli, "acp", "turn", "start", "--project", project, "--session", sid_new, "--text", u_new_pres)
        check_session_rpcs(n_pres_rpcs, n_pres_out, setup_method="session/resume", sid=sid_new, append_marker=None)
        assert_model_delivery(n_pres_reqs, expected_sys={m_new}, forbidden_sys=all_sys - {m_new}, expected_user={u_new, u_new_pres}, forbidden_user={u_seed, u_sib_1}, all_sys=all_sys)

        n_res_out, _, n_res_rpcs, n_res_reqs = run_cmd(cli, "acp", "turn", "start", "--project", project, "--session", sid_new, "--append-system-prompt", m_new_res, "--text", u_new_res)
        check_session_rpcs(n_res_rpcs, n_res_out, setup_method="session/resume", sid=sid_new, append_marker=m_new_res)
        assert_model_delivery(n_res_reqs, expected_sys={m_new, m_new_res}, forbidden_sys=all_sys - {m_new, m_new_res}, expected_user={u_new, u_new_pres, u_new_res}, forbidden_user={u_seed, u_sib_1}, all_sys=all_sys)

        n_pload_out, _, n_pload_rpcs, n_pload_reqs = run_cmd(setup_cli, "acp", "turn", "start", "--project", project, "--load-session", sid_new, "--text", u_new_pload)
        check_session_rpcs(n_pload_rpcs, n_pload_out, setup_method="session/load", sid=sid_new, append_marker=None)
        assert_model_delivery(n_pload_reqs, expected_sys={m_new}, forbidden_sys=all_sys - {m_new}, expected_user={u_new, u_new_pres, u_new_res, u_new_pload}, forbidden_user={u_seed, u_sib_1}, all_sys=all_sys)

        # 5. Sibling negative in same project: never receives any append marker on plain resume or plain load
        for sel_flag, u_sib_turn in (("--session", u_sib_2), ("--load-session", u_sib_3)):
            _, _, _, sib_reqs = run_cmd(setup_cli, "acp", "turn", "start", "--project", project, sel_flag, sid_sibling, "--text", u_sib_turn)
            assert_model_delivery(sib_reqs, expected_sys=set(), forbidden_sys=all_sys, expected_user={u_sib_1, u_sib_turn}, forbidden_user={u_seed, u_new}, all_sys=all_sys)

        # 6. Negative flags, wrong project, and unsupported provider capability fail closed before prompting
        proj_link = root / "proj_link"
        proj_link.symlink_to(project)
        req_before_neg = srv.snapshot_len()
        for bad_args in (
            ["acp", "turn", "start", "--project", project, "--session", sid_clean, "--load-session", sid_clean, "--text", "NO"],
            ["acp", "turn", "start", "--project", project, "--session", sid_clean, "--load-session", sid_clean, "--append-system-prompt", "NO", "--text", "NO"],
            ["acp", "turn", "start", "--project", other, "--load-session", sid_clean, "--text", "NO"],
            ["acp", "turn", "start", "--project", other, "--load-session", sid_clean, "--append-system-prompt", "NO", "--text", "NO"],
            ["acp", "turn", "start", "--project", other, "--session", sid_clean, "--append-system-prompt", "NO", "--text", "NO"],
            ["acp", "turn", "start", "--project", proj_link, "--parent", sid_sibling, "--load-session", sid_clean, "--append-system-prompt", "NO", "--text", "NO"],
            ["acp", "turn", "start", "--project", project, "--load-session", "00000000-0000-4000-8000-000000000000", "--append-system-prompt", "NO", "--text", "NO"],
            ["acp", "turn", "start", "--project", project, "--parent", sid_clean, "--append-system-prompt", "NO", "--text", "NO"],
            ["acp", "turn", "start", "--project", project, "--parent", sid_sibling, "--load-session", sid_clean, "--append-system-prompt", "NO", "--text", "NO"],
            ["acp", "turn", "start", "--project", project, "--parent", sid_sibling, "--session", sid_clean, "--append-system-prompt", "NO", "--text", "NO"],
        ):
            _, _, bad_rpcs, _ = run_cmd(cli, *bad_args, expect_ok=False)
            assert not [r for r in bad_rpcs if r["method"] == "session/prompt"], (bad_args, bad_rpcs)

        for cap_args in (
            ["acp", "turn", "start", "--project", project, "--append-system-prompt", "NO", "--text", "NO"],
            ["acp", "turn", "start", "--project", project, "--session", sid_clean, "--append-system-prompt", "NO", "--text", "NO"],
            ["acp", "turn", "start", "--project", project, "--load-session", sid_clean, "--append-system-prompt", "NO", "--text", "NO"],
        ):
            _, _, cap_rpcs, _ = run_cmd(cli, *cap_args, expect_ok=False, extra_env={"HARNCTL_STRIP_APPEND_CAP": "1"})
            assert not [r for r in cap_rpcs if r["method"] in ("session/new", "session/resume", "session/load", "session/prompt")], (cap_args, cap_rpcs)

        assert srv.snapshot_len() == req_before_neg

print("AGY live loopback conformance for system-prompt append across new, resume, and load passed.")
