"""Check disposable ACP child, home writes, and workspace lifetime for acp.usage."""
MEMBERS = ["acp.usage"]

import json
from pathlib import Path
import select
import signal
import subprocess
import sys
import tempfile
import time

from verification.fixtures.filesystem_fixture import snapshot
from verification.fixtures.antigravity.loopback_fixture import (
    HoldableGeminiServer,
    init_dummy_auth,
    isolated_env,
    normalized_home_entries,
    wait_child,
    wait_for_exit,
)


def native_acp_turn(env: dict[str, str], project: Path) -> int | None:
    observed_used = None
    with subprocess.Popen(
        ["agy", "acp", "--disable-telemetry"],
        cwd=project,
        env=env,
        stdin=subprocess.PIPE,
        stdout=subprocess.PIPE,
        stderr=subprocess.DEVNULL,
        bufsize=0,
    ) as proc:
        try:
            assert proc.stdin is not None and proc.stdout is not None

            def send(req_id: int, method: str, params: dict):
                proc.stdin.write((json.dumps({"jsonrpc": "2.0", "id": req_id, "method": method, "params": params}) + "\n").encode())
                deadline = time.monotonic() + 20
                while time.monotonic() < deadline:
                    if select.select([proc.stdout], [], [], max(0.05, deadline - time.monotonic()))[0]:
                        line = proc.stdout.readline().decode()
                        if not line:
                            continue
                        msg = json.loads(line)
                        if msg.get("method") == "session/update":
                            upd = msg.get("params", {}).get("update", {})
                            if upd.get("sessionUpdate") == "usage_update":
                                nonlocal observed_used
                                observed_used = upd.get("used")
                        if msg.get("id") == req_id:
                            return msg
                raise TimeoutError(f"native acp {method} timed out")

            send(1, "initialize", {"protocolVersion": 1, "clientCapabilities": {}})
            send(2, "authenticate", {"methodId": "gemini-api-key"})
            sid = send(3, "session/new", {"cwd": str(project), "mcpServers": []})["result"]["sessionId"]
            send(4, "session/prompt", {"sessionId": sid, "prompt": [{"type": "text", "text": "Native usage baseline."}]})
        finally:
            if proc.stdin:
                proc.stdin.close()
            if proc.poll() is None:
                try:
                    proc.wait(timeout=5)
                except subprocess.TimeoutExpired:
                    proc.kill()
                    proc.wait(timeout=5)
    return observed_used


def main() -> None:
    binary = Path(sys.argv[1]).resolve(strict=True)
    trace_path = Path(sys.argv[2]).resolve()
    cli = [binary, "antigravity", f"--trace={trace_path}"]
    setup_cli = [binary, "antigravity"]

    usage_meta = {"promptTokenCount": 19, "candidatesTokenCount": 7, "totalTokenCount": 26}
    with (
        tempfile.TemporaryDirectory(prefix="harnctl-cu-usage-") as work,
        HoldableGeminiServer(response_text="USAGE_OK", usage=usage_meta) as srv,
    ):
        root = Path(work).resolve()
        home_wrapped = root / "home_wrapped"
        home_native = root / "home_native"
        tmp = root / "tmp"
        project = root / "project"
        other = root / "other"
        for d in (home_wrapped, home_native, tmp, project, other):
            d.mkdir()
        (project / "marker.txt").write_text("keep-project\n", encoding="utf-8")
        (other / "marker.txt").write_text("keep-other\n", encoding="utf-8")

        env_wrapped = isolated_env(home_wrapped, tmp, base_url=srv.url)
        env_native = isolated_env(home_native, tmp, base_url=srv.url)
        init_dummy_auth(env_wrapped, home_wrapped)
        init_dummy_auth(env_native, home_native)
        before_project, before_other = snapshot(project), snapshot(other)

        # Direct native ACP turn baseline in isolated home_native.
        native_used = native_acp_turn(env_native, project)
        assert native_used == 26, f"expected native usage_update=26, got {native_used}"

        # Setup baseline turn without --include-context (no trace credit).
        baseline = json.loads(
            subprocess.check_output(
                [*setup_cli, "acp", "turn", "start", "--project", project, "--text", "No usage flag."],
                env=env_wrapped,
                cwd=root,
                stdin=subprocess.DEVNULL,
                timeout=30,
            )
        )["result"]
        assert baseline["context"] is None, baseline

        # Setup sibling session in other project without trace credit.
        sibling_sid = json.loads(
            subprocess.check_output(
                [*setup_cli, "acp", "turn", "start", "--project", other, "--text", "sibling keep"],
                env=env_wrapped,
                cwd=root,
                stdin=subprocess.DEVNULL,
                timeout=30,
            )
        )["result"]["session_id"]

        for sig in (signal.SIGTERM, signal.SIGKILL, None):
            pid = None
            srv.entered.clear()
            srv.release.clear()
            srv.hold = sig is not None
            with subprocess.Popen(
                [*cli, "acp", "turn", "start", "--project", project, "--include-context", "--text", "Usage check."],
                env=env_wrapped,
                cwd=root,
                stdin=subprocess.DEVNULL,
                stdout=subprocess.PIPE,
                stderr=subprocess.PIPE,
            ) as proc:
                try:
                    pid = wait_child(proc, " acp")
                    if sig:
                        assert srv.entered.wait(timeout=15), "turn never reached loopback Gemini server"
                        proc.send_signal(sig)
                        srv.release.set()
                    out, err = proc.communicate(timeout=40)
                    assert proc.returncode == (-sig if sig else 0), err
                    if not sig:
                        record = json.loads(out)
                        assert "acp.usage" in record["meta"]["controls"], record["meta"]
                        result = record["result"]
                        assert result["stop_reason"] == "end_turn", result
                        assert result["text"].strip() == "USAGE_OK", result
                        assert result["context"] and result["context"]["used"] == 26, result
                        assert 26 <= result["context"]["size"], result
                finally:
                    srv.release.set()
                    if proc.poll() is None:
                        proc.kill()
                        proc.wait(timeout=5)
            if pid is not None:
                wait_for_exit(pid)
            assert not list(tmp.glob("harnctl-*"))
            assert snapshot(project) == before_project and snapshot(other) == before_other

        # Direct comparison of home writes between wrapped and native ACP homes.
        wrapped_home = normalized_home_entries(home_wrapped)
        native_home = normalized_home_entries(home_native)
        assert wrapped_home == native_home, (
            f"home write mismatch: extra={sorted(wrapped_home - native_home)} missing={sorted(native_home - wrapped_home)}"
        )

        # Sibling session remains intact without trace credit.
        loaded = json.loads(
            subprocess.check_output(
                [*setup_cli, "acp", "session", "load", "--project", other, "--session", sibling_sid],
                env=env_wrapped,
                cwd=root,
                stdin=subprocess.DEVNULL,
                timeout=30,
            )
        )["result"]
        assert loaded["session_id"] == sibling_sid and "sibling keep" in loaded["user_text"]


if __name__ == "__main__":
    main()
