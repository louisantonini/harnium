"""Cleanup check for stream-json usage: fresh/repeat writes, sibling isolation, and signal child cleanup."""

MEMBERS = ["usage"]

import fcntl
import json
import os
from pathlib import Path
import pty
import re
import select
import signal
import socketserver
import ssl
import struct
import subprocess
import sys
import tempfile
import termios
import threading
import time

sys.dont_write_bytecode = True
sys.path.insert(0, str(Path(__file__).resolve().parents[1]))

from filesystem_fixture import snapshot
from native_write_fixture import install_deadline, run_bounded

BINARY = Path(sys.argv[1]).resolve(strict=True)
TRACE_FILE = Path(sys.argv[2]).resolve() if len(sys.argv) > 2 else None
SANDBOX_PROFILE = (
    '(version 1)(allow default)(deny network-outbound)'
    '(allow network-outbound (remote tcp "localhost:*"))'
)
BACKUP_RE = re.compile(r"^cfg/backups/\.claude\.json\.backup\.\d+$")
TELEMETRY_RE = re.compile(r"^cfg/telemetry/1p_failed_events\.[0-9a-f-]+\.[0-9a-f-]+\.json$")


def _ps_field(pid: int, field: str) -> str:
    res = subprocess.run(
        ["ps", "-p", str(pid), "-o", f"{field}="],
        env=dict(os.environ, TZ="UTC", LC_ALL="C"),
        capture_output=True,
        text=True,
        timeout=5,
    )
    return res.stdout.strip() if res.returncode == 0 else ""


def ps_info(pid: int, *, include_identity: bool = False) -> dict | None:
    res = subprocess.run(
        ["ps", "-p", str(pid), "-o", "pid=,ppid=,pgid=,stat=,comm="],
        env=dict(os.environ, TZ="UTC", LC_ALL="C"),
        capture_output=True,
        text=True,
        timeout=5,
    )
    out = res.stdout.strip()
    if res.returncode != 0 or not out:
        return None
    parts = out.split(None, 4)
    if len(parts) < 5:
        return None
    info = {
        "pid": int(parts[0]),
        "ppid": int(parts[1]),
        "pgid": int(parts[2]),
        "stat": parts[3],
        "comm": parts[4].strip(),
    }
    if include_identity:
        info["lstart"] = _ps_field(pid, "lstart")
        info["args"] = _ps_field(pid, "args")
    return info


def process_table() -> list[dict]:
    res = subprocess.run(
        ["ps", "-axo", "pid=,ppid=,pgid=,stat=,comm="],
        capture_output=True,
        text=True,
        timeout=5,
    )
    if res.returncode != 0:
        return []
    rows = []
    for line in res.stdout.splitlines():
        parts = line.split(None, 4)
        if len(parts) < 5:
            continue
        try:
            rows.append(
                {
                    "pid": int(parts[0]),
                    "ppid": int(parts[1]),
                    "pgid": int(parts[2]),
                    "stat": parts[3],
                    "comm": parts[4].strip(),
                }
            )
        except ValueError:
            continue
    return rows


def descendants_of(root_pid: int, *, include_identity: bool = False) -> list[dict]:
    by_ppid: dict[int, list[dict]] = {}
    for row in process_table():
        by_ppid.setdefault(row["ppid"], []).append(row)
    found = []
    queue = list(by_ppid.get(root_pid, []))
    seen = {root_pid}
    while queue:
        cur = queue.pop(0)
        if cur["pid"] in seen:
            continue
        seen.add(cur["pid"])
        if include_identity:
            enriched = ps_info(cur["pid"], include_identity=True)
            if enriched is not None:
                cur = enriched
        found.append(cur)
        queue.extend(by_ppid.get(cur["pid"], []))
    return found


def is_gone(pid: int) -> bool:
    try:
        os.kill(pid, 0)
        alive = True
    except ProcessLookupError:
        alive = False
    except PermissionError:
        alive = True
    if alive:
        return False
    return ps_info(pid) is None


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


class FakeAnthropicTlsProxy:
    def __init__(self, cert_path: Path, key_path: Path):
        self.requests: list[tuple[str, str]] = []
        self.unexpected_connects: list[str] = []
        self.gate_usage = False
        self.usage_arrived = threading.Event()
        self.usage_release = threading.Event()
        self.usage_release.set()
        self.ctx = ssl.SSLContext(ssl.PROTOCOL_TLS_SERVER)
        self.ctx.load_cert_chain(str(cert_path), str(key_path))
        owner = self

        class Handler(socketserver.StreamRequestHandler):
            def handle(self):
                first = self.rfile.readline()
                parts = first.split()
                if len(parts) < 2:
                    return
                target_host = parts[1].decode("ascii", "replace")
                if parts[:2] != [b"CONNECT", b"api.anthropic.com:443"]:
                    owner.unexpected_connects.append(target_host)
                    self.wfile.write(b"HTTP/1.1 403 Forbidden\r\n\r\n")
                    return
                owner.requests.append(("CONNECT", target_host))
                while self.rfile.readline().strip():
                    pass
                self.wfile.write(b"HTTP/1.1 200 Connection established\r\n\r\n")
                with owner.ctx.wrap_socket(self.request, server_side=True) as tls:
                    reader = tls.makefile("rb")
                    line = reader.readline()
                    req_parts = line.split()
                    if len(req_parts) < 2:
                        return
                    method = req_parts[0].decode("ascii", "replace")
                    target = req_parts[1].decode("ascii", "replace")
                    owner.requests.append((method, target))
                    while reader.readline().strip():
                        pass
                    if method == "GET" and target.startswith("/api/oauth/usage"):
                        owner.usage_arrived.set()
                        if owner.gate_usage:
                            owner.usage_release.wait(timeout=20.0)
                        payload = json.dumps(
                            {
                                "five_hour": {"utilization": 42.5, "resets_at": "2030-01-01T00:00:00Z"},
                                "seven_day": {"utilization": 20, "resets_at": "2030-01-01T00:00:00Z"},
                                "seven_day_sonnet": {"utilization": 12, "resets_at": "2030-01-02T00:00:00Z"},
                                "extra_usage": {
                                    "is_enabled": True,
                                    "monthly_limit": 50000,
                                    "used_credits": 27140,
                                    "utilization": 54,
                                    "currency": "USD",
                                },
                            }
                        ).encode("utf-8")
                    elif method == "GET" and target.startswith("/api/oauth/profile"):
                        payload = json.dumps(
                            {
                                "account": {"uuid": "a" * 32, "email": "local@example.invalid", "display_name": "Example"},
                                "organization": {
                                    "uuid": "b" * 32,
                                    "organization_type": "claude_max",
                                    "rate_limit_tier": "default_claude_max_5x",
                                    "has_extra_usage_enabled": False,
                                },
                            }
                        ).encode("utf-8")
                    else:
                        tls.sendall(b"HTTP/1.1 404 Not Found\r\nConnection: close\r\nContent-Length: 0\r\n\r\n")
                        return
                    try:
                        tls.sendall(
                            b"HTTP/1.1 200 OK\r\nContent-Type: application/json\r\n"
                            b"Connection: close\r\nContent-Length: "
                            + str(len(payload)).encode("ascii")
                            + b"\r\n\r\n"
                            + payload
                        )
                    except OSError:
                        pass

        class Server(socketserver.ThreadingTCPServer):
            allow_reuse_address = True
            daemon_threads = True

        self._server = Server(("127.0.0.1", 0), Handler)
        self._thread = threading.Thread(target=self._server.serve_forever, daemon=True)
        self._thread.start()

    @property
    def proxy_url(self) -> str:
        host, port = self._server.server_address
        return f"http://{host}:{port}"

    def close(self) -> None:
        self.usage_release.set()
        self._server.shutdown()
        self._server.server_close()


def make_tls(tls_dir: Path) -> tuple[Path, Path]:
    crt = tls_dir / "crt"
    key = tls_dir / "key"
    subprocess.run(
        [
            "openssl",
            "req",
            "-x509",
            "-newkey",
            "rsa:2048",
            "-keyout",
            str(key),
            "-out",
            str(crt),
            "-nodes",
            "-days",
            "1",
            "-subj",
            "/CN=api.anthropic.com",
            "-addext",
            "subjectAltName=DNS:api.anthropic.com",
        ],
        cwd=tls_dir,
        check=True,
        capture_output=True,
        timeout=15,
    )
    return crt, key


def normalize_delta(before: dict, after: dict) -> dict:
    added = sorted(str(p) for p in set(after) - set(before) if not str(p).startswith("tls"))
    removed = sorted(str(p) for p in set(before) - set(after))
    assert not removed, f"unexpectedly removed paths: {removed}"
    dirs = []
    files = {}
    for rel_str in added:
        data = after[Path(rel_str)][3]
        if data is None:
            dirs.append(rel_str)
            continue
        if rel_str == "cfg/.claude.json":
            parsed = json.loads(data.decode("utf-8"))
            assert set(parsed.keys()) >= {"firstStartTime", "firstStartVersion", "machineID"}, parsed
            files[rel_str] = sorted(parsed.keys())
        elif BACKUP_RE.match(rel_str):
            files["cfg/backups/.claude.json.backup.<ts>"] = sorted(json.loads(data.decode("utf-8")).keys())
        elif TELEMETRY_RE.match(rel_str):
            files["cfg/telemetry/1p_failed_events.<id>.json"] = True
        elif rel_str.startswith("cfg/plugins/store/"):
            files["cfg/plugins/store/<entry>"] = True
        else:
            files[rel_str] = data
    return {"dirs": sorted(dirs), "files": files}


def make_dirs(root: Path) -> tuple[Path, Path, Path, Path]:
    home = root / "home"
    cfg = root / "cfg"
    proj = root / "proj"
    tmpd = root / "tmp"
    for d in (home, cfg, proj, tmpd):
        d.mkdir(mode=0o700, exist_ok=True)
    return home, cfg, proj, tmpd


def verify_fresh_and_repeat(crt: Path, proxy: FakeAnthropicTlsProxy, trace_file: Path) -> None:
    native_payload = (
        json.dumps({"type": "control_request", "request_id": "init-0", "request": {"subtype": "initialize"}})
        + "\n"
        + json.dumps(
            {"type": "control_request", "request_id": "usage-1", "request": {"subtype": "get_usage", "skip_behaviors": True}}
        )
        + "\n"
    )
    native_cmd = [
        "sandbox-exec",
        "-p",
        SANDBOX_PROFILE,
        "claude",
        "-p",
        "--input-format",
        "stream-json",
        "--output-format",
        "stream-json",
        "--verbose",
        "--no-session-persistence",
        "--strict-mcp-config",
        "--setting-sources",
        "",
        "--settings",
        "{}",
        "--tools",
        "",
    ]

    for mode in ("noplan", "plan"):
        deltas = {}
        for kind in ("native", "harnctl"):
            with tempfile.TemporaryDirectory(dir="/tmp", prefix=f"harnctl-cu-u-{mode}-{kind}-") as tmp:
                os.chmod(tmp, 0o700)
                root = Path(tmp).resolve()
                home, cfg, proj, tmpd = make_dirs(root)
                (proj / "marker.txt").write_text("keep\n", encoding="utf-8")
                env = {
                    "PATH": os.environ["PATH"],
                    "HOME": str(home),
                    "TMPDIR": str(tmpd),
                    "CLAUDE_CONFIG_DIR": str(cfg),
                    "HTTP_PROXY": proxy.proxy_url,
                    "HTTPS_PROXY": proxy.proxy_url,
                    "ALL_PROXY": proxy.proxy_url,
                    "NODE_EXTRA_CA_CERTS": str(crt),
                    "DISABLE_AUTOUPDATER": "1",
                    "CI": "true",
                }
                if mode == "noplan":
                    env.update(
                        {
                            "ANTHROPIC_API_KEY": "test-1234",
                            "ANTHROPIC_BASE_URL": proxy.proxy_url,
                            "CLAUDE_CODE_DISABLE_NONESSENTIAL_TRAFFIC": "1",
                        }
                    )
                else:
                    env.update(
                        {
                            "CLAUDE_CODE_OAUTH_TOKEN": "fixture-only",
                            "CLAUDE_CODE_OAUTH_SCOPES": "user:profile user:inference",
                            "CLAUDE_CODE_SUBSCRIPTION_TYPE": "max",
                        }
                    )

                proxy.requests.clear()
                before = snapshot(root)
                if kind == "native":
                    r1 = subprocess.run(
                        native_cmd,
                        cwd=proj,
                        env=env,
                        input=native_payload,
                        capture_output=True,
                        text=True,
                        timeout=20,
                    )
                else:
                    r1 = run_bounded(
                        [
                            "sandbox-exec",
                            "-p",
                            SANDBOX_PROFILE,
                            str(BINARY),
                            "claude",
                            f"--trace={trace_file}",
                            "stream-json",
                            "account",
                            "usage",
                            "--project",
                            str(proj),
                        ],
                        cwd=root,
                        env=env,
                        timeout=20,
                    )
                assert r1.returncode == 0, (mode, kind, r1.returncode, r1.stderr, r1.stdout)
                after1 = snapshot(root)
                deltas[kind] = normalize_delta(before, after1)

                if mode == "noplan":
                    assert proxy.requests == [], proxy.requests
                else:
                    assert ("GET", "/api/oauth/usage") in proxy.requests, proxy.requests
                    assert all(path != "/v1/messages" for _, path in proxy.requests), proxy.requests

                if kind == "harnctl":
                    body = json.loads(r1.stdout)
                    assert r1.stderr == "", r1.stderr
                    assert body["meta"] == {
                        "harness": "claude",
                        "namespace": "stream-json",
                        "binding": "usage",
                        "implementation": "stream-json",
                        "outcome": "observed",
                    }, body["meta"]
                    if mode == "noplan":
                        assert body["result"]["subscription_type"] is None, body["result"]
                        assert body["result"]["rate_limits_available"] is False, body["result"]
                        assert body["result"]["rate_limits"] is None, body["result"]
                        assert body["result"]["behaviors"] is None, body["result"]
                        assert body["result"]["behaviors_skipped"] is True, body["result"]
                        assert isinstance(body["result"]["session"], dict), body["result"]
                    else:
                        assert body["result"]["subscription_type"] == "max", body["result"]
                        assert body["result"]["rate_limits_available"] is True, body["result"]
                        assert body["result"]["rate_limits"]["five_hour"]["utilization"] == 42.5, body["result"]
                        assert body["result"]["behaviors_skipped"] is True, body["result"]

                    # Repeat run (using cwd instead of --project on repeat for coverage).
                    r2 = run_bounded(
                        [
                            "sandbox-exec",
                            "-p",
                            SANDBOX_PROFILE,
                            str(BINARY),
                            "claude",
                            f"--trace={trace_file}",
                            "stream-json",
                            "account",
                            "usage",
                        ],
                        cwd=proj,
                        env=env,
                        timeout=20,
                    )
                    assert r2.returncode == 0, (mode, "repeat", r2.stderr)
                    rep = json.loads(r2.stdout)["result"]
                    for k in (
                        "subscription_type",
                        "rate_limits_available",
                        "rate_limits",
                        "behaviors",
                        "behaviors_skipped",
                        "extra",
                    ):
                        assert rep[k] == body["result"][k], (k, rep[k], body["result"][k])
                    assert rep["session"]["model_usage"] == body["result"]["session"]["model_usage"]
                else:
                    r2 = subprocess.run(
                        native_cmd,
                        cwd=proj,
                        env=env,
                        input=native_payload,
                        capture_output=True,
                        text=True,
                        timeout=20,
                    )
                    assert r2.returncode == 0, (mode, "native-repeat", r2.stderr)

                after2 = snapshot(root)
                if mode == "noplan":
                    non_store_1 = {p for p in after1 if not str(p).startswith("cfg/plugins/store/")}
                    non_store_2 = {p for p in after2 if not str(p).startswith("cfg/plugins/store/")}
                    assert non_store_2 == non_store_1, (
                        f"{mode} {kind} repeat run added/removed paths: {non_store_2 ^ non_store_1}"
                    )
                    assert after2[Path("cfg/.claude.json")][3] == after1[Path("cfg/.claude.json")][3], (
                        f"{mode} {kind} repeat run modified .claude.json"
                    )
                assert not (cfg / "projects").exists() or list((cfg / "projects").rglob("*.jsonl")) == []
                assert not (cfg / "sessions").exists() or list((cfg / "sessions").iterdir()) == []
                assert (proj / "marker.txt").read_text(encoding="utf-8") == "keep\n"
                assert sorted(p.name for p in proj.iterdir()) == ["marker.txt"]
                assert sorted(p.name for p in home.iterdir()) == []
                assert not proxy.unexpected_connects, proxy.unexpected_connects

        assert deltas["harnctl"] == deltas["native"], (mode, deltas["harnctl"], deltas["native"])


def verify_negative_zero_writes(crt: Path, proxy: FakeAnthropicTlsProxy) -> None:
    with tempfile.TemporaryDirectory(dir="/tmp", prefix="harnctl-cu-u-neg-") as tmp:
        os.chmod(tmp, 0o700)
        root = Path(tmp).resolve()
        home, cfg, proj, tmpd = make_dirs(root)
        plain_file = root / "not-a-dir.txt"
        plain_file.write_text("file\n", encoding="utf-8")
        env = {
            "PATH": os.environ["PATH"],
            "HOME": str(home),
            "TMPDIR": str(tmpd),
            "CLAUDE_CONFIG_DIR": str(cfg),
            "ANTHROPIC_API_KEY": "test-1234",
            "ANTHROPIC_BASE_URL": proxy.proxy_url,
            "CLAUDE_CODE_DISABLE_NONESSENTIAL_TRAFFIC": "1",
        }
        before = snapshot(root)
        for bad_args in (
            ("--bogus",),
            ("extra",),
            ("--project",),
            ("--project", str(root / "missing-dir")),
            ("--project", str(plain_file)),
            ("--project", str(proj), "--project", str(proj)),
        ):
            res = run_bounded(
                ["sandbox-exec", "-p", SANDBOX_PROFILE, str(BINARY), "claude", "stream-json", "account", "usage", *bad_args],
                cwd=proj,
                env=env,
                timeout=10,
            )
            assert res.returncode != 0 and not res.stdout, (bad_args, res.returncode, res.stdout)
            assert snapshot(root) == before, f"negative {bad_args} wrote residue"


def verify_sibling_isolation(crt: Path, proxy: FakeAnthropicTlsProxy, trace_file: Path) -> None:
    with tempfile.TemporaryDirectory(dir="/tmp", prefix="harnctl-cu-u-sib-") as tmp:
        os.chmod(tmp, 0o700)
        root = Path(tmp).resolve()
        home, cfg, proj, tmpd = make_dirs(root)
        caps = json.loads(
            run_bounded([str(BINARY), "claude", "bindings"], cwd=root, env={"PATH": os.environ["PATH"]}, timeout=10.0).stdout
        )["result"]
        (cfg / ".claude.json").write_text(
            json.dumps(
                {
                    "hasCompletedOnboarding": True,
                    "theme": "dark",
                    "lastOnboardingVersion": caps["installed_version"],
                    "projects": {str(proj): {"hasTrustDialogAccepted": True}},
                }
            ),
            encoding="utf-8",
        )
        sib_env = {
            "PATH": os.environ["PATH"],
            "HOME": str(home),
            "TMPDIR": str(tmpd),
            "CLAUDE_CONFIG_DIR": str(cfg),
            "ANTHROPIC_AUTH_TOKEN": "local-test",
            "ANTHROPIC_BASE_URL": "http://127.0.0.1:9",
            "DISABLE_AUTOUPDATER": "1",
            "CLAUDE_CODE_DISABLE_NONESSENTIAL_TRAFFIC": "1",
            "TERM": "xterm-256color",
        }
        master, slave = pty.openpty()
        fcntl.ioctl(slave, termios.TIOCSWINSZ, struct.pack("HHHH", 36, 110, 0, 0))
        sib = subprocess.Popen(
            ["claude"],
            cwd=proj,
            env=sib_env,
            stdin=slave,
            stdout=slave,
            stderr=slave,
            start_new_session=True,
        )
        os.close(slave)
        try:
            deadline = time.monotonic() + 15.0
            sib_row = None
            while time.monotonic() < deadline:
                while select.select([master], [], [], 0.05)[0]:
                    try:
                        os.read(master, 4096)
                    except OSError:
                        break
                assert sib.poll() is None, f"sibling exited early ({sib.returncode})"
                disc = run_bounded(
                    [str(BINARY), "claude", "registry", "session", "discover", "--project", str(proj)],
                    cwd=proj,
                    env=sib_env,
                    timeout=10,
                )
                rows = json.loads(disc.stdout)["result"]["sessions"]
                if rows and rows[0]["pid"] == sib.pid and (cfg / "sessions" / f"{sib.pid}.json").exists():
                    sib_row = rows[0]
                    break
            assert sib_row is not None, "sibling interactive session not ready"
            sib_reg_before = (cfg / "sessions" / f"{sib.pid}.json").read_bytes()

            usage_env = {
                "PATH": os.environ["PATH"],
                "HOME": str(home),
                "TMPDIR": str(tmpd),
                "CLAUDE_CONFIG_DIR": str(cfg),
                "HTTP_PROXY": proxy.proxy_url,
                "HTTPS_PROXY": proxy.proxy_url,
                "ALL_PROXY": proxy.proxy_url,
                "NODE_EXTRA_CA_CERTS": str(crt),
                "DISABLE_AUTOUPDATER": "1",
                "CI": "true",
                "CLAUDE_CODE_OAUTH_TOKEN": "fixture-only",
                "CLAUDE_CODE_OAUTH_SCOPES": "user:profile user:inference",
                "CLAUDE_CODE_SUBSCRIPTION_TYPE": "max",
            }
            res = run_bounded(
                [
                    "sandbox-exec",
                    "-p",
                    SANDBOX_PROFILE,
                    str(BINARY),
                    "claude",
                    f"--trace={trace_file}",
                    "stream-json",
                    "account",
                    "usage",
                    "--project",
                    str(proj),
                ],
                cwd=root,
                env=usage_env,
                timeout=20,
            )
            assert res.returncode == 0, res.stderr
            assert sib.poll() is None, "sibling died during stream-json account usage"
            assert (cfg / "sessions" / f"{sib.pid}.json").read_bytes() == sib_reg_before
            disc2 = run_bounded(
                [str(BINARY), "claude", "registry", "session", "discover", "--project", str(proj)],
                cwd=proj,
                env=sib_env,
                timeout=10,
            )
            assert [s["pid"] for s in json.loads(disc2.stdout)["result"]["sessions"]] == [sib.pid]
        finally:
            if sib.poll() is None:
                try:
                    os.killpg(sib.pid, signal.SIGTERM)
                except ProcessLookupError:
                    pass
                try:
                    sib.wait(timeout=3)
                except subprocess.TimeoutExpired:
                    try:
                        os.killpg(sib.pid, signal.SIGKILL)
                    except ProcessLookupError:
                        pass
                    sib.wait(timeout=3)
            try:
                os.close(master)
            except OSError:
                pass


def verify_signal_cleanup(crt: Path, proxy: FakeAnthropicTlsProxy, sig: int) -> None:
    with tempfile.TemporaryDirectory(dir="/tmp", prefix=f"harnctl-cu-u-sig{sig}-") as tmp:
        os.chmod(tmp, 0o700)
        root = Path(tmp).resolve()
        home, cfg, proj, tmpd = make_dirs(root)
        env = {
            "PATH": os.environ["PATH"],
            "HOME": str(home),
            "TMPDIR": str(tmpd),
            "CLAUDE_CONFIG_DIR": str(cfg),
            "HTTP_PROXY": proxy.proxy_url,
            "HTTPS_PROXY": proxy.proxy_url,
            "ALL_PROXY": proxy.proxy_url,
            "NODE_EXTRA_CA_CERTS": str(crt),
            "DISABLE_AUTOUPDATER": "1",
            "CI": "true",
            "CLAUDE_CODE_OAUTH_TOKEN": "fixture-only",
            "CLAUDE_CODE_OAUTH_SCOPES": "user:profile user:inference",
            "CLAUDE_CODE_SUBSCRIPTION_TYPE": "max",
        }
        proxy.gate_usage = True
        proxy.usage_arrived.clear()
        proxy.usage_release.clear()
        proc = subprocess.Popen(
            [
                "sandbox-exec",
                "-p",
                SANDBOX_PROFILE,
                str(BINARY),
                "claude",
                "stream-json",
                "account",
                "usage",
                "--project",
                str(proj),
            ],
            cwd=root,
            env=env,
            stdin=subprocess.DEVNULL,
            stdout=subprocess.PIPE,
            stderr=subprocess.PIPE,
            text=True,
        )
        tracked: list[dict] = []
        try:
            assert proxy.usage_arrived.wait(timeout=15.0), f"sig={sig}: gated /api/oauth/usage did not arrive"
            tracked = descendants_of(proc.pid, include_identity=True)
            assert any("claude" in p["comm"].lower() for p in tracked), f"expected claude child, got {tracked}"

            os.kill(proc.pid, sig)
            rc = proc.wait(timeout=6.0)
            if sig == signal.SIGKILL:
                assert rc == -signal.SIGKILL, rc
            else:
                assert rc != 0, rc

            deadline = time.monotonic() + 3.0
            while any(not is_gone(p["pid"]) for p in tracked) and time.monotonic() < deadline:
                time.sleep(0.05)
            survivors = [ps_info(p["pid"]) for p in tracked if not is_gone(p["pid"])]
            assert not survivors, f"signal {sig}: spawned claude child survived harnctl exit: {survivors}"
        finally:
            proxy.gate_usage = False
            proxy.usage_release.set()
            extra = descendants_of(proc.pid, include_identity=True)
            if proc.poll() is None:
                proc.kill()
                proc.wait(timeout=5)
            for pipe in (proc.stdout, proc.stderr):
                if pipe is not None and not pipe.closed:
                    pipe.close()
            for p in tracked + extra:
                reap_verified(p)


def main() -> None:
    install_deadline(120)
    with tempfile.TemporaryDirectory(dir="/tmp", prefix="harnctl-cu-usage-tls-") as tls_tmp:
        os.chmod(tls_tmp, 0o700)
        tls_root = Path(tls_tmp).resolve()
        trace_file = TRACE_FILE if TRACE_FILE is not None else tls_root / "trace.jsonl"
        if not trace_file.exists():
            trace_file.touch(mode=0o600)
        crt, key = make_tls(tls_root)
        proxy = FakeAnthropicTlsProxy(crt, key)
        try:
            verify_fresh_and_repeat(crt, proxy, trace_file)
            verify_negative_zero_writes(crt, proxy)
            verify_sibling_isolation(crt, proxy, trace_file)
            failures = []
            for sig in (signal.SIGTERM, signal.SIGKILL):
                try:
                    verify_signal_cleanup(crt, proxy, sig)
                except AssertionError as exc:
                    failures.append(str(exc))
            assert not failures, "; ".join(failures)
        finally:
            proxy.close()


if __name__ == "__main__":
    main()
