"""Check disposable ACP child, loopback model/system-prompt effects, non-leakage, and cleanup for turn start."""
MEMBERS = ["acp.turn.prompt", "acp.turn.model", "acp.system-prompt.append"]

import json
import os
from pathlib import Path
import secrets
import signal
import subprocess
import sys
import tempfile

from filesystem_fixture import snapshot
from loopback_fixture import (
    HoldableGeminiServer,
    init_dummy_auth,
    isolated_env,
    wait_child,
    wait_for_exit,
)

MODEL_NAME = "gemini-4-hydrogen"
DEFAULT_MODEL_PATH = "gemini-3.1-pro-preview"


def kill_if_alive(pid):
    if pid is not None:
        try:
            os.kill(pid, signal.SIGKILL)
        except ProcessLookupError:
            pass


def run_held_signal_check(cli, args, env, root, tmp, project, other, before_project, before_other, srv, sig):
    pid = None
    srv.entered.clear()
    srv.release.clear()
    srv.hold = True
    try:
        with subprocess.Popen(
            [*cli, *args],
            env=env,
            cwd=root,
            stdin=subprocess.DEVNULL,
            stdout=subprocess.PIPE,
            stderr=subprocess.PIPE,
        ) as proc:
            try:
                pid = wait_child(proc, " acp")
                assert srv.entered.wait(timeout=15), f"turn never reached model request for {args}"
                proc.send_signal(sig)
                srv.release.set()
                out, err = proc.communicate(timeout=40)
                assert proc.returncode == -sig, (sig, proc.returncode, out, err)
            finally:
                srv.release.set()
                if proc.poll() is None:
                    proc.kill()
                    proc.wait(timeout=5)
        wait_for_exit(pid)
        pid = None
    finally:
        srv.hold = False
        srv.release.set()
        kill_if_alive(pid)
    assert not list(tmp.glob("harnctl-*")), list(tmp.glob("harnctl-*"))
    assert not list(root.rglob("harnctl-*")), list(root.rglob("harnctl-*"))
    assert snapshot(project) == before_project
    assert snapshot(other) == before_other


def run_turn(cli, args, env, root, tmp, project, other, before_project, before_other, srv):
    start_idx = srv.snapshot_len()
    pid = None
    try:
        with subprocess.Popen(
            [*cli, *args],
            env=env,
            cwd=root,
            stdin=subprocess.DEVNULL,
            stdout=subprocess.PIPE,
            stderr=subprocess.PIPE,
        ) as proc:
            try:
                pid = wait_child(proc, " acp")
                out, err = proc.communicate(timeout=40)
                assert proc.returncode == 0, err.decode("utf-8", "replace")
            finally:
                if proc.poll() is None:
                    proc.kill()
                    proc.wait(timeout=5)
        wait_for_exit(pid)
        pid = None
    finally:
        kill_if_alive(pid)
    assert not list(tmp.glob("harnctl-*")), list(tmp.glob("harnctl-*"))
    assert not list(root.rglob("harnctl-*")), list(root.rglob("harnctl-*"))
    assert snapshot(project) == before_project
    assert snapshot(other) == before_other
    payload = json.loads(out.decode("utf-8"))
    reqs = srv.since(start_idx)
    return payload, reqs


def main_requests(reqs):
    return [(path, body) for path, body in reqs if "flash-lite" not in path and isinstance(body, dict)]


binary = Path(sys.argv[1]).resolve()
trace_path = Path(sys.argv[2]).resolve()
cli = [binary, "antigravity", f"--trace={trace_path}"]
setup_cli = [binary, "antigravity"]

with tempfile.TemporaryDirectory() as work, HoldableGeminiServer(response_text="TURN_START_OK") as srv:
    root = Path(work).resolve()
    home, tmp, project, other = root / "home", root / "tmp", root / "project", root / "other"
    for d in (home, tmp, project, other):
        d.mkdir()
    env = isolated_env(home, tmp, base_url=srv.url)
    init_dummy_auth(env, home)
    before_project, before_other = snapshot(project), snapshot(other)

    # 1. Fail-closed validation before any model request.
    for bad_args in (
        ["acp", "turn", "start", "--project", str(project), "--model", "unavailable", "--text", "never submit"],
        ["acp", "turn", "start", "--project", str(project), "--session", "dummy-sid",
         "--append-system-prompt", "never", "--text", "never submit"],
    ):
        before_reqs = srv.snapshot_len()
        bad = subprocess.run(
            [*cli, *bad_args],
            env=env,
            cwd=root,
            stdin=subprocess.DEVNULL,
            capture_output=True,
            timeout=30,
        )
        assert bad.returncode != 0 and not bad.stdout, bad
        assert srv.snapshot_len() == before_reqs, f"invalid args submitted model request: {bad_args}"

    # 2. acp.turn.prompt alone (SIGTERM, SIGKILL, normal completion).
    prompt_marker = f"PROMPT_ONLY_{secrets.token_hex(6)}"
    base_args = ["acp", "turn", "start", "--project", str(project), "--text", prompt_marker]
    for sig in (signal.SIGTERM, signal.SIGKILL):
        run_held_signal_check(cli, base_args, env, root, tmp, project, other, before_project, before_other, srv, sig)

    payload, reqs = run_turn(cli, base_args, env, root, tmp, project, other, before_project, before_other, srv)
    assert payload["meta"]["binding"] == "acp.turn.prompt", payload
    assert payload["meta"]["outcome"] == "confirmed", payload
    assert payload["meta"]["controls"] == [], payload
    res = payload["result"]
    assert res["session_id"] and res["stop_reason"] == "end_turn" and res["text"] == "TURN_START_OK", res
    assert res["settings"] == {}, res
    main_reqs = main_requests(reqs)
    assert len(main_reqs) == 1, main_reqs
    assert DEFAULT_MODEL_PATH in main_reqs[0][0], main_reqs[0][0]
    assert prompt_marker in json.dumps(main_reqs[0][1].get("contents", [])), main_reqs[0][1]
    proj_sids = {res["session_id"]}

    # 3. acp.turn.model alone (SIGTERM, SIGKILL, normal completion) + fresh-turn non-leakage check.
    model_marker = f"MODEL_ONLY_{secrets.token_hex(6)}"
    model_args = ["acp", "turn", "start", "--project", str(project), "--model", MODEL_NAME, "--text", model_marker]
    for sig in (signal.SIGTERM, signal.SIGKILL):
        run_held_signal_check(cli, model_args, env, root, tmp, project, other, before_project, before_other, srv, sig)

    payload, reqs = run_turn(cli, model_args, env, root, tmp, project, other, before_project, before_other, srv)
    assert payload["meta"]["binding"] == "acp.turn.prompt", payload
    assert payload["meta"]["outcome"] == "confirmed", payload
    assert payload["meta"]["controls"] == ["acp.turn.model"], payload
    res = payload["result"]
    assert res["session_id"] and res["stop_reason"] == "end_turn" and res["text"] == "TURN_START_OK", res
    assert res["settings"] == {"model": MODEL_NAME}, res
    main_reqs = main_requests(reqs)
    assert len(main_reqs) == 1, main_reqs
    assert MODEL_NAME in main_reqs[0][0], main_reqs[0][0]
    assert model_marker in json.dumps(main_reqs[0][1].get("contents", [])), main_reqs[0][1]
    proj_sids.add(res["session_id"])

    # Fresh turn without --model must revert to default model (untraced).
    fresh_after_model = f"AFTER_MODEL_{secrets.token_hex(6)}"
    payload_fresh, reqs_fresh = run_turn(
        setup_cli,
        ["acp", "turn", "start", "--project", str(project), "--text", fresh_after_model],
        env, root, tmp, project, other, before_project, before_other, srv,
    )
    assert payload_fresh["result"]["settings"] == {}, payload_fresh
    fresh_main = main_requests(reqs_fresh)
    assert len(fresh_main) == 1 and DEFAULT_MODEL_PATH in fresh_main[0][0], fresh_main
    assert MODEL_NAME not in fresh_main[0][0], fresh_main
    proj_sids.add(payload_fresh["result"]["session_id"])

    # 4. acp.system-prompt.append alone (SIGTERM, SIGKILL, normal completion) + fresh & cross-project non-leakage.
    append_marker = f"APPEND_SYS_{secrets.token_hex(6)}"
    append_prompt = f"APPEND_USER_{secrets.token_hex(6)}"
    append_args = [
        "acp", "turn", "start", "--project", str(project),
        "--append-system-prompt", append_marker, "--text", append_prompt,
    ]
    for sig in (signal.SIGTERM, signal.SIGKILL):
        run_held_signal_check(cli, append_args, env, root, tmp, project, other, before_project, before_other, srv, sig)

    payload, reqs = run_turn(cli, append_args, env, root, tmp, project, other, before_project, before_other, srv)
    assert payload["meta"]["binding"] == "acp.turn.prompt", payload
    assert payload["meta"]["outcome"] == "confirmed", payload
    assert payload["meta"]["controls"] == ["acp.system-prompt.append"], payload
    res = payload["result"]
    assert res["session_id"] and res["stop_reason"] == "end_turn" and res["text"] == "TURN_START_OK", res
    assert res["settings"] == {}, res
    main_reqs = main_requests(reqs)
    assert len(main_reqs) == 1, main_reqs
    sys_text = json.dumps(main_reqs[0][1].get("systemInstruction", {}))
    contents_text = json.dumps(main_reqs[0][1].get("contents", []))
    assert append_marker in sys_text, "appended instructions missing from systemInstruction"
    assert append_marker not in contents_text, "appended instructions leaked into user contents"
    assert append_prompt in contents_text, contents_text
    for path, body in reqs:
        if "flash-lite" in path:
            assert append_marker not in json.dumps(body), "appended instructions leaked to title request"
    proj_sids.add(res["session_id"])

    # Fresh turns in same project and sibling project must not inherit appended system prompt.
    for target_proj, tag in ((project, "SAME_PROJ"), (other, "OTHER_PROJ")):
        fresh_prompt = f"CLEAN_{tag}_{secrets.token_hex(6)}"
        p_clean, r_clean = run_turn(
            setup_cli,
            ["acp", "turn", "start", "--project", str(target_proj), "--text", fresh_prompt],
            env, root, tmp, project, other, before_project, before_other, srv,
        )
        assert all(append_marker not in json.dumps(body) for _, body in r_clean), (
            f"appended system prompt leaked to fresh turn in {tag}: {r_clean}"
        )
        if target_proj is other:
            other_sid = p_clean["result"]["session_id"]
            assert other_sid not in proj_sids

    # Sibling project session list must remain isolated from project sessions.
    other_list = json.loads(subprocess.check_output(
        [*setup_cli, "acp", "session", "list", "--project", str(other)],
        env=env, cwd=root, stdin=subprocess.DEVNULL, timeout=30,
    ))["result"]["sessions"]
    other_ids = {s["id"] for s in other_list}
    assert other_sid in other_ids and not (proj_sids & other_ids), (proj_sids, other_ids)

    # 5. Verify isolated trace receipts (no bundled controls).
    records = [json.loads(line) for line in trace_path.read_text(encoding="utf-8").splitlines() if line.strip()]
    assert all(len(r.get("controls", [])) <= 1 for r in records), records
    for expected_controls in ([], ["acp.turn.model"], ["acp.system-prompt.append"]):
        assert any(
            r.get("harness") == "antigravity"
            and r.get("namespace") == "acp"
            and r.get("binding") == "acp.turn.prompt"
            and r.get("outcome") == "confirmed"
            and r.get("controls") == expected_controls
            for r in records
        ), (expected_controls, records)
