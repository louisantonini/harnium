"""Exercise controls on two running clients against the local Messages endpoint."""
from contextlib import contextmanager
from http.server import ThreadingHTTPServer
import json
import os
from pathlib import Path
import queue
import secrets
import subprocess
import tempfile
import threading

from verification.fixtures.claude.fixture import Messages, requests, harnctl


class Client:
    def __init__(self, process):
        self.proc = process
        self.records = queue.Queue()
        threading.Thread(target=self.read, daemon=True).start()

    def read(self):
        for line in self.proc.stdout:
            self.records.put(json.loads(line))
        self.records.put(None)

    def send(self, obj):
        self.proc.stdin.write(json.dumps(obj) + "\n")
        self.proc.stdin.flush()

    def wait(self, kind, request_id=None):
        while True:
            record = self.records.get(timeout=20)
            assert record is not None, (kind, self.proc.poll())
            if record["type"] == kind:
                if request_id:
                    reply = record["response"]
                    assert reply["request_id"] == request_id and reply["subtype"] == "success", record
                    return reply.get("response")
                return record

    def turn(self, text):
        requests.clear()
        self.send(dict(type="user", message=dict(role="user", content=text)))
        assert self.wait("result")["subtype"] == "success"
        body, = requests
        assert text in json.dumps(body["messages"])
        return json.dumps(body["messages"])


@contextmanager
def clients(sdk):
    with tempfile.TemporaryDirectory() as tmp, ThreadingHTTPServer(("127.0.0.1", 0), Messages) as server:
        threading.Thread(target=server.serve_forever, daemon=True).start()
        home = Path(tmp).resolve()
        project = home / "project"
        project.mkdir()
        env = dict(PATH=os.environ["PATH"], HOME=str(home), TMPDIR=str(home),
                   CLAUDE_CONFIG_DIR=str(home / ".claude"), ANTHROPIC_AUTH_TOKEN="local-test",
                   ANTHROPIC_BASE_URL=f"http://127.0.0.1:{server.server_port}",
                   DISABLE_AUTOUPDATER="1", CLAUDE_CODE_DISABLE_NONESSENTIAL_TRAFFIC="1")
        @contextmanager
        def launch(*args, expected_exit=0):
            cmd = ([*harnctl, "sdk", "query", "--sdk", sdk, "--project", project, "--project-settings", *args] if sdk else
                   ["claude", "-p", "--input-format", "stream-json", "--output-format", "stream-json", "--verbose"])
            proc = subprocess.Popen(cmd, cwd=project, env=env, stdin=subprocess.PIPE, stdout=subprocess.PIPE, text=True)
            try:
                yield Client(proc)
                proc.stdin.close()
                assert proc.wait(timeout=12) == expected_exit
            finally:
                if proc.poll() is None:
                    proc.kill()
                    proc.wait()
                proc.stdin.close()
                proc.stdout.close()

        try:
            yield project, launch, env
        finally:
            server.shutdown()


def exercise(sdk=None):
    with clients(sdk) as (project, launch, env):
        marker = secrets.token_hex(12)
        settings = {"hooks": {"UserPromptSubmit": [{"hooks": [{"type": "command", "command": f"echo {marker}"}]}]}}

        def control(client, key, value=None):
            subtype = "reload_skills" if value is None else "apply_flag_settings"
            if sdk:
                request = dict(subtype=subtype)
                if value is not None:
                    request["settings"] = value
                client.send(dict(type="control_request", request_id=key, request=request))
            else:
                cmd = [*harnctl, "stream-json", subtype.replace("_", "-"), key]
                if value is not None:
                    cmd.append(json.dumps(value))
                subprocess.run(cmd, stdout=client.proc.stdin, env=env, cwd=project, check=True, timeout=10)
            return client.wait("control_response", key)

        flags = ["--reload-skills", "--apply-flag-settings", json.dumps(settings)] if sdk else []
        with launch() as sibling:
            with launch(*flags) as target:
                if sdk:
                    target.wait("control_response", "initial-settings")
                    target.wait("control_response", "initial-skills")
                else:
                    control(target, "install", settings)
                assert target.turn("first").count(marker) == 1
                assert marker not in sibling.turn("other")
                skill = project / ".claude/skills/sample/SKILL.md"
                skill.parent.mkdir(parents=True)
                description = secrets.token_hex(10)
                first, second = secrets.token_hex(12), secrets.token_hex(12)
                skill.write_text(f"---\nname: sample\ndescription: {description}\n---\n{first}\n")
                assert description in json.dumps(control(target, "reload"))
                control(target, "clear", {"hooks": {"UserPromptSubmit": []}})
                after = target.turn("second")
                assert description in after and after.count(marker) == 1, "expected only historical hook output"
                assert description not in sibling.turn("sibling")
                assert first not in after
                assert first in target.turn("/sample")
                skill.write_text(skill.read_text().replace(first, second))
                control(target, "replace")
                replaced = target.turn("/sample")
                assert first in replaced and second in replaced
                skill.unlink()
                assert description not in json.dumps(control(target, "remove"))
                retained = target.turn("after removal")
                assert first in retained and second in retained
            assert marker not in sibling.turn("surviving client")
        with launch() as fresh:
            body = fresh.turn("new client")
            assert all(value not in body for value in (marker, description, first, second))
