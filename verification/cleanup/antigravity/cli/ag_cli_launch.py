"""Check CLI interactive launch and session controls in an isolated PTY with loopback Gemini and native parity."""
MEMBERS = [
    "launch.interactive",
    "launch.model",
    "launch.mode",
    "launch.effort",
    "launch.sandbox",
    "launch.log-file",
    "launch.prompt-interactive",
    "session.continue",
    "session.resume",
    "session.project.select",
]

import json
import os
from pathlib import Path
import signal
import subprocess
import sys
import tempfile
import time

from verification.fixtures.antigravity.loopback_fixture import (
    HoldableGeminiServer,
    isolated_env,
    normalized_home_entries,
    seed_gemini_cli_home,
)
from verification.fixtures.antigravity.tui_fixture import run_tui
from verification.fixtures.filesystem_fixture import snapshot

SCRIPT_DEADLINE_S = 160


def latest_cli_log(home: Path) -> str:
    logs = sorted((home / ".gemini" / "antigravity-cli" / "log").glob("cli-*.log"))
    assert logs, "expected native cli-*.log"
    return logs[-1].read_text(encoding="utf-8", errors="replace")


def main() -> None:
    def _on_alarm(signum, frame):
        raise TimeoutError(f"ag_cli_launch exceeded {SCRIPT_DEADLINE_S}s deadline")

    signal.signal(signal.SIGALRM, _on_alarm)
    signal.alarm(SCRIPT_DEADLINE_S)
    try:
        binary = Path(sys.argv[1]).resolve(strict=True)
        trace_path = Path(sys.argv[2]).resolve()
        cli = [binary, "antigravity", f"--trace={trace_path}", "cli", "launch"]
        setup_cli = [binary, "antigravity", "cli", "launch"]

        with (
            tempfile.TemporaryDirectory(prefix="harnctl-cu-launch-") as work,
            HoldableGeminiServer(response_text="TUI_LOOPBACK_OK") as srv,
        ):
            root = Path(work).resolve()
            home_wrapped = root / "home_wrapped"
            home_native = root / "home_native"
            tmp = root / "tmp"
            project = root / "project"
            for d in (home_wrapped, home_native, tmp, project):
                d.mkdir()
            (project / "marker.txt").write_text("keep-unchanged\n", encoding="utf-8")
            seed_gemini_cli_home(home_wrapped)
            seed_gemini_cli_home(home_native)

            env_wrapped = isolated_env(home_wrapped, tmp, base_url=srv.url, term="xterm-256color")
            env_native = isolated_env(home_native, tmp, base_url=srv.url, term="xterm-256color")
            before_project = snapshot(project)

            # 1. Bare native vs wrapped interactive launch + normal /exit, SIGINT, SIGTERM, SIGKILL, disconnect.
            _, nat_reqs = run_tui(["agy"], cwd=project, env=env_native, srv=srv, exit_mode="exit")
            assert nat_reqs == [], nat_reqs
            for mode in ("exit", "sigint", "sigterm", "sigkill", "disconnect"):
                _, reqs = run_tui(cli, cwd=project, env=env_wrapped, srv=srv, exit_mode=mode)
                assert reqs == [], reqs
            wrapped_home = normalized_home_entries(home_wrapped)
            native_home = normalized_home_entries(home_native)
            assert wrapped_home == native_home, (
                f"home write mismatch: extra={sorted(wrapped_home - native_home)} missing={sorted(native_home - wrapped_home)}"
            )

            # 2. launch.model alone (observed in loopback HTTP path + TUI) + fresh non-leak check.
            _, baseline = run_tui(
                ["agy"], cwd=project, env=env_native, srv=srv, type_prompt="DEFAULT_MODEL",
                expect_bytes=(b"TUI_LOOPBACK_OK",), exit_mode="exit",
            )
            default_paths = {p.split(":", 1)[0] for p, _ in baseline if "/models/" in p and "flash-lite" not in p}
            assert len(default_paths) == 1, baseline
            out_model, reqs_model = run_tui(
                [*cli, "--model", "gemini-4-hydrogen"],
                cwd=project,
                env=env_wrapped,
                srv=srv,
                type_prompt="MODEL_PROBE",
                expect_bytes=(b"Gemini 4 Hydrogen", b"TUI_LOOPBACK_OK"),
                exit_mode="exit",
            )
            assert any("/v1beta/models/gemini-4-hydrogen:" in p for p, _ in reqs_model), reqs_model
            assert "Gemini 4 Hydrogen" in out_model
            _, reqs_after_model = run_tui(
                setup_cli,
                cwd=project,
                env=env_wrapped,
                srv=srv,
                type_prompt="AFTER_MODEL",
                expect_bytes=(b"TUI_LOOPBACK_OK",),
                exit_mode="sigterm",
            )
            assert {p.split(":", 1)[0] for p, _ in reqs_after_model if "/models/" in p and "flash-lite" not in p} == default_paths
            assert not any("gemini-4-hydrogen" in p for p, _ in reqs_after_model), reqs_after_model

            # 3. launch.mode alone (observed in TUI) + fresh non-leak check.
            out_mode, _ = run_tui(
                [*cli, "--mode", "plan"],
                cwd=project,
                env=env_wrapped,
                srv=srv,
                expect_bytes=(b"Plan mode: research & plan only",),
                exit_mode="sigterm",
            )
            assert "Plan mode: research & plan only" in out_mode
            out_after_mode, _ = run_tui(setup_cli, cwd=project, env=env_wrapped, srv=srv, exit_mode="sigkill")
            assert "Plan mode: research & plan only" not in out_after_mode

            # Compare a non-default effort with the same native launch, then a fresh default.
            def thinking(reqs):
                main = [b for p, b in reqs if "flash-lite" not in p and isinstance(b, dict)]
                return main[-1]["generationConfig"]["thinkingConfig"]

            default_thinking = thinking(baseline)
            for effort in ("high", "low"):
                _, native_effort = run_tui(
                    ["agy", "--effort", effort], cwd=project, env=env_native, srv=srv,
                    type_prompt="EFFORT_PROBE", expect_bytes=(b"TUI_LOOPBACK_OK",), exit_mode="exit",
                )
                if thinking(native_effort) != default_thinking:
                    break
            else:
                raise AssertionError("Neither native effort changed the model request")
            out_effort, reqs_effort = run_tui(
                [*cli, "--effort", effort],
                cwd=project,
                env=env_wrapped,
                srv=srv,
                type_prompt="EFFORT_PROBE",
                expect_bytes=(effort.encode(), b"TUI_LOOPBACK_OK"),
                exit_mode="sigkill",
            )
            assert thinking(reqs_effort) == thinking(native_effort)
            assert f"· {effort}" in out_effort
            _, reqs_after_effort = run_tui(
                setup_cli,
                cwd=project,
                env=env_wrapped,
                srv=srv,
                type_prompt="AFTER_EFFORT",
                expect_bytes=(b"TUI_LOOPBACK_OK",),
                exit_mode="sigterm",
            )
            assert thinking(reqs_after_effort) == default_thinking

            # 5. launch.sandbox alone (observed in native CLI log + settings.json unmutated) + fresh non-leak check.
            settings_before = (home_wrapped / ".gemini" / "antigravity-cli" / "settings.json").read_bytes()
            run_tui([*cli, "--sandbox"], cwd=project, env=env_wrapped, srv=srv, exit_mode="sigterm")
            assert "--sandbox: enabling terminal sandbox for this session" in latest_cli_log(home_wrapped)
            assert (home_wrapped / ".gemini" / "antigravity-cli" / "settings.json").read_bytes() == settings_before
            run_tui(setup_cli, cwd=project, env=env_wrapped, srv=srv, exit_mode="sigterm")
            assert "--sandbox: enabling terminal sandbox" not in latest_cli_log(home_wrapped)

            # 6. launch.log-file alone (created + populated) + fresh non-leak check.
            explicit_log = root / "explicit-launch.log"
            run_tui([*cli, "--log-file", str(explicit_log)], cwd=project, env=env_wrapped, srv=srv, exit_mode="sigterm")
            assert explicit_log.is_file() and "CLI startup completed" in explicit_log.read_text(encoding="utf-8", errors="replace")
            explicit_log.unlink()
            run_tui(setup_cli, cwd=project, env=env_wrapped, srv=srv, exit_mode="sigterm")
            assert not explicit_log.exists()

            # 7. launch.prompt-interactive alone + fresh bare launch sends 0 requests.
            out_pi, reqs_pi = run_tui(
                [*cli, "--prompt-interactive", "PROMPT_INTERACTIVE_PROBE"],
                cwd=project,
                env=env_wrapped,
                srv=srv,
                expect_bytes=(b"PROMPT_INTERACTIVE_PROBE", b"TUI_LOOPBACK_OK"),
                exit_mode="sigterm",
            )
            assert any("PROMPT_INTERACTIVE_PROBE" in json.dumps(b) for _, b in reqs_pi), reqs_pi
            assert "TUI_LOOPBACK_OK" in out_pi
            _, reqs_after_pi = run_tui(setup_cli, cwd=project, env=env_wrapped, srv=srv, exit_mode="sigterm")
            assert reqs_after_pi == [], reqs_after_pi

            # 8. session.continue & session.resume (seed two conversations without trace credit).
            cid1 = json.loads(
                subprocess.check_output(
                    ["agy", "--print=SEED_FIRST_CONV", "--output-format=json", "--print-timeout=15s"],
                    cwd=project,
                    env=env_wrapped,
                    stdin=subprocess.DEVNULL,
                    text=True,
                    timeout=20,
                )
            )["conversation_id"]
            time.sleep(0.05)
            cid2 = json.loads(
                subprocess.check_output(
                    ["agy", "--print=SEED_SECOND_CONV", "--output-format=json", "--print-timeout=15s"],
                    cwd=project,
                    env=env_wrapped,
                    stdin=subprocess.DEVNULL,
                    text=True,
                    timeout=20,
                )
            )["conversation_id"]
            conv_dir = home_wrapped / ".gemini" / "antigravity-cli" / "conversations"
            db1_before = (conv_dir / f"{cid1}.db").read_bytes()

            out_cont, _ = run_tui(
                [*cli, "--continue"],
                cwd=project,
                env=env_wrapped,
                srv=srv,
                expect_bytes=(b"SEED_SECOND_CONV",),
                exit_mode="sigterm",
            )
            assert "SEED_SECOND_CONV" in out_cont
            assert (conv_dir / f"{cid1}.db").read_bytes() == db1_before, "continue mutated earlier conversation"

            db2_before = (conv_dir / f"{cid2}.db").read_bytes()
            out_res, _ = run_tui(
                [*cli, "--resume", cid1],
                cwd=project,
                env=env_wrapped,
                srv=srv,
                expect_bytes=(b"SEED_FIRST_CONV",),
                exit_mode="sigterm",
            )
            assert "SEED_FIRST_CONV" in out_res
            assert (conv_dir / f"{cid2}.db").read_bytes() == db2_before, "resume mutated sibling conversation"

            # 9. session.project.select alone + fresh default-cli-project restoration.
            proj_alpha = home_wrapped / ".gemini" / "config" / "projects" / "proj-alpha.json"
            proj_alpha.write_text(json.dumps({"id": "proj-alpha", "name": "Alpha Project", "projectResources": {}}), encoding="utf-8")
            run_tui([*cli, "--project", "proj-alpha"], cwd=project, env=env_wrapped, srv=srv, exit_mode="sigterm")
            alpha_log = latest_cli_log(home_wrapped)
            assert "Backend project ID updated dynamically to: proj-alpha" in alpha_log, alpha_log
            run_tui(setup_cli, cwd=project, env=env_wrapped, srv=srv, exit_mode="sigterm")
            assert "Backend project ID updated dynamically to: default-cli-project" in latest_cli_log(home_wrapped)

            assert snapshot(project) == before_project
            assert not list(tmp.glob("harnctl-*"))

            # Verify individual trace receipts without bundled controls.
            records = [json.loads(line) for line in trace_path.read_text(encoding="utf-8").splitlines() if line.strip()]
            for expected_controls in (
                [],
                ["launch.model"],
                ["launch.mode"],
                ["launch.effort"],
                ["launch.sandbox"],
                ["launch.log-file"],
                ["launch.prompt-interactive"],
                ["session.continue"],
                ["session.resume"],
                ["session.project.select"],
            ):
                assert any(
                    r.get("binding") == "launch.interactive"
                    and r.get("outcome") == "handoff_requested"
                    and r.get("controls") == expected_controls
                    for r in records
                ), (expected_controls, records)
    finally:
        signal.alarm(0)


if __name__ == "__main__":
    main()
