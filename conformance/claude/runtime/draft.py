"""Disposable Claude macOS PTY integration test for draft inspection."""

MEMBERS = ['draft', 'draft.cursor', 'prompt.submit', 'queue', 'turn.observe', 'turn.status']

import errno
import fcntl
import json
import os
from pathlib import Path
import pty
import select
import signal
import struct
import subprocess
import sys
import tempfile
import termios
import time
import threading
from http.server import ThreadingHTTPServer

sys.dont_write_bytecode = True
from fixture import Messages, requests

entered = threading.Event()
release = threading.Event()


class ControlledResponse(Messages):
    def do_POST(self):
        entered.set()
        if release.wait(timeout=15):
            super().do_POST()


sys.dont_write_bytecode = True
from fixture import binary, harnctl


def run_test(home: Path, port: int) -> None:
    config = home / ".claude"
    config.mkdir()
    sock = home / "draft.sock"

    env = dict(
        PATH=os.environ["PATH"],
        HOME=str(home),
        TMPDIR=str(home),
        CLAUDE_CONFIG_DIR=str(config),
        ANTHROPIC_AUTH_TOKEN="local-test",
        ANTHROPIC_BASE_URL=f"http://127.0.0.1:{port}",
        DISABLE_AUTOUPDATER="1",
        CLAUDE_CODE_DISABLE_NONESSENTIAL_TRAFFIC="1",
        TERM="xterm-256color",
    )

    def invoke(*args, timeout: float = 10.0) -> subprocess.CompletedProcess:
        return subprocess.run(
            [*harnctl, *args],
            cwd=home,
            env=env,
            stdin=subprocess.DEVNULL,
            capture_output=True,
            timeout=timeout,
            text=True,
        )

    caps_proc = invoke("bindings", timeout=20.0)
    assert caps_proc.returncode == 0, (caps_proc.returncode, caps_proc.stderr, caps_proc.stdout[:300])
    caps = json.loads(caps_proc.stdout)["result"]

    assert caps["version_match"]
    assert caps["interfaces"]["runtime"]["draft"]["available"] is None
    assert invoke("runtime", "inspect", "draft", "--socket", str(sock)).returncode != 0
    existing = home / "occupied"
    existing.write_text("unchanged")
    assert invoke("cli", "launch", "--inspect-socket", str(existing), "--", "--version").returncode != 0
    assert existing.read_text() == "unchanged"
    existing.unlink()
    unsafe = home / "shared"
    unsafe.mkdir()
    unsafe.chmod(0o755)
    assert invoke("cli", "launch", "--inspect-socket", str(unsafe / "test"), "--", "--version").returncode != 0
    (config / ".claude.json").write_text(json.dumps(dict(
        hasCompletedOnboarding=True,
        theme="dark",
        lastOnboardingVersion=caps["installed_version"],
        projects={str(home): dict(hasTrustDialogAccepted=True)},
    )))

    master, slave = pty.openpty()
    output = bytearray()
    streams = []
    proc = None
    try:
        fcntl.ioctl(slave, termios.TIOCSWINSZ, struct.pack("HHHH", 36, 110, 0, 0))
        proc = subprocess.Popen(
            [*harnctl, "cli", "launch", "--inspect-socket", str(sock)],
            cwd=home,
            env=env,
            stdin=slave,
            stdout=slave,
            stderr=slave,
            start_new_session=True,
        )
        os.close(slave)
        slave = -1

        def drain(duration: float = 0.05) -> None:
            end = time.monotonic() + duration
            while True:
                remaining = end - time.monotonic()
                timeout = max(0.0, min(remaining, 0.05))
                if not select.select([master], [], [], timeout)[0]:
                    if time.monotonic() >= end:
                        break
                    continue
                try:
                    chunk = os.read(master, 8192)
                except OSError as exc:
                    if exc.errno == errno.EIO:
                        break
                    raise
                if not chunk:
                    break
                output.extend(chunk)
                if len(output) > 262144:
                    del output[:-131072]

        def expect(text, cursor, timeout=5):
            deadline = time.monotonic() + timeout
            while time.monotonic() < deadline:
                drain()
                assert proc.poll() is None, output[-250:]
                reply = invoke("runtime", "inspect", "draft", "--socket", str(sock), timeout=5)
                if reply.returncode == 0:
                    state = json.loads(reply.stdout)["result"]
                    if state == {"text": text, "cursor_offset": cursor}:
                        return
            raise AssertionError((text, cursor, reply.stderr, reply.stdout))

        expect("", 0, timeout=12)
        marker = "draft-probe-42"
        os.write(master, marker.encode())
        expect(marker, len(marker))
        for _ in range(3):
            os.write(master, b"\x1b[D")
            drain()
        split = len(marker) - 3
        expect(marker, split)
        os.write(master, b"XY")
        edited = marker[:split] + "XY" + marker[split:]
        expect(edited, split + 2)
        os.write(master, b"\x01")
        expect(edited, 0)
        os.write(master, b"\x0b")
        expect("", 0)
        os.write(master, "café".encode())
        expect("café", 4)
        assert not entered.is_set()

        def read(operation):
            result = invoke("runtime", "inspect", operation, "--socket", str(sock))
            assert result.returncode == 0, (operation, result.stderr)
            record=json.loads(result.stdout)
            assert record["meta"] == {"harness":"claude","namespace": "runtime", "binding":operation,"implementation":"inspector","outcome":"observed"}
            return record["result"]

        actions = read("actions")["actions"]
        assert actions == sorted(set(actions))
        assert {"chat:submit", "chat:queueSubmit", "chat:sendNow"} <= set(actions)
        def is_idle_status(st, *, completed=None):
            ok = (
                st["query_active"] is False
                and st["loading"] is False
                and st["external_loading"] is False
                and st["stop_wait_pending"] is False
                and st["guard_active"] is False
                and st["guard_running"] is False
                and st["has_abort_controller"] is False
                and st["aborted"] is None
                and st["omitted_fields"] == []
            )
            if completed is not None:
                ok = ok and st["last_turn_end"] == completed
            return ok

        idle = {
            "query_active": False,
            "loading": False,
            "external_loading": False,
            "stop_wait_pending": False,
            "idle_compacting": False,
            "submit_count": 0,
            "prompt_marks": 0,
            "last_query_completion_time": 0,
            "last_turn_stop_time": 0,
            "last_turn_end": None,
            "next_step": None,
            "env_onboarding_offered": False,
            "has_abort_controller": False,
            "aborted": None,
            "generation": 0,
            "guard_active": False,
            "guard_running": False,
            "guard_status": "idle",
            "omitted_fields": [],
        }
        instances = json.loads(invoke("registry", "session", "discover").stdout)["result"]["sessions"]
        instance, = [item["id"] for item in instances if item.get("pid") == proc.pid]
        target = ["--instance", instance, "--socket", str(sock)]
        assert json.loads(invoke("runtime", "inspect", "turn.status", *target).stdout)["result"] == idle
        assert invoke("runtime", "inspect", "draft", "--socket", str(sock), "--instance", "unknown").returncode != 0
        connected = json.loads(invoke("bindings", *target).stdout)["result"]
        assert connected["instance_id"] == instance
        assert connected["interfaces"]["runtime"]["draft"]["available"] is True
        assert read("turn.status") == idle
        assert read("queue") == {"messages": []}
        def stream(*command):
            client = subprocess.Popen([*harnctl, *command, *target], cwd=home, env=env,
                                      stdin=subprocess.DEVNULL, stdout=subprocess.PIPE,
                                      stderr=subprocess.PIPE, bufsize=0)
            streams.append(client)
            return client

        def event(client):
            deadline = time.monotonic() + 4
            while time.monotonic() < deadline:
                drain(0.02)
                if select.select([client.stdout], [], [], 0.05)[0]:
                    line = client.stdout.readline()
                    assert line, client.communicate(timeout=2)
                    return json.loads(line.decode())["result"]
            raise AssertionError("no event")

        assert invoke("runtime", "draft","edit",*target,"--text","stale").returncode != 0
        assert invoke("runtime", "send",*target,"--text","overwrite").returncode != 0
        expect("café",4)
        value = "O'Brien $probe 🎨"
        value_u16 = len(value.encode("utf-16-le")) // 2
        edit = invoke("runtime", "draft","edit",*target,"--text",value,"--expect","café")
        assert edit.returncode == 0, (edit.stderr, edit.stdout)
        assert json.loads(edit.stdout) == {
            "meta": {"harness":"claude","namespace": "runtime", "binding": "draft.edit", "implementation": "inspector", "outcome": "confirmed"},
            "result": {"text": value, "cursor_offset": value_u16},
        }
        expect(value, value_u16)
        assert not entered.is_set()

        # Draft cursor movement with exact expected state and UTF-16 boundaries incl emoji.
        emoji_draft = "a🎨é"
        emoji_u16 = len(emoji_draft.encode("utf-16-le")) // 2
        assert emoji_u16 == 4
        assert invoke("runtime", "draft", "edit", *target, "--text", emoji_draft, "--expect", value).returncode == 0
        expect(emoji_draft, emoji_u16)
        for bad in ("-1", "abc", "5", "2"):
            assert invoke("runtime", "draft", "cursor", *target, "--expect", emoji_draft, "--expect-cursor", str(emoji_u16), "--offset", bad).returncode != 0
        for bad_cur in ("-1", "abc", "5", "2"):
            assert invoke("runtime", "draft", "cursor", *target, "--expect", emoji_draft, "--expect-cursor", bad_cur, "--offset", "0").returncode != 0
        assert invoke("runtime", "draft", "cursor", *target, "--expect", "stale", "--expect-cursor", str(emoji_u16), "--offset", "0").returncode != 0
        assert invoke("runtime", "draft", "cursor", *target, "--expect", emoji_draft, "--expect-cursor", "0", "--offset", "1").returncode != 0
        cur = emoji_u16
        for nxt in (3, 1, 0, 3, 3):
            moved = invoke("runtime", "draft", "cursor", *target, "--expect", emoji_draft, "--expect-cursor", str(cur), "--offset", str(nxt))
            assert moved.returncode == 0, (nxt, moved.stderr, moved.stdout)
            assert json.loads(moved.stdout) == {
                "meta": {"harness":"claude","namespace": "runtime", "binding": "draft.cursor", "implementation": "inspector", "outcome": "confirmed"},
                "result": {"text": emoji_draft, "cursor_offset": nxt},
            }
            expect(emoji_draft, nxt)
            cur = nxt
        assert not entered.is_set()

        # Draft insertion at cursor with exact expected state and UTF-16 boundaries incl emoji.
        # Currently draft is "a🎨é" with cursor at 3 (right after 🎨, before é).
        for bad_cur in ("-1", "abc", "5", "2"):
            assert invoke("runtime", "draft", "insert", *target, "--text", "X", "--expect", emoji_draft, "--expect-cursor", bad_cur).returncode != 0
        assert invoke("runtime", "draft", "insert", *target, "--text", "X", "--expect", "stale", "--expect-cursor", "3").returncode != 0
        assert invoke("runtime", "draft", "insert", *target, "--text", "X", "--expect", emoji_draft, "--expect-cursor", "0").returncode != 0
        ins1 = invoke("runtime", "draft", "insert", *target, "--text", "🚀", "--expect", emoji_draft, "--expect-cursor", "3")
        assert ins1.returncode == 0, (ins1.stderr, ins1.stdout)
        draft_after_1 = "a🎨🚀é"
        assert json.loads(ins1.stdout) == {
            "meta": {"harness":"claude","namespace": "runtime", "binding": "draft.insert", "implementation": "inspector", "outcome": "confirmed"},
            "result": {"text": draft_after_1, "cursor_offset": 5},
        }
        expect(draft_after_1, 5)
        # Chain another insert right at cursor (after 🚀, before é).
        ins2 = invoke("runtime", "draft", "insert", *target, "--text", "$", "--expect", draft_after_1, "--expect-cursor", "5")
        assert ins2.returncode == 0, (ins2.stderr, ins2.stdout)
        draft_after_2 = "a🎨🚀$é"
        assert json.loads(ins2.stdout)["result"] == {"text": draft_after_2, "cursor_offset": 6}
        expect(draft_after_2, 6)
        # Move to start (0) and insert at beginning, then move to end and insert at end.
        assert invoke("runtime", "draft", "cursor", *target, "--expect", draft_after_2, "--expect-cursor", "6", "--offset", "0").returncode == 0
        ins3 = invoke("runtime", "draft", "insert", *target, "--text", "[", "--expect", draft_after_2, "--expect-cursor", "0")
        assert ins3.returncode == 0, (ins3.stderr, ins3.stdout)
        draft_after_3 = "[a🎨🚀$é"
        end_u16 = len(draft_after_3.encode("utf-16-le")) // 2
        assert json.loads(ins3.stdout)["result"] == {"text": draft_after_3, "cursor_offset": 1}
        expect(draft_after_3, 1)
        assert invoke("runtime", "draft", "cursor", *target, "--expect", draft_after_3, "--expect-cursor", "1", "--offset", str(end_u16)).returncode == 0
        ins4 = invoke("runtime", "draft", "insert", *target, "--text", "]", "--expect", draft_after_3, "--expect-cursor", str(end_u16))
        assert ins4.returncode == 0, (ins4.stderr, ins4.stdout)
        draft_final = "[a🎨🚀$é]"
        assert json.loads(ins4.stdout)["result"] == {"text": draft_final, "cursor_offset": end_u16 + 1}
        expect(draft_final, end_u16 + 1)
        assert not entered.is_set()

        # Clearing via draft edit --text '' from non-empty draft with mid-string cursor.
        assert invoke("runtime", "draft", "cursor", *target, "--expect", draft_final, "--expect-cursor", str(end_u16 + 1), "--offset", "2").returncode == 0
        assert invoke("runtime", "draft", "edit", *target, "--expect", "wrong", "--text", "").returncode != 0
        cleared = invoke("runtime", "draft", "edit", *target, "--expect", draft_final, "--text", "")
        assert cleared.returncode == 0, (cleared.stderr, cleared.stdout)
        assert json.loads(cleared.stdout)["result"] == {"text": "", "cursor_offset": 0}
        expect("", 0)
        assert not entered.is_set()

        restore = invoke("runtime", "draft", "edit", *target, "--text", value, "--expect", "")
        assert restore.returncode == 0, (restore.stderr, restore.stdout)
        expect(value, value_u16)
        held = stream("runtime", "intercept","enter","--expect",value,"--timeout-ms","3000")
        assert event(held)["event"] == "armed"
        assert invoke("runtime", "intercept","enter","--expect",value,"--timeout-ms","500",*target).returncode != 0
        os.write(master,b"\r")
        drain(.15)
        assert event(held)["event"] == "held"
        assert held.wait(timeout=3) == 0
        expect(value, value_u16)
        assert not entered.is_set()
        expiry = invoke("runtime", "intercept","enter","--expect",value,"--timeout-ms","120",*target)
        assert [json.loads(line)["result"]["event"] for line in expiry.stdout.splitlines()] == ["armed","expired"], expiry.stderr
        changed = stream("runtime", "intercept","enter","--expect",value,"--timeout-ms","5000")
        assert event(changed)["event"] == "armed"
        os.write(master,b"!")
        drain(.15)
        assert event(changed)["event"] == "changed"
        assert changed.wait(timeout=3) == 0
        expect(value + "!",len((value + "!").encode("utf-16-le"))//2)
        assert invoke("runtime", "draft","edit",*target,"--expect",value + "!","--text",value).returncode == 0
        expect(value,len(value.encode("utf-16-le"))//2)
        aborted = stream("runtime", "intercept","enter","--expect",value,"--timeout-ms","10000")
        assert event(aborted)["event"] == "armed"
        aborted.kill()
        aborted.wait(timeout=3)
        deadline = time.monotonic() + 4
        while time.monotonic() < deadline:
            drain(.15)
            rearmed = invoke("runtime", "intercept","enter","--expect",value,"--timeout-ms","80",*target)
            if rearmed.returncode == 0:
                assert [json.loads(line)["result"]["event"] for line in rearmed.stdout.splitlines()] == ["armed","expired"], rearmed.stderr
                break
        else:
            raise AssertionError("hold binding did not tear down after client kill")
        assert invoke("runtime", "intercept","enter","--expect",value,"--timeout-ms","500","--modifier","ctrl",*target).returncode != 0
        held_shift = stream("runtime", "intercept","enter","--expect",value,"--timeout-ms","3000","--modifier","shift")
        assert event(held_shift)["event"] == "armed"
        os.write(master,b"\x1b[13;2u")
        drain(.15)
        assert event(held_shift)["event"] == "held"
        assert held_shift.wait(timeout=3) == 0
        expect(value,len(value.encode("utf-16-le"))//2)
        os.write(master,b"\x1b[13;2u")
        drain(.15)
        expect(value + "\n",len((value + "\n").encode("utf-16-le"))//2)
        assert invoke("runtime", "draft","edit",*target,"--expect",value + "\n","--text",value).returncode == 0
        expect(value,len(value.encode("utf-16-le"))//2)
        held_meta = stream("runtime", "intercept","enter","--expect",value,"--timeout-ms","3000","--modifier","meta")
        assert event(held_meta)["event"] == "armed"
        os.write(master,b"\x1b\r")
        drain(.15)
        assert event(held_meta)["event"] == "held"
        assert held_meta.wait(timeout=3) == 0
        expect(value,len(value.encode("utf-16-le"))//2)
        mismatch = stream("runtime", "intercept","enter","--expect",value,"--timeout-ms","3000","--modifier","meta")
        assert event(mismatch)["event"] == "armed"
        os.write(master,b"\x1b[13;2u")
        drain(.15)
        assert event(mismatch)["event"] == "changed"
        assert mismatch.wait(timeout=3) == 0
        expect(value + "\n",len((value + "\n").encode("utf-16-le"))//2)
        assert invoke("runtime", "draft","edit",*target,"--expect",value + "\n","--text","keep").returncode == 0
        expect("keep",4)
        held_bs = stream("runtime", "intercept","backspace","--expect","keep","--timeout-ms","3000")
        assert event(held_bs)["event"] == "armed"
        os.write(master,b"\x7f")
        drain(.15)
        assert event(held_bs)["event"] == "held"
        assert held_bs.wait(timeout=3) == 0
        expect("keep",4)
        bs_expiry = invoke("runtime", "intercept","backspace","--expect","keep","--timeout-ms","120",*target)
        assert [json.loads(line)["result"]["event"] for line in bs_expiry.stdout.splitlines()] == ["armed","expired"], bs_expiry.stderr
        os.write(master,b"\x7f")
        drain(.15)
        expect("kee",3)
        assert invoke("runtime", "draft","edit",*target,"--expect","kee","--text","").returncode == 0
        expect("",0)
        abandoned = stream("runtime", "observe", "turn")
        assert event(abandoned) == dict(event="snapshot", **idle)
        abandoned.stdout.close()
        assert abandoned.wait(timeout=3) == 0, abandoned.stderr.read()
        peer = stream("runtime", "observe", "turn")
        assert event(peer) == dict(event="snapshot", **idle)
        watch = stream("runtime", "observe", "turn")
        assert event(watch) == dict(event="snapshot", **idle)
        drain(1.05)
        for rejected in ("", "!", "/exit"):
            assert invoke("runtime", "send",*target,"--text",rejected).returncode != 0
        assert not entered.is_set()
        sent = invoke("runtime", "send",*target,"--text","submission-probe")
        assert sent.returncode == 0 and json.loads(sent.stdout)["result"]["accepted"], sent.stderr
        deadline = time.monotonic() + 6
        while not entered.is_set() and time.monotonic() < deadline:
            drain()
        assert entered.is_set()
        watch_events = []
        peer_events = []
        while True:
            ev = event(watch)
            watch_events.append(ev)
            peer_events.append(event(peer))
            if ev["query_active"] and ev["loading"] and ev["generation"] == 1:
                break
            assert len(watch_events) < 8, watch_events
        assert watch_events == peer_events, (watch_events, peer_events)
        assert watch_events[0]["event"] == "change" and watch_events[0]["submit_count"] == 1, watch_events
        assert any(ev["guard_status"] == "dispatching" and ev["query_active"] for ev in watch_events), watch_events
        active_ev = watch_events[-1]
        assert active_ev["generation"] == 1 and active_ev["guard_status"] == "running" and active_ev["has_abort_controller"] is True and active_ev["aborted"] is False, active_ev
        watch.stdout.close()
        peer.stdout.close()
        assert watch.wait(timeout=4) == 0, watch.stderr.read()
        assert peer.wait(timeout=4) == 0, peer.stderr.read()
        assert invoke("runtime", "send",*target,"--text","busy").returncode != 0
        busy_status = read("turn.status")
        assert busy_status["query_active"] is True and busy_status["loading"] is True, busy_status
        assert busy_status["generation"] == 1 and busy_status["submit_count"] == 1, busy_status
        assert busy_status["has_abort_controller"] is True and busy_status["aborted"] is False, busy_status
        os.write(master, b"second-probe")
        expect("second-probe", 12)
        os.write(master, b"\x18")
        drain(.1)
        os.write(master, b"\r")
        expect("", 0)
        q_snap = read("queue")
        assert len(q_snap["messages"]) == 1, q_snap
        q_msg = q_snap["messages"][0]
        assert q_msg["text"] == "second-probe" and q_msg["wait"] is True, q_msg
        assert isinstance(q_msg["uuid"], str) and q_msg["uuid"], q_msg
        assert q_msg["mode"] == "prompt" and q_msg["priority"] == "next", q_msg
        assert q_msg["origin"] == {"kind": "human"} and "promptSubmitted" in q_msg["redacted_fields"], q_msg
        release.set()
        deadline = time.monotonic() + 8
        while time.monotonic() < deadline:
            drain(.1)
            if len(requests) >= 2 and is_idle_status(read("turn.status"), completed="completed"):
                break
        assert len(requests)==2 and "submission-probe" in json.dumps(requests[0]["messages"])
        assert len(requests) >= 2 and "second-probe" in json.dumps(requests[1]["messages"])
        assert read("queue") == {"messages": []}
        done_status = read("turn.status")
        assert is_idle_status(done_status, completed="completed"), done_status
        assert done_status["generation"] == 2 and done_status["prompt_marks"] == 2 and done_status["submit_count"] == 1, done_status

        # Reject mutations when pasted attachments are present.
        pasted = "\n".join(f"line-{i}-payload" for i in range(12))
        os.write(master, b"\x1b[200~" + pasted.encode() + b"\x1b[201~")
        deadline = time.monotonic() + 5
        attached = None
        while time.monotonic() < deadline:
            drain()
            snap = read("draft")
            if snap["text"]:
                attached = snap
                break
        assert attached is not None and attached["text"], "expected pasted attachment in draft"
        rej_edit = invoke("runtime", "draft", "edit", *target, "--expect", attached["text"], "--text", "")
        assert rej_edit.returncode != 0 and "attachments" in rej_edit.stderr, (rej_edit.returncode, rej_edit.stderr)
        rej_cur = invoke("runtime", "draft", "cursor", *target, "--expect", attached["text"], "--expect-cursor", str(attached["cursor_offset"]), "--offset", "0")
        assert rej_cur.returncode != 0 and "attachments" in rej_cur.stderr, (rej_cur.returncode, rej_cur.stderr)
        rej_ins = invoke("runtime", "draft", "insert", *target, "--text", "x", "--expect", attached["text"], "--expect-cursor", str(attached["cursor_offset"]))
        assert rej_ins.returncode != 0 and "attachments" in rej_ins.stderr, (rej_ins.returncode, rej_ins.stderr)
        expect(attached["text"], attached["cursor_offset"])
        print(f"Draft, {len(actions)} actions, queue and turn status verified.")

    finally:
        for client in streams:
            if client.poll() is None:
                client.kill()
                client.wait(timeout=3)
        if slave != -1:
            os.close(slave)
        if proc is not None and proc.poll() is None:
            os.killpg(proc.pid, signal.SIGTERM)
            try:
                proc.wait(timeout=3)
            except subprocess.TimeoutExpired:
                os.killpg(proc.pid, signal.SIGKILL)
                proc.wait(timeout=3)
        os.close(master)
    assert invoke("runtime", "inspect", "draft", "--socket", str(sock)).returncode != 0


with tempfile.TemporaryDirectory(dir="/tmp", prefix="harnctl-") as tmp, ThreadingHTTPServer(
    ("127.0.0.1", 0), ControlledResponse
) as server:
    threading.Thread(target=server.serve_forever, daemon=True).start()
    try:
        run_test(Path(tmp).resolve(), server.server_port)
    finally:
        release.set()
        server.shutdown()
