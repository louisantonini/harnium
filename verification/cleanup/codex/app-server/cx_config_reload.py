"""User config reload refreshes daemon state without mutating config files, existing threads, or daemon stability."""
MEMBERS = ["protocol.config.batch_write"]

from contextlib import closing
import json
from pathlib import Path
import sys

from verification.fixtures.codex.codex_fixture import CodexFixture
from verification.fixtures.codex.daemon_fixture import LocalDaemonWs, running_daemon

BINARY = Path(sys.argv[1]).resolve(strict=True)
TRACE = [f"--trace={Path(sys.argv[2]).resolve()}"] if len(sys.argv) > 2 else []


def run_harnctl(fx: CodexFixture, sock: Path, *args, with_trace: bool = True, expect_ok: bool = True):
    trace_flags = TRACE if with_trace else []
    res = fx.run_cmd(
        [str(BINARY), "codex", *trace_flags, "app-server", *args, "--socket", str(sock)],
        timeout=20,
    )
    if expect_ok:
        assert res.returncode == 0, (args, res.returncode, res.stderr, res.stdout)
        return json.loads(res.stdout)
    assert res.returncode != 0 and not res.stdout, (args, res.returncode, res.stderr, res.stdout)
    return res


def cached_skill_enabled(client: LocalDaemonWs, project: Path, name: str) -> list[bool]:
    listed = client.call("skills/list", {"cwds": [str(project)]})
    return [s["enabled"] for group in listed["data"] for s in group["skills"] if s["name"] == name]


with CodexFixture() as fx:
    cfg = fx.codex_home / "config.toml"
    with cfg.open("a", encoding="utf-8") as handle:
        handle.write(f'\n[projects.{json.dumps(str(fx.project))}]\ntrust_level = "trusted"\n')
    original_cfg = cfg.read_bytes()
    original_text = original_cfg.decode("utf-8")

    skill = fx.project / ".agents" / "skills" / "reload-probe" / "SKILL.md"
    skill.parent.mkdir(parents=True, exist_ok=True)
    skill.write_text("---\nname: reload-probe\ndescription: Config reload probe\n---\nBody\n", encoding="utf-8")

    # Missing socket must fail closed without creating a socket or modifying config.toml.
    missing_sock = fx.root / "missing.sock"
    run_harnctl(fx, missing_sock, "config", "reload", with_trace=False, expect_ok=False)
    assert not missing_sock.exists() and not missing_sock.is_symlink()
    assert cfg.read_bytes() == original_cfg

    for forced in (False, True):
        with running_daemon(fx, force_exit=forced) as daemon:
            existing_tid = daemon.thread()
            assert "reload-probe" in daemon.turn(existing_tid, "initial existing turn")
            assert fx.server.requests[-1].body["model"] == fx.model
            assert cached_skill_enabled(daemon.client, fx.project, "reload-probe") == [True]

            initial_reload = run_harnctl(fx, daemon.socket, "config", "reload", with_trace=False)
            v0 = initial_reload["result"]["version"]
            assert cfg.read_bytes() == original_cfg

            # Edit disposable config.toml on disk and trigger config reload.
            edited_text = (
                original_text.replace(f'model = {json.dumps(fx.model)}', 'model = "reloaded-model"', 1)
                + f'\n[[skills.config]]\npath = {json.dumps(str(skill))}\nenabled = false\n'
            )
            cfg.write_text(edited_text, encoding="utf-8")
            edited_bytes = cfg.read_bytes()

            reloaded = run_harnctl(fx, daemon.socket, "config", "reload")
            assert reloaded["meta"] == {
                "harness": "codex",
                "namespace": "app-server",
                "binding": "protocol.config.batch_write",
                "implementation": "daemon",
                "outcome": "confirmed",
            }
            assert reloaded["result"]["status"] == "ok"
            assert reloaded["result"]["version"] and reloaded["result"]["version"] != v0
            assert Path(reloaded["result"]["file_path"]).resolve() == cfg
            assert cfg.read_bytes() == edited_bytes

            # After harnctl disconnects, a peer WS client observes the reloaded state without forceReload.
            with closing(LocalDaemonWs(daemon.socket)) as peer:
                assert cached_skill_enabled(peer, fx.project, "reload-probe") == [False]
                peer_tid = peer.call("thread/start", {"cwd": str(fx.project)})["thread"]["id"]
                assert "reload-probe" not in daemon.turn(peer_tid, "after reload peer thread")
                assert fx.server.requests[-1].body["model"] == "reloaded-model"

            # Already-loaded thread keeps its original session settings (no unexpected retroactive mutation).
            assert "reload-probe" in daemon.turn(existing_tid, "existing thread after reload")
            assert fx.server.requests[-1].body["model"] == fx.model

            # Invalid TOML on disk must fail closed without mutating config.toml or breaking existing threads.
            cfg.write_text("broken = [\n", encoding="utf-8")
            run_harnctl(fx, daemon.socket, "config", "reload", with_trace=False, expect_ok=False)
            assert cfg.read_text(encoding="utf-8") == "broken = [\n"
            assert "reload-probe" in daemon.turn(existing_tid, "existing thread after failed reload")

            # Restore disposable config.toml and reload back to original state cleanly.
            cfg.write_bytes(original_cfg)
            restored = run_harnctl(fx, daemon.socket, "config", "reload", with_trace=False)
            assert restored["result"]["status"] == "ok"
            assert restored["result"]["version"] == v0
            assert cfg.read_bytes() == original_cfg
            assert cached_skill_enabled(daemon.client, fx.project, "reload-probe") == [True]
            restored_tid = daemon.thread()
            assert "reload-probe" in daemon.turn(restored_tid, "after restore reload")
            assert fx.server.requests[-1].body["model"] == fx.model

        # Stopped socket fails closed without auto-starting or touching config.toml.
        if not forced:
            assert not daemon.socket.exists() and not daemon.socket.is_symlink()
        run_harnctl(fx, daemon.socket, "config", "reload", with_trace=False, expect_ok=False)
        assert cfg.read_bytes() == original_cfg

        # Fresh daemon on the same CODEX_HOME starts cleanly with zero stale reload residue.
        with running_daemon(fx) as fresh:
            assert cached_skill_enabled(fresh.client, fx.project, "reload-probe") == [True]
            fresh_tid = fresh.thread()
            assert "reload-probe" in fresh.turn(fresh_tid, "fresh daemon thread")
            assert fx.server.requests[-1].body["model"] == fx.model

    assert cfg.read_bytes() == original_cfg
    assert not (fx.codex_home / "auth.json").exists()
    assert not fx.server.unexpected_requests
