"""Skills config write persists only intended skill toggles in disposable CODEX_HOME and leaves siblings untouched."""
MEMBERS = ["protocol.skills.config.write"]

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


def skill_states(client: LocalDaemonWs, project: Path) -> dict[str, bool]:
    listed = client.call("skills/list", {"cwds": [str(project)], "forceReload": True})
    return {s["name"]: s["enabled"] for group in listed["data"] for s in group["skills"]}


with CodexFixture() as fx:
    cfg = fx.codex_home / "config.toml"
    with cfg.open("a", encoding="utf-8") as handle:
        handle.write(f'\n[projects.{json.dumps(str(fx.project))}]\ntrust_level = "trusted"\n')
    original_cfg = cfg.read_bytes()

    alpha = fx.project / ".agents" / "skills" / "alpha-probe" / "SKILL.md"
    beta = fx.project / ".agents" / "skills" / "beta-probe" / "SKILL.md"
    for path, name in ((alpha, "alpha-probe"), (beta, "beta-probe")):
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_text(f"---\nname: {name}\ndescription: {name} fixture\n---\nInstructions for {name}.\n", encoding="utf-8")

    # Missing socket fails closed without starting a daemon or touching config.toml.
    missing_sock = fx.root / "missing.sock"
    run_harnctl(fx, missing_sock, "skills", "config", "write", "--path", str(alpha), "--disable", with_trace=False, expect_ok=False)
    assert not missing_sock.exists() and not missing_sock.is_symlink()
    assert cfg.read_bytes() == original_cfg

    for forced in (False, True):
        with running_daemon(fx, force_exit=forced) as daemon:
            initial = skill_states(daemon.client, fx.project)
            assert initial.get("alpha-probe") is True and initial.get("beta-probe") is True
            t0 = daemon.turn(daemon.thread(), "initial skills turn")
            assert "alpha-probe" in t0 and "beta-probe" in t0

            # Invalid arguments fail closed without mutating config.toml or skill visibility.
            run_harnctl(fx, daemon.socket, "skills", "config", "write", "--path", "relative/SKILL.md", "--disable", with_trace=False, expect_ok=False)
            run_harnctl(fx, daemon.socket, "skills", "config", "write", "--name", "   ", "--disable", with_trace=False, expect_ok=False)
            assert cfg.read_bytes() == original_cfg

            # Toggle by --path: disables only alpha-probe, visible to peer WS after disconnect, then cleans up on --enable.
            dis_path = run_harnctl(fx, daemon.socket, "skills", "config", "write", "--path", str(alpha), "--disable")
            assert dis_path["meta"] == {
                "harness": "codex",
                "namespace": "app-server",
                "binding": "protocol.skills.config.write",
                "implementation": "daemon",
                "outcome": "confirmed",
            }
            assert dis_path["result"]["effective_enabled"] is False
            cfg_after_dis = cfg.read_text(encoding="utf-8")
            assert str(alpha) in cfg_after_dis and "beta-probe" not in cfg_after_dis

            with closing(LocalDaemonWs(daemon.socket)) as peer:
                states = skill_states(peer, fx.project)
                assert states["alpha-probe"] is False and states["beta-probe"] is True
            t1 = daemon.turn(daemon.thread(), "disabled by path turn")
            assert "alpha-probe" not in t1 and "beta-probe" in t1

            en_path = run_harnctl(fx, daemon.socket, "skills", "config", "write", "--path", str(alpha), "--enable", with_trace=False)
            assert en_path["result"]["effective_enabled"] is True
            assert cfg.read_bytes() == original_cfg
            with closing(LocalDaemonWs(daemon.socket)) as peer:
                states = skill_states(peer, fx.project)
                assert states["alpha-probe"] is True and states["beta-probe"] is True
            t2 = daemon.turn(daemon.thread(), "re-enabled by path turn")
            assert "alpha-probe" in t2 and "beta-probe" in t2

            # Toggle by --name before daemon exit (SIGTERM or SIGKILL) and check intended persistence across restart.
            dis_name = run_harnctl(fx, daemon.socket, "skills", "config", "write", "--name", "alpha-probe", "--disable", with_trace=False)
            assert dis_name["result"]["effective_enabled"] is False
            cfg_after_name = cfg.read_text(encoding="utf-8")
            assert "alpha-probe" in cfg_after_name and "beta-probe" not in cfg_after_name

        # Fresh daemon on same disposable CODEX_HOME preserves only the intended toggle, then cleanly restores on --enable.
        with running_daemon(fx) as fresh:
            states_fresh = skill_states(fresh.client, fx.project)
            assert states_fresh["alpha-probe"] is False and states_fresh["beta-probe"] is True
            t3 = fresh.turn(fresh.thread(), "persisted disabled turn")
            assert "alpha-probe" not in t3 and "beta-probe" in t3

            en_name = run_harnctl(fx, fresh.socket, "skills", "config", "write", "--name", "alpha-probe", "--enable", with_trace=False)
            assert en_name["result"]["effective_enabled"] is True
            assert cfg.read_bytes() == original_cfg
            states_restored = skill_states(fresh.client, fx.project)
            assert states_restored["alpha-probe"] is True and states_restored["beta-probe"] is True
            t4 = fresh.turn(fresh.thread(), "restored enabled turn")
            assert "alpha-probe" in t4 and "beta-probe" in t4

    assert cfg.read_bytes() == original_cfg
    assert not (fx.codex_home / "auth.json").exists()
    assert not fx.server.unexpected_requests
