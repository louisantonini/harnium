"""Integration checks for cli.model and cli.effort with a disposable Claude home and local Messages API."""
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
        p = invoke(binary, "claude", *args)
        assert p.returncode == 0, (args, p.stderr, p.stdout[:300])
        return p.stdout

    caps = json.loads(cli("capabilities"))["result"]
    assert caps["version_match"], caps["installed_version"]
    model_ref = caps["reference"]["cli.model"]
    assert model_ref["implemented"] is True and model_ref["verified"] is True and model_ref["available"] is True, model_ref
    effort_ref = caps["reference"]["cli.effort"]
    assert effort_ref["implemented"] is True and effort_ref["verified"] is True and effort_ref["available"] is True, effort_ref
    (config / ".claude.json").write_text(json.dumps(dict(
        hasCompletedOnboarding=True, theme="dark", lastOnboardingVersion=caps["installed_version"],
        projects={str(home): dict(hasTrustDialogAccepted=True)})))

    # Positive: full model ID reaches the mock endpoint unchanged.
    requests.clear()
    out = cli("launch", "--model", "claude-sonnet-4-6", "--", "-p", "local probe")
    assert "local-ok" in out, out
    models = [r.get("model") for r in requests]
    assert "claude-sonnet-4-6" in models, models

    # Positive: aliases resolve identically to native `claude --model`.
    observed = {}
    for alias in ("sonnet", "haiku"):
        requests.clear()
        native = invoke("claude", "--model", alias, "-p", "local probe")
        assert native.returncode == 0, native.stderr
        expected_models = [r.get("model") for r in requests]
        assert expected_models, alias

        requests.clear()
        out = cli("launch", "--model", alias, "--", "-p", "local probe")
        assert "local-ok" in out, out
        actual_models = [r.get("model") for r in requests]
        assert actual_models == expected_models, (alias, actual_models, expected_models)
        observed[alias] = actual_models[0]
    assert observed["sonnet"] != observed["haiku"], observed

    # Negative: invalid cli.model invocations fail before launching Claude.
    for bad in (
        (),
        ("",),
        ("--model", "sonnet"),
        ("sonnet", "-p", "local probe"),
        ("sonnet", "--", "--model", "haiku", "-p", "local probe"),
        ("sonnet", "--", "--model=haiku", "-p", "local probe"),
    ):
        requests.clear()
        res = invoke(binary, "claude", "launch", "--model", *bad)
        assert res.returncode != 0 and not res.stdout and not requests, (bad, res.returncode, res.stderr, requests)

    print("cli.model positive and negative checks passed:", observed)

    # Positive: all supported effort levels reach the mock endpoint in output_config.effort.
    observed_efforts = {}
    for level in ("low", "medium", "high", "xhigh", "max"):
        requests.clear()
        out = cli("launch", "--effort", level, "--", "-p", "local probe")
        assert "local-ok" in out, out
        efforts = [r.get("output_config", {}).get("effort") for r in requests]
        assert level in efforts, (level, efforts)
        observed_efforts[level] = efforts[0]
    assert set(observed_efforts.values()) == {"low", "medium", "high", "xhigh", "max"}, observed_efforts

    # Negative: invalid cli.effort invocations fail before launching Claude.
    for bad in (
        (),
        ("",),
        ("invalid-level", "--", "-p", "local probe"),
        ("HIGH", "--", "-p", "local probe"),
        ("--effort", "high"),
        ("high", "-p", "local probe"),
        ("high", "--", "--effort", "low", "-p", "local probe"),
        ("high", "--", "--effort=low", "-p", "local probe"),
    ):
        requests.clear()
        res = invoke(binary, "claude", "launch", "--effort", *bad)
        assert res.returncode != 0 and not res.stdout and not requests, (bad, res.returncode, res.stderr, requests)

    print("cli.effort positive and negative checks passed:", observed_efforts)


if __name__ == "__main__":
    with tempfile.TemporaryDirectory() as tmp, ThreadingHTTPServer(("127.0.0.1", 0), Messages) as server:
        threading.Thread(target=server.serve_forever, daemon=True).start()
        try:
            check(Path(tmp).resolve(), server.server_port)
        finally:
            server.shutdown()
