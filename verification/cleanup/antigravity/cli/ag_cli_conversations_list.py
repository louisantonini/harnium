"""Check CLI conversations list across empty, seeded, and limit-filtered homes with native parity."""
MEMBERS = ["session.conversations.list"]

import json
import os
from pathlib import Path
import shutil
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
)

EXPECTED_META = {
    "harness": "antigravity",
    "namespace": "cli",
    "binding": "session.conversations.list",
    "implementation": "cli",
    "outcome": "observed",
}


def run_cmd(
    cmd: list[str | Path],
    *,
    env: dict[str, str],
    cwd: Path,
    expected_rc: int = 0,
    timeout: int = 20,
) -> subprocess.CompletedProcess[str]:
    proc = subprocess.run(
        [str(c) for c in cmd],
        cwd=cwd,
        env=env,
        stdin=subprocess.DEVNULL,
        capture_output=True,
        text=True,
        timeout=timeout,
    )
    assert proc.returncode == expected_rc, (cmd, proc.returncode, proc.stdout, proc.stderr)
    return proc


def assert_list_parity(
    cli: list[str | Path],
    extra_args: list[str],
    *,
    expected_limit: int,
    env_wrapped: dict[str, str],
    env_native: dict[str, str],
    cwd: Path,
) -> dict:
    nat = run_cmd(
        ["agy", "conversations", "list", "--limit", str(expected_limit)],
        env=env_native,
        cwd=cwd,
    )
    wrp = run_cmd([*cli, *extra_args], env=env_wrapped, cwd=cwd)
    doc = json.loads(wrp.stdout)
    assert doc.get("meta") == EXPECTED_META, doc
    res = doc["result"]
    assert res["scope"] == "account_wide" and res["project_scoped"] is False, res
    assert res["source"] == "native_cli", res
    assert res["limit"] == expected_limit and res["all"] is (expected_limit == 0), res
    assert res["output"] == nat.stdout, (res["output"], nat.stdout)
    assert res["lines"] == [ln.rstrip("\r") for ln in nat.stdout.splitlines() if ln.strip()], res
    return res


def main() -> None:
    binary = Path(sys.argv[1]).resolve(strict=True)
    trace_path = Path(sys.argv[2]).resolve()
    cli: list[str | Path] = [binary, "antigravity", f"--trace={trace_path}", "cli", "conversations", "list"]

    with (
        tempfile.TemporaryDirectory(prefix="harnctl-cu-conv-list-") as work,
        HoldableGeminiServer(response_text="CONV_SEED_OK") as srv,
    ):
        root = Path(work).resolve()
        home_empty = root / "home_empty"
        home_seed = root / "home_seed"
        home_wrapped = root / "home_wrapped"
        home_native = root / "home_native"
        tmp = root / "tmp"
        project = root / "project"
        for d in (home_empty, home_seed, tmp, project):
            d.mkdir()
        (project / "keep.txt").write_text("untouched\n", encoding="utf-8")
        before_project = snapshot(project)

        # Seed two real conversations in an isolated home via loopback Gemini.
        seed_gemini_cli_home(home_seed)
        env_seed = isolated_env(home_seed, tmp, base_url=srv.url)
        seeded_ids: list[str] = []
        for idx in (1, 2):
            seeded = run_cmd(
                ["agy", f"--print=conv_seed_{idx}", "--output-format=json", "--print-timeout=15s"],
                env=env_seed,
                cwd=project,
            )
            seed_doc = json.loads(seeded.stdout)
            assert seed_doc["status"] == "SUCCESS" and seed_doc.get("conversation_id"), seed_doc
            seeded_ids.append(seed_doc["conversation_id"])
        assert len(set(seeded_ids)) == 2, seeded_ids
        req_after_seed = srv.snapshot_len()

        shutil.copytree(home_seed, home_wrapped)
        shutil.copytree(home_seed, home_native)
        before_seed_entries = normalized_home_entries(home_wrapped)

        env_empty = isolated_env(home_empty, tmp, base_url=srv.url)
        env_wrapped = isolated_env(home_wrapped, tmp, base_url=srv.url)
        env_native = isolated_env(home_native, tmp, base_url=srv.url)

        # Invalid arguments must fail closed without invoking native agy or touching fixtures.
        before_empty = snapshot(home_empty)
        for bad_args in (["--limit=-1"], ["--limit", "abc"], ["--project", "default"]):
            bad = subprocess.run(
                [str(c) for c in [*cli, *bad_args]],
                cwd=project,
                env=env_empty,
                stdin=subprocess.DEVNULL,
                capture_output=True,
                text=True,
                timeout=10,
            )
            assert bad.returncode != 0 and not bad.stdout, bad
        assert snapshot(home_empty) == before_empty

        # Empty isolated home must report no saved conversations and leave zero files.
        empty_res = assert_list_parity(
            cli,
            [],
            expected_limit=20,
            env_wrapped=env_empty,
            env_native=env_empty,
            cwd=project,
        )
        assert "No saved conversations found." in empty_res["output"], empty_res
        assert snapshot(home_empty) == before_empty

        # Seeded isolated home parity for default, --limit 1, --limit=1, and --limit 0.
        for extra_args, expected_limit in (([], 20), (["--limit", "1"], 1), (["--limit=1"], 1), (["--limit", "0"], 0)):
            res = assert_list_parity(
                cli,
                extra_args,
                expected_limit=expected_limit,
                env_wrapped=env_wrapped,
                env_native=env_native,
                cwd=project,
            )
            assert "Saved conversations: 2" in res["lines"][0], res
            if expected_limit == 1:
                assert "Showing 1 of 2 conversations" in res["output"], res
                assert sum(cid in res["output"] for cid in seeded_ids) == 1, res
            else:
                assert all(cid in res["output"] for cid in seeded_ids), res
                assert "conv_seed_1" in res["output"] and "conv_seed_2" in res["output"], res

        assert srv.since(req_after_seed) == [], f"unexpected requests during list: {srv.since(req_after_seed)}"
        leaked = [r for r in descendants_of(os.getpid()) if "agy" in r["command"] or "antigravity" in r["command"]]
        assert not leaked, leaked
        assert snapshot(project) == before_project
        assert not list(tmp.glob("harnctl-*"))

        wrapped_home = normalized_home_entries(home_wrapped)
        native_home = normalized_home_entries(home_native)
        assert wrapped_home == native_home == before_seed_entries, (
            f"home write mismatch: wrapped_vs_native={sorted(wrapped_home ^ native_home)} "
            f"wrapped_vs_seed={sorted(wrapped_home ^ before_seed_entries)}"
        )


if __name__ == "__main__":
    main()
