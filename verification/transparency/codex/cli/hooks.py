"""Transparency check for codex cli launch --on SessionStart --trust-hooks."""

MEMBERS = ["launch.control.on"]

import json
from pathlib import Path
import re
import secrets
import shutil
import sys

sys.dont_write_bytecode = True

import verification.fixtures.codex.codex_fixture as fx_mod

import verification.fixtures.codex.temp_hooks_fixture as th_mod


TUI_OK = "transparency-tui-ok"
PERMS_RE = re.compile(r"`sandbox_mode` is `([^`]+)`.*?Approval policy is currently (\S+?)\.", re.S)


def hook_seq(dev_texts: list[str], markers: dict[str, str]) -> list[str]:
    """Return logical hook names in exact developer-message order and multiplicity."""
    seq: list[str] = []
    for text in dev_texts:
        hits = []
        for marker, name in markers.items():
            start = 0
            while (idx := text.find(marker, start)) != -1:
                hits.append((idx, name))
                start = idx + len(marker)
        seq.extend(name for _, name in sorted(hits))
    return seq


def run_probe(binary: Path, codex_bin: Path, trace: Path, prompt: str, extra_tag: str, *, wrapped: bool) -> dict:
    """Run one isolated native or harnctl-wrapped interactive Codex PTY session."""
    with th_mod.TempHooksFixture(default_text=TUI_OK) as fx:
        base_hooks = (
            ("base_ss1", "SessionStart", "session-start", "BASE_SS1", "base_ss_1"),
            ("base_ss2", "SessionStart", "session-start", "BASE_SS2", "base_ss_2"),
            ("base_ups", "UserPromptSubmit", "user-prompt-submit", "BASE_UPS", "base_ups"),
        )
        markers: dict[str, str] = {}
        base_logs: list[Path] = []
        for slug, event, subcmd, prefix, label in base_hooks:
            _, cmd, log, marker = fx.make_hook(slug, event, prefix, expected_cwd=fx.proj_a)
            res = fx.run_cli(binary, [
                "codex", "app-server", "hooks", subcmd, "--codex-home", str(fx.codex_home),
                "--project", str(fx.proj_a), "--command", cmd, "--trust",
            ])
            assert res.returncode == 0, res.stderr
            markers[marker] = label
            base_logs.append(log)
        fx.baseline_config_bytes = fx.config_path.read_bytes()

        extra_log, extra_marker = None, None
        target, args = codex_bin, ["--no-daemon", "--no-alt-screen"]
        if wrapped:
            _, extra_cmd, extra_log, extra_marker = fx.make_hook(
                "extra_ss", "SessionStart", extra_tag, expected_cwd=fx.proj_a
            )
            markers[extra_marker] = "extra_ss"
            target = binary
            args = ["codex", f"--trace={trace}", "cli", "launch", "--on", "SessionStart", extra_cmd, "--trust-hooks", "--", *args]

        banner = f"OpenAI Codex (v{fx_mod.REVISION})"
        clean, alive, _ = fx.run_pty_launch(
            target, args, cwd=fx.proj_a, expect_bytes=(banner.encode(), TUI_OK.encode()),
            send_when_seen=(banner.encode(), (prompt.encode(), b"\r")), wait_for_requests=1,
        )
        fx.assert_invariants(allow_tui=True)

        reqs = [r for r in fx.server.requests if prompt in r.input_texts(role="user")]
        assert len(reqs) == 1, f"expected 1 request for {prompt!r}, got {len(reqs)}"
        req = reqs[0]
        dev_texts = req.input_texts(role="developer")
        th_mod.assert_markers_in_request(
            req, present=(extra_marker,) if wrapped else (), absent=() if wrapped else (extra_tag,),
        )
        perms_match = next((m for t in dev_texts if "<permissions instructions>" in t and (m := PERMS_RE.search(t))), None)
        return {
            "alive": alive,
            "banner_ok": banner in clean,
            "tui_ok": TUI_OK in clean,
            "originator": req.headers.get("originator"),
            "model": req.body.get("model"),
            "reasoning": req.body.get("reasoning"),
            "tools": [t.get("name") or t.get("type") for t in req.body.get("tools", [])],
            "perms": perms_match.groups() if perms_match else None,
            "user_prompts": [t for t in req.input_texts(role="user") if t == prompt],
            "base_calls": [len(th_mod.read_jsonl(p)) for p in base_logs],
            "extra_calls": len(th_mod.read_jsonl(extra_log)) if extra_log else 0,
            "seq": hook_seq(dev_texts, markers),
            "extra_in_dev": bool(extra_marker and extra_marker in "\n".join(dev_texts)),
            "extra_in_body": extra_tag in json.dumps(req.body),
        }


def compare_observations(native: dict, wrapped: dict) -> None:
    """Assert native baseline parity and scoped extra-hook delivery in wrapped mode."""
    expected = ["base_ss_1", "base_ss_2", "base_ups"]
    assert native["base_calls"] == [1, 1, 1] and native["seq"] == expected, (native["base_calls"], native["seq"])
    assert wrapped["base_calls"] == native["base_calls"], (native["base_calls"], wrapped["base_calls"])
    assert [n for n in wrapped["seq"] if n != "extra_ss"] == expected, wrapped["seq"]
    assert native["extra_calls"] == 0 and not native["extra_in_body"], native
    assert wrapped["extra_calls"] == 1 and wrapped["extra_in_dev"] and wrapped["seq"].count("extra_ss") == 1, wrapped
    assert native["alive"] and native["banner_ok"] and native["tui_ok"], native
    assert len(native["user_prompts"]) == 1 and native["tools"] and native["model"] and native["originator"] and native["perms"], native
    for key in ("alive", "banner_ok", "tui_ok", "originator", "model", "reasoning", "tools", "perms", "user_prompts"):
        assert wrapped[key] == native[key], f"{key}: native={native[key]!r} wrapped={wrapped[key]!r}"


def main() -> None:
    binary = Path(sys.argv[1]).resolve(strict=True)
    trace = Path(sys.argv[2]).resolve()
    codex_which = shutil.which("codex")
    assert codex_which, "codex binary not found on PATH"
    codex_bin = Path(codex_which).resolve(strict=True)
    prompt = f"transparency-probe-{secrets.token_hex(4)}"
    extra_tag = f"TRANSPARENCY_EXTRA_SS_{secrets.token_hex(4)}"
    native = run_probe(binary, codex_bin, trace, prompt, extra_tag, wrapped=False)
    wrapped = run_probe(binary, codex_bin, trace, prompt, extra_tag, wrapped=True)
    compare_observations(native, wrapped)


if __name__ == "__main__":
    main()
