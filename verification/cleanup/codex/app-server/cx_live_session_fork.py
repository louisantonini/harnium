"""Session fork leaves source, peer, and fresh daemon sessions untouched with zero unintended residue."""

MEMBERS = ["session.thread.fork"]

import json
import os
from pathlib import Path
import secrets
import sys

sys.dont_write_bytecode = True
from verification.fixtures.codex.codex_fixture import CodexFixture
from verification.fixtures.codex.daemon_fixture import running_daemon
from verification.fixtures.filesystem_fixture import snapshot


def rollout_bytes(codex_home: Path) -> dict[Path, bytes]:
    sessions = codex_home / "sessions"
    if not sessions.exists():
        return {}
    return {
        p.relative_to(codex_home): p.read_bytes()
        for p in sorted(sessions.rglob("rollout-*.jsonl"))
    }


with CodexFixture() as fx:
    cfg = fx.codex_home / "config.toml"
    original_cfg = cfg.read_bytes()
    seed_marker = f"seed-{secrets.token_hex(6)}"
    peer_marker = f"peer-{secrets.token_hex(6)}"
    ephem_fork_marker = f"ephem-fork-{secrets.token_hex(6)}"
    persisted_fork_marker = f"persisted-fork-{secrets.token_hex(6)}"

    with running_daemon(fx) as daemon:
        src_tid = daemon.thread()
        peer_tid = daemon.thread()
        daemon.turn(src_tid, seed_marker)
        daemon.turn(peer_tid, peer_marker)

        before_rollouts = rollout_bytes(fx.codex_home)
        src_rollout = {k: v for k, v in before_rollouts.items() if src_tid in str(k)}
        peer_rollout = {k: v for k, v in before_rollouts.items() if peer_tid in str(k)}
        assert len(src_rollout) == 1 and len(peer_rollout) == 1

        # 1. Ephemeral fork + turn on ephemeral fork creates zero new rollout files and leaves source/peer untouched.
        ephem_res = daemon.cli("session fork", "--thread", src_tid, "--ephemeral")
        assert ephem_res["thread"]["ephemeral"] is True
        assert ephem_res["thread"]["forkedFromId"] == src_tid
        assert rollout_bytes(fx.codex_home) == before_rollouts
        assert seed_marker in daemon.turn(ephem_res["thread"]["id"], ephem_fork_marker)
        assert rollout_bytes(fx.codex_home) == before_rollouts

        # 2. Persisted fork + direct turn creates only its own rollout file; source and peer rollouts stay byte-identical.
        fork_res = daemon.cli("session fork", "--project", str(fx.project), "--thread", src_tid)
        fork_tid = fork_res["thread"]["id"]
        assert fork_tid != src_tid and fork_res["thread"]["forkedFromId"] == src_tid
        assert seed_marker in daemon.turn(fork_tid, persisted_fork_marker)

        after_rollouts = rollout_bytes(fx.codex_home)
        for k, v in src_rollout.items():
            assert after_rollouts[k] == v, f"source rollout {k} mutated by fork"
        for k, v in peer_rollout.items():
            assert after_rollouts[k] == v, f"peer rollout {k} mutated by fork"
        new_files = set(after_rollouts) - set(before_rollouts)
        assert len(new_files) == 1 and fork_tid in str(next(iter(new_files))), new_files

        # Peer thread on surviving daemon sees neither fork marker.
        peer_next = daemon.turn(peer_tid, "peer-check")
        assert ephem_fork_marker not in peer_next
        assert persisted_fork_marker not in peer_next

        # 3. Failing fork probes leave zero extra files or mutations.
        proj_other = fx.root / "other-proj"
        proj_other.mkdir()
        before_failed = snapshot(fx.codex_home / "sessions")
        for bad in (
            ["session", "fork", "--socket", str(daemon.socket), "--project", str(proj_other), "--thread", src_tid],
            ["session", "fork", "--socket", str(daemon.socket), "--thread", "not-a-uuid"],
            ["session", "fork", "--socket", str(fx.root / "missing.sock"), "--thread", src_tid],
        ):
            res = fx.run_cmd([os.sys.argv[1], "codex", "app-server", *bad])
            assert res.returncode != 0 and not res.stdout
        assert snapshot(fx.codex_home / "sessions") == before_failed

        # Source thread turn on surviving daemon sees neither fork marker.
        src_next = daemon.turn(src_tid, "source-after-fork")
        assert ephem_fork_marker not in src_next
        assert persisted_fork_marker not in src_next

    # 4. Fresh daemon: new thread has no leaked fork markers, and forked thread resumes cleanly with its own context.
    with running_daemon(fx) as fresh:
        fresh_tid = fresh.thread()
        fresh_reply = fresh.turn(fresh_tid, "fresh-check")
        assert seed_marker not in fresh_reply
        assert persisted_fork_marker not in fresh_reply
        assert ephem_fork_marker not in fresh_reply

        fresh.client.call("thread/resume", {"threadId": fork_tid})
        resumed_fork_input = fresh.turn(fork_tid, "resumed-fork-check")
        assert seed_marker in resumed_fork_input
        assert persisted_fork_marker in resumed_fork_input

    assert cfg.read_bytes() == original_cfg
