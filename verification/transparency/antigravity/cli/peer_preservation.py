"""Matched transparency check verifying same-project peer preservation across `agy` and `harnctl antigravity cli launch`."""
MEMBERS = ["launch.interactive"]

import copy
import json
from pathlib import Path
import re
import secrets
import signal
import sys
import tempfile
import time

from verification.fixtures.antigravity.loopback_fixture import (
    HoldableGeminiServer,
    UUID_RE,
    isolated_env,
    seed_gemini_cli_home,
)
from verification.fixtures.antigravity.tui_fixture import PtySession

SCRIPT_DEADLINE_S = 120
LOCAL_TIME_RE = re.compile(r"(The current local time is: )[^\n.]+")
EXPECTED_HOOKS = ["SessionStart", "PreInvocation", "PostInvocation", "Stop"]
TURN_HOOKS = ["PreInvocation", "PostInvocation", "Stop"]


def _make_hook_logger(script_path: Path, log_path: Path) -> None:
    """Create an executable workspace hook that appends stdin JSON events to `log_path`."""
    script_path.write_text(
        "#!/usr/bin/env python3\n"
        "import json, pathlib, sys\n"
        f"pathlib.Path({json.dumps(str(log_path))}).open('a', encoding='utf-8').write(json.dumps(json.load(sys.stdin)) + '\\n')\n"
        "print('{}')\n",
        encoding="utf-8",
    )
    script_path.chmod(0o700)


def _read_hooks(hook_log: Path, start: int = 0) -> list[dict]:
    if not hook_log.exists():
        return []
    return [json.loads(line) for line in hook_log.read_text(encoding="utf-8").splitlines()[start:] if line.strip()]


def _normalize(obj: object, *, home_str: str, project_str: str, root_str: str, cid_map: dict[str, str]) -> object:
    """Normalize isolated paths, peer conversation IDs, and local-time stamp."""
    if isinstance(obj, str):
        out = obj.replace(home_str, "<HOME>").replace(project_str, "<PROJECT>").replace(root_str, "<WORK>")
        for cid, label in cid_map.items():
            out = out.replace(cid, label)
        return LOCAL_TIME_RE.sub(r"\1<TIMESTAMP>", out)
    if isinstance(obj, list):
        return [_normalize(v, home_str=home_str, project_str=project_str, root_str=root_str, cid_map=cid_map) for v in obj]
    if isinstance(obj, dict):
        return {k: _normalize(v, home_str=home_str, project_str=project_str, root_str=root_str, cid_map=cid_map) for k, v in obj.items()}
    return obj


def _wait_turn_settled(
    sess: PtySession,
    srv: HoldableGeminiServer,
    hook_log: Path,
    *,
    req_start: int,
    hook_start: int,
    expected_hooks: list[str],
    prompt_text: str,
    response_text: str,
    timeout: float = 10.0,
) -> tuple[bool, list[dict], list[tuple[str, dict | str]]]:
    """Wait for turn prompt/response on PTY screen, loopback main request, and expected hooks."""
    screen_ok = sess.wait_for((prompt_text, response_text), timeout=timeout)
    deadline = time.monotonic() + min(5.0, timeout)
    while time.monotonic() < deadline:
        hooks = _read_hooks(hook_log, hook_start)
        reqs = srv.since(req_start)
        main_reqs = [(p, b) for p, b in reqs if "flash-lite" not in p]
        if len(hooks) >= len(expected_hooks) and len(main_reqs) >= 1:
            break
        sess.pump(0.05)
    sess.pump(0.1)
    return screen_ok, _read_hooks(hook_log, hook_start), srv.since(req_start)


def _assert_turn_delivery(
    label: str,
    reqs: list[tuple[str, dict | str]],
    hooks: list[dict],
    *,
    expected_hooks: list[str],
    prompt_text: str,
    instruction_marker: str,
    forbidden_tokens: tuple[str, ...] = (),
) -> str:
    """Validate hook order, single UUID conversationId, and prompt/instruction delivery to server."""
    hook_names = [ev.get("hookEventName") for ev in hooks]
    assert hook_names == expected_hooks, f"{label}: unexpected hook sequence: {hook_names} != {expected_hooks}"
    cids = {ev.get("conversationId", "") for ev in hooks}
    assert len(cids) == 1 and UUID_RE.fullmatch(next(iter(cids))), f"{label}: expected single UUID conversationId, got {sorted(cids)}"
    cid = next(iter(cids))

    assert all(isinstance(body, dict) for _, body in reqs), f"{label}: expected JSON object request bodies"
    main_reqs = [(p, b) for p, b in reqs if "flash-lite" not in p]
    assert len(main_reqs) == 1, f"{label}: expected 1 main request, got {[p for p, _ in reqs]}"
    main_body = main_reqs[0][1]
    contents_json = json.dumps(main_body.get("contents", []))
    assert prompt_text in contents_json, f"{label}: typed prompt missing from main request"
    assert instruction_marker in json.dumps(main_body.get("systemInstruction", {})), f"{label}: AGENTS.md marker missing"
    for tok in forbidden_tokens:
        assert tok not in contents_json, f"{label}: leaked peer token {tok!r} into main request"
    return cid


def _run_arm(
    arm: str,
    b_cmd: list[str | Path],
    *,
    prompts: dict[str, str],
    responses: dict[str, str],
    instruction_marker: str,
) -> dict:
    """Run one matched concurrent same-project peer preservation arm (`native` or `wrapped`)."""
    with (
        tempfile.TemporaryDirectory(prefix=f"harnctl-tr-peer-{arm}-") as work,
        HoldableGeminiServer(response_text=responses["a1"]) as srv,
    ):
        root = Path(work).resolve()
        home, tmp, project = root / "home", root / "tmp", root / "project"
        for d in (home, tmp, project):
            d.mkdir()
        seed_gemini_cli_home(home)
        (project / "AGENTS.md").write_text(f"{instruction_marker}\n", encoding="utf-8")

        hook_log, hook_script = root / "hook_events.jsonl", root / "hook_logger.py"
        _make_hook_logger(hook_script, hook_log)
        hooks_file = project / ".agents" / "hooks.json"
        hooks_file.parent.mkdir(parents=True)
        hooks_file.write_text(
            json.dumps({"preexisting": {name: [{"type": "command", "command": str(hook_script)}] for name in EXPECTED_HOOKS}}),
            encoding="utf-8",
        )

        env = isolated_env(home, tmp, base_url=srv.url, term="xterm-256color")
        sess_a: PtySession | None = None
        sess_b: PtySession | None = None
        try:
            # 1. Session A starts and completes Turn 1.
            sess_a = PtySession(["agy"], cwd=project, env=env)
            assert sess_a.wait_for(("Gemini API key", "? for shortcuts"), timeout=12.0), (
                f"{arm}: session A failed readiness: {sess_a.screen.text()[-400:]!r}"
            )
            assert sess_a.alive(), f"{arm}: session A not alive before peer launch"
            srv.response_text = responses["a1"]
            req_start_a1, hook_start_a1 = srv.snapshot_len(), len(_read_hooks(hook_log))
            sess_a.send_line(prompts["a1"])
            a1_screen_ok, hooks_a1, reqs_a1 = _wait_turn_settled(
                sess_a, srv, hook_log,
                req_start=req_start_a1, hook_start=hook_start_a1,
                expected_hooks=EXPECTED_HOOKS, prompt_text=prompts["a1"], response_text=responses["a1"],
            )
            assert a1_screen_ok, f"{arm}: session A turn 1 screen missing prompt/response"
            cid_a = _assert_turn_delivery(
                f"{arm}.a_before", reqs_a1, hooks_a1,
                expected_hooks=EXPECTED_HOOKS, prompt_text=prompts["a1"], instruction_marker=instruction_marker,
            )

            # 2. Session B launches concurrently in same project & home while A stays alive.
            sess_b = PtySession(b_cmd, cwd=project, env=env)
            assert sess_b.wait_for(("Gemini API key", "? for shortcuts"), timeout=12.0), (
                f"{arm}: session B failed readiness: {sess_b.screen.text()[-400:]!r}"
            )
            alive_during_b = sess_a.alive()
            assert alive_during_b, f"{arm}: session A died while session B was running"
            srv.response_text = responses["b1"]
            req_start_b1, hook_start_b1 = srv.snapshot_len(), len(_read_hooks(hook_log))
            sess_b.send_line(prompts["b1"])
            b1_screen_ok, hooks_b1, reqs_b1 = _wait_turn_settled(
                sess_b, srv, hook_log,
                req_start=req_start_b1, hook_start=hook_start_b1,
                expected_hooks=EXPECTED_HOOKS, prompt_text=prompts["b1"], response_text=responses["b1"],
            )
            assert b1_screen_ok, f"{arm}: session B turn 1 screen missing prompt/response"
            b_close = sess_b.close(graceful=True)
            sess_b = None
            assert b_close["exited_gracefully"] and b_close["returncode"] == 0, f"{arm}: session B unclean exit {b_close}"
            hooks_b1 = _read_hooks(hook_log, hook_start_b1)
            reqs_b1 = srv.since(req_start_b1)
            cid_b = _assert_turn_delivery(
                f"{arm}.b", reqs_b1, hooks_b1,
                expected_hooks=EXPECTED_HOOKS, prompt_text=prompts["b1"], instruction_marker=instruction_marker,
                forbidden_tokens=(prompts["a1"], responses["a1"]),
            )
            assert cid_b != cid_a, f"{arm}: peer collided with session A conversationId {cid_a}"

            # 3. Session A remains alive after B exits and completes Turn 2 on the same conversationId.
            alive_after_b = sess_a.alive()
            assert alive_after_b, f"{arm}: session A died after session B exited"
            srv.response_text = responses["a2"]
            req_start_a2, hook_start_a2 = srv.snapshot_len(), len(_read_hooks(hook_log))
            sess_a.send_line(prompts["a2"])
            a2_screen_ok, hooks_a2, reqs_a2 = _wait_turn_settled(
                sess_a, srv, hook_log,
                req_start=req_start_a2, hook_start=hook_start_a2,
                expected_hooks=TURN_HOOKS, prompt_text=prompts["a2"], response_text=responses["a2"],
            )
            assert a2_screen_ok, f"{arm}: session A turn 2 screen missing prompt/response"
            a_close = sess_a.close(graceful=True)
            sess_a = None
            assert a_close["exited_gracefully"] and a_close["returncode"] == 0, f"{arm}: session A unclean exit {a_close}"
            hooks_a2 = _read_hooks(hook_log, hook_start_a2)
            reqs_a2 = srv.since(req_start_a2)
            cid_a2 = _assert_turn_delivery(
                f"{arm}.a_after", reqs_a2, hooks_a2,
                expected_hooks=TURN_HOOKS, prompt_text=prompts["a2"], instruction_marker=instruction_marker,
                forbidden_tokens=(prompts["b1"], responses["b1"]),
            )
            assert cid_a2 == cid_a, f"{arm}: session A conversationId changed from {cid_a} to {cid_a2}"

            norm_kw = dict(
                home_str=str(home),
                project_str=str(project),
                root_str=str(root),
                cid_map={cid_a: "<CID_A>", cid_b: "<CID_B>"},
            )
            return {
                "a_before": {
                    "alive": True,
                    "screen_ok": a1_screen_ok,
                    "hooks": _normalize(hooks_a1, **norm_kw),
                    "requests": [{"path": p, "body": _normalize(b, **norm_kw)} for p, b in reqs_a1],
                },
                "b": {
                    "alive_peer": alive_during_b,
                    "screen_ok": b1_screen_ok,
                    "distinct_cid": cid_b != cid_a,
                    "exit_code": b_close["returncode"],
                    "exited_gracefully": b_close["exited_gracefully"],
                    "hooks": _normalize(hooks_b1, **norm_kw),
                    "requests": [{"path": p, "body": _normalize(b, **norm_kw)} for p, b in reqs_b1],
                },
                "a_after": {
                    "alive_after_peer": alive_after_b,
                    "screen_ok": a2_screen_ok,
                    "same_cid": cid_a2 == cid_a,
                    "exit_code": a_close["returncode"],
                    "exited_gracefully": a_close["exited_gracefully"],
                    "hooks": _normalize(hooks_a2, **norm_kw),
                    "requests": [{"path": p, "body": _normalize(b, **norm_kw)} for p, b in reqs_a2],
                },
            }
        finally:
            if sess_b is not None:
                sess_b.close(graceful=False)
            if sess_a is not None:
                sess_a.close(graceful=False)


def _diff_sequence(kind: str, native_items: list[dict], wrapped_items: list[dict], label_fn, payload_fn=lambda x: x) -> None:
    if wrapped_items == native_items:
        return
    nat_labels = [label_fn(x) for x in native_items]
    wrp_labels = [label_fn(x) for x in wrapped_items]
    if nat_labels != wrp_labels:
        raise AssertionError(f"{kind} order/multiplicity mismatch: native={nat_labels} wrapped={wrp_labels}")
    for idx, (n, w) in enumerate(zip(native_items, wrapped_items)):
        np, wp = payload_fn(n), payload_fn(w)
        if np != wp:
            keys = sorted(k for k in np.keys() | wp.keys() if np.get(k) != wp.get(k))
            raise AssertionError(f"{kind}[{idx}] ({label_fn(n)}) mismatch on keys={keys}")


def compare_observations(native: dict, wrapped: dict) -> None:
    """Assert native and wrapped concurrent peer arms match across liveness, CIDs, hooks, and server requests."""
    for arm_name, obs in (("native", native), ("wrapped", wrapped)):
        assert obs["a_before"]["alive"] and obs["a_before"]["screen_ok"], f"{arm_name} a_before failed"
        assert obs["b"]["alive_peer"] and obs["b"]["screen_ok"] and obs["b"]["distinct_cid"], f"{arm_name} b failed"
        assert obs["b"]["exited_gracefully"] and obs["b"]["exit_code"] == 0, f"{arm_name} b exit failed"
        assert obs["a_after"]["alive_after_peer"] and obs["a_after"]["screen_ok"] and obs["a_after"]["same_cid"], (
            f"{arm_name} a_after failed"
        )
        assert obs["a_after"]["exited_gracefully"] and obs["a_after"]["exit_code"] == 0, f"{arm_name} a_after exit failed"

    for phase in ("a_before", "b", "a_after"):
        _diff_sequence(f"{phase}.hook", native[phase]["hooks"], wrapped[phase]["hooks"], lambda h: h.get("hookEventName"))
        _diff_sequence(
            f"{phase}.request", native[phase]["requests"], wrapped[phase]["requests"],
            lambda r: r["path"], lambda r: r["body"],
        )


def verify_negative_controls(native: dict, wrapped: dict, prompts: dict[str, str], instruction_marker: str) -> None:
    """Confirm `compare_observations` rejects peer death, CID collision/drift, hook, prompt, and rule perturbations."""
    peer_killed = copy.deepcopy(wrapped)
    peer_killed["a_after"]["alive_after_peer"] = False

    cid_collision = copy.deepcopy(wrapped)
    cid_collision["b"]["distinct_cid"] = False

    cid_changed = copy.deepcopy(wrapped)
    cid_changed["a_after"]["same_cid"] = False

    dropped_hook = copy.deepcopy(wrapped)
    dropped_hook["a_after"]["hooks"].pop()

    reordered_hook = copy.deepcopy(wrapped)
    reordered_hook["a_after"]["hooks"][0], reordered_hook["a_after"]["hooks"][1] = (
        reordered_hook["a_after"]["hooks"][1],
        reordered_hook["a_after"]["hooks"][0],
    )

    altered_prompt = copy.deepcopy(wrapped)
    for req in altered_prompt["a_after"]["requests"]:
        if "flash-lite" not in req["path"]:
            req["body"]["contents"] = json.loads(json.dumps(req["body"]["contents"]).replace(prompts["a2"], "ALTERED_PROMPT"))

    dropped_instruction = copy.deepcopy(wrapped)
    for req in dropped_instruction["a_after"]["requests"]:
        if "flash-lite" not in req["path"]:
            req["body"]["systemInstruction"] = json.loads(
                json.dumps(req["body"]["systemInstruction"]).replace(instruction_marker, "MISSING_RULE")
            )

    controls = (
        ("peer_killed", peer_killed),
        ("cid_collision", cid_collision),
        ("cid_changed", cid_changed),
        ("dropped_hook", dropped_hook),
        ("reordered_hook", reordered_hook),
        ("altered_prompt", altered_prompt),
        ("dropped_instruction", dropped_instruction),
    )
    for label, perturbed in controls:
        try:
            compare_observations(native, perturbed)
        except AssertionError:
            continue
        raise AssertionError(f"negative control {label!r} unexpectedly passed")


def main() -> None:
    signal.signal(signal.SIGALRM, lambda *_: (_ for _ in ()).throw(TimeoutError(f"exceeded {SCRIPT_DEADLINE_S}s deadline")))
    signal.alarm(SCRIPT_DEADLINE_S)
    try:
        binary = Path(sys.argv[1]).resolve(strict=True)
        trace_args = [f"--trace={Path(sys.argv[2]).resolve()}"] if len(sys.argv) > 2 else []
        prompts = {k: f"TR_PEER_{k.upper()}_{secrets.token_hex(4)}" for k in ("a1", "b1", "a2")}
        responses = {k: f"TR_RESP_{k.upper()}_{secrets.token_hex(4)}" for k in ("a1", "b1", "a2")}
        instruction_marker = f"WORKSPACE_RULE_{secrets.token_hex(4)}"

        obs = {
            arm: _run_arm(
                arm, cmd,
                prompts=prompts, responses=responses, instruction_marker=instruction_marker,
            )
            for arm, cmd in (
                ("native", ["agy"]),
                ("wrapped", [binary, "antigravity", *trace_args, "cli", "launch"]),
            )
        }
        compare_observations(obs["native"], obs["wrapped"])
        verify_negative_controls(obs["native"], obs["wrapped"], prompts, instruction_marker)
    finally:
        signal.alarm(0)


if __name__ == "__main__":
    main()
