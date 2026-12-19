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
        p = invoke(binary, "claude", *args, cwd=cwd)
        assert p.returncode == 0, (args, p.stderr, p.stdout[:300])
        return p.stdout

    caps = json.loads(cli("capabilities"))
    assert caps["version_match"], caps["installed_version"]
    assert caps["reference"]["cli.plugin.details"]["implemented"] is True
    assert caps["reference"]["cli.plugin.details"]["verified"] is True
    assert caps["reference"]["cli.plugin.details"]["available"] is True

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
    missing = invoke(binary, "claude", op, "missing-test-plugin")
    assert missing.returncode != 0 and not missing.stdout
    for bad in ([], ["--help"], ["--json"], ["iris@test", "extra"]):
        rejected = invoke(binary, "claude", op, *bad)
        assert rejected.returncode != 0 and not rejected.stdout, bad

    assert all(path.startswith("/v1/messages/count_tokens") for path, _ in requests), requests
    print("cli.plugin.details checks passed.")


if __name__ == "__main__":
    with tempfile.TemporaryDirectory() as tmp, ThreadingHTTPServer(
        ("127.0.0.1", 0), LocalApi
    ) as server:
        threading.Thread(target=server.serve_forever, daemon=True).start()
        try:
            check(Path(tmp).resolve(), server.server_port)
        finally:
            server.shutdown()
