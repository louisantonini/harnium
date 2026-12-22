"""Check native /skills discovery in an isolated home with direct native comparison."""
MEMBERS = ["extensions.skill.discover"]

import json
from pathlib import Path
import secrets
import signal
import subprocess
import sys
import tempfile

from verification.fixtures.filesystem_fixture import snapshot
from verification.fixtures.antigravity.loopback_fixture import (
    HoldableGeminiServer,
    descendants_of,
    isolated_env,
    normalized_home_entries,
    seed_gemini_cli_home,
    wait_child,
    wait_for_exit,
)


def main() -> None:
    binary = Path(sys.argv[1]).resolve(strict=True)
    trace_path = Path(sys.argv[2]).resolve()
    cli = [binary, "antigravity", f"--trace={trace_path}"]
    skill_name = f"probe-{secrets.token_hex(6)}"

    with tempfile.TemporaryDirectory(prefix="harnctl-cu-skills-") as work, HoldableGeminiServer() as srv:
        root = Path(work).resolve()
        home_wrapped = root / "home_wrapped"
        home_native = root / "home_native"
        tmp = root / "tmp"
        project = root / "project"
        other = root / "other"
        for d in (home_wrapped, home_native, tmp, project, other):
            d.mkdir()
        seed_gemini_cli_home(home_wrapped)
        seed_gemini_cli_home(home_native)

        skill_file = project / ".agents" / "skills" / skill_name / "SKILL.md"
        skill_file.parent.mkdir(parents=True)
        skill_file.write_text(f"---\nname: {skill_name}\ndescription: Scope check.\n---\nNo actions.\n", encoding="utf-8")
        (other / "keep.txt").write_text("untouched\n", encoding="utf-8")

        env_wrapped = isolated_env(home_wrapped, tmp, base_url=srv.url)
        env_native = isolated_env(home_native, tmp, base_url=srv.url)
        before_project, before_other = snapshot(project), snapshot(other)

        # Direct native baseline without harnctl.
        native_proc = subprocess.run(
            ["agy", "--print", "/skills", "--output-format", "json", "--print-timeout", "15s"],
            cwd=project,
            env=env_native,
            stdin=subprocess.DEVNULL,
            capture_output=True,
            text=True,
            timeout=25,
            check=True,
        )
        native_reply = json.loads(native_proc.stdout)
        assert native_reply["num_turns"] == 0 and native_reply["conversation_id"] == ""
        native_skills = native_reply["command"]["data"]["skills"]
        assert any(s["name"] == skill_name for s in native_skills), native_skills

        # Signal lifecycle + normal discovery via harnctl.
        wrapped_skills = None
        for sig in (signal.SIGTERM, signal.SIGKILL, None):
            pid = None
            with subprocess.Popen(
                [*cli, "extensions", "skill", "discover", "--project", project],
                env=env_wrapped,
                cwd=root,
                stdin=subprocess.DEVNULL,
                stdout=subprocess.PIPE,
                stderr=subprocess.PIPE,
            ) as proc:
                try:
                    pid = wait_child(proc, "--print")
                    if sig:
                        proc.send_signal(sig)
                    out, err = proc.communicate(timeout=30)
                    assert proc.returncode == (-sig if sig else 0), err
                    if not sig:
                        record = json.loads(out)
                        assert record["meta"]["binding"] == "extensions.skill.discover", record["meta"]
                        result = record["result"]
                        assert result["project"] == str(project), result
                        wrapped_skills = result["skills"]
                finally:
                    if proc.poll() is None:
                        proc.kill()
                        proc.wait(timeout=5)
            if pid is not None:
                wait_for_exit(pid)
            assert not descendants_of(proc.pid)
            assert not list(tmp.glob("harnctl-*"))
            assert snapshot(project) == before_project and snapshot(other) == before_other

        def norm_skills(skills: list[dict], home: Path) -> list[dict]:
            return [{**s, "path": s["path"].replace(str(home), "<HOME>")} for s in skills]

        assert norm_skills(wrapped_skills, home_wrapped) == norm_skills(native_skills, home_native), (
            wrapped_skills,
            native_skills,
        )

        # Verify project isolation against sibling workspace without skill.
        other_out = subprocess.check_output(
            [*cli, "extensions", "skill", "discover", "--project", other],
            env=env_wrapped,
            cwd=root,
            stdin=subprocess.DEVNULL,
            timeout=25,
        )
        other_res = json.loads(other_out)["result"]
        assert other_res["project"] == str(other)
        assert not any(s["name"] == skill_name for s in other_res["skills"]), other_res["skills"]

        # Verify zero model requests were sent and home writes match native agy.
        assert srv.requests == [], f"unexpected model requests during /skills: {srv.requests}"
        wrapped_home = normalized_home_entries(home_wrapped)
        native_home = normalized_home_entries(home_native)
        assert wrapped_home == native_home, (
            f"home write mismatch: extra={sorted(wrapped_home - native_home)} missing={sorted(native_home - wrapped_home)}"
        )
        assert snapshot(project) == before_project and snapshot(other) == before_other


if __name__ == "__main__":
    main()
