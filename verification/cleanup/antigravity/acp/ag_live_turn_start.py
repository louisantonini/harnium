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

from verification.fixtures.filesystem_fixture import snapshot
from verification.fixtures.antigravity.loopback_fixture import (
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


def assert_append_delivery(reqs, marker, user_prompt):
    main_reqs = main_requests(reqs)
    assert len(main_reqs) == 1, main_reqs
    sys_text = json.dumps(main_reqs[0][1].get("systemInstruction", {}))
    contents_text = json.dumps(main_reqs[0][1].get("contents", []))
    assert marker in sys_text, "appended instructions missing from systemInstruction"
    assert marker not in contents_text, "appended instructions leaked into user contents"
    assert user_prompt in contents_text, contents_text
    for path, body in reqs:
        if "flash-lite" in path:
            assert marker not in json.dumps(body), "appended instructions leaked to title request"
    return sys_text


def assert_markers_absent(reqs, markers, context):
    for _, body in reqs:
        blob = json.dumps(body)
        for marker in markers:
            assert marker not in blob, f"marker {marker} leaked to {context}: {reqs}"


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
         "--load-session", "dummy-sid", "--text", "never submit"],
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
    base_sid = res["session_id"]
    proj_sids = {base_sid}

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

    # 4. acp.system-prompt.append on new, resumed, and loaded sessions (SIGTERM, SIGKILL, normal completion),
    # same-session persistence vs connection-only limits, and cross-session/project non-leakage.
    append_marker = f"APPEND_NEW_{secrets.token_hex(6)}"
    append_prompt = f"APPEND_NEW_USER_{secrets.token_hex(6)}"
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
    assert res["resume"] is None and res["load"] is None, res
    assert_append_delivery(reqs, append_marker, append_prompt)
    new_append_sid = res["session_id"]
    proj_sids.add(new_append_sid)

    # Confirm session/new append persists on that session across later connections.
    for selector_flag in ("--session", "--load-session"):
        retain_prompt = f"RETAIN_NEW_{selector_flag}_{secrets.token_hex(4)}"
        _, reqs_retain = run_turn(
            setup_cli,
            ["acp", "turn", "start", "--project", str(project), selector_flag, new_append_sid, "--text", retain_prompt],
            env, root, tmp, project, other, before_project, before_other, srv,
        )
        assert_append_delivery(reqs_retain, append_marker, retain_prompt)

    # 4b. Resumed append path on clean base_sid (SIGTERM, SIGKILL, normal completion + connection-only limit).
    resume_append_marker = f"APPEND_RES_{secrets.token_hex(6)}"
    resume_prompt = f"APPEND_RES_USER_{secrets.token_hex(6)}"
    for sig in (signal.SIGTERM, signal.SIGKILL):
        run_held_signal_check(
            cli,
            [
                "acp", "turn", "start", "--project", str(project), "--session", base_sid,
                "--append-system-prompt", resume_append_marker, "--text", f"SIG_RES_{sig.name}_{secrets.token_hex(4)}",
            ],
            env, root, tmp, project, other, before_project, before_other, srv, sig,
        )

    resume_append_args = [
        "acp", "turn", "start", "--project", str(project), "--session", base_sid,
        "--append-system-prompt", resume_append_marker, "--text", resume_prompt,
    ]
    payload, reqs = run_turn(cli, resume_append_args, env, root, tmp, project, other, before_project, before_other, srv)
    assert payload["meta"]["binding"] == "acp.turn.prompt", payload
    assert payload["meta"]["outcome"] == "confirmed", payload
    assert set(payload["meta"]["controls"]) == {"acp.session.resume", "acp.system-prompt.append"}, payload
    res = payload["result"]
    assert res["session_id"] == base_sid and res["stop_reason"] == "end_turn" and res["text"] == "TURN_START_OK", res
    assert res["resume"] and res["resume"]["session_id"] == base_sid and res["load"] is None, res
    res_sys = assert_append_delivery(reqs, resume_append_marker, resume_prompt)
    assert append_marker not in res_sys

    # Ordinary resume on same base_sid must not retain resumed append.
    after_res_prompt = f"AFTER_RES_{secrets.token_hex(6)}"
    _, reqs_after_res = run_turn(
        setup_cli,
        ["acp", "turn", "start", "--project", str(project), "--session", base_sid, "--text", after_res_prompt],
        env, root, tmp, project, other, before_project, before_other, srv,
    )
    assert_markers_absent(reqs_after_res, (append_marker, resume_append_marker), "ordinary resume on same session")

    # 4c. Loaded append path on same base_sid (SIGTERM, SIGKILL, normal completion + connection-only limit).
    load_append_marker = f"APPEND_LOAD_{secrets.token_hex(6)}"
    load_prompt = f"APPEND_LOAD_USER_{secrets.token_hex(6)}"
    for sig in (signal.SIGTERM, signal.SIGKILL):
        run_held_signal_check(
            cli,
            [
                "acp", "turn", "start", "--project", str(project), "--load-session", base_sid,
                "--append-system-prompt", load_append_marker, "--text", f"SIG_LOAD_{sig.name}_{secrets.token_hex(4)}",
            ],
            env, root, tmp, project, other, before_project, before_other, srv, sig,
        )

    load_append_args = [
        "acp", "turn", "start", "--project", str(project), "--load-session", base_sid,
        "--append-system-prompt", load_append_marker, "--text", load_prompt,
    ]
    payload, reqs = run_turn(cli, load_append_args, env, root, tmp, project, other, before_project, before_other, srv)
    assert payload["meta"]["binding"] == "acp.turn.prompt", payload
    assert payload["meta"]["outcome"] == "confirmed", payload
    assert payload["meta"]["controls"] == ["acp.system-prompt.append"], payload
    res = payload["result"]
    assert res["session_id"] == base_sid and res["stop_reason"] == "end_turn" and res["text"] == "TURN_START_OK", res
    assert res["resume"] is None and isinstance(res["load"], dict), res
    load_data = res["load"]
    assert load_data["session_id"] == base_sid and load_data["project"] == str(project), load_data
    assert prompt_marker in load_data["user_text"] and resume_prompt in load_data["user_text"], load_data
    assert load_prompt not in load_data["user_text"], load_data
    assert load_data["updates"] == len(load_data["replayed_updates"]) > 0, load_data
    assert load_prompt not in json.dumps(load_data["replayed_updates"]), load_data
    assert prompt_marker not in json.dumps(res["turn_updates"]), res["turn_updates"]
    load_sys = assert_append_delivery(reqs, load_append_marker, load_prompt)
    assert append_marker not in load_sys and resume_append_marker not in load_sys

    # Ordinary load and resume on same base_sid must not retain loaded or resumed appends.
    all_append_markers = (append_marker, resume_append_marker, load_append_marker)
    for selector_flag in ("--load-session", "--session"):
        after_load_prompt = f"AFTER_LOAD_{selector_flag}_{secrets.token_hex(4)}"
        _, reqs_after_load = run_turn(
            setup_cli,
            ["acp", "turn", "start", "--project", str(project), selector_flag, base_sid, "--text", after_load_prompt],
            env, root, tmp, project, other, before_project, before_other, srv,
        )
        assert_markers_absent(reqs_after_load, all_append_markers, f"ordinary {selector_flag} after load append")

    # Cross-project session/load selectors must fail before any model request.
    for selector_flag in ("--session", "--load-session"):
        before_reqs = srv.snapshot_len()
        bad = subprocess.run(
            [*cli, "acp", "turn", "start", "--project", str(other), selector_flag, base_sid,
             "--append-system-prompt", "never", "--text", "never submit"],
            env=env, cwd=root, stdin=subprocess.DEVNULL, capture_output=True, timeout=30,
        )
        assert bad.returncode != 0 and not bad.stdout, bad
        assert srv.snapshot_len() == before_reqs, f"cross-project {selector_flag} submitted model request"

    # Fresh turns in same project and sibling project must not inherit any appended system prompt.
    for target_proj, tag in ((project, "SAME_PROJ"), (other, "OTHER_PROJ")):
        fresh_prompt = f"CLEAN_{tag}_{secrets.token_hex(6)}"
        p_clean, r_clean = run_turn(
            setup_cli,
            ["acp", "turn", "start", "--project", str(target_proj), "--text", fresh_prompt],
            env, root, tmp, project, other, before_project, before_other, srv,
        )
        assert_markers_absent(r_clean, all_append_markers, f"fresh turn in {tag}")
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

    # 5. Verify trace receipts (isolated controls except explicit resume+append exercise).
    records = [json.loads(line) for line in trace_path.read_text(encoding="utf-8").splitlines() if line.strip()]
    observed_controls = {
        tuple(sorted(r.get("controls", [])))
        for r in records
        if r.get("harness") == "antigravity"
        and r.get("namespace") == "acp"
        and r.get("binding") == "acp.turn.prompt"
        and r.get("outcome") == "confirmed"
    }
    expected_sets = {
        (),
        ("acp.turn.model",),
        ("acp.system-prompt.append",),
        ("acp.session.resume", "acp.system-prompt.append"),
    }
    assert expected_sets <= observed_controls, (expected_sets, observed_controls, records)
    assert all(tuple(sorted(r.get("controls", []))) in expected_sets for r in records), records
