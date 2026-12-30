//! Synthetic end-to-end fidelity tests for AGY ACP bindings using a disposable fake `agy`
//! CLI peer:
//! - Full-fidelity `session.load` ordering, multiplicity, relation IDs, non-text & unknown
//!   updates, response metadata, and explicit redaction markers for hidden reasoning & tool detail.
//! - Bypassing accidental 256/1024 caps while enforcing explicit `--max-updates` bounds.
//! - Fail-closed rejection of malformed replay updates and mismatched prompt response sessionIds.
//! - Full event/usage/metadata preservation in `turn.events`, `turn.prompt`,
//!   `session.list`, `session.new`, `session.fork`, and `turn.steer`.

use super::support::bindings::{acp_stream, acp_turn};
use super::support::interfaces::acp::{AcpClient, Config};
use acp_stream::{StreamError, StreamLimits, stream_prompt_text};
use acp_turn::{PromptRequest, TurnError};
use serde_json::{Value, json};
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::PathBuf;
use std::process::{Command, Output};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

const TARGET_VERSION: &str = "1.5.31";
const ROOT_ID: &str = "11111111-1111-4111-8111-111111111111";
const CHILD_ID: &str = "22222222-2222-4222-8222-222222222222";
const OTHER_PROJ_ID: &str = "33333333-3333-4333-8333-333333333333";
const FORK_ID: &str = "44444444-4444-4444-8444-444444444444";

struct FakeCliEnv {
    dir: PathBuf,
    bin_dir: PathBuf,
    home: PathBuf,
    brain: PathBuf,
    project: PathBuf,
    other_project: PathBuf,
}

impl FakeCliEnv {
    fn new(name: &str, peer_body: &str) -> Self {
        static COUNTER: AtomicU64 = AtomicU64::new(0);
        let n = COUNTER.fetch_add(1, Ordering::Relaxed);
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let dir = std::env::temp_dir().join(format!(
            "harnctl-ag-acp-fidelity-{name}-{}-{n}-{nanos}",
            std::process::id()
        ));
        fs::create_dir_all(&dir).unwrap();
        let dir = dir.canonicalize().unwrap();
        let bin_dir = dir.join("bin");
        let home = dir.join("home");
        let brain = home.join(".gemini").join("antigravity-cli").join("brain");
        let project = dir.join("project");
        let other_project = dir.join("other");
        for d in [&bin_dir, &brain, &project, &other_project] {
            fs::create_dir_all(d).unwrap();
        }
        let fake_agy = bin_dir.join("agy");
        let script = format!(
            "#!/usr/bin/python3 -u\nimport json, os, sys\n\nif len(sys.argv) >= 2 and sys.argv[1] == '--version':\n    print('{TARGET_VERSION}')\n    sys.exit(0)\nif len(sys.argv) < 2 or sys.argv[1] != 'acp':\n    sys.exit(2)\n\ndef send(obj):\n    sys.stdout.write(json.dumps(obj) + '\\n')\n    sys.stdout.flush()\n\n{peer_body}\n"
        );
        fs::write(&fake_agy, script).unwrap();
        let mut perms = fs::metadata(&fake_agy).unwrap().permissions();
        perms.set_mode(0o700);
        fs::set_permissions(&fake_agy, perms).unwrap();
        Self {
            dir,
            bin_dir,
            home,
            brain,
            project,
            other_project,
        }
    }

    fn seed_child(&self, parent: &str, child: &str) {
        let sub_dir = self
            .brain
            .join(parent)
            .join(".system_generated")
            .join("subagents");
        fs::create_dir_all(&sub_dir).unwrap();
        fs::write(
            sub_dir.join(format!("{child}.json")),
            json!({
                "conversationId": child,
                "state": "SUBAGENT_STATE_ALIVE",
                "spawnStepIndex": 1,
                "workspaceUris": [format!("file://{}", self.project.to_str().unwrap())],
            })
            .to_string(),
        )
        .unwrap();
        let logs = self.brain.join(child).join(".system_generated").join("logs");
        fs::create_dir_all(&logs).unwrap();
        fs::write(
            logs.join("transcript.jsonl"),
            format!(
                "{}\n",
                json!({
                    "step_index": 0,
                    "type": "PLANNER_RESPONSE",
                    "status": "DONE",
                    "source": "MODEL",
                    "created_at": "2026-12-20T00:00:00Z",
                    "model": "gemini-4-hydrogen",
                })
            ),
        )
        .unwrap();
    }

    fn run(&self, args: &[&str], extra_env: &[(&str, &str)]) -> Output {
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_harnctl"));
        cmd.args(args)
            .env_clear()
            .env("PATH", &self.bin_dir)
            .env("HOME", &self.home);
        for (k, v) in extra_env {
            cmd.env(k, v);
        }
        cmd.output().unwrap()
    }
}

impl Drop for FakeCliEnv {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.dir);
    }
}

const RICH_PEER_BODY: &str = r#"
project = os.environ["TEST_PROJECT"]
other_project = os.environ["TEST_OTHER_PROJECT"]
root_id = os.environ["TEST_ROOT_ID"]
other_id = os.environ["TEST_OTHER_ID"]
fork_id = os.environ["TEST_FORK_ID"]
mode = os.environ.get("TEST_MODE", "normal")

for line in sys.stdin:
    msg = json.loads(line)
    m = msg.get("method")
    req_id = msg.get("id")
    p = msg.get("params") or {}
    if m == "initialize":
        send({
            "jsonrpc": "2.0", "id": req_id,
            "result": {
                "protocolVersion": 1,
                "agentInfo": {"name": "Antigravity ACP Server", "version": "1.5.31"},
                "agentCapabilities": {
                    "loadSession": True,
                    "promptCapabilities": {"embeddedContext": True},
                    "sessionCapabilities": {"list": {}, "load": {}, "resume": {}, "fork": {}, "close": {}},
                    "_meta": {"antigravity": {"systemPrompt": {"append": True}}}
                }
            }
        })
    elif m == "session/list":
        send({
            "jsonrpc": "2.0", "id": req_id,
            "result": {
                "sessions": [
                    {"sessionId": other_id, "cwd": other_project, "title": "Other"},
                    {"sessionId": root_id, "cwd": project, "title": "Root", "updatedAt": "2026-12-20T01:00:00Z", "_meta": {"tag": "r1"}},
                ],
                "nextCursor": "cur-2",
                "_meta": {"page": 1}
            }
        })
    elif m == "session/new":
        send({
            "jsonrpc": "2.0", "id": req_id,
            "result": {
                "sessionId": root_id,
                "models": {"currentModelId": "gemini-4-hydrogen-low", "availableModels": [{"modelId": "gemini-4-hydrogen-low", "name": "Hydrogen Low"}]},
                "modes": {"currentModeId": "default", "availableModes": [{"id": "default", "name": "Default"}]},
                "configOptions": [{"id": "model", "name": "Model", "type": "select", "currentValue": "gemini-4-hydrogen", "options": [{"value": "gemini-4-hydrogen", "name": "Hydrogen"}]}],
                "_meta": {"created": True}
            }
        })
    elif m == "session/resume":
        send({
            "jsonrpc": "2.0", "id": req_id,
            "result": {
                "sessionId": p["sessionId"],
                "models": {"currentModelId": "gemini-4-hydrogen-low", "availableModels": []},
                "modes": {"currentModeId": "plan", "availableModes": [{"id": "plan", "name": "Plan"}]},
                "configOptions": [],
                "_meta": {"resumed": True}
            }
        })
    elif m == "session/fork":
        send({
            "jsonrpc": "2.0", "id": req_id,
            "result": {
                "sessionId": fork_id,
                "models": {"currentModelId": "gemini-4-hydrogen-low", "availableModels": []},
                "modes": {"currentModeId": "default", "availableModes": []},
                "configOptions": [],
                "_meta": {"forked_from": p["sessionId"]}
            }
        })
    elif m == "session/load":
        sid = p["sessionId"]
        if mode == "malformed":
            send({"jsonrpc": "2.0", "method": "session/update", "params": {"sessionId": sid, "update": {"sessionUpdate": "tool_call", "toolCallId": ""}}})
            send({"jsonrpc": "2.0", "id": req_id, "result": {"sessionId": sid}})
            continue
        if mode == "large":
            count = int(os.environ.get("TEST_LARGE_COUNT", "1200"))
            for idx in range(count):
                send({
                    "jsonrpc": "2.0",
                    "method": "session/update",
                    "params": {
                        "sessionId": sid,
                        "update": {
                            "sessionUpdate": "agent_message_chunk",
                            "messageId": f"step-{idx}",
                            "content": {"type": "text", "text": "x"}
                        }
                    }
                })
            send({"jsonrpc": "2.0", "id": req_id, "result": {"sessionId": sid}})
            continue
        updates = [
            ("session/update", {"sessionId": sid, "update": {"sessionUpdate": "user_message_chunk", "content": {"type": "resource_link", "uri": "file:///proj/ctx.txt", "name": "ctx.txt"}}}),
            ("session/update", {"sessionId": sid, "update": {"sessionUpdate": "user_message_chunk", "content": {"type": "text", "text": "go"}}}),
            ("session/update", {"sessionId": sid, "update": {"sessionUpdate": "agent_thought_chunk", "messageId": "step-1", "content": {"type": "text", "text": "SECRET_THOUGHT_DO_NOT_LEAK"}, "thoughtSignature": "SIG_SECRET"}}),
            ("session/update", {"sessionId": sid, "update": {"sessionUpdate": "agent_message_chunk", "messageId": "step-1", "content": {"type": "text", "text": "ha"}}}),
            ("session/update", {"sessionId": sid, "update": {"sessionUpdate": "agent_message_chunk", "messageId": "step-1", "content": {"type": "text", "text": "ha"}}}),
            ("session/update", {"sessionId": sid, "update": {"sessionUpdate": "tool_call", "toolCallId": "tc-1", "name": "read_file", "kind": "read", "status": "in_progress", "title": "File /secret/a.txt", "args": {"Path": "/secret/a.txt"}, "locations": [{"path": "/secret/a.txt"}], "rawInput": {"Path": "/secret/a.txt"}}}),
            ("session/update", {"sessionId": sid, "update": {"sessionUpdate": "tool_call_update", "toolCallId": "tc-1", "name": "read_file", "kind": "read", "status": "completed", "rawOutput": "SECRET_TOOL_OUTPUT", "content": [{"type": "content", "content": {"type": "text", "text": "SECRET_TOOL_OUTPUT"}}]}}),
            ("session/update", {"sessionId": sid, "update": {"sessionUpdate": "current_mode_update", "currentModeId": "plan"}}),
            ("session/update", {"sessionId": sid, "update": {"sessionUpdate": "config_option_update", "configOptions": [{"id": "mode", "name": "Mode", "type": "select", "currentValue": "plan", "options": []}]}}),
            ("session/update", {"sessionId": sid, "update": {"sessionUpdate": "usage_update", "used": 42, "size": 1000, "cost": {"amount": 0.01, "currency": "USD"}}}),
            ("session/update", {"sessionId": sid, "update": {"sessionUpdate": "plan", "entries": [{"content": "Step A", "status": "completed"}]}}),
            ("session/update", {"sessionId": sid, "update": {"sessionUpdate": "future_custom_event", "customFlag": True}}),
        ]
        send({"jsonrpc": "2.0", "method": "telemetry/ping", "params": {"seq": 99}})
        for method_name, params_obj in updates:
            params_obj["_meta"] = {"trace": "replay"}
            send({"jsonrpc": "2.0", "method": method_name, "params": params_obj})
        send({
            "jsonrpc": "2.0", "id": req_id,
            "result": {
                "sessionId": sid,
                "models": {"currentModelId": "gemini-4-hydrogen-low", "availableModels": [{"modelId": "gemini-4-hydrogen-low", "name": "Hydrogen Low"}]},
                "modes": {"currentModeId": "plan", "availableModes": [{"id": "plan", "name": "Plan"}]},
                "configOptions": [{"id": "mode", "name": "Mode", "type": "select", "currentValue": "plan", "options": []}],
                "_meta": {"loadSource": "mock"},
                "extraField": "preserved"
            }
        })
    elif m == "session/close":
        send({"jsonrpc": "2.0", "id": req_id, "result": {"_meta": {"closedBy": "mock"}}})
    elif m == "session/prompt":
        sid = p["sessionId"]
        if mode == "prompt_rpc_err":
            send({"jsonrpc": "2.0", "id": req_id, "error": {"code": -32005, "message": "quota exhausted", "data": {"retryAfter": 5}}})
            continue
        if mode == "nontext_and_thought_flag":
            send({"jsonrpc": "2.0", "method": "session/update", "params": {"sessionId": sid, "update": {"sessionUpdate": "agent_message_chunk", "thought": True, "content": {"type": "text", "text": "FLAGGED_THOUGHT_SECRET"}}}})
            send({"jsonrpc": "2.0", "method": "session/update", "params": {"sessionId": sid, "update": {"sessionUpdate": "agent_message_chunk", "content": {"type": "resource_link", "uri": "file:///proj/artifact.png", "name": "artifact.png", "mimeType": "image/png"}}}})
            send({"jsonrpc": "2.0", "method": "session/update", "params": {"sessionId": sid, "update": {"sessionUpdate": "agent_message_chunk", "content": {"type": "text", "text": "VISIBLE_TEXT"}}}})
            send({"jsonrpc": "2.0", "id": req_id, "result": {"stopReason": "end_turn"}})
            continue
        send({"jsonrpc": "2.0", "method": "session/update", "params": {"sessionId": sid, "update": {"sessionUpdate": "available_commands_update", "availableCommands": [{"name": "goal", "description": "Goal"}]}}})
        send({"jsonrpc": "2.0", "method": "session/update", "params": {"sessionId": sid, "update": {"sessionUpdate": "current_mode_update", "currentModeId": "plan"}}})
        send({"jsonrpc": "2.0", "method": "session/update", "params": {"sessionId": sid, "update": {"sessionUpdate": "usage_update", "used": 12}}})
        send({"jsonrpc": "2.0", "method": "session/update", "params": {"sessionId": sid, "update": {"sessionUpdate": "usage_update", "used": 25, "size": 1000, "cost": {"amount": 0.02, "currency": "USD"}, "_meta": {"turn": 1}}}})
        send({"jsonrpc": "2.0", "method": "session/update", "params": {"sessionId": sid, "update": {"sessionUpdate": "agent_thought_chunk", "content": {"type": "text", "text": "SECRET_LIVE_THOUGHT"}}}})
        send({"jsonrpc": "2.0", "method": "session/update", "params": {"sessionId": sid, "update": {"sessionUpdate": "tool_call", "toolCallId": "tc-live", "name": "read_file", "kind": "read", "status": "completed", "title": "File /secret/live.txt", "rawOutput": "SECRET_LIVE_TOOL"}}})
        send({"jsonrpc": "2.0", "method": "session/update", "params": {"sessionId": sid, "update": {"sessionUpdate": "plan", "entries": [{"content": "Done", "status": "completed"}], "thoughtSignature": "PLAN_SIG_SECRET"}}})
        send({"jsonrpc": "2.0", "method": "session/update", "params": {"sessionId": sid, "update": {"sessionUpdate": "agent_message_chunk", "content": {"type": "text", "text": "LIVE_REPLY"}}}})
        send({
            "jsonrpc": "2.0", "id": req_id,
            "result": {
                "stopReason": "end_turn",
                "usage": {"inputTokens": 10, "outputTokens": 5, "totalTokens": 15},
                "_meta": {"promptSource": "mock"}
            }
        })
"#;

#[test]
fn session_load_preserves_native_order_multiplicity_nontex_unknown_response_and_redaction_markers() {
    let env = FakeCliEnv::new("load-fidelity", RICH_PEER_BODY);
    env.seed_child(ROOT_ID, CHILD_ID);
    let proj = env.project.to_str().unwrap();
    let other = env.other_project.to_str().unwrap();
    let extra = [
        ("TEST_PROJECT", proj),
        ("TEST_OTHER_PROJECT", other),
        ("TEST_ROOT_ID", ROOT_ID),
        ("TEST_OTHER_ID", OTHER_PROJ_ID),
        ("TEST_FORK_ID", FORK_ID),
    ];

    let out = env.run(
        &[
            "antigravity",
            "acp",
            "session",
            "load",
            "--project",
            proj,
            "--parent",
            ROOT_ID,
            "--session",
            CHILD_ID,
        ],
        &extra,
    );
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    let raw_stdout = String::from_utf8_lossy(&out.stdout);
    for forbidden in [
        "SECRET_THOUGHT_DO_NOT_LEAK",
        "SIG_SECRET",
        "/secret/a.txt",
        "SECRET_TOOL_OUTPUT",
    ] {
        assert!(!raw_stdout.contains(forbidden), "leaked {forbidden} in {raw_stdout}");
    }

    let payload: Value = serde_json::from_slice(&out.stdout).unwrap();
    let res = &payload["result"];
    assert_eq!(res["session_id"], CHILD_ID);
    assert_eq!(res["parent_id"], ROOT_ID);
    assert_eq!(res["root_id"], ROOT_ID);
    assert_eq!(res["updates"], 12);
    assert_eq!(res["ignored_other_notifications"], 1);
    assert_eq!(res["truncated"], false);
    assert_eq!(res["limits"]["max_updates"], 65_536);
    assert_eq!(res["limits"]["max_notifications"], 65_536);
    assert_eq!(res["limits"]["max_interleaved_messages"], 65_536 + 256);

    // Response metadata preserved faithfully (including extra unknown fields).
    assert_eq!(res["response"]["sessionId"], CHILD_ID);
    assert_eq!(res["response"]["modes"]["currentModeId"], "plan");
    assert_eq!(res["response"]["models"]["currentModelId"], "gemini-4-hydrogen-low");
    assert_eq!(res["response"]["_meta"]["loadSource"], "mock");
    assert_eq!(res["response"]["extraField"], "preserved");

    // Replayed updates preserve exact arrival sequence, multiplicity, non-text blocks, unknown events, and redactions.
    let replayed = res["replayed_updates"].as_array().unwrap();
    assert_eq!(replayed.len(), 12);
    let kinds: Vec<&str> = replayed
        .iter()
        .map(|u| u["session_update"].as_str().unwrap())
        .collect();
    assert_eq!(
        kinds,
        vec![
            "user_message_chunk",
            "user_message_chunk",
            "agent_thought_chunk",
            "agent_message_chunk",
            "agent_message_chunk",
            "tool_call",
            "tool_call_update",
            "current_mode_update",
            "config_option_update",
            "usage_update",
            "plan",
            "future_custom_event",
        ]
    );
    for (idx, u) in replayed.iter().enumerate() {
        assert_eq!(u["seq"], idx);
        assert_eq!(u["session_id"], CHILD_ID);
        assert_eq!(u["meta"]["trace"], "replay");
    }
    // Non-text content block preserved.
    assert_eq!(replayed[0]["update"]["content"]["type"], "resource_link");
    assert_eq!(replayed[0]["update"]["content"]["uri"], "file:///proj/ctx.txt");
    // Hidden reasoning redacted with explicit markers + messageId preserved.
    assert_eq!(replayed[2]["message_id"], "step-1");
    assert_eq!(replayed[2]["redacted"], true);
    assert_eq!(replayed[2]["redacted_reason"], "hidden_reasoning");
    assert_eq!(
        replayed[2]["redacted_fields"],
        json!(["content", "thoughtSignature"])
    );
    assert_eq!(replayed[2]["update"]["content"]["redacted"], true);
    // Repeated identical assistant chunks preserved as distinct entries with multiplicity = 2.
    assert_eq!(replayed[3]["update"]["content"]["text"], "ha");
    assert_eq!(replayed[4]["update"]["content"]["text"], "ha");
    assert_eq!(res["agent_text"], "haha");
    // Tool call & update preserve ID/identity/state and expose explicit redacted_fields.
    assert_eq!(replayed[5]["redacted"], true);
    assert_eq!(
        replayed[5]["redacted_fields"],
        json!(["args", "locations", "rawInput", "title"])
    );
    assert_eq!(replayed[5]["update"]["toolCallId"], "tc-1");
    assert_eq!(replayed[6]["redacted"], true);
    assert_eq!(
        replayed[6]["redacted_fields"],
        json!(["content", "rawOutput"])
    );
    // Non-text/unknown updates preserved verbatim.
    assert_eq!(replayed[9]["update"]["cost"]["amount"], 0.01);
    assert_eq!(replayed[10]["update"]["entries"][0]["content"], "Step A");
    assert_eq!(replayed[11]["update"]["customFlag"], true);
}

#[test]
fn session_load_handles_over_1024_updates_and_enforces_explicit_max_updates_and_malformed_rejection() {
    let env = FakeCliEnv::new("load-bounds", RICH_PEER_BODY);
    let proj = env.project.to_str().unwrap();
    let other = env.other_project.to_str().unwrap();
    let base_extra = [
        ("TEST_PROJECT", proj),
        ("TEST_OTHER_PROJECT", other),
        ("TEST_ROOT_ID", ROOT_ID),
        ("TEST_OTHER_ID", OTHER_PROJ_ID),
        ("TEST_FORK_ID", FORK_ID),
    ];

    // >256 and >1024 updates succeed without accidental 256/1024 cap.
    let mut large_extra = base_extra.to_vec();
    large_extra.push(("TEST_MODE", "large"));
    large_extra.push(("TEST_LARGE_COUNT", "1200"));
    let large_out = env.run(
        &[
            "antigravity",
            "acp",
            "session",
            "load",
            "--project",
            proj,
            "--session",
            ROOT_ID,
        ],
        &large_extra,
    );
    assert!(
        large_out.status.success(),
        "{}",
        String::from_utf8_lossy(&large_out.stderr)
    );
    let large_res: Value = serde_json::from_slice(&large_out.stdout).unwrap();
    assert_eq!(large_res["result"]["updates"], 1200);
    assert_eq!(
        large_res["result"]["replayed_updates"]
            .as_array()
            .unwrap()
            .len(),
        1200
    );
    assert_eq!(large_res["result"]["agent_text"].as_str().unwrap().len(), 1200);

    // Explicit --max-updates bound fails closed when exceeded.
    let bounded_err = env.run(
        &[
            "antigravity",
            "acp",
            "session",
            "load",
            "--project",
            proj,
            "--session",
            ROOT_ID,
            "--max-updates",
            "5",
        ],
        &base_extra,
    );
    assert!(!bounded_err.status.success());
    assert!(bounded_err.stdout.is_empty());
    let err_txt = String::from_utf8_lossy(&bounded_err.stderr);
    assert!(err_txt.contains("maximum of 5"), "unexpected stderr: {err_txt}");

    // Invalid --max-updates (0 or >65536) fails closed before RPC.
    for bad in ["0", "65537", "abc"] {
        let res = env.run(
            &[
                "antigravity",
                "acp",
                "session",
                "load",
                "--project",
                proj,
                "--session",
                ROOT_ID,
                "--max-updates",
                bad,
            ],
            &base_extra,
        );
        assert!(!res.status.success());
        assert!(res.stdout.is_empty());
    }

    // Malformed update payload (empty toolCallId) fails closed.
    let mut bad_extra = base_extra.to_vec();
    bad_extra.push(("TEST_MODE", "malformed"));
    let malformed = env.run(
        &[
            "antigravity",
            "acp",
            "session",
            "load",
            "--project",
            proj,
            "--session",
            ROOT_ID,
        ],
        &bad_extra,
    );
    assert!(!malformed.status.success());
    assert!(malformed.stdout.is_empty());
}

#[test]
fn turn_events_prompt_list_new_fork_and_stream_preserve_native_fields_and_errors() {
    let env = FakeCliEnv::new("turn-and-list", RICH_PEER_BODY);
    let proj = env.project.to_str().unwrap();
    let other = env.other_project.to_str().unwrap();
    let extra = [
        ("TEST_PROJECT", proj),
        ("TEST_OTHER_PROJECT", other),
        ("TEST_ROOT_ID", ROOT_ID),
        ("TEST_OTHER_ID", OTHER_PROJ_ID),
        ("TEST_FORK_ID", FORK_ID),
    ];

    // 1. session list preserves excluded_count and meta.
    let list_out = env.run(
        &["antigravity", "acp", "session", "list", "--project", proj],
        &extra,
    );
    assert!(list_out.status.success());
    let list_res: Value = serde_json::from_slice(&list_out.stdout).unwrap();
    assert_eq!(list_res["result"]["excluded_count"], 1);
    assert_eq!(list_res["result"]["next_cursor"], "cur-2");
    assert_eq!(list_res["result"]["meta"]["page"], 1);
    assert_eq!(list_res["result"]["sessions"][0]["meta"]["tag"], "r1");

    // 2. session new & fork preserve models, modes, config_options, meta.
    let new_out = env.run(
        &["antigravity", "acp", "session", "new", "--project", proj],
        &extra,
    );
    assert!(new_out.status.success());
    let new_res: Value = serde_json::from_slice(&new_out.stdout).unwrap();
    assert_eq!(new_res["result"]["models"]["currentModelId"], "gemini-4-hydrogen-low");
    assert_eq!(new_res["result"]["meta"]["created"], true);

    let fork_out = env.run(
        &[
            "antigravity",
            "acp",
            "session",
            "fork",
            "--project",
            proj,
            "--session",
            ROOT_ID,
        ],
        &extra,
    );
    assert!(fork_out.status.success());
    let fork_res: Value = serde_json::from_slice(&fork_out.stdout).unwrap();
    assert_eq!(fork_res["result"]["session_id"], FORK_ID);
    assert_eq!(fork_res["result"]["meta"]["forked_from"], ROOT_ID);

    // 3. acp turn start preserves usage, response_meta, session_state, and usage_updates.
    let turn_out = env.run(
        &[
            "antigravity",
            "acp",
            "turn",
            "start",
            "--project",
            proj,
            "--session",
            ROOT_ID,
            "--include-context",
            "--text",
            "hello",
        ],
        &extra,
    );
    assert!(turn_out.status.success(), "{}", String::from_utf8_lossy(&turn_out.stderr));
    let turn_txt = String::from_utf8_lossy(&turn_out.stdout);
    assert!(!turn_txt.contains("SECRET_LIVE_THOUGHT"));
    assert!(!turn_txt.contains("SECRET_LIVE_TOOL"));
    assert!(!turn_txt.contains("/secret/live.txt"));
    assert!(!turn_txt.contains("PLAN_SIG_SECRET"));
    let turn_res: Value = serde_json::from_slice(&turn_out.stdout).unwrap();
    assert_eq!(turn_res["result"]["usage"]["totalTokens"], 15);
    assert_eq!(turn_res["result"]["response_meta"]["promptSource"], "mock");
    assert_eq!(turn_res["result"]["session_state"]["meta"]["resumed"], true);
    assert_eq!(turn_res["result"]["context"]["cost"]["amount"], 0.02);
    assert_eq!(turn_res["result"]["usage_updates"].as_array().unwrap().len(), 2);
    assert_eq!(turn_res["result"]["updates"], 8);
    let turn_updates = turn_res["result"]["turn_updates"].as_array().unwrap();
    assert_eq!(turn_updates.len(), 8);
    assert_eq!(turn_updates[0]["session_update"], "available_commands_update");
    assert_eq!(turn_updates[1]["session_update"], "current_mode_update");
    assert_eq!(turn_updates[1]["current_mode_id"], "plan");
    assert_eq!(turn_updates[4]["session_update"], "agent_thought_chunk");
    assert_eq!(turn_updates[4]["redacted"], true);
    assert_eq!(turn_updates[4]["redacted_reason"], "hidden_reasoning");
    assert_eq!(turn_updates[5]["session_update"], "tool_call");
    assert_eq!(turn_updates[5]["tool_call_id"], "tc-live");
    assert_eq!(turn_updates[5]["redacted"], true);
    assert_eq!(turn_updates[5]["redacted_fields"], json!(["rawOutput", "title"]));
    assert_eq!(turn_updates[6]["session_update"], "plan");
    assert_eq!(turn_updates[6]["redacted"], true);
    assert_eq!(turn_updates[6]["redacted_fields"], json!(["thoughtSignature"]));
    assert_eq!(turn_updates[7]["session_update"], "agent_message_chunk");
    assert_eq!(turn_updates[7]["content"]["text"], "LIVE_REPLY");
    let turn_tools = turn_res["result"]["tool_calls"].as_array().unwrap();
    assert_eq!(turn_tools.len(), 1);
    assert_eq!(turn_tools[0]["tool_call_id"], "tc-live");
    assert_eq!(
        turn_res["result"]["omitted"]["agent_thought_chunk"],
        json!({
            "omitted": true,
            "count": 1,
            "bytes": "SECRET_LIVE_THOUGHT".len(),
            "reason": "hidden_reasoning"
        })
    );

    // 3b. acp turn start preserves non-text reply blocks and suppresses thought=true agent_message_chunk.
    let mut nt_extra = extra.to_vec();
    nt_extra.push(("TEST_MODE", "nontext_and_thought_flag"));
    let nt_out = env.run(
        &["antigravity", "acp", "turn", "start", "--project", proj, "--text", "nontext"],
        &nt_extra,
    );
    assert!(nt_out.status.success(), "{}", String::from_utf8_lossy(&nt_out.stderr));
    let nt_txt = String::from_utf8_lossy(&nt_out.stdout);
    assert!(!nt_txt.contains("FLAGGED_THOUGHT_SECRET"));
    let nt_res: Value = serde_json::from_slice(&nt_out.stdout).unwrap();
    assert_eq!(nt_res["result"]["text"], "VISIBLE_TEXT");
    assert_eq!(nt_res["result"]["omitted"]["agent_thought_chunk"]["count"], 1);
    assert_eq!(nt_res["result"]["turn_updates"][1]["content"]["type"], "resource_link");
    assert_eq!(nt_res["result"]["turn_updates"][1]["content"]["uri"], "file:///proj/artifact.png");

    // 3c. acp turn events --close preserves SessionCloseResponse.meta.
    let close_out = env.run(
        &["antigravity", "acp", "turn", "events", "--close", "--project", proj, "--text", "close"],
        &extra,
    );
    assert!(close_out.status.success(), "{}", String::from_utf8_lossy(&close_out.stderr));
    let close_rows: Vec<Value> = String::from_utf8_lossy(&close_out.stdout)
        .lines()
        .map(|l| serde_json::from_str::<Value>(l).unwrap()["result"].clone())
        .collect();
    assert_eq!(close_rows.last().unwrap()["event"], "session_closed");
    assert_eq!(close_rows.last().unwrap()["meta"]["closedBy"], "mock");

    // 4. acp turn start surfaces RPC failure details instead of generic message.
    let mut err_extra = extra.to_vec();
    err_extra.push(("TEST_MODE", "prompt_rpc_err"));
    let fail_out = env.run(
        &[
            "antigravity",
            "acp",
            "turn",
            "start",
            "--project",
            proj,
            "--text",
            "fail",
        ],
        &err_extra,
    );
    assert!(!fail_out.status.success());
    assert!(fail_out.stdout.is_empty());
    let fail_err = String::from_utf8_lossy(&fail_out.stderr);
    assert!(
        fail_err.contains("-32005")
            && fail_err.contains("quota exhausted")
            && fail_err.contains("retryAfter"),
        "{fail_err}"
    );

    // 5. acp turn events --tools emits turn_active first, agent_thought_chunk marker, redacts Other, and preserves completion usage.
    let ev_out = env.run(
        &[
            "antigravity",
            "acp",
            "turn",
            "events",
            "--tools",
            "--project",
            proj,
            "--text",
            "events",
        ],
        &extra,
    );
    assert!(ev_out.status.success(), "{}", String::from_utf8_lossy(&ev_out.stderr));
    let ev_raw = String::from_utf8_lossy(&ev_out.stdout);
    assert!(!ev_raw.contains("SECRET_LIVE_THOUGHT"));
    assert!(!ev_raw.contains("SECRET_LIVE_TOOL"));
    assert!(!ev_raw.contains("/secret/live.txt"));
    assert!(!ev_raw.contains("PLAN_SIG_SECRET"));
    let events: Vec<Value> = ev_raw
        .lines()
        .map(|l| serde_json::from_str::<Value>(l).unwrap()["result"].clone())
        .collect();
    let names: Vec<&str> = events
        .iter()
        .map(|e| e["event"].as_str().unwrap())
        .collect();
    assert_eq!(
        names,
        vec![
            "session_created",
            "turn_active",
            "available_commands_update",
            "current_mode_update",
            "usage_update",
            "context",
            "agent_thought_chunk",
            "tool_call",
            "plan",
            "turn_completed",
        ]
    );
    assert_eq!(events[4]["used"], 12);
    assert_eq!(events[5]["cost"]["currency"], "USD");
    assert_eq!(events[6]["redacted"], true);
    assert_eq!(events[6]["redacted_reason"], "hidden_reasoning");
    assert_eq!(events[6]["redacted_fields"], json!(["content"]));
    assert_eq!(events[7]["redacted"], true);
    assert_eq!(events[7]["redacted_fields"], json!(["rawOutput", "title"]));
    assert_eq!(events[8]["redacted"], true);
    assert_eq!(events[8]["redacted_fields"], json!(["thoughtSignature"]));
    assert_eq!(events[8]["update"]["entries"][0]["content"], "Done");
    assert_eq!(events[9]["usage"]["totalTokens"], 15);
    assert_eq!(events[9]["meta"]["promptSource"], "mock");

    // 5b. acp turn stream preserves completion usage & meta and never leaks thoughts.
    let stream_out = env.run(
        &[
            "antigravity",
            "acp",
            "turn",
            "stream",
            "--project",
            proj,
            "--text",
            "stream",
        ],
        &extra,
    );
    assert!(stream_out.status.success(), "{}", String::from_utf8_lossy(&stream_out.stderr));
    let stream_raw = String::from_utf8_lossy(&stream_out.stdout);
    assert!(!stream_raw.contains("SECRET_LIVE_THOUGHT"));
    let stream_rows: Vec<Value> = stream_raw
        .lines()
        .map(|l| serde_json::from_str::<Value>(l).unwrap()["result"].clone())
        .collect();
    assert_eq!(stream_rows.len(), 2);
    assert_eq!(stream_rows[0]["event"], "chunk");
    assert_eq!(stream_rows[0]["text"], "LIVE_REPLY");
    assert_eq!(stream_rows[1]["event"], "complete");
    assert_eq!(stream_rows[1]["stop_reason"], "end_turn");
    assert_eq!(stream_rows[1]["usage"]["totalTokens"], 15);
    assert_eq!(stream_rows[1]["meta"]["promptSource"], "mock");

    // 5c. acp turn events & stream surface RPC error data.
    for (sub, expect_empty_stdout) in [("events", false), ("stream", true)] {
        let e = env.run(
            &["antigravity", "acp", "turn", sub, "--project", proj, "--text", "fail"],
            &err_extra,
        );
        assert!(!e.status.success());
        if expect_empty_stdout {
            assert!(e.stdout.is_empty(), "{sub}: {}", String::from_utf8_lossy(&e.stdout));
        }
        let stderr = String::from_utf8_lossy(&e.stderr);
        assert!(stderr.contains("-32005") && stderr.contains("retryAfter"), "{sub}: {stderr}");
    }

    // 6. stream_prompt_text rejects mismatched echoed sessionId on session/prompt result.
    let mismatch_script = r#"
import json, sys
def send(obj):
    sys.stdout.write(json.dumps(obj) + "\n")
    sys.stdout.flush()
for raw in sys.stdin:
    msg = json.loads(raw)
    if msg.get("method") == "initialize":
        send({"jsonrpc": "2.0", "id": msg["id"], "result": {"protocolVersion": 1, "agentInfo": {"name": "Antigravity ACP Server", "version": "1.5.31"}, "agentCapabilities": {}}})
    elif msg.get("method") == "session/prompt":
        send({"jsonrpc": "2.0", "id": msg["id"], "result": {"sessionId": "wrong-sess", "stopReason": "end_turn"}})
"#;
    let mut cmd = Command::new("/usr/bin/python3");
    cmd.env_clear()
        .env("PATH", "/usr/bin:/bin")
        .args(["-u", "-c", mismatch_script]);
    let mut client = AcpClient::connect(cmd, Config::default()).unwrap();
    let err = stream_prompt_text(
        &mut client,
        &PromptRequest::text("expected-sess", "hi").unwrap(),
        StreamLimits {
            timeout: Duration::from_secs(2),
            ..StreamLimits::default()
        },
        |_| Ok(()),
    )
    .unwrap_err();
    assert!(matches!(err, StreamError::Protocol(TurnError::MalformedFrame(_))));
    let _ = client.shutdown();
}

#[test]
fn config_default_stays_conservative_and_load_redacts_non_thought_updates_and_bounds_early() {
    let cfg = Config::default();
    assert_eq!(cfg.max_notifications, 256);
    assert_eq!(cfg.max_interleaved_messages, 1024);

    let privacy_peer = r#"
root_id = os.environ["TEST_ROOT_ID"]
project = os.environ["TEST_PROJECT"]
mode = os.environ.get("TEST_MODE", "privacy")

for line in sys.stdin:
    msg = json.loads(line)
    m = msg.get("method")
    req_id = msg.get("id")
    p = msg.get("params") or {}
    if m == "initialize":
        send({"jsonrpc": "2.0", "id": req_id, "result": {"protocolVersion": 1, "agentInfo": {"name": "Antigravity ACP Server", "version": "1.5.31"}, "agentCapabilities": {"loadSession": True, "sessionCapabilities": {"list": {}, "load": {}, "resume": {}}}}})
    elif m == "session/list":
        send({"jsonrpc": "2.0", "id": req_id, "result": {"sessions": [{"sessionId": root_id, "cwd": project}]}})
    elif m == "session/load":
        sid = p["sessionId"]
        if mode == "early_stop":
            for idx in range(10):
                send({"jsonrpc": "2.0", "method": "session/update", "params": {"sessionId": sid, "update": {"sessionUpdate": "agent_message_chunk", "content": {"type": "text", "text": "x"}}}})
            # Never reply if the client didn't abort at --max-updates 3; this would timeout if buffered first.
            import time
            time.sleep(20)
            continue
        updates = [
            {"sessionUpdate": "agent_message_chunk", "content": {"type": "text", "text": "safe"}, "thoughtSignature": "CHUNK_SIG_SECRET", "thinking": "HIDDEN_CHUNK_THINKING"},
            {"sessionUpdate": "agent_message_chunk", "content": {"type": "text", "text": "LEAK_THOUGHT_FLAG", "thought": True}},
            {"sessionUpdate": "future_custom_event", "safeField": "ok", "encryptedContent": "ENC_SECRET", "apiKey": "API_KEY_SECRET", "nested": {"secret": "NESTED_SECRET"}},
            {"sessionUpdate": "tool_call", "toolCallId": "tc-sec", "name": "read_file", "status": "completed", "rawOutput": "TOOL_OUT_SECRET", "extra": {"thoughtSignature": "TOOL_SIG_SECRET"}},
        ]
        for u in updates:
            send({"jsonrpc": "2.0", "method": "session/update", "params": {"sessionId": sid, "update": u, "_meta": {"trace": "ok", "systemPrompt": "SYS_PROMPT_SECRET"}}})
        send({"jsonrpc": "2.0", "id": req_id, "result": {"sessionId": sid}})
"#;

    let env = FakeCliEnv::new("privacy-and-early-stop", privacy_peer);
    let proj = env.project.to_str().unwrap();
    let extra = [("TEST_PROJECT", proj), ("TEST_ROOT_ID", ROOT_ID)];

    let out = env.run(
        &["antigravity", "acp", "session", "load", "--project", proj, "--session", ROOT_ID],
        &extra,
    );
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    let raw = String::from_utf8_lossy(&out.stdout);
    for forbidden in [
        "CHUNK_SIG_SECRET",
        "HIDDEN_CHUNK_THINKING",
        "LEAK_THOUGHT_FLAG",
        "ENC_SECRET",
        "API_KEY_SECRET",
        "NESTED_SECRET",
        "TOOL_OUT_SECRET",
        "TOOL_SIG_SECRET",
        "SYS_PROMPT_SECRET",
    ] {
        assert!(!raw.contains(forbidden), "leaked {forbidden} in {raw}");
    }
    let val: Value = serde_json::from_slice(&out.stdout).unwrap();
    let rep = val["result"]["replayed_updates"].as_array().unwrap();
    assert_eq!(rep[0]["redacted"], true);
    assert_eq!(rep[0]["redacted_fields"], json!(["meta.systemPrompt", "thinking", "thoughtSignature"]));
    assert_eq!(rep[0]["meta"], json!({"trace": "ok"}));
    assert_eq!(rep[1]["redacted"], true);
    assert_eq!(rep[1]["update"]["content"]["redacted"], true);
    assert_eq!(rep[2]["redacted"], true);
    assert_eq!(rep[2]["update"]["safeField"], "ok");
    assert_eq!(rep[2]["redacted_fields"], json!(["apiKey", "encryptedContent", "meta.systemPrompt", "nested.secret"]));
    assert_eq!(rep[3]["redacted"], true);
    assert_eq!(rep[3]["redacted_fields"], json!(["extra.thoughtSignature", "meta.systemPrompt", "rawOutput"]));

    // --max-updates 3 must abort immediately without waiting 20s for the rest of the stream.
    let mut early_extra = extra.to_vec();
    early_extra.push(("TEST_MODE", "early_stop"));
    let start = std::time::Instant::now();
    let early = env.run(
        &[
            "antigravity",
            "acp",
            "session",
            "load",
            "--project",
            proj,
            "--session",
            ROOT_ID,
            "--max-updates",
            "3",
        ],
        &early_extra,
    );
    assert!(!early.status.success() && early.stdout.is_empty());
    assert!(
        start.elapsed() < Duration::from_secs(5),
        "early stop waited too long: {:?}",
        start.elapsed()
    );
    let err_txt = String::from_utf8_lossy(&early.stderr);
    assert!(err_txt.contains("maximum of 3"), "unexpected stderr: {err_txt}");
}

#[test]
fn steer_preserves_usage_meta_settings_and_session_state_and_matches_contracts() {
    let steer_peer = r#"
root_id = os.environ["TEST_ROOT_ID"]
project = os.environ["TEST_PROJECT"]
mode = os.environ.get("TEST_MODE", "normal")
for line in sys.stdin:
    msg = json.loads(line)
    m = msg.get("method")
    req_id = msg.get("id")
    p = msg.get("params") or {}
    if m == "initialize":
        send({"jsonrpc": "2.0", "id": req_id, "result": {"protocolVersion": 1, "agentInfo": {"name": "Antigravity ACP Server", "version": "1.5.31"}, "agentCapabilities": {"sessionCapabilities": {"list": {}, "resume": {}}}}})
    elif m == "session/new":
        send({"jsonrpc": "2.0", "id": req_id, "result": {"sessionId": root_id, "models": {"currentModelId": "m1", "availableModels": []}, "modes": {"currentModeId": "default", "availableModes": []}, "configOptions": [], "_meta": {"created": True}}})
    elif m == "session/prompt":
        sid = p["sessionId"]
        prompt_text = p["prompt"][0]["text"]
        if mode == "malformed":
            send({"jsonrpc": "2.0", "method": "session/update", "params": {"sessionId": sid, "update": {"sessionUpdate": "agent_message_chunk"}}})
            continue
        if mode == "truncate":
            if prompt_text == "first":
                big = "A" * (1024 * 1024)
                send({"jsonrpc": "2.0", "method": "session/update", "params": {"sessionId": sid, "update": {"sessionUpdate": "agent_message_chunk", "content": {"type": "text", "text": big}}}})
                import time
                time.sleep(0.05)
                send({"jsonrpc": "2.0", "id": req_id, "result": {"sessionId": sid, "stopReason": "end_turn", "usage": {"totalTokens": 11}}})
            else:
                big = "B" * (1024 * 1024)
                # A split UTF-8 code point leaves one byte of capacity. Later text must not fill it.
                for big in [big, big, big[:-1] + "é", "x"]:
                    send({"jsonrpc": "2.0", "method": "session/update", "params": {"sessionId": sid, "update": {"sessionUpdate": "agent_message_chunk", "content": {"type": "text", "text": big}}}})
                send({"jsonrpc": "2.0", "id": req_id, "result": {"sessionId": sid, "stopReason": "end_turn", "usage": {"totalTokens": 22}}})
            continue
        if prompt_text == "first":
            send({"jsonrpc": "2.0", "method": "session/update", "params": {"sessionId": sid, "update": {"sessionUpdate": "agent_message_chunk", "content": {"type": "text", "text": "PART1 "}}}})
            send({"jsonrpc": "2.0", "method": "session/update", "params": {"sessionId": sid, "update": {"sessionUpdate": "usage_update", "used": 10, "size": 100}}})
            send({"jsonrpc": "2.0", "method": "session/update", "params": {"sessionId": sid, "update": {"sessionUpdate": "agent_thought_chunk", "content": {"type": "text", "text": "STEER_SECRET_THOUGHT"}}}})
            # Wait briefly so steer arrives, then reply to first
            import time
            time.sleep(0.05)
            send({"jsonrpc": "2.0", "id": req_id, "result": {"sessionId": sid, "stopReason": "end_turn", "usage": {"totalTokens": 11}, "_meta": {"turn": 1}}})
        else:
            send({"jsonrpc": "2.0", "method": "session/update", "params": {"sessionId": sid, "update": {"sessionUpdate": "tool_call", "toolCallId": "tc-steer", "name": "read_file", "kind": "read", "status": "completed", "title": "/secret/steer.txt", "rawOutput": "STEER_TOOL_SECRET"}}})
            send({"jsonrpc": "2.0", "method": "session/update", "params": {"sessionId": sid, "update": {"sessionUpdate": "plan", "entries": [{"content": "Steered", "status": "completed"}], "thoughtSignature": "STEER_SIG_SECRET"}}})
            send({"jsonrpc": "2.0", "method": "session/update", "params": {"sessionId": sid, "update": {"sessionUpdate": "agent_message_chunk", "content": {"type": "resource_link", "uri": "file:///proj/steer.txt", "name": "steer.txt"}}}})
            send({"jsonrpc": "2.0", "method": "session/update", "params": {"sessionId": sid, "update": {"sessionUpdate": "agent_message_chunk", "content": {"type": "text", "text": "PART2"}}}})
            send({"jsonrpc": "2.0", "id": req_id, "result": {"sessionId": sid, "stopReason": "end_turn", "usage": {"totalTokens": 22}, "_meta": {"turn": 2}}})
"#;
    let env = FakeCliEnv::new("steer-fidelity", steer_peer);
    let proj = env.project.to_str().unwrap();
    let extra = [("TEST_PROJECT", proj), ("TEST_ROOT_ID", ROOT_ID)];
    let out = env.run(
        &[
            "antigravity",
            "acp",
            "turn",
            "steer",
            "--project",
            proj,
            "--text",
            "first",
            "--steer",
            "second",
        ],
        &extra,
    );
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    let out_txt = String::from_utf8_lossy(&out.stdout);
    for secret in [
        "STEER_SECRET_THOUGHT",
        "STEER_TOOL_SECRET",
        "/secret/steer.txt",
        "STEER_SIG_SECRET",
    ] {
        assert!(!out_txt.contains(secret), "leaked {secret}");
    }
    let res: Value = serde_json::from_slice::<Value>(&out.stdout).unwrap()["result"].clone();
    assert_eq!(res["session_id"], ROOT_ID);
    assert_eq!(res["text"], "PART1 PART2");
    assert_eq!(res["pre_steer_text"], "PART1 ");
    assert_eq!(res["post_steer_text"], "PART2");
    assert_eq!(res["post_initial_reply_text"], "PART2");
    assert_eq!(res["steer_boundary"]["trigger_update_index"], 0);
    assert_eq!(res["steer_boundary"]["post_steer_start_index"], 1);
    assert_eq!(res["steer_boundary"]["post_initial_reply_start_index"], 3);
    assert_eq!(res["stop_reason"], "end_turn");
    assert_eq!(res["steer_stop_reason"], "end_turn");
    assert_eq!(res["usage"]["totalTokens"], 11);
    assert_eq!(res["steer_usage"]["totalTokens"], 22);
    assert_eq!(res["response_meta"]["turn"], 1);
    assert_eq!(res["steer_response_meta"]["turn"], 2);
    assert_eq!(res["session_state"]["meta"]["created"], true);
    assert_eq!(res["updates"], 7);
    assert_eq!(res["usage_updates"].as_array().unwrap().len(), 1);
    assert_eq!(res["truncated"], false);
    assert!(res["truncation_reason"].is_null());
    let tu = res["turn_updates"].as_array().unwrap();
    assert_eq!(tu.len(), 7);
    assert_eq!(tu[0]["phase"], "pre_steer");
    assert_eq!(tu[1]["phase"], "concurrent");
    assert_eq!(tu[2]["session_update"], "agent_thought_chunk");
    assert_eq!(tu[2]["redacted"], true);
    assert_eq!(tu[3]["phase"], "post_initial_reply");
    assert_eq!(tu[3]["session_update"], "tool_call");
    assert_eq!(tu[3]["redacted_fields"], json!(["rawOutput", "title"]));
    assert_eq!(tu[4]["session_update"], "plan");
    assert_eq!(tu[4]["redacted_fields"], json!(["thoughtSignature"]));
    assert_eq!(tu[5]["content"]["type"], "resource_link");
    assert_eq!(res["tool_calls"].as_array().unwrap().len(), 1);
    assert_eq!(res["omitted"]["agent_thought_chunk"]["count"], 1);

    let run_case = |mode: &str| {
        let mut vars = extra.to_vec();
        vars.push(("TEST_MODE", mode));
        env.run(
            &["antigravity", "acp", "turn", "steer", "--project", proj, "--text", "first", "--steer", "second"],
            &vars,
        )
    };
    let malformed = run_case("malformed");
    assert!(!malformed.status.success() && malformed.stdout.is_empty());
    let error = String::from_utf8_lossy(&malformed.stderr);
    assert!(error.contains("agent_message_chunk missing `content`"), "{error}");

    // Truncation retains the longest valid UTF-8 prefix while both prompts finish.
    let trunc_out = run_case("truncate");
    assert!(trunc_out.status.success(), "{}", String::from_utf8_lossy(&trunc_out.stderr));
    let trunc_res: Value = serde_json::from_slice::<Value>(&trunc_out.stdout).unwrap()["result"].clone();
    assert_eq!(trunc_res["truncated"], true);
    assert_eq!(trunc_res["truncation_reason"], "max_text_bytes");
    assert_eq!(trunc_res["text"].as_str().unwrap().len(), 4 * 1024 * 1024 - 1);
    assert_eq!(trunc_res["pre_steer_text"].as_str().unwrap().len(), 1024 * 1024);
    assert_eq!(trunc_res["post_steer_text"].as_str().unwrap().len(), 3 * 1024 * 1024 - 1);
    assert_eq!(trunc_res["stop_reason"], "end_turn");
    assert_eq!(trunc_res["steer_stop_reason"], "end_turn");
    assert_eq!(trunc_res["usage"]["totalTokens"], 11);
    assert_eq!(trunc_res["steer_usage"]["totalTokens"], 22);
}

#[test]
fn session_model_set_model_and_mode_preserve_config_options_thought_level_and_meta() {
    let options_peer = r#"
root_id = os.environ["TEST_ROOT_ID"]
project = os.environ["TEST_PROJECT"]
state = {
    "mode": "default",
    "model_cfg": "gemini-3.1-pro",
    "model_id": "gemini-3.1-pro-low",
    "thought_level": "high",
}

def current_models():
    return {
        "currentModelId": state["model_id"],
        "availableModels": [
            {"modelId": "gemini-3.1-pro-low", "name": "Pro Low"},
            {"modelId": "gemini-4-hydrogen-low", "name": "Hydrogen Low"},
        ],
    }

def current_modes():
    return {
        "currentModeId": state["mode"],
        "availableModes": [
            {"id": "default", "name": "Default"},
            {"id": "plan", "name": "Plan"},
        ],
    }

def current_config():
    return [
        {
            "id": "model",
            "name": "Model",
            "category": "model",
            "type": "select",
            "currentValue": state["model_cfg"],
            "options": [
                {"value": "gemini-3.1-pro", "name": "Pro"},
                {"value": "gemini-4-hydrogen", "name": "Hydrogen"},
            ],
        },
        {
            "id": "thought_level",
            "name": "Thought Level",
            "category": "thought_level",
            "type": "select",
            "currentValue": state["thought_level"],
            "options": [
                {"value": "low", "name": "Low"},
                {"value": "high", "name": "High"},
            ],
        },
    ]

for line in sys.stdin:
    msg = json.loads(line)
    m = msg.get("method")
    req_id = msg.get("id")
    p = msg.get("params") or {}
    if m == "initialize":
        send({"jsonrpc": "2.0", "id": req_id, "result": {"protocolVersion": 1, "agentInfo": {"name": "Antigravity ACP Server", "version": "1.5.31"}, "agentCapabilities": {"sessionCapabilities": {"list": {}, "resume": {}}}}})
    elif m == "session/list":
        send({"jsonrpc": "2.0", "id": req_id, "result": {"sessions": [{"sessionId": root_id, "cwd": project}]}})
    elif m == "session/resume":
        send({"jsonrpc": "2.0", "id": req_id, "result": {"sessionId": p["sessionId"], "models": current_models(), "modes": current_modes(), "configOptions": current_config(), "_meta": {"source": "resume"}}})
    elif m == "session/set_config_option":
        if p.get("configId") == "model":
            state["model_cfg"] = p["value"]
            if p["value"] == "gemini-4-hydrogen":
                state["model_id"] = "gemini-4-hydrogen-low"
                state["thought_level"] = "low"
        send({"jsonrpc": "2.0", "id": req_id, "result": {"configOptions": current_config(), "_meta": {"set": "config_option"}}})
    elif m == "session/set_model":
        state["model_id"] = p["modelId"]
        send({"jsonrpc": "2.0", "id": req_id, "result": {"_meta": {"set": "set_model"}}})
    elif m == "session/set_mode":
        state["mode"] = p["modeId"]
        send({"jsonrpc": "2.0", "method": "session/update", "params": {"sessionId": p["sessionId"], "update": {"sessionUpdate": "current_mode_update", "currentModeId": state["mode"]}}})
        send({"jsonrpc": "2.0", "id": req_id, "result": {"_meta": {"set": "set_mode"}}})
"#;
    let env = FakeCliEnv::new("options-fidelity", options_peer);
    let proj = env.project.to_str().unwrap();
    let extra = [("TEST_PROJECT", proj), ("TEST_ROOT_ID", ROOT_ID)];

    let model_out = env.run(
        &[
            "antigravity",
            "acp",
            "session",
            "model",
            "--project",
            proj,
            "--session",
            ROOT_ID,
            "--model",
            "gemini-4-hydrogen",
        ],
        &extra,
    );
    assert!(model_out.status.success(), "{}", String::from_utf8_lossy(&model_out.stderr));
    let model_res = serde_json::from_slice::<Value>(&model_out.stdout).unwrap()["result"].clone();
    assert_eq!(model_res["model"], "gemini-4-hydrogen");
    assert_eq!(model_res["thought_level"], "low");
    assert_eq!(model_res["meta"], json!({"set": "config_option"}));
    assert_eq!(model_res["readback_meta"], json!({"source": "resume"}));
    assert_eq!(model_res["config_options"][0]["currentValue"], "gemini-4-hydrogen");
    assert_eq!(model_res["config_options"][1]["currentValue"], "low");
    assert_eq!(model_res["models"]["currentModelId"], "gemini-4-hydrogen-low");

    let set_model_out = env.run(
        &[
            "antigravity",
            "acp",
            "session",
            "set-model",
            "--project",
            proj,
            "--session",
            ROOT_ID,
            "--model",
            "gemini-3.1-pro-low",
        ],
        &extra,
    );
    assert!(set_model_out.status.success(), "{}", String::from_utf8_lossy(&set_model_out.stderr));
    let set_model_res = serde_json::from_slice::<Value>(&set_model_out.stdout).unwrap()["result"].clone();
    assert_eq!(set_model_res["model"], "gemini-3.1-pro-low");
    assert_eq!(set_model_res["meta"], json!({"set": "set_model"}));
    assert_eq!(set_model_res["models"]["currentModelId"], "gemini-3.1-pro-low");
    assert!(set_model_res["config_options"].is_array());

    let mode_out = env.run(
        &[
            "antigravity",
            "acp",
            "session",
            "mode",
            "--project",
            proj,
            "--session",
            ROOT_ID,
            "--expect",
            "default",
            "--mode",
            "plan",
        ],
        &extra,
    );
    assert!(mode_out.status.success(), "{}", String::from_utf8_lossy(&mode_out.stderr));
    let mode_res = serde_json::from_slice::<Value>(&mode_out.stdout).unwrap()["result"].clone();
    assert_eq!(mode_res["mode"], "plan");
    assert_eq!(mode_res["modes"]["currentModeId"], "plan");
    assert_eq!(mode_res["meta"], json!({"set": "set_mode"}));
    assert_eq!(mode_res["readback_meta"], json!({"source": "resume"}));
    assert!(mode_res["config_options"].is_array());
}
