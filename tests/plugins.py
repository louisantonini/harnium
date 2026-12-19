"""Focused integration checks for plugin read-only CLI operations."""
import json
import os
from pathlib import Path
import subprocess
import sys
import tempfile
import threading
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer

binary = Path(sys.argv[1]).resolve(strict=True)
requests = []


class LocalApi(BaseHTTPRequestHandler):
    def log_message(self, *args):
        pass

    def do_POST(self):
        length = int(self.headers.get("Content-Length", "0"))
        body = self.rfile.read(length)
        requests.append((self.path, body))
        if self.path.startswith("/v1/messages/count_tokens"):
            payload = json.dumps({"input_tokens": 12}).encode()
            self.send_response(200)
            self.send_header("Content-Type", "application/json")
            self.send_header("Content-Length", str(len(payload)))
            self.end_headers()
            self.wfile.write(payload)
            return
        self.send_response(500)
        self.end_headers()

    def do_GET(self):
        requests.append((self.path, b""))
        self.send_response(500)
        self.end_headers()


def make_plugin(plugin_dir, name="iris", version="1.0.0"):
    (plugin_dir / ".claude-plugin").mkdir(parents=True)
    (plugin_dir / ".claude-plugin/plugin.json").write_text(json.dumps(dict(
        name=name,
        version=version,
        description="Synthetic test plugin",
        author=dict(name="Test"),
    )))
    (plugin_dir / "skills/greet").mkdir(parents=True)
    (plugin_dir / "skills/greet/SKILL.md").write_text(
        "---\nname: greet\ndescription: Say hello\n---\nHello world!\n"
    )


def check(home, port):
    config = home / ".claude"
    config.mkdir()
    env = dict(
        PATH=os.environ["PATH"],
        HOME=str(home),
        TMPDIR=str(home),
        CLAUDE_CONFIG_DIR=str(config),
        ANTHROPIC_AUTH_TOKEN="local-test",
        ANTHROPIC_BASE_URL=f"http://127.0.0.1:{port}",
        DISABLE_AUTOUPDATER="1",
        CLAUDE_CODE_DISABLE_NONESSENTIAL_TRAFFIC="1",
    )

    def invoke(*args, cwd=home):
        return subprocess.run(
            args,
            cwd=cwd,
            env=env,
            stdin=subprocess.DEVNULL,
            capture_output=True,
            timeout=20,
            text=True,
        )

    def cli(*args, cwd=home):
        p = invoke(binary, "claude", *args[0].removeprefix("cli.").replace(".", " ").split(), *args[1:], cwd=cwd)
        assert p.returncode == 0, (args, p.stderr, p.stdout[:300])
        if args[0] in ("launch","logs","stop","cli.plugin.validate"):
            return p.stdout
        record=json.loads(p.stdout)
        assert record["meta"]["implementation"]=="cli" and record["meta"]["outcome"]=="observed"
        return json.dumps(record["result"])

    caps = json.loads(cli("capabilities"))
    assert caps["version_match"], caps["installed_version"]
    assert caps["reference"]["cli.plugin.details"]["implemented"] is True
    assert caps["reference"]["cli.plugin.details"]["verified"] is True
    assert caps["reference"]["cli.plugin.details"]["available"] is True
    assert caps["reference"]["cli.plugin.tag.preview"]["implemented"] is True
    assert caps["reference"]["cli.plugin.tag.preview"]["verified"] is True
    assert caps["reference"]["cli.plugin.tag.preview"]["available"] is True

    (config / ".claude.json").write_text(json.dumps(dict(
        hasCompletedOnboarding=True,
        theme="dark",
        lastOnboardingVersion=caps["installed_version"],
        projects={str(home): dict(hasTrustDialogAccepted=True)},
    )))

    # Set up a disposable local marketplace and installed plugin.
    root = config / "plugins"
    market = home / "local-market"
    (market / ".claude-plugin").mkdir(parents=True)
    (market / ".claude-plugin/marketplace.json").write_text(json.dumps(dict(
        name="test",
        owner=dict(name="Test"),
        plugins=[dict(name="iris", source="./plugins/iris", version="1.0.0")],
    )))
    make_plugin(market / "plugins/iris")
    cached = root / "cache/test/iris/1"
    make_plugin(cached)
    entry = dict(scope="user", installPath=str(cached), version="1.0.0")
    (root / "installed_plugins.json").write_text(
        json.dumps({"version": 2, "plugins": {"iris@test": [entry]}})
    )
    (root / "known_marketplaces.json").write_text(json.dumps({
        "test": {
            "source": {"source": "directory", "path": str(market)},
            "installLocation": str(market),
            "lastUpdated": "2026-01-01T00:00:00.000Z",
        }
    }))
    (config / "settings.json").write_text(
        json.dumps({"enabledPlugins": {"iris@test": True}})
    )

    for path in (["plugin","details"],["plugin","tag","preview"]):
        help_result = invoke(binary, "claude", "--trace", *path, "--help")
        assert help_result.returncode == 0 and "Usage:" in help_result.stdout and not help_result.stderr

    # cli.plugin.details positive cases
    op = "cli.plugin.details"
    for name in ("iris@test", "iris", "cc-plugin-agents-md@builtin"):
        expected = invoke("claude", "plugin", "details", name)
        assert expected.returncode == 0, (name, expected.stderr, expected.stdout)
        actual = json.loads(cli(op, name))
        assert actual == {"output": expected.stdout}, (name, actual)
    iris_out = json.loads(cli(op, "iris@test"))["output"]
    assert "iris 1.0.0" in iris_out
    assert "Source: iris@test" in iris_out
    assert "Skills (1)  greet" in iris_out
    assert "Projected token cost" in iris_out

    # cli.plugin.details negative cases
    missing_native = invoke("claude", "plugin", "details", "missing-test-plugin")
    assert missing_native.returncode != 0
    missing = invoke(binary, "claude", *op.removeprefix("cli.").split("."), "missing-test-plugin")
    assert missing.returncode != 0 and not missing.stdout
    for bad in ([], ["--invalid"], ["--json"], ["iris@test", "extra"]):
        rejected = invoke(binary, "claude", *op.removeprefix("cli.").split("."), *bad)
        assert rejected.returncode != 0 and not rejected.stdout, bad

    # cli.plugin.tag.preview in a disposable local git plugin repo
    repo = home / "tag-plugin"
    make_plugin(repo, name="iris", version="1.2.3")
    for git_cmd in (
        ["git", "init"],
        ["git", "config", "user.name", "Test"],
        ["git", "config", "user.email", "test@example.com"],
        ["git", "add", "."],
        ["git", "commit", "-m", "init"],
    ):
        g = invoke(*git_cmd, cwd=repo)
        assert g.returncode == 0, (git_cmd, g.stderr)

    tag_op = "cli.plugin.tag.preview"
    expected_cwd = invoke("claude", "plugin", "tag", "--dry-run", cwd=repo)
    assert expected_cwd.returncode == 0, (expected_cwd.stderr, expected_cwd.stdout)
    actual_cwd = json.loads(cli(tag_op, cwd=repo))
    assert actual_cwd == {"output": expected_cwd.stdout}
    assert "iris--v1.2.3" in actual_cwd["output"]

    for options in (
        [str(repo)],
        ["--message", "Release %s", "--remote", "upstream", str(repo)],
        ["-m", "Release %s", "--remote=upstream", str(repo)],
    ):
        expected = invoke("claude", "plugin", "tag", "--dry-run", *options)
        assert expected.returncode == 0, (options, expected.stderr, expected.stdout)
        actual = json.loads(cli(tag_op, *options))
        assert actual == {"output": expected.stdout}, (options, actual)
    custom_out = json.loads(
        cli(tag_op, "--message=Release %s", "--remote=upstream", str(repo))
    )["output"]
    assert 'tag -a iris--v1.2.3 -m "Release 1.2.3"' in custom_out
    assert "push upstream refs/tags/iris--v1.2.3" in custom_out

    # Dirty repo rejected without --force, allowed with --force / -f
    (repo / "dirty.txt").write_text("uncommitted\n")
    dirty_native = invoke("claude", "plugin", "tag", "--dry-run", str(repo))
    assert dirty_native.returncode != 0
    dirty_actual = invoke(binary, "claude", *tag_op.removeprefix("cli.").split("."), str(repo))
    assert dirty_actual.returncode != 0 and not dirty_actual.stdout

    for force_flag in ("--force", "-f"):
        expected = invoke("claude", "plugin", "tag", "--dry-run", force_flag, str(repo))
        assert expected.returncode == 0, (force_flag, expected.stderr, expected.stdout)
        actual = json.loads(cli(tag_op, force_flag, str(repo)))
        assert actual == {"output": expected.stdout}, force_flag

    # Non-plugin directory and invalid/mutating arguments rejected
    non_plugin_native = invoke("claude", "plugin", "tag", "--dry-run", str(home))
    assert non_plugin_native.returncode != 0
    non_plugin = invoke(binary, "claude", *tag_op.removeprefix("cli.").split("."), str(home))
    assert non_plugin.returncode != 0 and not non_plugin.stdout

    for bad in (["--push", str(repo)], ["--dry-run", str(repo)], ["--invalid"], ["--remote"]):
        rejected = invoke(binary, "claude", *tag_op.removeprefix("cli.").split("."), *bad)
        assert rejected.returncode != 0 and not rejected.stdout, bad

    # Confirm strictly read-only: no git tags created
    tags = invoke("git", "tag", "-l", cwd=repo)
    assert tags.returncode == 0 and tags.stdout == "", tags.stdout

    assert requests and all(path.startswith("/v1/messages/count_tokens") for path, _ in requests), requests
    print("cli.plugin.details and cli.plugin.tag.preview checks passed.")


if __name__ == "__main__":
    with tempfile.TemporaryDirectory() as tmp, ThreadingHTTPServer(
        ("127.0.0.1", 0), LocalApi
    ) as server:
        threading.Thread(target=server.serve_forever, daemon=True).start()
        try:
            check(Path(tmp).resolve(), server.server_port)
        finally:
            server.shutdown()
