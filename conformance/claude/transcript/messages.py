"""Verify project/session/agent-scoped persisted transcript history against raw JSONL."""

MEMBERS = ["session.messages"]

from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
import json
import os
from pathlib import Path
import re
import subprocess
import sys
import tempfile
import threading

sys.dont_write_bytecode = True
from fixture import harnctl

SECRET_THINK_1 = "SECRET_THINKING_C1_NEVER_LEAK"
SECRET_THINK_2 = "SECRET_THINKING_C2_ONLY_NEVER_LEAK"
SECRET_SYS_PROMPT = "SECRET_SYSTEM_PROMPT_NEVER_LEAK"

INCLUDED_TYPES = {
    "user", "assistant", "system", "attachment", "permission-mode",
    "queue-operation", "progress", "custom-title", "agent-name", "tag", "mode",
}


def _user_info(body: dict) -> tuple[str, bool, str]:
    first = ""
    for msg in body.get("messages", []):
        if msg.get("role") == "user":
            c = msg.get("content", "")
            first = c if isinstance(c, str) else " ".join(
                b.get("text", "") for b in c if isinstance(b, dict) and b.get("type") == "text"
            )
            break
    for msg in reversed(body.get("messages", [])):
        if msg.get("role") == "user":
            c = msg.get("content", "")
            if isinstance(c, str):
                return first, False, c
            if isinstance(c, list) and c:
                is_tr = isinstance(c[-1], dict) and c[-1].get("type") == "tool_result"
                txt = " ".join(b.get("text", "") for b in c if isinstance(b, dict) and b.get("type") == "text")
                return first, is_tr, txt
            return first, False, ""
    return first, False, ""


class TranscriptServer(BaseHTTPRequestHandler):
    def log_message(self, *args):
        pass

    def _emit(self, kind: str, **fields) -> None:
        data = json.dumps({"type": kind, **fields})
        self.wfile.write(f"event: {kind}\ndata: {data}\n\n".encode())
        self.wfile.flush()

    def _emit_blocks(self, model: str, blocks: list[dict], stop_reason: str) -> None:
        self._emit("message_start", message=dict(
            id="msg_tr", type="message", role="assistant", model=model,
            content=[], usage=dict(input_tokens=8, output_tokens=0),
        ))
        for idx, blk in enumerate(blocks):
            if blk["type"] == "text":
                self._emit("content_block_start", index=idx, content_block=dict(type="text", text=""))
                self._emit("content_block_delta", index=idx, delta=dict(type="text_delta", text=blk["text"]))
            elif blk["type"] == "thinking":
                self._emit("content_block_start", index=idx, content_block=dict(type="thinking", thinking=""))
                self._emit("content_block_delta", index=idx, delta=dict(type="thinking_delta", thinking=blk["thinking"]))
            elif blk["type"] == "tool_use":
                self._emit("content_block_start", index=idx, content_block=dict(
                    type="tool_use", id=blk["id"], name=blk["name"], input={},
                ))
                self._emit("content_block_delta", index=idx, delta=dict(
                    type="input_json_delta", partial_json=json.dumps(blk["input"]),
                ))
            self._emit("content_block_stop", index=idx)
        self._emit("message_delta", delta=dict(stop_reason=stop_reason, stop_sequence=None), usage=dict(output_tokens=1))
        self._emit("message_stop")

    def do_POST(self) -> None:
        body = json.loads(self.rfile.read(int(self.headers["Content-Length"])))
        all_msgs = json.dumps(body.get("messages", []))
        first_text, is_tr, last_text = _user_info(body)
        model = body["model"]
        self.send_response(200)
        self.send_header("Content-Type", "text/event-stream")
        self.end_headers()
        probe = str(self.server.probe_file)

        if "ASSIGN_C1" in first_text and "FOLLOWUP_C1" not in all_msgs:
            if "toolu_c1_1" not in all_msgs:
                self._emit_blocks(model, [
                    dict(type="thinking", thinking=SECRET_THINK_1),
                    dict(type="tool_use", id="toolu_c1_1", name="Read", input=dict(file_path=probe)),
                ], "tool_use")
            elif "toolu_c1_2" not in all_msgs:
                self._emit_blocks(model, [
                    dict(type="text", text="CHILD_PROGRESS_TEXT"),
                    dict(type="tool_use", id="toolu_c1_2", name="Read", input=dict(file_path=probe)),
                ], "tool_use")
            else:
                self._emit_blocks(model, [dict(type="text", text="CHILD_ORPHAN_REPLY")], "end_turn")
        elif "ASSIGN_C1" in first_text and "FOLLOWUP_C1" in all_msgs:
            if "toolu_c1_3" not in all_msgs:
                self._emit_blocks(model, [
                    dict(type="tool_use", id="toolu_c1_3", name="Read", input=dict(file_path=probe)),
                ], "tool_use")
            else:
                self._emit_blocks(model, [dict(type="text", text="CHILD_FOLLOWUP_FINAL")], "end_turn")
        elif "ASSIGN_C2" in first_text:
            if "toolu_c2_1" not in all_msgs:
                self._emit_blocks(model, [
                    dict(type="tool_use", id="toolu_c2_1", name="Read", input=dict(file_path=probe)),
                ], "tool_use")
            else:
                self._emit_blocks(model, [dict(type="thinking", thinking=SECRET_THINK_2)], "end_turn")
        elif not is_tr and "SPAWN_C1" in last_text and "toolu_p_c1" not in all_msgs:
            self._emit_blocks(model, [dict(
                type="tool_use", id="toolu_p_c1", name="Agent",
                input=dict(description="c1", prompt="ASSIGN_C1", subagent_type="general-purpose"),
            )], "tool_use")
        elif not is_tr and "SEND_C1:" in last_text and "toolu_sm_c1" not in all_msgs:
            aid = re.search(r"SEND_C1:([A-Za-z0-9_-]+)", last_text).group(1)
            self._emit_blocks(model, [dict(
                type="tool_use", id="toolu_sm_c1", name="SendMessage",
                input=dict(to=aid, message="FOLLOWUP_C1", summary="followup"),
            )], "tool_use")
        elif not is_tr and "SPAWN_C2" in last_text and "toolu_p_c2" not in all_msgs:
            self._emit_blocks(model, [dict(
                type="tool_use", id="toolu_p_c2", name="Agent",
                input=dict(description="c2", prompt="ASSIGN_C2", subagent_type="Explore"),
            )], "tool_use")
        else:
            self._emit_blocks(model, [dict(type="text", text="PARENT_OK")], "end_turn")


CAMEL_TO_SNAKE_ALIASES = {
    "subtype": "subtype",
    "uuid": "uuid",
    "parentUuid": "parent_uuid",
    "sessionId": "session_id",
    "timestamp": "timestamp",
    "agentId": "agent_id",
    "isSidechain": "is_sidechain",
    "isMeta": "is_meta",
    "origin": "origin",
    "message": "message",
    "isCompactSummary": "is_compact_summary",
    "isVisibleInTranscriptOnly": "is_visible_in_transcript_only",
    "isQueuedCommand": "is_queued_command",
    "isCompletedLocalCommand": "is_completed_local_command",
    "interruptedByShutdown": "interrupted_by_shutdown",
    "teamName": "team_name",
    "permissionMode": "permission_mode",
    "permissionDecision": "permission_decision",
    "sourceToolAssistantUUID": "source_tool_assistant_uuid",
    "toolUseResult": "tool_use_result",
    "toolResultRewritten": "tool_result_rewritten",
    "toolDenialUnanswered": "tool_denial_unanswered",
    "toolDenialKind": "tool_denial_kind",
    "toolCallEnded": "tool_call_ended",
    "effort": "effort",
    "perTurnEffort": "per_turn_effort",
    "requestedModel": "requested_model",
    "requestId": "request_id",
    "apiBlockIndex": "api_block_index",
    "attributionAgent": "attribution_agent",
    "thinkingDisplay": "thinking_display",
    "thinkingDurationMs": "thinking_duration_ms",
    "toolInputStreamMs": "tool_input_stream_ms",
    "level": "level",
    "compactMetadata": "compact_metadata",
    "logicalParentUuid": "logical_parent_uuid",
    "durationMs": "duration_ms",
    "hookCount": "hook_count",
    "hookInfos": "hook_infos",
    "preventedContinuation": "prevented_continuation",
    "stopReason": "stop_reason",
    "hasOutput": "has_output",
    "error": "error",
    "retryInMs": "retry_in_ms",
    "retryAttempt": "retry_attempt",
    "maxRetries": "max_retries",
    "content": "content",
    "operation": "operation",
    "toolUseID": "tool_use_id",
    "parentToolUseID": "parent_tool_use_id",
    "customTitle": "custom_title",
    "agentName": "agent_name",
    "tag": "tag",
    "mode": "mode",
}


def _strip_omitted_at(val, path: str, omitted_set: set[str]):
    if isinstance(val, dict):
        if val.get("type") == "thinking":
            assert f"{path}.thinking" in omitted_set, f"missing omission for {path}.thinking"
            return {"type": "thinking", "redacted": True}
        if val.get("type") == "redacted_thinking":
            assert f"{path}.data" in omitted_set, f"missing omission for {path}.data"
            return {"type": "redacted_thinking", "redacted": True}
        out = {}
        had_redaction = False
        for k, v in val.items():
            cp = f"{path}.{k}"
            if cp in omitted_set:
                had_redaction = True
                continue
            out[k] = _strip_omitted_at(v, cp, omitted_set)
        if had_redaction and "type" in val and "redacted" not in out:
            out["redacted"] = True
        return out
    if isinstance(val, list):
        return [_strip_omitted_at(item, f"{path}[{i}]", omitted_set) for i, item in enumerate(val)]
    return val


def _assert_path_exists(obj, path: str) -> None:
    tokens = re.findall(r"[^.\[\]]+|\[\d+\]", path)
    cur = obj
    for tok in tokens:
        if tok.startswith("["):
            idx = int(tok[1:-1])
            assert isinstance(cur, list) and 0 <= idx < len(cur), (path, cur)
            cur = cur[idx]
        else:
            assert isinstance(cur, dict) and tok in cur, (path, cur)
            cur = cur[tok]


def verify_against_raw_jsonl(
    actual: dict,
    path: Path,
    *,
    session_id: str,
    agent_id: str | None,
    type_filter: list[str] | None = None,
    offset: int = 0,
    limit: int = 500,
) -> None:
    raw_rows = [
        (line_num, json.loads(raw))
        for line_num, raw in enumerate(path.read_text().splitlines(), start=1)
        if raw.strip()
    ]
    assert actual["session_id"] == session_id
    assert actual["agent_id"] == agent_id
    assert actual["scope"] == ("subagent" if agent_id is not None else "root")
    assert actual["total_lines"] == len(raw_rows)
    assert actual["offset"] == offset
    assert actual["limit"] == limit
    assert actual["max_limit"] == 2000
    assert actual["type_filter"] == type_filter

    children_by_parent: dict[str | None, list[str]] = {}
    excluded_raw = []
    matched_raw = []
    for line_num, raw_obj in raw_rows:
        uuid = raw_obj.get("uuid")
        parent_uuid = raw_obj.get("parentUuid")
        if isinstance(uuid, str):
            children_by_parent.setdefault(parent_uuid if isinstance(parent_uuid, str) else None, []).append(uuid)
        if raw_obj["type"] not in INCLUDED_TYPES:
            excluded_raw.append((line_num, raw_obj))
        elif type_filter is None or raw_obj["type"] in type_filter:
            matched_raw.append((line_num, raw_obj))

    expected_branches = [
        {"parent_uuid": p, "children": c}
        for p, c in sorted(children_by_parent.items(), key=lambda kv: (kv[0] is not None, kv[0] or ""))
        if len(c) > 1
    ]
    assert actual["branches"] == expected_branches

    assert actual["total_excluded"] == len(excluded_raw)
    assert actual["excluded_truncated"] is False
    assert len(actual["excluded"]) == len(excluded_raw)
    for ex, (ln, obj) in zip(actual["excluded"], excluded_raw):
        assert ex["line"] == ln
        assert ex["type"] == obj["type"]
        assert ex["uuid"] == (obj.get("uuid") if isinstance(obj.get("uuid"), str) else None)
        assert ex["parent_uuid"] == (obj.get("parentUuid") if isinstance(obj.get("parentUuid"), str) else None)
        assert isinstance(ex["reason"], str) and ex["reason"]

    assert actual["total_records"] == len(matched_raw)
    expected_page = matched_raw[offset : offset + limit]
    expected_truncated = (offset + limit) < len(matched_raw)
    assert actual["truncated"] is expected_truncated
    assert actual["truncation_reason"] == ("limit" if expected_truncated else None)
    assert actual["next_offset"] == (offset + limit if expected_truncated else None)
    assert len(actual["records"]) == len(expected_page)

    for rec, (ln, raw_obj) in zip(actual["records"], expected_page):
        assert rec["line"] == ln
        assert rec["type"] == raw_obj["type"]
        omitted = rec["omitted_fields"]
        omitted_set = set(omitted)
        assert rec["redacted"] == bool(omitted)
        for o_path in omitted:
            _assert_path_exists(raw_obj, o_path)

        extra = rec["extra"]
        assert isinstance(extra, dict)
        for k, raw_v in raw_obj.items():
            if k == "type":
                continue
            if k in omitted_set:
                assert k not in extra
                continue
            if k in extra:
                actual_v = extra[k]
            else:
                snake = CAMEL_TO_SNAKE_ALIASES.get(k)
                assert snake and snake in rec, f"silently dropped key {k!r} on line {ln} ({raw_obj['type']})"
                actual_v = rec[snake]
            assert actual_v == _strip_omitted_at(raw_v, k, omitted_set), (ln, k, actual_v, raw_v)


def main() -> None:
    with tempfile.TemporaryDirectory() as tmp, ThreadingHTTPServer(("127.0.0.1", 0), TranscriptServer) as srv:
        threading.Thread(target=srv.serve_forever, daemon=True).start()
        root = Path(tmp).resolve()
        config = root / ".claude"
        project = root / "project"
        other_project = root / "other_project"
        for d in (config, project, other_project):
            d.mkdir(mode=0o700)
        probe = project / "probe.txt"
        probe.write_text("LINE_1\nLINE_2\n")
        srv.probe_file = probe
        env = dict(
            PATH=os.environ["PATH"], HOME=str(root), TMPDIR=str(root), CLAUDE_CONFIG_DIR=str(config),
            ANTHROPIC_AUTH_TOKEN="local-test", ANTHROPIC_BASE_URL=f"http://127.0.0.1:{srv.server_port}",
            DISABLE_AUTOUPDATER="1", CLAUDE_CODE_DISABLE_NONESSENTIAL_TRAFFIC="1",
        )
        try:
            r1 = subprocess.run(
                ["claude", "-p", "--output-format", "json", "--append-system-prompt", SECRET_SYS_PROMPT,
                 "--tools", "Agent,SendMessage,Read", "--allowedTools", "Agent,SendMessage,Read", "--", "SPAWN_C1"],
                cwd=project, env=env, stdin=subprocess.DEVNULL, capture_output=True, text=True, timeout=30, check=True,
            )
            sid1 = json.loads(r1.stdout)["session_id"]
            c1_meta, = (config / "projects").glob(f"*/{sid1}/subagents/agent-*.meta.json")
            c1_id = c1_meta.name.removeprefix("agent-").removesuffix(".meta.json")
            subprocess.run(
                ["claude", "-p", "--resume", sid1, "--output-format", "json",
                 "--tools", "Agent,SendMessage,Read", "--allowedTools", "Agent,SendMessage,Read", "--", f"SEND_C1:{c1_id}"],
                cwd=project, env=env, stdin=subprocess.DEVNULL, capture_output=True, text=True, timeout=30, check=True,
            )
            r2 = subprocess.run(
                ["claude", "-p", "--output-format", "json", "--tools", "Agent,Read", "--allowedTools", "Agent,Read", "--", "SPAWN_C2"],
                cwd=project, env=env, stdin=subprocess.DEVNULL, capture_output=True, text=True, timeout=30, check=True,
            )
            sid2 = json.loads(r2.stdout)["session_id"]
            c2_meta, = (config / "projects").glob(f"*/{sid2}/subagents/agent-*.meta.json")
            c2_id = c2_meta.name.removeprefix("agent-").removesuffix(".meta.json")
        finally:
            srv.shutdown()
            srv.server_close()

        def read_cli(*args):
            p = subprocess.run([*harnctl, "transcript", "session", "messages", *args],
                               cwd=project, env=env, stdin=subprocess.DEVNULL, capture_output=True, text=True, timeout=15, check=True)
            for secret in (SECRET_THINK_1, SECRET_THINK_2, SECRET_SYS_PROMPT, "# Environment", "Available agent types"):
                assert secret not in p.stdout, f"leaked {secret!r}"
            body = json.loads(p.stdout)
            assert body["meta"] == {
                "harness": "claude",
                "namespace": "transcript",
                "binding": "session.messages",
                "implementation": "session-transcript",
                "outcome": "observed",
            }
            return body["result"]

        root1_jsonl, = (config / "projects").glob(f"*/{sid1}.jsonl")
        c1_jsonl, = (config / "projects").glob(f"*/{sid1}/subagents/agent-{c1_id}.jsonl")
        c2_jsonl, = (config / "projects").glob(f"*/{sid2}/subagents/agent-{c2_id}.jsonl")

        # 1. Root transcript matches raw JSONL independently (including all extra native keys)
        root1 = read_cli("--project", str(project), sid1)
        verify_against_raw_jsonl(root1, root1_jsonl, session_id=sid1, agent_id=None)
        assert any(ex["type"] == "api-request-blob" for ex in root1["excluded"])
        assert any("version" in r["extra"] and "cwd" in r["extra"] for r in root1["records"])

        # 2. Child 1 transcript matches raw JSONL, preserves branch, orphaned reply, tool_use/tool_result, coordinator origin
        c1 = read_cli("--project", str(project), "--agent", c1_id, sid1)
        verify_against_raw_jsonl(c1, c1_jsonl, session_id=sid1, agent_id=c1_id)
        texts = [blk.get("text") for r in c1["records"] if r["type"] == "assistant"
                 for blk in (r["message"].get("content") if isinstance(r["message"], dict) else [])
                 if isinstance(blk, dict) and blk.get("type") == "text"]
        assert texts == ["CHILD_PROGRESS_TEXT", "CHILD_ORPHAN_REPLY", "CHILD_FOLLOWUP_FINAL"], texts
        assert len(c1["branches"]) == 1 and len(c1["branches"][0]["children"]) == 2
        coord_rows = [r for r in c1["records"] if isinstance(r.get("origin"), dict) and r["origin"].get("kind") == "coordinator"]
        assert len(coord_rows) == 1 and coord_rows[0]["is_meta"] is True
        tool_uses = [blk for r in c1["records"] if r["type"] == "assistant"
                     for blk in r["message"]["content"] if blk.get("type") == "tool_use"]
        tool_results = [blk for r in c1["records"] if r["type"] == "user" and isinstance(r["message"].get("content"), list)
                        for blk in r["message"]["content"] if blk.get("type") == "tool_result"]
        assert len(tool_uses) == 3 and len(tool_results) == 3

        # 3. Child 2 preserves thinking-only assistant end_turn without leaking thinking text
        c2 = read_cli("--project", str(project), "--agent", c2_id, sid2)
        verify_against_raw_jsonl(c2, c2_jsonl, session_id=sid2, agent_id=c2_id)
        think_recs = [r for r in c2["records"] if r["type"] == "assistant"
                      and any(b.get("type") == "thinking" for b in r["message"]["content"])]
        assert len(think_recs) >= 1 and all(
            r["redacted"] is True and r["message"]["content"] == [{"type": "thinking", "redacted": True}]
            for r in think_recs
        )

        # 4. Caller-selected --type filter and --limit/--offset pagination
        paged = read_cli("--project", str(project), "--agent", c1_id, "--type", "assistant", "--limit", "2", "--offset", "1", sid1)
        verify_against_raw_jsonl(paged, c1_jsonl, session_id=sid1, agent_id=c1_id, type_filter=["assistant"], offset=1, limit=2)
        assert paged["truncated"] is True and paged["truncation_reason"] == "limit" and len(paged["records"]) == 2

        # 5. Negative cases: wrong project, invalid IDs, out-of-bounds limit, symlink, sessionId/agentId mismatch, malformed JSONL
        for bad in (
            ("--project", str(other_project), sid1),
            ("--project", str(project), "not-a-uuid"),
            ("--project", str(project), "--agent", "../escape", sid1),
            ("--project", str(project), "--agent", "amissing111", sid1),
            ("--project", str(project), "--limit", "0", sid1),
            ("--project", str(project), "--limit", "2001", sid1),
            ("--project", str(project), "--type", "", sid1),
        ):
            fail = subprocess.run([*harnctl, "transcript", "session", "messages", *bad],
                                  cwd=project, env=env, stdin=subprocess.DEVNULL, capture_output=True, text=True, timeout=10)
            assert fail.returncode != 0 and not fail.stdout, bad

        outside = root / "outside.jsonl"
        outside.write_text('{"type":"user","uuid":"u1","parentUuid":null}\n')
        sym = c1_jsonl.parent / "agent-asym9999999999999.jsonl"
        sym.symlink_to(outside)
        assert subprocess.run([*harnctl, "transcript", "session", "messages", "--project", str(project), "--agent", "asym9999999999999", sid1],
                              cwd=project, env=env, stdin=subprocess.DEVNULL, capture_output=True, text=True, timeout=10).returncode != 0
        # Mismatched sessionId / agentId in JSONL must fail closed
        c2_jsonl.write_text(c2_jsonl.read_text() + json.dumps({"type": "user", "uuid": "bad-sid", "sessionId": sid1, "agentId": c2_id}) + "\n")
        assert subprocess.run([*harnctl, "transcript", "session", "messages", "--project", str(project), "--agent", c2_id, sid2],
                              cwd=project, env=env, stdin=subprocess.DEVNULL, capture_output=True, text=True, timeout=10).returncode != 0
        c1_jsonl.write_text(c1_jsonl.read_text() + json.dumps({"type": "user", "uuid": "bad-aid", "sessionId": sid1, "agentId": c2_id}) + "\n")
        assert subprocess.run([*harnctl, "transcript", "session", "messages", "--project", str(project), "--agent", c1_id, sid1],
                              cwd=project, env=env, stdin=subprocess.DEVNULL, capture_output=True, text=True, timeout=10).returncode != 0
        c1_jsonl.write_text(c1_jsonl.read_text() + "{malformed\n")
        assert subprocess.run([*harnctl, "transcript", "session", "messages", "--project", str(project), "--agent", c1_id, sid1],
                              cwd=project, env=env, stdin=subprocess.DEVNULL, capture_output=True, text=True, timeout=10).returncode != 0

    print("Claude native transcript messages matched root, child, branches, tool blocks, origin, pagination, redaction, and error cases.")


if __name__ == "__main__":
    main()
