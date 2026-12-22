"""Scoped isolated Claude verification for read-only cli.agents list."""

MEMBERS = ['cli.agents', 'cli.agents.cwd']

import json
import os
from pathlib import Path
import subprocess
import sys
import tempfile

sys.dont_write_bytecode = True
from verification.fixtures.claude.fixture import harnctl


def check(home: Path) -> None:
    os.chmod(home, 0o700)
    config = home / ".claude"
    config.mkdir(mode=0o700)
    sessions_dir = config / "sessions"
    sessions_dir.mkdir(mode=0o700)
    proj_a = home / "proj-a"
    proj_a_sub = proj_a / "sub"
    proj_b = home / "proj-b"
    empty_dir = home / "empty-dir"
    proj_a_sub.mkdir(parents=True)
    proj_b.mkdir()
    empty_dir.mkdir()
    plain_file = home / "plain.txt"
    plain_file.write_text("not a directory")
    proj_a_link = home / "proj-a-link"
    proj_a_link.symlink_to(proj_a)

    env = dict(
        PATH=os.environ["PATH"],
        HOME=str(home),
        TMPDIR=str(home),
        CLAUDE_CONFIG_DIR=str(config),
        ANTHROPIC_AUTH_TOKEN="local-test",
        ANTHROPIC_BASE_URL="http://127.0.0.1:1",
        DISABLE_AUTOUPDATER="1",
        CLAUDE_CODE_DISABLE_NONESSENTIAL_TRAFFIC="1",
    )

    def invoke(*args, cwd: Path = home):
        return subprocess.run(
            args,
            cwd=cwd,
            env=env,
            stdin=subprocess.DEVNULL,
            capture_output=True,
            timeout=20,
            text=True,
        )

    def cli_json(*args, expected_binding: str):
        p = invoke(*harnctl, *args)
        assert p.returncode == 0, (args, p.stderr, p.stdout[:300])
        record = json.loads(p.stdout)
        meta = record["meta"]
        assert meta["harness"] == "claude", meta
        assert meta["binding"] == expected_binding, meta
        assert meta["implementation"] == ("discovery" if expected_binding == "bindings" else "cli"), meta
        assert meta["outcome"] == "observed", meta
        return record["result"]

    def compare(*options):
        native_args = ["claude", "agents", "--json"]
        i = 0
        while i < len(options):
            opt = options[i]
            if opt == "--cwd":
                native_args.extend(["--cwd", str(Path(options[i + 1]).resolve())])
                i += 2
            elif opt.startswith("--cwd="):
                native_args.extend(["--cwd", str(Path(opt.split("=", 1)[1]).resolve())])
                i += 1
            else:
                native_args.append(opt)
                i += 1
        expected = invoke(*native_args)
        assert expected.returncode == 0, (native_args, expected.stderr)
        actual = cli_json("cli", "agents", *options, expected_binding="cli.agents")
        assert actual == json.loads(expected.stdout), (options, actual, expected.stdout)
        return actual

    caps = cli_json("bindings", expected_binding="bindings")
    assert caps["version_match"], caps["installed_version"]
    ref = caps["interfaces"]["cli"]["cli.agents"]
    assert ref["command"] == "cli agents", ref
    assert ref["implemented"] is True, ref
    assert ref["available"] is True, ref
    assert ref["implementation"]["id"] == "cli", ref

    # Empty disposable home returns [] and matches native `claude agents --json`.
    assert compare() == []
    assert compare("--all") == []
    assert compare("--cwd", str(proj_a)) == []

    # Populate two live session records in isolated CLAUDE_CONFIG_DIR/sessions/*.json.
    proc_a = subprocess.Popen(
        ["/bin/sleep", "30"],
        cwd=proj_a_sub,
        env=env,
        stdin=subprocess.DEVNULL,
        stdout=subprocess.DEVNULL,
        stderr=subprocess.DEVNULL,
    )
    proc_b = subprocess.Popen(
        ["/bin/sleep", "30"],
        cwd=proj_b,
        env=env,
        stdin=subprocess.DEVNULL,
        stdout=subprocess.DEVNULL,
        stderr=subprocess.DEVNULL,
    )
    try:
        sid_a = "11111111-2222-4333-8444-555555555551"
        sid_b = "11111111-2222-4333-8444-555555555552"
        (sessions_dir / f"{proc_a.pid}.json").write_text(
            json.dumps(
                dict(
                    pid=proc_a.pid,
                    sessionId=sid_a,
                    cwd=str(proj_a_sub),
                    startedAt=1700000000001,
                    kind="interactive",
                    entrypoint="cli",
                    name="alpha",
                )
            )
        )
        (sessions_dir / f"{proc_b.pid}.json").write_text(
            json.dumps(
                dict(
                    pid=proc_b.pid,
                    sessionId=sid_b,
                    cwd=str(proj_b),
                    startedAt=1700000000002,
                    kind="interactive",
                    entrypoint="cli",
                    name="beta",
                )
            )
        )

        listed = compare()
        assert {row["sessionId"] for row in listed} == {sid_a, sid_b}, listed

        listed_all = compare("--all")
        assert {row["sessionId"] for row in listed_all} == {sid_a, sid_b}, listed_all

        filtered_a = compare("--cwd", str(proj_a))
        assert [row["sessionId"] for row in filtered_a] == [sid_a], filtered_a

        filtered_a_eq = compare(f"--cwd={proj_a_link}")
        assert filtered_a_eq == filtered_a, (filtered_a_eq, filtered_a)

        filtered_a_all = compare("--all", "--cwd", str(proj_a))
        assert [row["sessionId"] for row in filtered_a_all] == [sid_a], filtered_a_all

        filtered_b = compare("--cwd", str(proj_b))
        assert [row["sessionId"] for row in filtered_b] == [sid_b], filtered_b

        filtered_empty = compare("--cwd", str(empty_dir))
        assert filtered_empty == [], filtered_empty

        # Negative fail-closed checks: invalid, duplicate, and dispatch options are rejected.
        for bad in (
            ("--json",),
            ("--cwd", str(home / "nonexistent")),
            ("--cwd", str(plain_file)),
            ("--cwd", ""),
            ("--cwd=",),
            ("--all", "--all"),
            ("--cwd", str(proj_a), "--cwd", str(proj_b)),
            ("--dangerously-skip-permissions",),
            ("--allow-dangerously-skip-permissions",),
            ("--model", "sonnet"),
            ("--permission-mode", "plan"),
            ("--restricted",),
            ("extra",),
        ):
            res = invoke(*harnctl, "cli", "agents", *bad)
            assert res.returncode != 0 and not res.stdout, (bad, res.returncode, res.stderr, res.stdout)
    finally:
        for proc in (proc_a, proc_b):
            proc.terminate()
            try:
                proc.wait(timeout=3)
            except subprocess.TimeoutExpired:
                proc.kill()
                proc.wait(timeout=3)

    print("cli.agents read-only native list and scoped filter checks passed.")


if __name__ == "__main__":
    with tempfile.TemporaryDirectory(prefix="claude-agents-test-") as tmp:
        check(Path(tmp).resolve())
