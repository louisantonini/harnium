"""Scoped Codex read-only skills/list verification over disposable stdio App Server."""

MEMBERS = ['protocol.skills.list']

import json
import os
from pathlib import Path
import stat
import subprocess
import sys
import tempfile

binary = Path(sys.argv[1]).resolve(strict=True)
trace_arg = Path(sys.argv[2]).resolve() if len(sys.argv) > 2 else None


def run_cli(args, *, env, cwd):
    return subprocess.run(
        [binary, *args],
        cwd=cwd,
        env=env,
        timeout=30,
        capture_output=True,
        text=True,
    )


def write_skill(base_dir: Path, folder: str, name: str, description: str, body: str = "Instructions."):
    skill_dir = base_dir / folder
    skill_dir.mkdir(parents=True, exist_ok=True)
    skill_file = skill_dir / "SKILL.md"
    skill_file.write_text(
        f"---\nname: {name}\ndescription: {description}\n---\n\n{body}\n",
        encoding="utf-8",
    )
    return skill_file.resolve()


with tempfile.TemporaryDirectory() as tmp:
    root = Path(tmp).resolve()
    home = root / "home"
    codex_home = root / "codex_home"
    tmpdir = root / "tmp"
    proj_a = root / "proj-a"
    proj_b = root / "proj-b"
    proj_empty = root / "proj-empty"
    proj_broken = root / "proj-broken"
    proj_a_link = root / "proj-a-link"
    regular_file = root / "not-a-dir.txt"

    for p in (home, codex_home, tmpdir, proj_a, proj_b, proj_empty, proj_broken):
        p.mkdir()
    proj_a_link.symlink_to(proj_a)
    regular_file.write_text("file", encoding="utf-8")

    # Isolated offline config: no external traffic, no OAuth/login, no host state.
    (codex_home / "config.toml").write_text(
        f"""
model_provider = "local_mock"
model = "default-local-model"
check_for_update_on_startup = false

[analytics]
enabled = false

[feedback]
enabled = false

[model_providers.local_mock]
name = "Local Mock"
base_url = "http://127.0.0.1:1/v1"
requires_openai_auth = false

[projects."{proj_a}"]
trust_level = "trusted"

[projects."{proj_b}"]
trust_level = "trusted"

[projects."{proj_empty}"]
trust_level = "trusted"

[projects."{proj_broken}"]
trust_level = "trusted"
""",
        encoding="utf-8",
    )

    # Create isolated local repo skills in proj-a and proj-b, a user skill in CODEX_HOME,
    # and a malformed skill in proj-broken.
    alpha_path = write_skill(
        proj_a / ".agents" / "skills",
        "alpha-local-skill",
        "alpha-local-skill",
        "Alpha isolated project skill",
    )
    beta_path = write_skill(
        proj_b / ".agents" / "skills",
        "beta-unrelated-skill",
        "beta-unrelated-skill",
        "Beta unrelated project skill",
    )
    user_path = write_skill(
        codex_home / "skills",
        "isolated-user-skill",
        "isolated-user-skill",
        "Isolated user skill",
    )
    broken_dir = proj_broken / ".agents" / "skills" / "broken-skill"
    broken_dir.mkdir(parents=True)
    broken_path = (broken_dir / "SKILL.md").resolve()
    broken_path.write_text("---\nname: [unclosed\n---\n", encoding="utf-8")

    env = dict(
        PATH=os.environ["PATH"],
        HOME=str(home),
        TMPDIR=str(tmpdir),
        CODEX_HOME=str(codex_home),
    )

    # 1. Command help exposes explicit --project and --force-reload.
    help_proc = run_cli(["codex", "app-server", "skills", "list", "--help"], env=env, cwd=proj_empty)
    assert help_proc.returncode == 0, help_proc.stderr
    assert "Usage: app-server skills list" in help_proc.stdout
    assert "--project <DIR>" in help_proc.stdout
    assert "--force-reload" in help_proc.stdout
    assert not help_proc.stderr

    # 2. List skills for proj-a (even when CLI cwd is proj-empty) and emit trace receipt.
    trace_file = trace_arg if trace_arg is not None else root / "trace.jsonl"
    if not trace_file.exists():
        trace_file.touch(mode=0o600)
    list_a = run_cli(
        ["codex", f"--trace={trace_file}", "app-server", "skills", "list", "--project", str(proj_a)],
        env=env,
        cwd=proj_empty,
    )
    assert list_a.returncode == 0, (list_a.stdout, list_a.stderr)
    assert not list_a.stderr
    payload_a = json.loads(list_a.stdout)
    assert payload_a["meta"] == {
        "harness": "codex",
        "namespace": "app-server", "binding": "protocol.skills.list",
        "implementation": "app-server",
        "outcome": "observed",
    }
    data_a = payload_a["result"]["data"]
    assert len(data_a) == 1
    entry_a = data_a[0]
    assert Path(entry_a["cwd"]).resolve() == proj_a
    assert entry_a["errors"] == []

    skills_a = {s["name"]: s for s in entry_a["skills"]}
    assert "alpha-local-skill" in skills_a, skills_a.keys()
    assert skills_a["alpha-local-skill"]["description"] == "Alpha isolated project skill"
    assert skills_a["alpha-local-skill"]["scope"] == "repo"
    assert skills_a["alpha-local-skill"]["enabled"] is True
    assert Path(skills_a["alpha-local-skill"]["path"]).resolve() == alpha_path

    assert "isolated-user-skill" in skills_a, skills_a.keys()
    assert skills_a["isolated-user-skill"]["scope"] == "user"
    assert skills_a["isolated-user-skill"]["enabled"] is True
    assert Path(skills_a["isolated-user-skill"]["path"]).resolve() == user_path

    assert "beta-unrelated-skill" not in skills_a, "unrelated project skill leaked into proj-a"

    # 3. List skills for proj-b: discovers beta-unrelated-skill and excludes alpha-local-skill.
    list_b = run_cli(
        ["codex", "app-server", "skills", "list", "--project", str(proj_b)],
        env=env,
        cwd=proj_a,
    )
    assert list_b.returncode == 0, (list_b.stdout, list_b.stderr)
    entry_b = json.loads(list_b.stdout)["result"]["data"][0]
    assert Path(entry_b["cwd"]).resolve() == proj_b
    skills_b = {s["name"]: s for s in entry_b["skills"]}
    assert "beta-unrelated-skill" in skills_b, skills_b.keys()
    assert skills_b["beta-unrelated-skill"]["scope"] == "repo"
    assert Path(skills_b["beta-unrelated-skill"]["path"]).resolve() == beta_path
    assert "alpha-local-skill" not in skills_b, "unrelated project skill leaked into proj-b"

    # 4. List skills for proj-empty: excludes both unrelated project skills.
    list_empty = run_cli(
        ["codex", "app-server", "skills", "list", "--project", str(proj_empty)],
        env=env,
        cwd=proj_a,
    )
    assert list_empty.returncode == 0, (list_empty.stdout, list_empty.stderr)
    entry_empty = json.loads(list_empty.stdout)["result"]["data"][0]
    assert Path(entry_empty["cwd"]).resolve() == proj_empty
    names_empty = {s["name"] for s in entry_empty["skills"]}
    assert "alpha-local-skill" not in names_empty
    assert "beta-unrelated-skill" not in names_empty

    # 5. Symlinked --project and --force-reload resolve to canonical proj-a cleanly.
    list_link = run_cli(
        ["codex", "app-server", "skills", "list", "--project", str(proj_a_link), "--force-reload"],
        env=env,
        cwd=proj_empty,
    )
    assert list_link.returncode == 0, (list_link.stdout, list_link.stderr)
    entry_link = json.loads(list_link.stdout)["result"]["data"][0]
    assert Path(entry_link["cwd"]).resolve() == proj_a
    names_link = {s["name"] for s in entry_link["skills"]}
    assert "alpha-local-skill" in names_link
    assert "beta-unrelated-skill" not in names_link

    # 6. Malformed SKILL.md surfaces in entry errors without failing the read-only list.
    list_broken = run_cli(
        ["codex", "app-server", "skills", "list", "--project", str(proj_broken)],
        env=env,
        cwd=proj_empty,
    )
    assert list_broken.returncode == 0, (list_broken.stdout, list_broken.stderr)
    entry_broken = json.loads(list_broken.stdout)["result"]["data"][0]
    assert Path(entry_broken["cwd"]).resolve() == proj_broken
    error_paths = [Path(err["path"]).resolve() for err in entry_broken["errors"]]
    assert broken_path in error_paths, entry_broken["errors"]
    assert all(isinstance(err["message"], str) and err["message"] for err in entry_broken["errors"])

    # 7. Rejected inputs fail cleanly.
    for bad_args in (
        ["codex", "app-server", "skills", "list"],
        ["codex", "app-server", "skills", "list", "--project", ""],
        ["codex", "app-server", "skills", "list", "--project", str(root / "missing-dir")],
        ["codex", "app-server", "skills", "list", "--project", str(regular_file)],
    ):
        bad = run_cli(bad_args, env=env, cwd=proj_empty)
        assert bad.returncode != 0, (bad_args, bad.stdout, bad.stderr)
        assert not bad.stdout

    # 8. Version gating rejects mismatched Codex revision before spawning App Server.
    fake_bin = root / "fake-bin"
    fake_bin.mkdir()
    calls = root / "fake-calls.jsonl"
    fake_codex = fake_bin / "codex"
    fake_codex.write_text(
        f"""#!{sys.executable}
import json, sys
if sys.argv[1:] == ["--version"]:
    print("codex-cli 0.178.0")
    sys.exit(0)
with open({str(calls)!r}, "a", encoding="utf-8") as fh:
    fh.write(json.dumps(sys.argv[1:]) + "\\n")
sys.exit(99)
""",
        encoding="utf-8",
    )
    fake_codex.chmod(fake_codex.stat().st_mode | stat.S_IXUSR)
    gated_env = dict(env, PATH=f"{fake_bin}:{env['PATH']}")
    gated = run_cli(
        ["codex", "app-server", "skills", "list", "--project", str(proj_a)],
        env=gated_env,
        cwd=proj_empty,
    )
    assert gated.returncode != 0, (gated.stdout, gated.stderr)
    assert not gated.stdout
    assert not calls.exists(), "version-gated skills list must not spawn codex app-server"
