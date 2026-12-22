"""Integration checks with a disposable Claude home and local Messages API."""

MEMBERS = ['attach', 'cli.auto-mode.config', 'cli.auto-mode.defaults', 'cli.plugin.available', 'cli.plugin.configure', 'cli.plugin.list', 'cli.plugin.marketplace.list', 'cli.plugin.prune.preview', 'cli.plugin.validate', 'launch', 'cli.agents', 'cli.agents.all', 'logs', 'stop']

import fcntl
import pty
import select
import struct
import termios
import json
import os
from pathlib import Path
import subprocess
import sys
import tempfile
import threading
import time
from http.server import ThreadingHTTPServer

sys.dont_write_bytecode = True
from verification.fixtures.claude.fixture import Messages, requests, harnctl


def check(home, port):
    config = home / ".claude"
    config.mkdir()
    env = dict(PATH=os.environ["PATH"], HOME=str(home), TMPDIR=str(home),
               CLAUDE_CONFIG_DIR=str(config), ANTHROPIC_AUTH_TOKEN="local-test",
               ANTHROPIC_BASE_URL=f"http://127.0.0.1:{port}",
               DISABLE_AUTOUPDATER="1", CLAUDE_CODE_DISABLE_NONESSENTIAL_TRAFFIC="1")

    def invoke(*args):
        return subprocess.run(args, cwd=home, env=env, stdin=subprocess.DEVNULL,
                              capture_output=True, timeout=20, text=True)

    def cli(*args):
        p = invoke(*harnctl, *args[0].replace(".", " ").split(), *args[1:])
        assert p.returncode == 0, (args, p.stderr, p.stdout[:300])
        if args[0] in ("cli launch", "cli logs", "cli stop", "cli.plugin.validate"):
            return p.stdout
        record=json.loads(p.stdout)
        assert record["meta"]["implementation"] == ("discovery" if args[0] == "bindings" else "cli") and record["meta"]["outcome"]=="observed"
        return json.dumps(record["result"])

    caps = json.loads(cli("bindings"))
    assert caps["version_match"], caps["installed_version"]
    assert sum(map(len, caps["interfaces"].values())) == caps["counts"]["implemented"]
    assert all(item["source"] for item in (v for entries in caps["interfaces"].values() for v in entries.values()))
    assert all(item["implemented"] and item["command"] in caps["commands"]
               for entries in caps["interfaces"].values() for item in entries.values())
    assert caps["interfaces"]["cli"]["stop"]["available"] is None
    assert "send" not in caps["interfaces"]["cli"]
    assert caps["counts"]["implemented"] == sum(map(len, caps["interfaces"].values()))
    assert caps["counts"]["commands"] == len(caps["commands"])
    assert set(caps["counts"]) == {"commands", "derived", "implemented", "native"}
    assert invoke(*harnctl, "send").returncode != 0
    assert invoke(*harnctl, "launch").returncode != 0
    assert invoke(*harnctl, "instances").returncode != 0
    (config / ".claude.json").write_text(json.dumps(dict(
        hasCompletedOnboarding=True, theme="dark", lastOnboardingVersion=caps["installed_version"],
        projects={str(home): dict(hasTrustDialogAccepted=True)})))
    def compare(operation, native, *options):
        expected = invoke("claude", *native, *options)
        assert expected.returncode == 0, expected.stderr
        actual = json.loads(cli(operation, *options))
        assert actual == json.loads(expected.stdout), (operation, options)
        return actual

    rules = "cli.auto-mode.defaults"
    defaults = compare(rules, ["auto-mode", "defaults"])
    filtered = compare(rules, ["auto-mode", "defaults"], "--label", "Test")
    assert filtered != defaults and filtered == json.loads(cli(rules, "--label=test"))
    auto_config = compare("cli.auto-mode.config", ["auto-mode", "config"])
    assert isinstance(auto_config, dict) and auto_config
    compare("cli.plugin.marketplace.list", ["plugin", "marketplace", "list", "--json"])
    plugins = "cli.plugin.list"
    native = ["plugin", "list", "--json"]
    # Built-ins appear in plugin list but cannot be targeted by --data-size.
    root = config / "plugins"
    plugin = root / "cache/test/iris/1"
    (plugin / ".claude-plugin").mkdir(parents=True)
    (plugin / ".claude-plugin/plugin.json").write_text(json.dumps(dict(
        name="iris", version="1.0.0",
        description="Synthetic test plugin", author=dict(name="Test"))))
    entry = dict(scope="user", installPath=str(plugin), version="1.0.0")
    (root / "installed_plugins.json").write_text(json.dumps({"version": 2, "plugins": {"iris@test": [entry]}}))
    compare(plugins, native)
    compare(plugins, native, "--data-size")
    sized = compare(plugins, native, "--data-size", "iris@test")
    assert sized == json.loads(cli(plugins, "--data-size=iris@test"))
    missing = invoke(*harnctl, *plugins.split("."), "--data-size", "missing-test-plugin")
    assert missing.returncode != 0 and not missing.stdout
    available = compare("cli.plugin.available", ["plugin", "list", "--available", "--json"])
    assert any(p["id"] == "iris@test" for p in available["installed"]) and "available" in available
    configured = compare("cli.plugin.configure", ["plugin", "configure", "--json"], "cc-plugin-agents-md@builtin")
    assert configured["pluginId"] == "cc-plugin-agents-md@builtin"
    validate = "cli.plugin.validate"
    valid = compare(validate, ["plugin", "validate", "--json"], str(plugin))
    assert valid["success"] is True and valid["strict"] is False
    strict_valid = compare(validate, ["plugin", "validate", "--json"], str(plugin), "--strict")
    assert strict_valid["success"] is True and strict_valid["strict"] is True
    warn = home / "warn-plugin"
    (warn / ".claude-plugin").mkdir(parents=True)
    (warn / ".claude-plugin/plugin.json").write_text(json.dumps(dict(name="warn", version="1.0.0")))
    strict_expected = invoke("claude", "plugin", "validate", "--json", str(warn), "--strict")
    strict_actual = invoke(*harnctl, *validate.split("."), str(warn), "--strict")
    assert strict_expected.returncode != 0 and strict_actual.returncode == strict_expected.returncode
    assert json.loads(strict_actual.stdout) == json.loads(strict_expected.stdout)
    assert json.loads(strict_actual.stdout)["success"] is False
    prune = "cli.plugin.prune.preview"
    for options in ([], ["--scope", "user"], ["--scope", "project"], ["--scope", "local"]):
        expected = invoke("claude", "plugin", "prune", "--dry-run", *options)
        assert expected.returncode == 0, expected.stderr
        actual = json.loads(cli(prune, *options))
        assert actual == {"output": expected.stdout} and actual["output"], options
    assert json.loads(cli(prune, "--scope=user")) == json.loads(cli(prune, "--scope", "user"))
    assert invoke(*harnctl, *prune.split("."), "--yes").returncode != 0
    print("Default rules, config, plugin, validate, configure, prune and marketplace outputs matched Claude CLI.")
    hook = home / "user's hook"
    hook.write_text("""#!/usr/bin/env python3
import sys, json
event = json.load(sys.stdin)["hook_event_name"]
print(json.dumps({"hookSpecificOutput":{"hookEventName":event,"additionalContext":"marker-"+event}}))
""")
    hook.chmod(0o700)
    assert "local-ok" in cli("cli launch", "--on", "SessionStart", hook,
                             "--on", "UserPromptSubmit", hook, "--", "-p", "local probe")
    assert any(all(marker in json.dumps(r["messages"]) for marker in
                   ("marker-SessionStart", "marker-UserPromptSubmit", "local probe"))
               for r in requests if "messages" in r), [list(r.keys()) for r in requests]
    print("Both hook contributions reached the mock endpoint.")
    try:
        cli("cli launch", "--", "--bg", "--name", "orchid")
        for _ in range(25):
            rows = json.loads(cli("cli agents"))
            if rows and rows[0].get("pid") and rows[0].get("sessionId"):
                break
            time.sleep(.2)
        assert len(rows) == 1 and rows[0]["name"] == "orchid", rows
        sid = rows[0]["id"]
        live = json.loads(cli("bindings", "--instance", sid))["interfaces"]["cli"]
        assert live["stop"]["available"] and live["attach"]["available"]
        assert invoke(*harnctl, "cli", "stop", sid[:4]).returncode != 0
        cli("cli logs", sid)
        master, slave = pty.openpty()
        try:
            fcntl.ioctl(slave, termios.TIOCSWINSZ, struct.pack("HHHH", 36, 110, 0, 0))
            client = subprocess.Popen([*harnctl, "cli", "attach", sid], env=env, cwd=home,
                                      stdin=slave, stdout=slave, stderr=slave)
            try:
                output = bytearray()
                typed = False
                deadline = time.monotonic() + 6
                while time.monotonic() < deadline and client.poll() is None:
                    if select.select([master], [], [], .1)[0]:
                        output.extend(os.read(master, 8192))
                        if not typed and "❯".encode() in output:
                            os.write(master, b"lavender")
                            typed = True
                        if b"lavender" in output:
                            break
                assert typed and b"lavender" in output and client.poll() is None, output[-250:]
            finally:
                if client.poll() is None:
                    client.terminate()
                    try:
                        client.wait(2)
                    except subprocess.TimeoutExpired:
                        client.kill()
                        client.wait()
        finally:
            os.close(slave)
            os.close(master)
        cli("cli stop", sid)
        for _ in range(25):
            completed, = [row for row in json.loads(cli("cli agents", "--all")) if row["id"] == sid]
            if completed["state"] == "stopped":
                break
            time.sleep(.2)
        assert completed["state"] == "stopped" and completed["sessionId"] == rows[0]["sessionId"]
        native = invoke("claude", "agents", "--json", "--all")
        assert native.returncode == 0, native.stderr
        assert any(row["id"] == sid and row["state"] == completed["state"]
                   for row in json.loads(native.stdout))
        stopped = json.loads(cli("bindings", "--instance", sid))["interfaces"]["cli"]
        assert not stopped["stop"]["available"], stopped["stop"]
        print("Background discovery, inspection, logs, attach and exact-id stop passed.")
    finally:
        invoke("claude", "daemon", "stop", "--any")


if __name__ == "__main__":
    with tempfile.TemporaryDirectory() as tmp, ThreadingHTTPServer(("127.0.0.1", 0), Messages) as server:
        threading.Thread(target=server.serve_forever, daemon=True).start()
        try:
            check(Path(tmp).resolve(), server.server_port)
        finally:
            server.shutdown()
