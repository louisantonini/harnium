"""Cleanup checks for Claude CLI plugin read/preview/validate bindings comparing fresh and repeat native writes."""

MEMBERS = [
    "cli.plugin.available",
    "cli.plugin.configure",
    "cli.plugin.details",
    "cli.plugin.list",
    "cli.plugin.marketplace.list",
    "cli.plugin.prune.preview",
    "cli.plugin.tag.preview",
    "cli.plugin.validate",
]

import json
from pathlib import Path
import sys
import tempfile

sys.dont_write_bytecode = True
sys.path.insert(0, str(Path(__file__).resolve().parents[1]))

from filesystem_fixture import snapshot
from native_write_fixture import (
    LoopbackEndpoint,
    build_env,
    compare_fresh_and_repeat,
    install_deadline,
    make_layout,
    run_bounded,
)

BINARY = Path(sys.argv[1]).resolve(strict=True)
TRACE_FILE = Path(sys.argv[2]).resolve() if len(sys.argv) > 2 else None


def _make_plugin(plugin_dir: Path, *, name: str = "iris", version: str = "1.0.0", with_skill: bool = True) -> None:
    (plugin_dir / ".claude-plugin").mkdir(parents=True, exist_ok=True)
    (plugin_dir / ".claude-plugin" / "plugin.json").write_text(
        json.dumps(
            {
                "name": name,
                "version": version,
                "description": "Synthetic test plugin",
                "author": {"name": "Test"},
            }
        ),
        encoding="utf-8",
    )
    if with_skill:
        (plugin_dir / "skills" / "greet").mkdir(parents=True, exist_ok=True)
        (plugin_dir / "skills" / "greet" / "SKILL.md").write_text(
            "---\nname: greet\ndescription: Say hello\n---\nHello world!\n",
            encoding="utf-8",
        )


def _init_disposable_git_plugin(repo: Path, env: dict[str, str]) -> None:
    _make_plugin(repo, name="iris", version="1.2.3")
    for git_cmd in (
        ["git", "init"],
        ["git", "config", "user.name", "Test"],
        ["git", "config", "user.email", "test@example.invalid"],
        ["git", "add", "."],
        ["git", "commit", "-m", "init"],
    ):
        proc = run_bounded(git_cmd, cwd=repo, env=env, timeout=10.0)
        assert proc.returncode == 0, (git_cmd, proc.stderr)


def _compare_wrapped(binding: str):
    def check(native_proc, harnctl_proc):
        doc = json.loads(harnctl_proc.stdout)
        assert doc["meta"] == {
            "harness": "claude",
            "namespace": "cli",
            "binding": binding,
            "implementation": "cli",
            "outcome": "observed",
        }, doc["meta"]
        assert doc["result"] == json.loads(native_proc.stdout), (binding, doc["result"], native_proc.stdout)

    return check


def _compare_text_wrapped(binding: str):
    def check(native_proc, harnctl_proc):
        doc = json.loads(harnctl_proc.stdout)
        assert doc["meta"] == {
            "harness": "claude",
            "namespace": "cli",
            "binding": binding,
            "implementation": "cli",
            "outcome": "observed",
        }, doc["meta"]
        assert doc["result"] == {"output": native_proc.stdout}, (binding, doc["result"], native_proc.stdout)

    return check


def _compare_validate(native_proc, harnctl_proc):
    nat = json.loads(native_proc.stdout)
    hc = json.loads(harnctl_proc.stdout)
    suffix = "sample-plugin/.claude-plugin/plugin.json"
    assert nat["target"].endswith(suffix) and hc["target"].endswith(suffix), (nat["target"], hc["target"])
    assert nat["manifest"]["file"].endswith(suffix) and hc["manifest"]["file"].endswith(suffix)
    nat["target"] = hc["target"] = suffix
    nat["manifest"]["file"] = hc["manifest"]["file"] = suffix
    assert hc == nat, (hc, nat)


def main() -> None:
    install_deadline(150)
    with tempfile.TemporaryDirectory(prefix="harnctl-cu-plugins-") as trace_tmp:
        trace_file = TRACE_FILE if TRACE_FILE is not None else Path(trace_tmp) / "trace.jsonl"
        if not trace_file.exists():
            trace_file.touch(mode=0o600)

        with LoopbackEndpoint() as srv:
            # 1. Fresh vs repeat native write & output parity across all 8 plugin commands.
            compare_fresh_and_repeat(
                binary=BINARY,
                trace_file=trace_file,
                port=srv.port,
                native_args=["plugin", "list", "--json"],
                harnctl_args=["cli", "plugin", "list"],
                compare_outputs=_compare_wrapped("cli.plugin.list"),
            )
            compare_fresh_and_repeat(
                binary=BINARY,
                trace_file=trace_file,
                port=srv.port,
                native_args=["plugin", "list", "--available", "--json"],
                harnctl_args=["cli", "plugin", "available"],
                compare_outputs=_compare_wrapped("cli.plugin.available"),
            )
            compare_fresh_and_repeat(
                binary=BINARY,
                trace_file=trace_file,
                port=srv.port,
                native_args=["plugin", "marketplace", "list", "--json"],
                harnctl_args=["cli", "plugin", "marketplace", "list"],
                compare_outputs=_compare_wrapped("cli.plugin.marketplace.list"),
            )
            compare_fresh_and_repeat(
                binary=BINARY,
                trace_file=trace_file,
                port=srv.port,
                native_args=["plugin", "configure", "--json", "cc-plugin-agents-md@builtin"],
                harnctl_args=["cli", "plugin", "configure", "cc-plugin-agents-md@builtin"],
                compare_outputs=_compare_wrapped("cli.plugin.configure"),
            )
            compare_fresh_and_repeat(
                binary=BINARY,
                trace_file=trace_file,
                port=srv.port,
                native_args=["plugin", "details", "cc-plugin-agents-md@builtin"],
                harnctl_args=["cli", "plugin", "details", "cc-plugin-agents-md@builtin"],
                compare_outputs=_compare_text_wrapped("cli.plugin.details"),
            )
            compare_fresh_and_repeat(
                binary=BINARY,
                trace_file=trace_file,
                port=srv.port,
                native_args=["plugin", "prune", "--dry-run"],
                harnctl_args=["cli", "plugin", "prune", "preview"],
                compare_outputs=_compare_text_wrapped("cli.plugin.prune.preview"),
            )

            def setup_validate(root, home, config, project, tmpdir, env):
                _make_plugin(project / "sample-plugin")
                return project

            compare_fresh_and_repeat(
                binary=BINARY,
                trace_file=trace_file,
                port=srv.port,
                native_args=["plugin", "validate", "--json", "sample-plugin"],
                harnctl_args=["cli", "plugin", "validate", "sample-plugin"],
                setup_fn=setup_validate,
                compare_outputs=_compare_validate,
            )

            def setup_tag_repo(root, home, config, project, tmpdir, env):
                repo = project / "tag-plugin"
                _init_disposable_git_plugin(repo, env)
                return repo

            def check_tag_and_no_tags(native_proc, harnctl_proc):
                doc = json.loads(harnctl_proc.stdout)
                assert doc["meta"] == {
                    "harness": "claude",
                    "namespace": "cli",
                    "binding": "cli.plugin.tag.preview",
                    "implementation": "cli",
                    "outcome": "observed",
                }, doc["meta"]
                import re

                norm = lambda s: re.sub(r"/[^\s\"]+/project/tag-plugin", "<repo>", s)
                assert norm(doc["result"]["output"]) == norm(native_proc.stdout), (
                    doc["result"]["output"],
                    native_proc.stdout,
                )
                assert "iris--v1.2.3" in native_proc.stdout, native_proc.stdout

            compare_fresh_and_repeat(
                binary=BINARY,
                trace_file=trace_file,
                port=srv.port,
                native_args=["plugin", "tag", "--dry-run"],
                harnctl_args=["cli", "plugin", "tag", "preview"],
                setup_fn=setup_tag_repo,
                compare_outputs=check_tag_and_no_tags,
            )

            # 2. Populated disposable plugin/marketplace/git fixture with options & fail-closed checks.
            with tempfile.TemporaryDirectory(prefix="harnctl-cu-plugpop-") as pop_tmp:
                root = Path(pop_tmp).resolve()
                home, config, project, tmpdir = make_layout(root)
                env = build_env(home, config, tmpdir, srv.port)

                plugins_root = config / "plugins"
                market = project / "local-market"
                (market / ".claude-plugin").mkdir(parents=True)
                (market / ".claude-plugin" / "marketplace.json").write_text(
                    json.dumps(
                        {
                            "name": "test",
                            "owner": {"name": "Test"},
                            "plugins": [{"name": "iris", "source": "./plugins/iris", "version": "1.0.0"}],
                        }
                    ),
                    encoding="utf-8",
                )
                _make_plugin(market / "plugins" / "iris")
                cached = plugins_root / "cache" / "test" / "iris" / "1"
                _make_plugin(cached)
                (plugins_root / "installed_plugins.json").write_text(
                    json.dumps(
                        {
                            "version": 2,
                            "plugins": {"iris@test": [{"scope": "user", "installPath": str(cached), "version": "1.0.0"}]},
                        }
                    ),
                    encoding="utf-8",
                )
                (plugins_root / "known_marketplaces.json").write_text(
                    json.dumps(
                        {
                            "test": {
                                "source": {"source": "directory", "path": str(market)},
                                "installLocation": str(market),
                                "lastUpdated": "2026-01-01T00:00:00.000Z",
                            }
                        }
                    ),
                    encoding="utf-8",
                )
                (config / "settings.json").write_text(json.dumps({"enabledPlugins": {"iris@test": True}}), encoding="utf-8")

                repo = project / "tag-repo"
                _init_disposable_git_plugin(repo, env)
                warn_plugin = project / "warn-plugin"
                (warn_plugin / ".claude-plugin").mkdir(parents=True)
                (warn_plugin / ".claude-plugin" / "plugin.json").write_text(
                    json.dumps({"name": "warn", "version": "1.0.0"}), encoding="utf-8"
                )

                # Seed .claude.json once via native plugin list so populated read comparisons assert zero delta.
                seed = run_bounded(["claude", "plugin", "list", "--json"], cwd=project, env=env)
                assert seed.returncode == 0, seed.stderr
                before = snapshot(root)

                def assert_same_json(harn_cmd, nat_cmd):
                    nat = run_bounded(["claude", *nat_cmd], cwd=project, env=env)
                    assert nat.returncode == 0, (nat_cmd, nat.stderr)
                    assert snapshot(root) == before, f"native {nat_cmd} modified fixture"
                    hc = run_bounded([str(BINARY), "claude", f"--trace={trace_file}", *harn_cmd], cwd=project, env=env)
                    assert hc.returncode == 0, (harn_cmd, hc.stderr)
                    assert snapshot(root) == before, f"harnctl {harn_cmd} modified fixture"
                    return json.loads(nat.stdout), json.loads(hc.stdout)

                for harn_opts, nat_opts in (
                    ([], []),
                    (["--data-size"], ["--data-size"]),
                    (["--data-size", "iris@test"], ["--data-size", "iris@test"]),
                    (["--data-size=iris@test"], ["--data-size", "iris@test"]),
                ):
                    nat_j, hc_j = assert_same_json(["cli", "plugin", "list", *harn_opts], ["plugin", "list", "--json", *nat_opts])
                    assert hc_j["result"] == nat_j

                avail_nat, avail_hc = assert_same_json(["cli", "plugin", "available"], ["plugin", "list", "--available", "--json"])
                assert avail_hc["result"] == avail_nat and any(p["id"] == "iris@test" for p in avail_hc["result"]["installed"])

                mkt_nat, mkt_hc = assert_same_json(["cli", "plugin", "marketplace", "list"], ["plugin", "marketplace", "list", "--json"])
                assert mkt_hc["result"] == mkt_nat

                cfg_nat, cfg_hc = assert_same_json(
                    ["cli", "plugin", "configure", "cc-plugin-agents-md@builtin"],
                    ["plugin", "configure", "--json", "cc-plugin-agents-md@builtin"],
                )
                assert cfg_hc["result"] == cfg_nat

                # details on installed plugin with skill (uses loopback count_tokens)
                det_nat = run_bounded(["claude", "plugin", "details", "iris@test"], cwd=project, env=env)
                assert det_nat.returncode == 0, det_nat.stderr
                assert snapshot(root) == before
                det_hc = run_bounded(
                    [str(BINARY), "claude", f"--trace={trace_file}", "cli", "plugin", "details", "iris@test"],
                    cwd=project,
                    env=env,
                )
                assert det_hc.returncode == 0, det_hc.stderr
                assert snapshot(root) == before
                assert json.loads(det_hc.stdout)["result"] == {"output": det_nat.stdout}
                assert "Projected token cost" in det_nat.stdout and srv.count_tokens_reqs > 0

                # prune.preview scopes
                for harn_opts, nat_opts in (
                    (["--scope", "user"], ["--scope", "user"]),
                    (["--scope=project"], ["--scope", "project"]),
                    (["--scope", "local"], ["--scope", "local"]),
                ):
                    pr_nat = run_bounded(["claude", "plugin", "prune", "--dry-run", *nat_opts], cwd=project, env=env)
                    assert pr_nat.returncode == 0, pr_nat.stderr
                    assert snapshot(root) == before
                    pr_hc = run_bounded(
                        [str(BINARY), "claude", f"--trace={trace_file}", "cli", "plugin", "prune", "preview", *harn_opts],
                        cwd=project,
                        env=env,
                    )
                    assert pr_hc.returncode == 0, pr_hc.stderr
                    assert snapshot(root) == before
                    assert json.loads(pr_hc.stdout)["result"] == {"output": pr_nat.stdout}

                # validate strict pass & strict failure
                _, val_hc = assert_same_json(
                    ["cli", "plugin", "validate", str(cached), "--strict"],
                    ["plugin", "validate", "--json", str(cached), "--strict"],
                )
                assert val_hc["success"] is True and val_hc["strict"] is True
                warn_nat = run_bounded(["claude", "plugin", "validate", "--json", str(warn_plugin), "--strict"], cwd=project, env=env)
                warn_hc = run_bounded(
                    [str(BINARY), "claude", "cli", "plugin", "validate", str(warn_plugin), "--strict"],
                    cwd=project,
                    env=env,
                )
                assert warn_nat.returncode != 0 and warn_hc.returncode == warn_nat.returncode
                assert json.loads(warn_hc.stdout) == json.loads(warn_nat.stdout)
                assert snapshot(root) == before

                # tag.preview options, dirty repo with --force/-f, and zero git tags created
                for harn_opts, nat_opts in (
                    (["--message", "Release %s", "--remote", "upstream", str(repo)], ["--message", "Release %s", "--remote", "upstream", str(repo)]),
                    (["-m", "Release %s", "--remote=upstream", str(repo)], ["-m", "Release %s", "--remote=upstream", str(repo)]),
                ):
                    tag_nat = run_bounded(["claude", "plugin", "tag", "--dry-run", *nat_opts], cwd=project, env=env)
                    assert tag_nat.returncode == 0, tag_nat.stderr
                    assert snapshot(root) == before
                    tag_hc = run_bounded(
                        [str(BINARY), "claude", f"--trace={trace_file}", "cli", "plugin", "tag", "preview", *harn_opts],
                        cwd=project,
                        env=env,
                    )
                    assert tag_hc.returncode == 0, tag_hc.stderr
                    assert snapshot(root) == before
                    assert json.loads(tag_hc.stdout)["result"] == {"output": tag_nat.stdout}

                (repo / "dirty.txt").write_text("uncommitted\n", encoding="utf-8")
                before_dirty = snapshot(root)
                dirty_hc = run_bounded([str(BINARY), "claude", "cli", "plugin", "tag", "preview", str(repo)], cwd=project, env=env)
                assert dirty_hc.returncode != 0 and not dirty_hc.stdout
                assert snapshot(root) == before_dirty
                for fflag in ("--force", "-f"):
                    fnat = run_bounded(["claude", "plugin", "tag", "--dry-run", fflag, str(repo)], cwd=project, env=env)
                    assert fnat.returncode == 0, fnat.stderr
                    fhc = run_bounded(
                        [str(BINARY), "claude", f"--trace={trace_file}", "cli", "plugin", "tag", "preview", fflag, str(repo)],
                        cwd=project,
                        env=env,
                    )
                    assert fhc.returncode == 0, fhc.stderr
                    assert json.loads(fhc.stdout)["result"] == {"output": fnat.stdout}
                    assert snapshot(root) == before_dirty
                tags_out = run_bounded(["git", "tag", "-l"], cwd=repo, env=env)
                assert tags_out.returncode == 0 and tags_out.stdout == ""

                # Fail-closed negative checks must reject without residue.
                for bad in (
                    ["cli", "plugin", "list", "--available"],
                    ["cli", "plugin", "list", "--data-size", "missing-test-plugin"],
                    ["cli", "plugin", "details", "missing-test-plugin"],
                    ["cli", "plugin", "configure", "missing-test-plugin"],
                    ["cli", "plugin", "prune", "preview", "--yes"],
                    ["cli", "plugin", "tag", "preview", "--push", str(repo)],
                    ["cli", "plugin", "tag", "preview", "--dry-run", str(repo)],
                    ["cli", "plugin", "tag", "preview", str(project)],
                ):
                    res = run_bounded([str(BINARY), "claude", *bad], cwd=project, env=env)
                    assert res.returncode != 0 and not res.stdout, (bad, res.returncode, res.stdout, res.stderr)
                    assert snapshot(root) == before_dirty

            # Confirm external endpoints (e.g. plugin available marketplace fetch) were proxy-blocked, never leaked.
            for method, target in srv.blocked_reqs:
                assert method == "CONNECT", f"unexpected blocked request: {(method, target)}"
            assert not srv.messages_reqs, f"unexpected model requests: {srv.messages_reqs}"


if __name__ == "__main__":
    main()
