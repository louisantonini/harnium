"""Transparency check comparing native `agy` interactive launch against `harnctl antigravity cli launch`."""
MEMBERS = ["launch.interactive"]

import copy
import json
from pathlib import Path
import re
import secrets
import signal
import sys
import tempfile

from verification.fixtures.antigravity.loopback_fixture import (
    HoldableGeminiServer,
    UUID_RE,
    isolated_env,
    seed_gemini_cli_home,
)
from verification.fixtures.antigravity.tui_fixture import run_tui

SCRIPT_DEADLINE_S = 90
LOCAL_TIME_RE = re.compile(r"(The current local time is: )[^\n.]+")
EXPECTED_HOOKS = ["SessionStart", "PreInvocation", "PostInvocation", "Stop"]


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


def _normalize(obj: object, home_str: str, cid: str) -> object:
    """Normalize isolated home, turn conversationId, and local-time stamp without broad UUID scrubbing."""
    if isinstance(obj, str):
        return LOCAL_TIME_RE.sub(r"\1<TIMESTAMP>", obj.replace(home_str, "<HOME>").replace(cid, "<CONVERSATION_ID>"))
    if isinstance(obj, list):
        return [_normalize(v, home_str, cid) for v in obj]
    if isinstance(obj, dict):
        return {k: _normalize(v, home_str, cid) for k, v in obj.items()}
    return obj


def _collect_observation(
    cmd: list[str | Path], *, home: Path, tmp: Path, project: Path, srv: HoldableGeminiServer,
    hook_log: Path, prompt_text: str, response_text: str, instruction_marker: str,
) -> dict:
    """Run one isolated interactive session and return normalized hooks, requests, and screen flags."""
    hook_start = len(hook_log.read_text(encoding="utf-8").splitlines()) if hook_log.exists() else 0
    env = isolated_env(home, tmp, base_url=srv.url, term="xterm-256color")
    screen_text, reqs = run_tui(
        cmd, cwd=project, env=env, srv=srv, type_prompt=prompt_text,
        expect_bytes=(prompt_text.encode("utf-8"), response_text.encode("utf-8")),
        exit_mode="exit", timeout=25.0,
    )
    raw_hooks = [json.loads(line) for line in hook_log.read_text(encoding="utf-8").splitlines()[hook_start:] if line.strip()]
    hook_names = [ev.get("hookEventName") for ev in raw_hooks]
    assert hook_names == EXPECTED_HOOKS, f"unexpected hook sequence: {hook_names}"
    cids = {ev.get("conversationId", "") for ev in raw_hooks}
    assert len(cids) == 1 and UUID_RE.fullmatch(next(iter(cids))), f"expected single UUID conversationId, got {sorted(cids)}"
    cid = next(iter(cids))

    assert all(isinstance(body, dict) for _, body in reqs), "expected JSON object request bodies"
    main_reqs = [(p, b) for p, b in reqs if "flash-lite" not in p]
    assert len(main_reqs) == 1, f"expected 1 main request, got {[p for p, _ in reqs]}"
    main_body = main_reqs[0][1]
    assert prompt_text in json.dumps(main_body.get("contents", [])), "typed prompt missing from main request"
    assert instruction_marker in json.dumps(main_body.get("systemInstruction", {})), "AGENTS.md marker missing from main request"
    assert response_text in screen_text, "loopback response missing from PTY screen"

    home_str = str(home)
    return {
        "hooks": _normalize(raw_hooks, home_str, cid),
        "requests": [{"path": path, "body": _normalize(body, home_str, cid)} for path, body in reqs],
        "prompt_seen": prompt_text in screen_text,
        "response_seen": response_text in screen_text,
    }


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
    """Assert native and wrapped observations match across hooks, requests, and PTY output."""
    assert native["prompt_seen"] and wrapped["prompt_seen"], "typed prompt missing from PTY screen"
    assert native["response_seen"] and wrapped["response_seen"], "loopback response missing from PTY screen"
    _diff_sequence("hook", native["hooks"], wrapped["hooks"], lambda h: h.get("hookEventName"))
    _diff_sequence("request", native["requests"], wrapped["requests"], lambda r: r["path"], lambda r: r["body"])


def verify_negative_controls(native: dict, wrapped: dict, prompt_text: str) -> None:
    """Confirm `compare_observations` rejects dropped-hook and altered-prompt perturbations."""
    dropped_hook = copy.deepcopy(wrapped)
    dropped_hook["hooks"].pop()

    altered_prompt = copy.deepcopy(wrapped)
    for req in altered_prompt["requests"]:
        if "flash-lite" not in req["path"]:
            req["body"]["contents"] = json.loads(json.dumps(req["body"]["contents"]).replace(prompt_text, "ALTERED_PROMPT"))

    for label, perturbed in (("dropped_hook", dropped_hook), ("altered_prompt", altered_prompt)):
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
        prompt_text, response_text = f"TR_PROMPT_{secrets.token_hex(4)}", f"TR_LOOPBACK_{secrets.token_hex(4)}"
        instruction_marker = f"WORKSPACE_RULE_{secrets.token_hex(4)}"

        with tempfile.TemporaryDirectory(prefix="harnctl-tr-launch-") as work, HoldableGeminiServer(response_text=response_text) as srv:
            root = Path(work).resolve()
            tmp, project = root / "tmp", root / "project"
            modes = (("native", ["agy"]), ("wrapped", [binary, "antigravity", *trace_args, "cli", "launch"]))
            for d in (tmp, project):
                d.mkdir()
            for m, _ in modes:
                seed_gemini_cli_home(root / f"home_{m}")

            (project / "AGENTS.md").write_text(f"{instruction_marker}\n", encoding="utf-8")
            hook_log, hook_script = root / "hook_events.jsonl", root / "hook_logger.py"
            _make_hook_logger(hook_script, hook_log)
            hooks_file = project / ".agents" / "hooks.json"
            hooks_file.parent.mkdir(parents=True)
            hooks_file.write_text(
                json.dumps({"preexisting": {name: [{"type": "command", "command": str(hook_script)}] for name in EXPECTED_HOOKS}}),
                encoding="utf-8",
            )

            obs = {
                mode: _collect_observation(
                    cmd, home=root / f"home_{mode}", tmp=tmp, project=project, srv=srv,
                    hook_log=hook_log, prompt_text=prompt_text, response_text=response_text,
                    instruction_marker=instruction_marker,
                )
                for mode, cmd in modes
            }
            compare_observations(obs["native"], obs["wrapped"])
            verify_negative_controls(obs["native"], obs["wrapped"], prompt_text)
    finally:
        signal.alarm(0)


if __name__ == "__main__":
    main()
