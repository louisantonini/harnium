//! Synthetic local-mock integration tests exercising the connected Antigravity ACP stack:
//! `interfaces::acp` (bounded stdio JSON-RPC 2.0) + `capabilities::acp_session` (typed session
//! protocol, local workspace filtering, replay) + `capabilities::acp_turn` (turn prompt/cancel
//! and replay-vs-live update aggregation) via `acp_runtime`.
//!
//! Verification scope: synthetic local Python stdio mock process only. Never invokes `agy` or
//! `antigravity`, never accesses host user sessions or external networks, and makes no live TUI
//! synchrony claim.

#[path = "../src/harnesses/antigravity/interfaces"]
mod interfaces {
    #[allow(dead_code)]
    pub mod acp;
}

#[path = "../src/harnesses/antigravity/capabilities"]
mod capabilities {
    #[allow(dead_code)]
    pub mod acp_session;
    #[allow(dead_code)]
    pub mod acp_turn;
}

#[allow(dead_code)]
#[path = "../src/harnesses/antigravity/acp_runtime.rs"]
mod acp_runtime;

use acp_runtime::{AcpRuntimeError, AcpSessionRuntime, VERIFICATION_SCOPE};
use capabilities::acp_session::{
    AcpSessionError, SessionCapability, SessionCloseRequest, SessionLoadRequest, SessionNewRequest,
    SessionResumeRequest, WorkspaceFilter,
};
use capabilities::acp_turn::{
    CancelNotification, PromptRequest, StopReason, TerminalFailure, TurnOutcome, UpdateOrigin,
};
use interfaces::acp::Config;
use std::process::Command;
use std::time::Duration;

fn mock_python_command(script: &str) -> Command {
    let mut cmd = Command::new("/usr/bin/python3");
    cmd.env_clear()
        .env("PATH", "/usr/bin:/bin")
        .args(["-u", "-c", script]);
    cmd
}

fn fast_config() -> Config {
    Config {
        timeout: Duration::from_secs(3),
        shutdown_timeout: Duration::from_secs(2),
        ..Config::default()
    }
}

#[test]
fn full_mock_session_roundtrip_initialize_new_list_prompt_load_resume_close() {
    assert!(VERIFICATION_SCOPE.contains("synthetic"));
    assert!(VERIFICATION_SCOPE.contains("no live Antigravity CLI"));
    assert!(VERIFICATION_SCOPE.contains("no TUI synchrony"));

    let script = r#"
import json, sys

def send(obj):
    sys.stdout.write(json.dumps(obj) + "\n")
    sys.stdout.flush()

sessions = {}
cancelled = []

for raw in sys.stdin:
    line = raw.strip()
    if not line:
        continue
    msg = json.loads(line)
    assert msg.get("jsonrpc") == "2.0", f"missing jsonrpc 2.0: {msg}"
    method = msg.get("method")
    req_id = msg.get("id")
    params = msg.get("params") or {}

    if method == "initialize":
        send({
            "jsonrpc": "2.0",
            "id": req_id,
            "result": {
                "protocolVersion": 1,
                "agentInfo": {
                    "name": "Antigravity ACP Server",
                    "version": "1.5.31"
                },
                "agentCapabilities": {
                    "loadSession": True,
                    "sessionCapabilities": {
                        "resume": {},
                        "close": {},
                        "load": {},
                        "list": {},
                        "additionalDirectories": {},
                        "fork": {}
                    },
                    "_meta": {
                        "antigravity": {
                            "systemPrompt": {"append": True}
                        }
                    }
                }
            }
        })
    elif method == "session/new":
        assert params.get("mcpServers") == []
        sid = "ag-sess-roundtrip-1"
        sessions[sid] = {
            "cwd": params["cwd"],
            "history": [],
            "mode": "code",
        }
        send({
            "jsonrpc": "2.0",
            "id": req_id,
            "result": {
                "sessionId": sid,
                "models": {
                    "currentModelId": "gemini-2.5-pro",
                    "availableModels": [
                        {"modelId": "gemini-2.5-pro", "name": "Gemini 2.5 Pro"}
                    ]
                },
                "modes": {
                    "currentModeId": "code",
                    "availableModes": [
                        {"id": "code", "name": "Code"},
                        {"id": "plan", "name": "Plan"}
                    ]
                },
                "configOptions": [
                    {
                        "id": "sandbox",
                        "name": "Sandbox",
                        "type": "select",
                        "currentValue": "on"
                    }
                ],
                "_meta": {"source": "synthetic-mock"}
            }
        })
    elif method == "session/list":
        # Deliberately include unrelated workspaces (including a prefix-collision path)
        # to verify local exact workspace filtering.
        send({
            "jsonrpc": "2.0",
            "id": req_id,
            "result": {
                "sessions": [
                    {
                        "sessionId": "ag-sess-other-1",
                        "cwd": "/tmp/ws-alpha-other",
                        "title": "Prefix collision workspace"
                    },
                    {
                        "sessionId": "ag-sess-roundtrip-1",
                        "cwd": "/tmp/ws-alpha/",
                        "title": "Target workspace session"
                    },
                    {
                        "sessionId": "ag-sess-other-2",
                        "cwd": "/tmp/unrelated",
                        "title": "Unrelated workspace"
                    }
                ],
                "nextCursor": "cursor-page-2"
            }
        })
    elif method == "session/prompt":
        sid = params["sessionId"]
        prompt_text = params["prompt"][0]["text"]
        if prompt_text == "first turn":
            # Emit a foreign-session update that must be ignored by TurnAggregator
            send({
                "jsonrpc": "2.0",
                "method": "session/update",
                "params": {
                    "sessionId": "ag-sess-other-1",
                    "update": {
                        "sessionUpdate": "agent_message_chunk",
                        "content": {"type": "text", "text": "FOREIGN_NOISE"}
                    }
                }
            })
            send({
                "jsonrpc": "2.0",
                "method": "session/update",
                "params": {
                    "sessionId": sid,
                    "update": {
                        "sessionUpdate": "agent_message_chunk",
                        "content": {"type": "text", "text": "Hello "}
                    }
                }
            })
            send({
                "jsonrpc": "2.0",
                "method": "session/update",
                "params": {
                    "sessionId": sid,
                    "update": {
                        "sessionUpdate": "agent_message_chunk",
                        "content": {"type": "text", "text": "from turn 1."}
                    }
                }
            })
            send({
                "jsonrpc": "2.0",
                "method": "session/update",
                "params": {
                    "sessionId": sid,
                    "update": {
                        "sessionUpdate": "current_mode_update",
                        "currentModeId": "plan"
                    }
                }
            })
            send({
                "jsonrpc": "2.0",
                "method": "session/update",
                "params": {
                    "sessionId": sid,
                    "update": {
                        "sessionUpdate": "usage_update",
                        "used": 120,
                        "size": 100000
                    }
                }
            })
            sessions[sid]["history"].append(("user", "first turn"))
            sessions[sid]["history"].append(("agent", "Hello from turn 1."))
            sessions[sid]["mode"] = "plan"
            send({
                "jsonrpc": "2.0",
                "id": req_id,
                "result": {
                    "stopReason": "end_turn",
                    "usage": {
                        "inputTokens": 40,
                        "outputTokens": 80,
                        "totalTokens": 120
                    }
                }
            })
        elif prompt_text == "second turn":
            send({
                "jsonrpc": "2.0",
                "method": "session/update",
                "params": {
                    "sessionId": sid,
                    "update": {
                        "sessionUpdate": "agent_message_chunk",
                        "content": {"type": "text", "text": "Live reply "}
                    }
                }
            })
            send({
                "jsonrpc": "2.0",
                "method": "session/update",
                "params": {
                    "sessionId": sid,
                    "update": {
                        "sessionUpdate": "agent_message_chunk",
                        "content": {"type": "text", "text": "for turn 2."}
                    }
                }
            })
            send({
                "jsonrpc": "2.0",
                "id": req_id,
                "result": {"stopReason": "end_turn"}
            })
        else:
            send({
                "jsonrpc": "2.0",
                "id": req_id,
                "error": {"code": -32602, "message": "unexpected prompt"}
            })
    elif method == "session/load":
        sid = params["sessionId"]
        for role, text in sessions[sid]["history"]:
            kind = "user_message_chunk" if role == "user" else "agent_message_chunk"
            send({
                "jsonrpc": "2.0",
                "method": "session/update",
                "params": {
                    "sessionId": sid,
                    "update": {
                        "sessionUpdate": kind,
                        "content": {"type": "text", "text": text}
                    }
                }
            })
        send({
            "jsonrpc": "2.0",
            "method": "session/update",
            "params": {
                "sessionId": sid,
                "update": {
                    "sessionUpdate": "current_mode_update",
                    "currentModeId": sessions[sid]["mode"]
                }
            }
        })
        send({
            "jsonrpc": "2.0",
            "id": req_id,
            "result": {
                "sessionId": sid,
                "modes": {
                    "currentModeId": sessions[sid]["mode"],
                    "availableModes": [
                        {"id": "code", "name": "Code"},
                        {"id": "plan", "name": "Plan"}
                    ]
                }
            }
        })
    elif method == "session/resume":
        sid = params["sessionId"]
        send({
            "jsonrpc": "2.0",
            "id": req_id,
            "result": {
                "sessionId": sid,
                "modes": {
                    "currentModeId": sessions[sid]["mode"],
                    "availableModes": [
                        {"id": "code", "name": "Code"},
                        {"id": "plan", "name": "Plan"}
                    ]
                }
            }
        })
    elif method == "session/cancel":
        assert req_id is None
        cancelled.append(params["sessionId"])
    elif method == "session/close":
        sid = params["sessionId"]
        send({
            "jsonrpc": "2.0",
            "id": req_id,
            "result": {
                "_meta": {"closed": sid, "cancelledCount": len(cancelled)}
            }
        })
    else:
        send({
            "jsonrpc": "2.0",
            "id": req_id,
            "error": {"code": -32601, "message": f"unknown method {method}"}
        })
"#;

    let mut runtime = AcpSessionRuntime::connect(mock_python_command(script), fast_config())
        .expect("connect mock ACP runtime");

    // 1. Verify initialize handshake and parsed session capabilities.
    assert!(runtime.capabilities().is_target_antigravity());
    assert!(runtime.capabilities().supports(SessionCapability::New));
    assert!(runtime.capabilities().supports(SessionCapability::List));
    assert!(runtime.capabilities().supports(SessionCapability::Load));
    assert!(runtime.capabilities().supports(SessionCapability::Resume));
    assert!(runtime.capabilities().supports(SessionCapability::Close));
    assert!(runtime.capabilities().supports(SessionCapability::Fork));
    assert!(
        runtime
            .capabilities()
            .supports(SessionCapability::AdditionalDirectories)
    );

    // 2. session/new with explicit cwd and mcpServers: [].
    let workspace = WorkspaceFilter::exact("/tmp/ws-alpha").expect("valid workspace");
    let created = runtime
        .session_new(&SessionNewRequest::new(workspace.path()))
        .expect("session/new");
    assert_eq!(created.session_id, "ag-sess-roundtrip-1");
    assert_eq!(
        created
            .models
            .as_ref()
            .map(|m| m.current_model_id.as_str()),
        Some("gemini-2.5-pro")
    );
    assert_eq!(
        created.modes.as_ref().map(|m| m.current_mode_id.as_str()),
        Some("code")
    );
    assert_eq!(created.config_options.as_ref().map(Vec::len), Some(1));
    assert!(created.meta.is_some());

    // 3. session/list with local workspace filtering (excludes prefix-collision and unrelated).
    let listed = runtime
        .session_list_for_workspace(&workspace, None)
        .expect("session/list");
    assert_eq!(listed.workspace, "/tmp/ws-alpha");
    assert_eq!(listed.sessions.len(), 1);
    assert_eq!(listed.sessions[0].session_id, "ag-sess-roundtrip-1");
    assert_eq!(listed.excluded_count, 2);
    assert_eq!(listed.next_cursor.as_deref(), Some("cursor-page-2"));

    // 4. Turn 1 via session/prompt: streams chunks + mode + usage, ignores foreign session.
    let turn1 = runtime
        .prompt(&PromptRequest::text(&created.session_id, "first turn").expect("prompt 1"))
        .expect("turn 1");
    assert_eq!(turn1.live.origin, UpdateOrigin::LiveReply);
    assert_eq!(turn1.live.agent_text, "Hello from turn 1.");
    assert_eq!(turn1.live.current_mode_id.as_deref(), Some("plan"));
    assert_eq!(turn1.live.usage_updates.last().and_then(|u| u.used), Some(120));
    assert_eq!(turn1.ignored.session_mismatch, 1);
    assert!(turn1.replay.updates.is_empty());
    match turn1.outcome {
        Some(TurnOutcome::Completed(ref resp)) => {
            assert_eq!(resp.stop_reason, StopReason::EndTurn);
            assert_eq!(resp.usage.as_ref().and_then(|u| u.total_tokens), Some(120));
        }
        other => panic!("expected completed end_turn outcome, got {other:?}"),
    }

    // 5. session/load + turn 2 session/prompt: replay and live reply stay strictly separated.
    let load_req = SessionLoadRequest::new(&created.session_id, workspace.path());
    let prompt2_req = PromptRequest::text(&created.session_id, "second turn").expect("prompt 2");
    let loaded_turn = runtime
        .load_and_prompt(&load_req, &prompt2_req)
        .expect("load_and_prompt");
    assert_eq!(loaded_turn.loaded.session_id, created.session_id);
    assert_eq!(loaded_turn.loaded.user_text, "first turn");
    assert_eq!(loaded_turn.loaded.agent_text, "Hello from turn 1.");
    assert_eq!(
        loaded_turn.loaded.latest_replayed_mode_id.as_deref(),
        Some("plan")
    );
    assert!(loaded_turn.turn.replay_completed);
    assert_eq!(loaded_turn.turn.replay.origin, UpdateOrigin::Replay);
    assert_eq!(loaded_turn.turn.replay.agent_text, "Hello from turn 1.");
    assert_eq!(loaded_turn.turn.live.origin, UpdateOrigin::LiveReply);
    assert_eq!(loaded_turn.turn.live.agent_text, "Live reply for turn 2.");
    assert!(matches!(
        loaded_turn.turn.outcome,
        Some(TurnOutcome::Completed(ref resp)) if resp.stop_reason == StopReason::EndTurn
    ));

    // 6. session/resume (no replay), session/cancel notification, session/close, clean shutdown.
    let resumed = runtime
        .session_resume(&SessionResumeRequest::new(
            &created.session_id,
            workspace.path(),
        ))
        .expect("session/resume");
    assert_eq!(resumed.session_id.as_deref(), Some("ag-sess-roundtrip-1"));

    runtime
        .cancel(&CancelNotification::new(&created.session_id).expect("cancel"))
        .expect("send cancel");

    let closed = runtime
        .session_close(&SessionCloseRequest::new(&created.session_id))
        .expect("session/close");
    assert_eq!(
        closed
            .meta
            .as_ref()
            .and_then(|m| m.get("cancelledCount"))
            .and_then(|v| v.as_u64()),
        Some(1)
    );

    let status = runtime.shutdown().expect("clean shutdown");
    assert!(status.success(), "expected clean exit, got {status:?}");
}

#[test]
fn fails_closed_on_missing_capabilities_and_mismatched_load_prompt_session() {
    let script = r#"
import json, sys

def send(obj):
    sys.stdout.write(json.dumps(obj) + "\n")
    sys.stdout.flush()

for raw in sys.stdin:
    line = raw.strip()
    if not line:
        continue
    msg = json.loads(line)
    if msg.get("method") == "initialize":
        send({
            "jsonrpc": "2.0",
            "id": msg["id"],
            "result": {
                "protocolVersion": 1,
                "agentInfo": {
                    "name": "Antigravity ACP Server",
                    "version": "1.5.31"
                },
                "agentCapabilities": {
                    "sessionCapabilities": {
                        "list": {}
                    }
                }
            }
        })
    else:
        raise SystemExit(99)
"#;

    let mut runtime = AcpSessionRuntime::connect(mock_python_command(script), fast_config())
        .expect("connect");

    // Must reject unsupported capabilities locally without sending any RPC.
    let err = runtime
        .session_load(&SessionLoadRequest::new("sess-1", "/tmp/ws"))
        .expect_err("load must fail closed when unsupported");
    assert!(matches!(
        err,
        AcpRuntimeError::Session(AcpSessionError::UnsupportedCapability(
            SessionCapability::Load
        ))
    ));

    let err = runtime
        .session_resume(&SessionResumeRequest::new("sess-1", "/tmp/ws"))
        .expect_err("resume must fail closed when unsupported");
    assert!(matches!(
        err,
        AcpRuntimeError::Session(AcpSessionError::UnsupportedCapability(
            SessionCapability::Resume
        ))
    ));

    let err = runtime
        .load_and_prompt(
            &SessionLoadRequest::new("sess-a", "/tmp/ws"),
            &PromptRequest::text("sess-b", "hi").expect("prompt"),
        )
        .expect_err("mismatched session IDs must fail closed");
    assert!(matches!(
        err,
        AcpRuntimeError::Session(AcpSessionError::SessionIdMismatch { .. })
    ));

    let status = runtime.shutdown().expect("clean shutdown");
    assert!(status.success());
}

#[test]
fn fails_closed_on_cross_session_replay_and_dropped_notifications() {
    let script = r#"
import json, sys

def send(obj):
    sys.stdout.write(json.dumps(obj) + "\n")
    sys.stdout.flush()

for raw in sys.stdin:
    line = raw.strip()
    if not line:
        continue
    msg = json.loads(line)
    method = msg.get("method")
    req_id = msg.get("id")
    if method == "initialize":
        send({
            "jsonrpc": "2.0",
            "id": req_id,
            "result": {
                "protocolVersion": 1,
                "agentInfo": {
                    "name": "Antigravity ACP Server",
                    "version": "1.5.31"
                },
                "agentCapabilities": {
                    "sessionCapabilities": {
                        "load": {},
                        "close": {}
                    }
                }
            }
        })
    elif method == "session/load":
        send({
            "jsonrpc": "2.0",
            "method": "session/update",
            "params": {
                "sessionId": "sess-OTHER",
                "update": {
                    "sessionUpdate": "agent_message_chunk",
                    "content": {"type": "text", "text": "leaked"}
                }
            }
        })
        send({
            "jsonrpc": "2.0",
            "id": req_id,
            "result": {"sessionId": "sess-target"}
        })
    elif method == "session/prompt":
        for i in range(3):
            send({
                "jsonrpc": "2.0",
                "method": "session/update",
                "params": {
                    "sessionId": "sess-target",
                    "update": {
                        "sessionUpdate": "agent_message_chunk",
                        "content": {"type": "text", "text": f"chunk-{i}"}
                    }
                }
            })
        send({
            "jsonrpc": "2.0",
            "id": req_id,
            "result": {"stopReason": "end_turn"}
        })
"#;

    let mut cfg = fast_config();
    cfg.max_notifications = 1;
    let mut runtime =
        AcpSessionRuntime::connect(mock_python_command(script), cfg).expect("connect");

    let err = runtime
        .session_load(&SessionLoadRequest::new("sess-target", "/tmp/ws"))
        .expect_err("cross-session replay update must fail closed");
    assert!(matches!(
        err,
        AcpRuntimeError::Session(AcpSessionError::SessionIdMismatch { .. })
    ));

    let err = runtime
        .prompt(&PromptRequest::text("sess-target", "hello").expect("prompt"))
        .expect_err("dropped notifications must fail closed");
    assert!(matches!(
        err,
        AcpRuntimeError::DroppedNotifications {
            operation: "session/prompt",
            dropped: 2,
        }
    ));

    let status = runtime.shutdown().expect("clean shutdown");
    assert!(status.success());
}

#[test]
fn load_replay_never_leaks_into_live_reply_on_prompt_rpc_error_or_eof() {
    let script = r#"
import json, sys

def send(obj):
    sys.stdout.write(json.dumps(obj) + "\n")
    sys.stdout.flush()

for raw in sys.stdin:
    line = raw.strip()
    if not line:
        continue
    msg = json.loads(line)
    method = msg.get("method")
    req_id = msg.get("id")
    if method == "initialize":
        send({
            "jsonrpc": "2.0",
            "id": req_id,
            "result": {
                "protocolVersion": 1,
                "agentInfo": {
                    "name": "Antigravity ACP Server",
                    "version": "1.5.31"
                },
                "agentCapabilities": {
                    "sessionCapabilities": {
                        "load": {}
                    }
                }
            }
        })
    elif method == "session/load":
        send({
            "jsonrpc": "2.0",
            "method": "session/update",
            "params": {
                "sessionId": "sess-err",
                "update": {
                    "sessionUpdate": "agent_message_chunk",
                    "content": {"type": "text", "text": "historical answer"}
                }
            }
        })
        send({
            "jsonrpc": "2.0",
            "id": req_id,
            "result": {"sessionId": "sess-err"}
        })
    elif method == "session/prompt":
        prompt_text = msg["params"]["prompt"][0]["text"]
        if prompt_text == "fail-rpc":
            send({
                "jsonrpc": "2.0",
                "id": req_id,
                "error": {"code": -32001, "message": "model backend unavailable"}
            })
        elif prompt_text == "fail-eof":
            sys.exit(0)
"#;

    // Case 1: RPC error after replay.
    let mut runtime = AcpSessionRuntime::connect(mock_python_command(script), fast_config())
        .expect("connect");
    let res = runtime
        .load_and_prompt(
            &SessionLoadRequest::new("sess-err", "/tmp/ws"),
            &PromptRequest::text("sess-err", "fail-rpc").expect("prompt"),
        )
        .expect("load_and_prompt captures RPC error in TurnSummary");
    assert_eq!(res.turn.replay.agent_text, "historical answer");
    assert!(res.turn.live.updates.is_empty());
    assert!(res.turn.live.agent_text.is_empty());
    assert!(matches!(
        res.turn.outcome,
        Some(TurnOutcome::Failed(TerminalFailure::RpcError(ref e))) if e.code == -32001
    ));
    assert!(runtime.shutdown().expect("shutdown").success());

    // Case 2: Unexpected EOF mid-prompt after replay.
    let mut runtime = AcpSessionRuntime::connect(mock_python_command(script), fast_config())
        .expect("connect");
    let res = runtime
        .load_and_prompt(
            &SessionLoadRequest::new("sess-err", "/tmp/ws"),
            &PromptRequest::text("sess-err", "fail-eof").expect("prompt"),
        )
        .expect("load_and_prompt captures EOF in TurnSummary");
    assert_eq!(res.turn.replay.agent_text, "historical answer");
    assert!(res.turn.live.updates.is_empty());
    assert!(matches!(
        res.turn.outcome,
        Some(TurnOutcome::Failed(TerminalFailure::UnexpectedEof { .. }))
    ));
    assert!(runtime.shutdown().expect("shutdown").success());
}
