"""Integration checks with a disposable Claude home and local Messages API."""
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
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer

binary = Path(sys.argv[1]).resolve(strict=True)
requests = []


class Messages(BaseHTTPRequestHandler):
    def log_message(self, *args):
        pass

    def do_POST(self):
        body = json.loads(self.rfile.read(int(self.headers["Content-Length"])))
        requests.append(body)
        self.send_response(200)
        self.send_header("Content-Type", "text/event-stream")
        self.end_headers()

        def event(kind, **fields):
            data = json.dumps(dict(type=kind, **fields))
            self.wfile.write(f"event: {kind}\ndata: {data}\n\n".encode())

        event("message_start", message=dict(id="msg_test", type="message", role="assistant",
              model=body["model"], content=[], usage=dict(input_tokens=8, output_tokens=0)))
        event("content_block_start", index=0, content_block=dict(type="text", text=""))
        event("content_block_delta", index=0, delta=dict(type="text_delta", text="local-ok"))
        event("content_block_stop", index=0)
        event("message_delta", delta=dict(stop_reason="end_turn", stop_sequence=None),
              usage=dict(output_tokens=1))
        event("message_stop")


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
        p = invoke(binary, "claude", *args[0].removeprefix("cli.").replace(".", " ").split(), *args[1:])
        assert p.returncode == 0, (args, p.stderr, p.stdout[:300])
        if args[0] in ("launch","logs","stop","cli.plugin.validate"):
            return p.stdout
        record=json.loads(p.stdout)
        assert record["meta"]["implementation"]=="cli" and record["meta"]["outcome"]=="observed"
        return json.dumps(record["result"])

    caps = json.loads(cli("capabilities"))
    assert caps["version_match"], caps["installed_version"]
    assert sum(caps["groups"].values()) == caps["counts"]["known"]
    assert all(item["source"] for item in caps["reference"].values())
    assert all(item["implemented"] == (item["command"] in caps["commands"])
               for key, item in caps["reference"].items())
    assert caps["reference"]["stop"]["available"] is None
    assert caps["reference"]["send"]["implemented"] is False
    assert caps["counts"]["known"] == len(caps["reference"])
    assert caps["counts"]["commands"] == len(caps["commands"])
    assert caps["counts"]["verified"] == sum(r["verified"] for r in caps["reference"].values())
    assert invoke(binary, "claude", "send").returncode != 0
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
    missing = invoke(binary, "claude", *plugins.removeprefix("cli.").split("."), "--data-size", "missing-test-plugin")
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
    strict_actual = invoke(binary, "claude", *validate.removeprefix("cli.").split("."), str(warn), "--strict")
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
    assert invoke(binary, "claude", *prune.removeprefix("cli.").split("."), "--yes").returncode != 0
    print("Default rules, config, plugin, validate, configure, prune and marketplace outputs matched Claude CLI.")
    hook = home / "user's hook"
    hook.write_text("""#!/usr/bin/env python3
import sys, json
event = json.load(sys.stdin)["hook_event_name"]
print(json.dumps({"hookSpecificOutput":{"hookEventName":event,"additionalContext":"marker-"+event}}))
""")
    hook.chmod(0o700)
    assert "local-ok" in cli("launch", "--on", "SessionStart", hook,
                             "--on", "UserPromptSubmit", hook, "--", "-p", "local probe")
    assert any(all(marker in json.dumps(r["messages"]) for marker in
                   ("marker-SessionStart", "marker-UserPromptSubmit", "local probe"))
               for r in requests if "messages" in r), [list(r.keys()) for r in requests]
    print("Both hook contributions reached the mock endpoint.")
    try:
        cli("launch", "--", "--bg", "--name", "orchid")
        for _ in range(25):
            rows = json.loads(cli("instances"))
            if rows:
                break
            time.sleep(.2)
        assert len(rows) == 1 and rows[0]["name"] == "orchid", rows
        sid = rows[0]["id"]
        assert json.loads(cli("inspect session", sid))["sessionId"] == rows[0]["sessionId"]
        live = json.loads(cli("capabilities", "--instance", sid))["reference"]
        assert live["stop"]["available"] and live["attach"]["available"]
        assert invoke(binary, "claude", "stop", sid[:4]).returncode != 0
        cli("logs", sid)
        master, slave = pty.openpty()
        try:
            fcntl.ioctl(slave, termios.TIOCSWINSZ, struct.pack("HHHH", 36, 110, 0, 0))
            client = subprocess.Popen([binary, "claude", "attach", sid], env=env, cwd=home,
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
        cli("stop", sid)
        assert json.loads(cli("inspect session", sid))["state"] == "stopped"
        stopped = json.loads(cli("capabilities", "--instance", sid))["reference"]
        assert not stopped["stop"]["available"] and stopped["inspect"]["available"], (stopped["stop"],cli("inspect",sid))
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
