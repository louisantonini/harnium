"""Verify rollout reads leave no CLI version-probe residue across nested and sibling CODEX_HOME/TMPDIR layouts."""
MEMBERS = ["session.rollout.identity"]

import json
from pathlib import Path
import tempfile

from verification.fixtures.filesystem_fixture import snapshot
from verification.fixtures.codex.version_probe_fixture import LAYOUTS, cli_targets, invoke_checked, setup_layout

binary, trace = cli_targets()

tid_a = "019d0000-0000-7000-8000-000000000001"
tid_b = "019d0000-0000-7000-8000-000000000002"

with tempfile.TemporaryDirectory() as work:
    root = Path(work).resolve()
    for layout in LAYOUTS:
        base, codex_home, _tmpdir, project, env = setup_layout(root, layout)
        sessions = codex_home / "sessions" / "2026" / "01" / "01"
        sessions.mkdir(parents=True)

        target_a = sessions / f"rollout-2026-01-01T00-00-00-{tid_a}.jsonl"
        target_a.write_text(
            json.dumps({"timestamp": "2026-01-01T00:00:00.000Z", "type": "session_meta", "payload": {"id": tid_a}}) + "\n",
            encoding="utf-8",
        )
        target_b = sessions / f"rollout-2026-01-01T00-00-00-{tid_b}.jsonl"
        target_b.write_text(
            json.dumps({"timestamp": "2026-01-01T00:00:00.000Z", "type": "session_meta", "payload": {"id": tid_b}}) + "\n",
            encoding="utf-8",
        )
        bad = sessions / "malformed.jsonl"
        bad.write_text("{not-json\n", encoding="utf-8")

        before = snapshot(base)
        args_a = ["rollout", "session", "identity", "--file", str(target_a)]
        args_b = ["rollout", "session", "identity", "--file", str(target_b)]
        expected_a = {"thread_id": tid_a, "file": str(target_a)}
        expected_b = {"thread_id": tid_b, "file": str(target_b)}

        # Fresh read on clean home + TMPDIR layout.
        fresh = invoke_checked(binary, trace, args_a, env=env, cwd=project, watch_root=base, before=before, layout=layout)
        assert fresh["meta"] == {
            "harness": "codex",
            "namespace": "rollout",
            "binding": "session.rollout.identity",
            "implementation": "rollout-file",
            "outcome": "observed",
        }
        assert fresh["result"] == expected_a
        assert not (codex_home / "tmp").exists()

        # Repeated read, sibling read, failure probes, and repeat after failure.
        repeat = invoke_checked(binary, trace, args_a, env=env, cwd=project, watch_root=base, before=before, layout=layout)
        assert repeat["result"] == expected_a
        sibling = invoke_checked(binary, trace, args_b, env=env, cwd=project, watch_root=base, before=before, layout=layout)
        assert sibling["result"] == expected_b

        invoke_checked(
            binary, trace, ["rollout", "session", "identity", "--file", str(sessions / "missing.jsonl")],
            env=env, cwd=project, watch_root=base, before=before, layout=layout, fail=True,
        )
        invoke_checked(
            binary, trace, ["rollout", "session", "identity", "--file", str(bad)],
            env=env, cwd=project, watch_root=base, before=before, layout=layout, fail=True,
        )

        final = invoke_checked(binary, trace, args_a, env=env, cwd=project, watch_root=base, before=before, layout=layout)
        assert final["result"] == expected_a
        assert not (codex_home / "tmp").exists()
