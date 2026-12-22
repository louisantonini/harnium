"""Transparency check for matched interactive Claude UserPromptSubmit user+project hooks plus --on."""

MEMBERS = ["launch.on"]

import copy
import json
import os
from pathlib import Path
import secrets
import signal
import stat
import sys
import tempfile
import time

sys.dont_write_bytecode = True

from verification.fixtures.claude.inspector_fixture import (
    HARNCTL_RAW,
    LoopbackMessagesServer,
    REVISION,
    TRACE_ARG,
    harnctl_with_trace,
    managed_tui,
)

SCRIPT_DEADLINE_S = 120
TURN_TIMEOUT_S = 15.0
TRIALS = 3
EVENT = "UserPromptSubmit"


def _wait_until(timeout: float, fn, msg: str):
    deadline = time.monotonic() + timeout
    while time.monotonic() < deadline:
        val = fn()
        if val:
            return val
        time.sleep(0.05)
    raise AssertionError(msg)


def _write_hook_script(path: Path, label: str, marker: str, log_path: Path) -> Path:
    script = f"""#!/usr/bin/env python3
import json, os, sys, time
payload = sys.stdin.read()
try:
    data = json.loads(payload) if payload.strip() else {{}}
except Exception:
    data = {{"raw": payload[:200]}}
rec = {{
    "label": {label!r},
    "ts_ns": time.time_ns(),
    "pid": os.getpid(),
    "hook_event_name": data.get("hook_event_name"),
    "session_id": data.get("session_id"),
    "cwd": data.get("cwd"),
}}
with open({str(log_path)!r}, "a", encoding="utf-8") as f:
    f.write(json.dumps(rec) + "\\n")
print({marker!r})
"""
    path.write_text(script, encoding="utf-8")
    path.chmod(stat.S_IRWXU)
    return path


def _make_settings(event: str, cmd: str) -> dict:
    return {
        "effortLevel": "low",
        "cleanupPeriodDays": 30,
        "hooks": {
            event: [
                {
                    "hooks": [
                        {
                            "type": "command",
                            "command": cmd,
                        }
                    ]
                }
            ]
        },
    }


def _prepare_ws(
    root: Path,
    srv: LoopbackMessagesServer,
    claude_md_marker: str,
    markers: dict[str, str],
    event: str,
) -> dict:
    root.mkdir(mode=0o700, exist_ok=True)
    os.chmod(root, 0o700)
    home, project, config, tmp_dir, hooks_dir = (
        root / d for d in ("home", "project", "config", "tmp", "hooks")
    )
    for d in (home, project, config, tmp_dir, hooks_dir):
        d.mkdir(mode=0o700)
    (project / ".claude").mkdir(mode=0o700)
    (project / "CLAUDE.md").write_text(f"{claude_md_marker}\n", encoding="utf-8")

    log_path = root / "hook_events.jsonl"
    user_hook = _write_hook_script(hooks_dir / "user_hook.py", "user", markers["user"], log_path)
    project_hook = _write_hook_script(hooks_dir / "project_hook.py", "project", markers["project"], log_path)
    temp_hook = _write_hook_script(hooks_dir / "temp_on_hook.py", "temp_on", markers["temp_on"], log_path)

    user_settings_path = config / "settings.json"
    user_settings_path.write_text(
        json.dumps(_make_settings(event, str(user_hook)), indent=2) + "\n",
        encoding="utf-8",
    )
    proj_settings_path = project / ".claude" / "settings.json"
    proj_settings_path.write_text(
        json.dumps(_make_settings(event, str(project_hook)), indent=2) + "\n",
        encoding="utf-8",
    )
    (config / ".claude.json").write_text(
        json.dumps(
            {
                "hasCompletedOnboarding": True,
                "theme": "dark",
                "lastOnboardingVersion": REVISION,
                "projects": {str(project): {"hasTrustDialogAccepted": True}},
            }
        ),
        encoding="utf-8",
    )

    env = {
        "PATH": os.environ["PATH"],
        "HOME": str(home),
        "XDG_CONFIG_HOME": str(home),
        "XDG_CACHE_HOME": str(home),
        "TMPDIR": str(tmp_dir),
        "CLAUDE_CONFIG_DIR": str(config),
        "ANTHROPIC_AUTH_TOKEN": "local-test",
        "ANTHROPIC_BASE_URL": srv.base_url,
        "DISABLE_AUTOUPDATER": "1",
        "CLAUDE_CODE_DISABLE_NONESSENTIAL_TRAFFIC": "1",
        "TERM": "xterm-256color",
    }
    return {
        "project": project,
        "config": config,
        "env": env,
        "log_path": log_path,
        "temp_hook": temp_hook,
        "user_settings_path": user_settings_path,
        "user_settings_bytes": user_settings_path.read_bytes(),
        "proj_settings_path": proj_settings_path,
        "proj_settings_bytes": proj_settings_path.read_bytes(),
    }


def _extract_transcript(config: Path, session_id: str) -> dict | None:
    files = list((config / "projects").rglob(f"{session_id}.jsonl"))
    if not files:
        return None
    assert len(files) == 1, f"expected 1 transcript for {session_id}, got {files}"
    users, assistants = [], []
    for line in files[0].read_text(encoding="utf-8").splitlines():
        if not line.strip():
            continue
        rec = json.loads(line)
        rt, msg = rec.get("type"), rec.get("message", {})
        if rt == "user":
            content = msg.get("content", "")
            users.append(
                content if isinstance(content, str)
                else "".join(b.get("text", "") for b in content if isinstance(b, dict))
            )
        elif rt == "assistant":
            text = "".join(
                b.get("text", "")
                for b in msg.get("content", [])
                if isinstance(b, dict) and b.get("type") == "text"
            )
            assistants.append({"role": msg.get("role"), "text": text, "stop_reason": msg.get("stop_reason")})
    return {"user_texts": users, "assistant_entries": assistants}


def _normalize_requests(reqs: list[dict]) -> list[dict]:
    out = []
    for body in reqs:
        msgs = body.get("messages", [])
        non_msgs = {k: v for k, v in body.items() if k != "messages"}
        out.append(
            {
                "model": body.get("model"),
                "stream": body.get("stream"),
                "output_config": body.get("output_config"),
                "thinking": body.get("thinking"),
                "max_tokens": body.get("max_tokens"),
                "tool_names": [t.get("name") for t in body.get("tools", []) if isinstance(t, dict)],
                "message_roles": [m.get("role") for m in msgs if isinstance(m, dict)],
                "system_nonempty": bool(body.get("system")),
                "messages_text": json.dumps(msgs),
                "non_messages_text": json.dumps(non_msgs),
            }
        )
    return out


def _run_one(
    mode: str,
    trial: int,
    srv: LoopbackMessagesServer,
    markers: dict[str, str],
    event: str,
) -> dict:
    prompt = f"lifetime-hold-turn-{mode}-{trial}-{secrets.token_hex(3)}"
    claude_md_marker = f"HOOK_RULE_{secrets.token_hex(3)}"
    with tempfile.TemporaryDirectory(dir="/tmp", prefix=f"harnctl-tp-cchooks-{mode}-{trial}-") as tmp:
        os.chmod(tmp, 0o700)
        root = Path(tmp).resolve()
        ws = _prepare_ws(root, srv, claude_md_marker, markers, event)
        if mode == "native":
            cmd = ["claude", "--permission-mode", "acceptEdits"]
        else:
            prefix = harnctl_with_trace(TRACE_ARG) if TRACE_ARG is not None else HARNCTL_RAW
            cmd = [
                *prefix,
                "cli",
                "launch",
                "--on",
                event,
                str(ws["temp_hook"]),
                "--",
                "--permission-mode",
                "acceptEdits",
            ]
        req_start = srv.snapshot_len()
        srv.turn_entered.clear()
        srv.turn_release.clear()
        with managed_tui(ws["project"], ws["env"], sock=None, cmd=cmd) as (proc, master, _, _):
            try:
                os.write(master, f"{prompt}\r".encode("utf-8"))
                assert srv.turn_entered.wait(timeout=TURN_TIMEOUT_S), (
                    f"{mode} trial {trial}: typed turn did not reach loopback /v1/messages"
                )
            finally:
                srv.turn_release.set()

            session_file = ws["config"] / "sessions" / f"{proc.pid}.json"
            session_raw = _wait_until(
                8.0,
                lambda: (
                    lambda r: r if (_extract_transcript(ws["config"], r["sessionId"]) or {}).get("assistant_entries") else None
                )(json.loads(session_file.read_text(encoding="utf-8")))
                if session_file.exists()
                else None,
                f"{mode} trial {trial}: loopback reply did not reach native client transcript",
            )
            os.write(master, b"/exit\r")
            exit_code = proc.wait(timeout=10)

        events = []
        if ws["log_path"].exists():
            for line in ws["log_path"].read_text(encoding="utf-8").splitlines():
                if line.strip():
                    events.append(json.loads(line))
        events_sorted = sorted(events, key=lambda r: r["ts_ns"])
        transcript = _extract_transcript(ws["config"], session_raw["sessionId"])

        return {
            "mode": mode,
            "trial": trial,
            "prompt": prompt,
            "claude_md_marker": claude_md_marker,
            "exit_code": exit_code,
            "user_settings_preserved": ws["user_settings_path"].read_bytes() == ws["user_settings_bytes"],
            "proj_settings_preserved": ws["proj_settings_path"].read_bytes() == ws["proj_settings_bytes"],
            "requests": _normalize_requests(srv.since(req_start)),
            "session_version": session_raw.get("version"),
            "transcript": transcript,
            "hook_events": [
                {
                    "label": r["label"],
                    "hook_event_name": r["hook_event_name"],
                    "cwd_matches": bool(r.get("cwd")) and Path(r["cwd"]).resolve() == ws["project"].resolve(),
                }
                for r in events_sorted
            ],
        }


def _marker_hits(text: str, markers: dict[str, str]) -> tuple[dict[str, int], list[str]]:
    hits: list[tuple[int, str]] = []
    counts: dict[str, int] = {}
    for label, marker in markers.items():
        start = 0
        found = 0
        while (idx := text.find(marker, start)) != -1:
            hits.append((idx, label))
            found += 1
            start = idx + len(marker)
        counts[label] = found
    hits.sort(key=lambda item: item[0])
    return counts, [label for _, label in hits]


def _check_trial_base(obs: dict, *, expected_counts: dict[str, int], markers: dict[str, str]) -> None:
    assert obs["exit_code"] == 0, obs
    assert obs["user_settings_preserved"] and obs["proj_settings_preserved"], obs
    assert len(obs["requests"]) == 1, f"expected 1 model request, got {len(obs['requests'])}"
    req = obs["requests"][0]
    assert obs["prompt"] in req["messages_text"], "typed prompt missing from model request"
    assert obs["claude_md_marker"] in req["messages_text"] or obs["claude_md_marker"] in req["non_messages_text"], (
        "CLAUDE.md marker missing from model request"
    )
    assert req["system_nonempty"] and req["tool_names"], req
    assert obs["session_version"] == REVISION, obs
    assert obs["transcript"] is not None
    assert any(obs["prompt"] in u for u in obs["transcript"]["user_texts"]), obs["transcript"]
    assert any(e["text"] == "local-ok" for e in obs["transcript"]["assistant_entries"]), obs["transcript"]

    non_msg_counts, _ = _marker_hits(req["non_messages_text"], markers)
    assert all(v == 0 for v in non_msg_counts.values()), (
        f"unexpected hook markers outside messages: {non_msg_counts}"
    )

    msg_counts, msg_order = _marker_hits(req["messages_text"], markers)
    assert msg_counts == expected_counts, (
        f"hook output multiplicity mismatch in model request: got={msg_counts} expected={expected_counts} order={msg_order}"
    )

    expected_labels = {k for k, v in expected_counts.items() if v > 0}
    assert set(msg_order) == expected_labels, (msg_order, expected_labels)

    log_counts = {label: 0 for label in markers}
    for ev in obs["hook_events"]:
        assert ev["hook_event_name"] == EVENT, ev
        assert ev["cwd_matches"], ev
        log_counts[ev["label"]] += 1
    assert log_counts == expected_counts, f"hook execution count mismatch: {log_counts} != {expected_counts}"


def compare_observations(
    native_trials: list[dict],
    wrapped_trials: list[dict],
    markers: dict[str, str],
) -> None:
    """Verify native vs wrapped parity and exact hook multiplicity with variable order."""
    assert native_trials and len(native_trials) == len(wrapped_trials), (
        len(native_trials),
        len(wrapped_trials),
    )
    nat_expected = {"user": 1, "project": 1, "temp_on": 0}
    wrp_expected = {"user": 1, "project": 1, "temp_on": 1}
    for nat, wrp in zip(native_trials, wrapped_trials):
        _check_trial_base(nat, expected_counts=nat_expected, markers=markers)
        _check_trial_base(wrp, expected_counts=wrp_expected, markers=markers)
        nr, wr = nat["requests"][0], wrp["requests"][0]
        for key in ("model", "stream", "output_config", "thinking", "max_tokens", "tool_names", "message_roles", "system_nonempty"):
            assert wr[key] == nr[key], f"transparency mismatch on {key}: wrapped={wr[key]!r} != native={nr[key]!r}"


def _swap_markers(text: str, a: str, b: str) -> str:
    ph = f"__SWAP_{secrets.token_hex(6)}__"
    assert ph not in text
    return text.replace(a, ph).replace(b, a).replace(ph, b)


def verify_controls(
    native_trials: list[dict],
    wrapped_trials: list[dict],
    markers: dict[str, str],
) -> None:
    """Confirm variable order passes and drops/duplicates are rejected."""
    reordered_nat = copy.deepcopy(native_trials)
    reordered_wrp = copy.deepcopy(wrapped_trials)
    reordered_nat[0]["requests"][0]["messages_text"] = _swap_markers(
        reordered_nat[0]["requests"][0]["messages_text"], markers["user"], markers["project"]
    )
    reordered_wrp[0]["requests"][0]["messages_text"] = _swap_markers(
        _swap_markers(
            reordered_wrp[0]["requests"][0]["messages_text"], markers["user"], markers["temp_on"]
        ),
        markers["project"],
        markers["temp_on"],
    )
    compare_observations(reordered_nat, reordered_wrp, markers)

    negatives: list[tuple[str, list[dict], list[dict]]] = []
    for label in ("user", "project", "temp_on"):
        dropped = copy.deepcopy(wrapped_trials)
        dropped[0]["requests"][0]["messages_text"] = dropped[0]["requests"][0]["messages_text"].replace(
            markers[label], "DROPPED_MARKER"
        )
        negatives.append((f"wrapped_drop_{label}", native_trials, dropped))

        dup = copy.deepcopy(wrapped_trials)
        dup[0]["requests"][0]["messages_text"] = dup[0]["requests"][0]["messages_text"].replace(
            markers[label], f"{markers[label]} {markers[label]}"
        )
        negatives.append((f"wrapped_dup_{label}", native_trials, dup))

    for label in ("user", "project"):
        dropped_nat = copy.deepcopy(native_trials)
        dropped_nat[0]["requests"][0]["messages_text"] = dropped_nat[0]["requests"][0]["messages_text"].replace(
            markers[label], "DROPPED_MARKER"
        )
        negatives.append((f"native_drop_{label}", dropped_nat, wrapped_trials))

        dup_nat = copy.deepcopy(native_trials)
        dup_nat[0]["requests"][0]["messages_text"] = dup_nat[0]["requests"][0]["messages_text"].replace(
            markers[label], f"{markers[label]} {markers[label]}"
        )
        negatives.append((f"native_dup_{label}", dup_nat, wrapped_trials))

    leaked_nat = copy.deepcopy(native_trials)
    leaked_nat[0]["requests"][0]["messages_text"] += f" {markers['temp_on']}"
    negatives.append(("native_leak_temp_on", leaked_nat, wrapped_trials))

    for name, nat_case, wrp_case in negatives:
        try:
            compare_observations(nat_case, wrp_case, markers)
        except AssertionError:
            continue
        raise AssertionError(f"negative control {name!r} unexpectedly passed")


def main() -> None:
    signal.signal(signal.SIGALRM, lambda *_: (_ for _ in ()).throw(TimeoutError("transparency cli/hooks timed out")))
    signal.alarm(SCRIPT_DEADLINE_S)
    try:
        token = secrets.token_hex(4)
        markers = {
            "user": f"CC_USER_HOOK_{token}",
            "project": f"CC_PROJ_HOOK_{token}",
            "temp_on": f"CC_TEMPON_HOOK_{token}",
        }
        native_trials, wrapped_trials = [], []
        with LoopbackMessagesServer() as srv:
            for trial in range(1, TRIALS + 1):
                native_trials.append(_run_one("native", trial, srv, markers, EVENT))
                wrapped_trials.append(_run_one("wrapped", trial, srv, markers, EVENT))
        compare_observations(native_trials, wrapped_trials, markers)
        verify_controls(native_trials, wrapped_trials, markers)
        if TRACE_ARG is not None:
            receipts = [
                json.loads(line)
                for line in TRACE_ARG.read_text(encoding="utf-8").splitlines()
                if line.strip()
            ]
            launch_receipts = [
                r for r in receipts
                if r.get("harness") == "claude" and r.get("namespace") == "cli" and r.get("binding") == "launch"
            ]
            assert len(launch_receipts) == TRIALS, launch_receipts
            for r in launch_receipts:
                assert r.get("controls") == MEMBERS, f"unexpected controls attribution: {r}"
                assert r.get("hooks") == [EVENT], f"unexpected hooks in trace: {r}"
    finally:
        signal.alarm(0)


if __name__ == "__main__":
    main()
