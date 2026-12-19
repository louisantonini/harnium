"""Integration checks for cli.system-prompt.append with a disposable Claude home and local Messages API."""
import json
import os
from pathlib import Path
import subprocess
import sys
import tempfile
import threading
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer

sys.dont_write_bytecode = True
from fixture import harnctl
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


def system_text(reqs):
    parts = []
    for req in reqs:
        system = req.get("system")
        if isinstance(system, str):
            parts.append(system)
        elif isinstance(system, list):
            parts.extend(block.get("text", "") for block in system if isinstance(block, dict))
    return "\n".join(parts)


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

    def invoke(*args):
        return subprocess.run(
            args,
            cwd=home,
            env=env,
            stdin=subprocess.DEVNULL,
            capture_output=True,
            timeout=20,
            text=True,
        )

    def cli(*args):
        p = invoke(*harnctl, *args)
        assert p.returncode == 0, (args, p.stderr, p.stdout[:300])
        return p.stdout

    caps = json.loads(cli("capabilities"))["result"]
    assert caps["version_match"], caps["installed_version"]
    ref = caps["reference"]["cli.system-prompt.append"]
    assert (
        ref["implemented"] is True
        and ref["verified"] is True
        and ref["available"] is True
        and ref["parameter"] == "append-system-prompt"
    ), ref
    (config / ".claude.json").write_text(json.dumps(dict(
        hasCompletedOnboarding=True,
        theme="dark",
        lastOnboardingVersion=caps["installed_version"],
        projects={str(home): dict(hasTrustDialogAccepted=True)},
    )))

    marker = "HARNCTL_APPEND_MARKER_9F3C7A"
    extra = f"Follow this extra instruction: {marker}\nPreserve $literal 'quotes'."

    # Baseline default system prompt without --append-system-prompt.
    requests.clear()
    baseline_out = cli("launch", "--", "-p", "baseline probe")
    assert "local-ok" in baseline_out, baseline_out
    baseline_sys = system_text(requests)
    assert baseline_sys and marker not in baseline_sys, len(baseline_sys)

    # Positive: unique marker is delivered in system prompt alongside default instructions.
    requests.clear()
    out = cli("launch", "--append-system-prompt", extra, "--", "-p", "append probe")
    assert "local-ok" in out, out
    appended_sys = system_text(requests)
    messages_json = json.dumps([r.get("messages") for r in requests])
    assert extra in appended_sys, appended_sys[-200:]
    assert marker not in messages_json
    assert "You are Claude Code" in appended_sys
    assert len(appended_sys) >= len(baseline_sys) + len(marker), (len(appended_sys), len(baseline_sys))

    # Positive: composable with other launch controls and =value form.
    requests.clear()
    composed_marker = f"COMPOSED_{marker}"
    out = cli(
        "launch",
        "--model",
        "claude-sonnet-4-6",
        f"--append-system-prompt={composed_marker}",
        "--",
        "-p",
        "composed probe",
    )
    assert "local-ok" in out, out
    assert "claude-sonnet-4-6" in [r.get("model") for r in requests]
    composed_sys = system_text(requests)
    assert composed_marker in composed_sys and "You are Claude Code" in composed_sys

    # Positive: native -- passthrough still works when launch control is not used.
    requests.clear()
    passthrough_marker = f"PASSTHROUGH_{marker}"
    out = cli("launch", "--", "--append-system-prompt", passthrough_marker, "-p", "passthrough probe")
    assert "local-ok" in out, out
    assert passthrough_marker in system_text(requests)

    # Negative: rejected inputs and conflicting flags fail before launching Claude.
    prompt_file = str(home / "prompt.txt")
    for bad in (
        (),
        ("",),
        ("   \n\t ",),
        ("bad\x1bprompt",),
        (marker, "-p", "missing-separator"),
        (marker, "--append-system-prompt", "duplicate", "--", "-p", "probe"),
        (marker, "--", "--append-system-prompt", "override", "-p", "probe"),
        (marker, "--", "--append-system-prompt=override", "-p", "probe"),
        (marker, "--", "--append-system-prompt-file", prompt_file, "-p", "probe"),
        (marker, "--", f"--append-system-prompt-file={prompt_file}", "-p", "probe"),
        (marker, "--", "--system-prompt", "replace", "-p", "probe"),
        (marker, "--", "--system-prompt=replace", "-p", "probe"),
        (marker, "--", "--system-prompt-file", prompt_file, "-p", "probe"),
        (marker, "--", f"--system-prompt-file={prompt_file}", "-p", "probe"),
    ):
        requests.clear()
        res = invoke(*harnctl, "launch", "--append-system-prompt", *bad)
        assert res.returncode != 0 and not res.stdout and not requests, (
            bad,
            res.returncode,
            res.stderr,
            requests,
        )

    print("cli.system-prompt.append positive, composable, passthrough and negative checks passed.")


if __name__ == "__main__":
    with tempfile.TemporaryDirectory() as tmp, ThreadingHTTPServer(("127.0.0.1", 0), Messages) as server:
        threading.Thread(target=server.serve_forever, daemon=True).start()
        try:
            check(Path(tmp).resolve(), server.server_port)
        finally:
            server.shutdown()
