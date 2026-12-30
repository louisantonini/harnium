"""Run CLI checks with isolated ACP peers."""
import json
import tempfile
import os
from pathlib import Path
import subprocess
import sys
import unittest

from verification.contracts import harnctl_binary

from . import REVISION

binary = harnctl_binary()


class AntigravityGuards(unittest.TestCase):
    def test_cancel(self):
        subprocess.run([sys.executable, "-B", Path(__file__).with_name("acp_cancel.py"), binary],
                       check=True, timeout=60)

    def test_stream(self):
        subprocess.run([sys.executable, "-B", Path(__file__).with_name("stream.py"), binary],
                       check=True, timeout=60)

    def test_create_hooks_preserves_stale_temporary_file(self):
        with tempfile.TemporaryDirectory() as work:
            peer = Path(work) / "agy"
            peer.write_text(f'#!/bin/sh\n[ "$1" = --version ] || exit 1\necho "{REVISION}"\n')
            peer.chmod(0o700)
            folder = Path(work) / ".agents"
            folder.mkdir()
            hook = Path(work) / "handler"
            hook.write_text("#!/bin/sh\nexit 0\n")
            hook.chmod(0o700)
            # Simulate a crashed publisher whose PID has since been reused.
            setup = """
printf %s "$$" > pid
printf keep > .agents/.harnctl-hooks-$$
printf keep > .agents/.harnctl-hooks-$$-0
exec "$@"
"""
            proc = subprocess.run(
                ["/bin/sh", "-ec", setup, "setup", binary, "antigravity", "hook-config", "create",
                 "--project", work, "--stop", hook],
                cwd=work, env=dict(PATH=work + os.pathsep + os.environ["PATH"], HOME=work),
                capture_output=True, timeout=10,
            )
            self.assertEqual(proc.returncode, 0, proc.stderr)
            pid = (Path(work) / "pid").read_text()
            stale = {folder / f".harnctl-hooks-{pid}{suffix}" for suffix in ("", "-0")}
            self.assertEqual({p.read_text() for p in stale}, {"keep"})
            self.assertEqual(set(folder.iterdir()), stale | {folder / "hooks.json"})

    def test_command_snapshots(self):
        revision = REVISION
        with tempfile.TemporaryDirectory() as work:
            peer = Path(work) / "agy"
            peer.write_text(f"#!{sys.executable} -u\n" + r"""
import json, os, sys
if "--version" in sys.argv:
    print(os.environ["REVISION"])
    sys.exit()

def send(**msg):
    print(json.dumps(dict(jsonrpc="2.0", **msg)), flush=True)

def update(sid, commands):
    send(method="session/update", params=dict(sessionId=sid,
         update=dict(sessionUpdate="available_commands_update", availableCommands=commands)))

init = json.loads(input())
send(id=init["id"], result=dict(protocolVersion=1, agentCapabilities={},
     agentInfo=dict(name="Antigravity ACP Server", version=os.environ["REVISION"])))
req = json.loads(input())
assert req["method"] == "session/new"
case = os.environ["CASE"]
entry = dict(name="target", description="wanted")
update("foreign", [entry])
if case == "empty":
    update("current", [entry])
    update("current", [])
send(id=req["id"], result=dict(sessionId="current"))
if case == "late":
    update("current", [entry])
if case == "malformed":
    update("current", [{}])
""")
            peer.chmod(0o700)
            for case in ("empty", "late", "missing", "malformed"):
                with self.subTest(case=case):
                    proc = subprocess.run([binary, "antigravity", "acp", "session", "commands", "--project", work],
                                          env=dict(PATH=work, HOME=work, CASE=case, REVISION=revision),
                                          capture_output=True, timeout=10)
                    if case in ("missing", "malformed"):
                        self.assertNotEqual(proc.returncode, 0)
                        self.assertFalse(proc.stdout)
                    else:
                        self.assertEqual(proc.returncode, 0, proc.stderr)
                        commands = json.loads(proc.stdout)["result"]["commands"]
                        self.assertEqual(commands, [] if case == "empty" else [dict(name="target", description="wanted")])

    def test_context_controls(self):
        revision = REVISION
        with tempfile.TemporaryDirectory() as work:
            peer = Path(work) / "agy"
            peer.write_text(f"#!{sys.executable} -u\n" + r"""
import json, os, sys
if "--version" in sys.argv:
    print(os.environ["REVISION"])
    sys.exit()
case = os.environ["CASE"]
if "--print" in sys.argv:
    assert sys.argv[1:3] == ["--print", "/skills"]
    print(json.dumps(dict(status="SUCCESS", conversation_id="", num_turns=int(case=="turn"),
                          command=dict(name="skills", data=dict(skills=[dict(name="peer")])))))
    sys.exit()

def send(**msg):
    print(json.dumps(dict(jsonrpc="2.0", **msg)), flush=True)

assert os.path.samefile(os.getcwd(), "/var/empty")

def chunk(session):
    send(method="session/update", params=dict(sessionId=session, update=dict(
         sessionUpdate="agent_message_chunk", content=dict(type="text", text=session))))

send(id=json.loads(input())["id"], result=dict(protocolVersion=1,agentCapabilities={},
     agentInfo=dict(name="Antigravity ACP Server", version=os.environ["REVISION"])))
send(id=json.loads(input())["id"], result=dict(sessionId="owned"))
first = json.loads(input())
assert first["method"] == "session/prompt"
chunk("foreign")
if case == "early":
    send(id=first["id"], result=dict(stopReason="end_turn"))
    sys.exit()
chunk("owned")
second = json.loads(input())
assert second["method"] == "session/prompt" and second["params"]["sessionId"] == "owned"
assert second["params"]["prompt"][0]["text"] == "second" and first["id"] != second["id"]
chunk("owned")
if case == "rpc":
    send(id=second["id"], error=dict(code=-32602,message="denied"))
    sys.exit()
pair = [first, second]
for msg in pair if case == "normal" else pair[::-1]:
    send(id=msg["id"], result=dict(stopReason="end_turn" if msg == first else "cancelled"))
""")
            peer.chmod(0o700)
            reserved = Path(work) / "reserved"
            reserved.symlink_to("/var/empty")
            invalid = subprocess.run([binary, "antigravity", "acp", "session", "list", "--project", reserved],
                                     env=dict(PATH=work, HOME=work, REVISION=revision), capture_output=True, timeout=10)
            self.assertNotEqual(invalid.returncode, 0)
            self.assertIn(b"fallback directory", invalid.stderr)
            for case in ("normal", "reverse", "rpc", "early", "skills", "turn"):
                with self.subTest(case=case):
                    args = (["extensions", "skill", "discover"] if case in ("skills", "turn") else
                            ["acp", "turn", "steer", "--text", "first", "--steer", "second"])
                    proc = subprocess.run([binary, "antigravity", *args, "--project", work],
                                          env=dict(PATH=work, HOME=work, CASE=case, REVISION=revision),
                                          capture_output=True, timeout=10)
                    if case in ("early", "rpc", "turn"):
                        self.assertNotEqual(proc.returncode, 0)
                        self.assertFalse(proc.stdout)
                        continue
                    self.assertEqual(proc.returncode, 0, proc.stderr)
                    result = json.loads(proc.stdout)["result"]
                    if case == "skills":
                        self.assertEqual(result["skills"], [dict(name="peer")])
                    else:
                        self.assertEqual(result["text"], "ownedowned")
                        self.assertEqual(result["stop_reason"], "end_turn")
                        self.assertEqual(result["steer_stop_reason"], "cancelled")
