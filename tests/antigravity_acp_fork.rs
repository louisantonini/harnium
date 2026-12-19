//! Synthetic JSON-RPC 2.0 ACP v1 protocol fixture and local Python stdio mock roundtrip tests
//! for Antigravity CLI (`1.5.31`) `session/fork` handling (`capabilities::acp_fork`).
//!
//! Verification scope: synthetic ACP protocol fixtures and disposable local Python stdio mock
//! processes only. Never invokes `agy` or `antigravity`, never accesses host user config,
//! accounts, or real sessions, makes no external network calls, and makes no live TUI synchrony
//! claim.

#[path = "../src/harnesses/antigravity/interfaces"]
mod interfaces {
    #[allow(dead_code)]
    pub mod acp;
}

#[path = "../src/harnesses/antigravity/capabilities"]
mod capabilities {
    #[allow(dead_code)]
    pub mod acp_fork;
    #[allow(dead_code)]
    pub mod acp_session;
    #[allow(dead_code)]
    pub mod acp_turn;
}

#[allow(dead_code)]
#[path = "../src/harnesses/antigravity/acp_runtime.rs"]
mod acp_runtime;

use acp_runtime::AcpSessionRuntime;
use capabilities::acp_fork::{
    ACP_PROTOCOL_VERSION, AcpForkWrapper, ForkError, ForkIdentityExpectation, ForkLineageTracker,
    METHOD_SESSION_FORK, SessionForkRequest, SessionForkResponse, TARGET_ANTIGRAVITY_AGENT_NAME,
    TARGET_ANTIGRAVITY_REVISION, VERIFICATION_SCOPE, fork_session_with_client,
};
use capabilities::acp_session::{
    AcpRequest, JsonRpcId, ServerSessionCapabilities, SessionCapability, SessionCloseRequest,
    SessionLoadRequest, SessionNewRequest, WorkspaceFilter,
};
use capabilities::acp_turn::{PromptRequest, StopReason, TurnOutcome};
use interfaces::acp::{Config, Error as TransportError};
use serde_json::{Map, Value, json};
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

fn antigravity_1_5_31_initialize_fixture() -> Value {
    json!({
        "protocolVersion": 1,
        "agentInfo": {
            "name": "Antigravity ACP Server",
            "version": "1.5.31"
        },
        "agentCapabilities": {
            "loadSession": true,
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
                    "systemPrompt": { "append": true }
                }
            }
        }
    })
}

fn full_fork_result_fixture(child_session_id: &str) -> Value {
    json!({
        "sessionId": child_session_id,
        "models": {
            "currentModelId": "gemini-2.5-pro",
            "availableModels": [
                { "modelId": "gemini-2.5-pro", "name": "Gemini 2.5 Pro" },
                { "modelId": "gemini-2.5-flash", "name": "Gemini 2.5 Flash" }
            ]
        },
        "modes": {
            "currentModeId": "code",
            "availableModes": [
                { "id": "code", "name": "Code" },
                { "id": "plan", "name": "Plan" }
            ]
        },
        "configOptions": [
            {
                "id": "thought_level",
                "name": "Thought Level",
                "category": "thought_level",
                "type": "select",
                "currentValue": "medium",
                "options": ["low", "medium", "high"]
            }
        ],
        "_meta": {
            "antigravity": {
                "forked": true
            }
        }
    })
}

#[test]
fn verification_scope_and_constants_are_truthful() {
    assert_eq!(ACP_PROTOCOL_VERSION, 1);
    assert_eq!(TARGET_ANTIGRAVITY_AGENT_NAME, "Antigravity ACP Server");
    assert_eq!(TARGET_ANTIGRAVITY_REVISION, "1.5.31");
    assert_eq!(METHOD_SESSION_FORK, "session/fork");
    assert_eq!(SessionForkRequest::METHOD, "session/fork");
    assert_eq!(SessionForkRequest::CAPABILITY, SessionCapability::Fork);
    assert!(VERIFICATION_SCOPE.contains("synthetic"));
    assert!(VERIFICATION_SCOPE.contains("no live Antigravity CLI"));
    assert!(VERIFICATION_SCOPE.contains("no TUI synchrony"));
}

#[test]
fn fork_request_builds_valid_jsonrpc_and_rejects_invalid_inputs() {
    let mut meta = Map::new();
    meta.insert("reason".into(), json!("branch-experiment"));

    let req = SessionForkRequest::new("parent-sess-1", "/workspace/project")
        .with_additional_directories(vec!["/workspace/shared".into()])
        .with_meta(meta);

    let frame = req
        .to_jsonrpc_request(JsonRpcId::Integer(7))
        .expect("valid session/fork request");
    assert_eq!(frame["jsonrpc"], json!("2.0"));
    assert_eq!(frame["id"], json!(7));
    assert_eq!(frame["method"], json!("session/fork"));
    assert_eq!(frame["params"]["sessionId"], json!("parent-sess-1"));
    assert_eq!(frame["params"]["cwd"], json!("/workspace/project"));
    assert_eq!(frame["params"]["mcpServers"], json!([]));
    assert_eq!(
        frame["params"]["additionalDirectories"],
        json!(["/workspace/shared"])
    );
    assert_eq!(
        frame["params"]["_meta"],
        json!({ "reason": "branch-experiment" })
    );

    // String request IDs are also accepted.
    let str_frame = SessionForkRequest::new("parent-sess-1", "/workspace/project")
        .to_jsonrpc_request(JsonRpcId::String("fork-req-1".into()))
        .expect("string id fork request");
    assert_eq!(str_frame["id"], json!("fork-req-1"));
    assert!(str_frame["params"].get("additionalDirectories").is_none());

    // Invalid inputs fail closed.
    assert!(matches!(
        SessionForkRequest::new("   ", "/workspace/project").to_params(),
        Err(capabilities::acp_session::AcpSessionError::InvalidInput(_))
    ));
    assert!(matches!(
        SessionForkRequest::new("parent-1", "relative/path").to_params(),
        Err(capabilities::acp_session::AcpSessionError::InvalidInput(_))
    ));
    assert!(matches!(
        SessionForkRequest::new("parent-1", "/workspace/../etc").to_params(),
        Err(capabilities::acp_session::AcpSessionError::InvalidInput(_))
    ));
    assert!(matches!(
        SessionForkRequest::new("parent-1", "/workspace/bad\0path").to_params(),
        Err(capabilities::acp_session::AcpSessionError::InvalidInput(_))
    ));
    assert!(matches!(
        SessionForkRequest::new("parent-1", "/workspace/project")
            .with_mcp_servers(vec![json!("not-an-object")])
            .to_params(),
        Err(capabilities::acp_session::AcpSessionError::InvalidInput(_))
    ));
    assert!(matches!(
        SessionForkRequest::new("parent-1", "/workspace/project")
            .with_additional_directories(vec!["relative/extra".into()])
            .to_params(),
        Err(capabilities::acp_session::AcpSessionError::InvalidInput(_))
    ));
    assert!(matches!(
        SessionForkRequest::new("parent-1", "/workspace/project")
            .to_jsonrpc_request(JsonRpcId::String("  ".into())),
        Err(ForkError::InvalidInput(_))
    ));
}

#[test]
fn identity_expectation_and_capability_checks_fail_closed() {
    let caps =
        ServerSessionCapabilities::from_initialize_result(&antigravity_1_5_31_initialize_fixture())
            .expect("valid initialize fixture");
    let expectation = ForkIdentityExpectation::antigravity_1_5_31();
    assert!(expectation.validate(&caps).is_ok());

    let req = SessionForkRequest::new("parent-1", "/workspace/project")
        .with_additional_directories(vec!["/workspace/extra".into()]);
    assert!(req.check_capabilities(&caps).is_ok());

    // Wrong agent name.
    let mut wrong_name = caps.clone();
    wrong_name.agent_name = "Other ACP Server".into();
    assert!(matches!(
        expectation.validate(&wrong_name),
        Err(ForkError::IdentityMismatch {
            field: "agentInfo.name",
            ..
        })
    ));

    // Wrong agent version.
    let mut wrong_version = caps.clone();
    wrong_version.agent_version = "1.5.30".into();
    assert!(matches!(
        expectation.validate(&wrong_version),
        Err(ForkError::IdentityMismatch {
            field: "agentInfo.version",
            ..
        })
    ));

    // Wrong protocol version.
    let mut wrong_proto = caps.clone();
    wrong_proto.protocol_version = 2;
    assert!(matches!(
        expectation.validate(&wrong_proto),
        Err(ForkError::IdentityMismatch {
            field: "protocolVersion",
            ..
        })
    ));

    // Missing `fork` capability.
    let mut no_fork = caps.clone();
    no_fork.fork = false;
    assert!(matches!(
        expectation.validate(&no_fork),
        Err(ForkError::UnsupportedCapability(SessionCapability::Fork))
    ));
    assert!(matches!(
        req.check_capabilities(&no_fork),
        Err(ForkError::UnsupportedCapability(SessionCapability::Fork))
    ));

    // Missing `additionalDirectories` capability when requested.
    let mut no_add_dirs = caps;
    no_add_dirs.additional_directories = false;
    assert!(matches!(
        req.check_capabilities(&no_add_dirs),
        Err(ForkError::UnsupportedCapability(
            SessionCapability::AdditionalDirectories
        ))
    ));
    // Without additionalDirectories, the same capabilities succeed.
    let plain_req = SessionForkRequest::new("parent-1", "/workspace/project");
    assert!(plain_req.check_capabilities(&no_add_dirs).is_ok());
}

#[test]
fn fork_response_parsing_and_independent_child_identity_checks() {
    let envelope = json!({
        "jsonrpc": "2.0",
        "id": 9,
        "result": full_fork_result_fixture("child-sess-1")
    });
    let resp = SessionForkResponse::from_jsonrpc_response(&JsonRpcId::Integer(9), envelope)
        .expect("parse full fork response");
    assert_eq!(resp.session_id, "child-sess-1");
    assert_eq!(
        resp.models.as_ref().map(|m| m.current_model_id.as_str()),
        Some("gemini-2.5-pro")
    );
    assert_eq!(
        resp.modes.as_ref().map(|m| m.current_mode_id.as_str()),
        Some("code")
    );
    assert_eq!(resp.config_options.as_ref().map(Vec::len), Some(1));
    assert!(resp.meta.is_some());

    let identity = resp
        .verify_independent_child("parent-sess-1", "/workspace/project/", &["parent-sess-1"])
        .expect("distinct child id");
    assert_eq!(identity.parent_session_id, "parent-sess-1");
    assert_eq!(identity.child_session_id, "child-sess-1");
    assert_eq!(identity.cwd, "/workspace/project");
    assert!(identity.has_independent_child_id());
    assert!(identity.matches_workspace(&WorkspaceFilter::exact("/workspace/project").unwrap()));

    // Fail closed if server echoes parent sessionId.
    let echoed = SessionForkResponse::from_result_json(json!({ "sessionId": "parent-sess-1" }))
        .expect("syntactically valid fork result");
    assert!(matches!(
        echoed.verify_independent_child("parent-sess-1", "/workspace/project", &[]),
        Err(ForkError::ChildMatchesParentSessionId { ref session_id }) if session_id == "parent-sess-1"
    ));

    // Fail closed if child sessionId collides with an already-known session.
    assert!(matches!(
        resp.verify_independent_child("parent-sess-1", "/workspace/project", &["child-sess-1"]),
        Err(ForkError::ChildSessionIdCollision { ref child_session_id }) if child_session_id == "child-sess-1"
    ));

    // Reject response ID mismatch, RPC error, and malformed payloads.
    assert!(matches!(
        SessionForkResponse::from_jsonrpc_response(
            &JsonRpcId::Integer(9),
            json!({ "jsonrpc": "2.0", "id": 10, "result": { "sessionId": "child-2" } })
        ),
        Err(ForkError::ResponseIdMismatch { .. })
    ));
    assert!(matches!(
        SessionForkResponse::from_jsonrpc_response(
            &JsonRpcId::Integer(9),
            json!({
                "jsonrpc": "2.0",
                "id": 9,
                "error": { "code": -32602, "message": "unknown parent session" }
            })
        ),
        Err(ForkError::Rpc(ref rpc)) if rpc.code == -32602
    ));
    assert!(matches!(
        SessionForkResponse::from_result_json(json!({ "sessionId": "   " })),
        Err(ForkError::InvalidMessage(_))
    ));
    assert!(matches!(
        SessionForkResponse::from_result_json(json!({ "sessionId": "child-2", "_meta": "bad" })),
        Err(ForkError::InvalidMessage(_))
    ));
}

#[test]
fn lineage_tracker_enforces_uniqueness_and_workspace_consistency() {
    let mut tracker = ForkLineageTracker::new();
    tracker
        .register_session("parent-1", Some("/workspace/alpha"))
        .expect("register parent");

    let req = SessionForkRequest::new("parent-1", "/workspace/alpha/");
    let child1 = SessionForkResponse::from_result_json(json!({ "sessionId": "child-1" })).unwrap();
    let id1 = tracker
        .verify_and_record_fork(&req, &child1)
        .expect("first fork succeeds");
    assert_eq!(id1.child_session_id, "child-1");
    assert!(tracker.is_independent_pair("parent-1", "child-1"));
    assert_eq!(tracker.parent_of("child-1"), Some("parent-1"));

    // Duplicate child ID from a second fork is rejected as a collision.
    assert!(matches!(
        tracker.verify_and_record_fork(&req, &child1),
        Err(ForkError::ChildSessionIdCollision { ref child_session_id }) if child_session_id == "child-1"
    ));

    // Second distinct fork from the same parent succeeds.
    let child2 = SessionForkResponse::from_result_json(json!({ "sessionId": "child-2" })).unwrap();
    tracker
        .verify_and_record_fork(&req, &child2)
        .expect("second distinct fork succeeds");
    assert_eq!(tracker.children_of("parent-1"), vec!["child-1", "child-2"]);

    // Multi-level fork (grandchild from child-1) succeeds and preserves lineage.
    let grandchild_req = SessionForkRequest::new("child-1", "/workspace/alpha");
    let grandchild_resp =
        SessionForkResponse::from_result_json(json!({ "sessionId": "grandchild-1" })).unwrap();
    tracker
        .verify_and_record_fork(&grandchild_req, &grandchild_resp)
        .expect("grandchild fork succeeds");
    assert_eq!(tracker.parent_of("grandchild-1"), Some("child-1"));
    assert!(tracker.is_independent_pair("child-1", "grandchild-1"));
    assert!(!tracker.is_independent_pair("parent-1", "grandchild-1"));

    // Forking a registered parent under a different workspace fails closed.
    let wrong_ws_req = SessionForkRequest::new("parent-1", "/workspace/beta");
    let child3 = SessionForkResponse::from_result_json(json!({ "sessionId": "child-3" })).unwrap();
    assert!(matches!(
        tracker.verify_and_record_fork(&wrong_ws_req, &child3),
        Err(ForkError::WorkspaceMismatch { .. })
    ));
}

#[test]
fn mock_roundtrip_fork_preserves_independent_parent_and_child_sessions() {
    let script = r#"
import json, sys

def send(obj):
    sys.stdout.write(json.dumps(obj) + "\n")
    sys.stdout.flush()

sessions = {
    "unrelated-ws-sess": {
        "cwd": "/workspace/unrelated",
        "history": ["unrelated-turn"],
        "closed": False,
    }
}
fork_counter = 0

for raw in sys.stdin:
    line = raw.strip()
    if not line:
        continue
    msg = json.loads(line)
    assert msg.get("jsonrpc") == "2.0"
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
                    }
                }
            }
        })
    elif method == "session/new":
        sid = "ag-parent-1"
        sessions[sid] = {
            "cwd": params["cwd"],
            "history": [],
            "closed": False,
        }
        send({
            "jsonrpc": "2.0",
            "id": req_id,
            "result": {
                "sessionId": sid,
                "models": {
                    "currentModelId": "gemini-2.5-pro",
                    "availableModels": [{"modelId": "gemini-2.5-pro", "name": "Gemini 2.5 Pro"}]
                },
                "modes": {
                    "currentModeId": "code",
                    "availableModes": [{"id": "code", "name": "Code"}]
                },
                "configOptions": [],
                "_meta": {"source": "mock"}
            }
        })
    elif method == "session/list":
        # Intentionally include unrelated workspace sessions to verify local filtering.
        entries = []
        for sid, info in sessions.items():
            if not info["closed"]:
                entries.append({
                    "sessionId": sid,
                    "cwd": info["cwd"],
                    "title": f"Session {sid}",
                })
        send({
            "jsonrpc": "2.0",
            "id": req_id,
            "result": {
                "sessions": entries
            }
        })
    elif method == "session/fork":
        parent_id = params["sessionId"]
        parent = sessions.get(parent_id)
        if parent is None or parent["closed"]:
            send({
                "jsonrpc": "2.0",
                "id": req_id,
                "error": {"code": -32602, "message": f"unknown or closed session {parent_id}"}
            })
            continue
        fork_counter += 1
        child_id = f"{parent_id}-fork-{fork_counter}"
        sessions[child_id] = {
            "cwd": params["cwd"],
            "history": list(parent["history"]),
            "closed": False,
        }
        send({
            "jsonrpc": "2.0",
            "id": req_id,
            "result": {
                "sessionId": child_id,
                "models": {
                    "currentModelId": "gemini-2.5-pro",
                    "availableModels": [{"modelId": "gemini-2.5-pro", "name": "Gemini 2.5 Pro"}]
                },
                "modes": {
                    "currentModeId": "code",
                    "availableModes": [{"id": "code", "name": "Code"}]
                },
                "configOptions": [
                    {
                        "id": "thought_level",
                        "name": "Thought Level",
                        "category": "thought_level",
                        "type": "select",
                        "currentValue": "medium",
                        "options": ["low", "medium", "high"]
                    }
                ],
                "_meta": {"parent": parent_id}
            }
        })
    elif method == "session/prompt":
        sid = params["sessionId"]
        text = params["prompt"][0]["text"]
        reply = f"[{sid}] {text}"
        sessions[sid]["history"].append(reply)
        send({
            "jsonrpc": "2.0",
            "method": "session/update",
            "params": {
                "sessionId": sid,
                "update": {
                    "sessionUpdate": "agent_message_chunk",
                    "content": {"type": "text", "text": reply}
                }
            }
        })
        send({
            "jsonrpc": "2.0",
            "id": req_id,
            "result": {"stopReason": "end_turn"}
        })
    elif method == "session/load":
        sid = params["sessionId"]
        info = sessions.get(sid)
        if info is None or info["closed"]:
            send({
                "jsonrpc": "2.0",
                "id": req_id,
                "error": {"code": -32602, "message": f"session {sid} unavailable"}
            })
            continue
        for chunk in info["history"]:
            send({
                "jsonrpc": "2.0",
                "method": "session/update",
                "params": {
                    "sessionId": sid,
                    "update": {
                        "sessionUpdate": "agent_message_chunk",
                        "content": {"type": "text", "text": chunk + "\n"}
                    }
                }
            })
        send({
            "jsonrpc": "2.0",
            "id": req_id,
            "result": {"sessionId": sid}
        })
    elif method == "session/close":
        sid = params["sessionId"]
        sessions[sid]["closed"] = True
        send({
            "jsonrpc": "2.0",
            "id": req_id,
            "result": {}
        })
"#;

    let workspace = WorkspaceFilter::exact("/workspace/target").unwrap();
    let mut runtime = AcpSessionRuntime::connect(mock_python_command(script), fast_config())
        .expect("connect mock ACP server");

    // 1. Create parent session and run an initial prompt.
    let parent = runtime
        .session_new(&SessionNewRequest::new(workspace.path()))
        .expect("session/new");
    assert_eq!(parent.session_id, "ag-parent-1");

    let parent_turn_1 = runtime
        .prompt(&PromptRequest::text(&parent.session_id, "seed").expect("prompt"))
        .expect("parent prompt 1");
    assert!(matches!(
        parent_turn_1.outcome,
        Some(TurnOutcome::Completed(ref resp)) if resp.stop_reason == StopReason::EndTurn
    ));
    assert_eq!(parent_turn_1.live.agent_text, "[ag-parent-1] seed");

    // 2. Fork using the stateless wrapper helper over `runtime.client_mut()`.
    let caps = runtime.capabilities().clone();
    let fork_req = SessionForkRequest::new(&parent.session_id, workspace.path());
    let forked = fork_session_with_client(
        runtime.client_mut(),
        &caps,
        &ForkIdentityExpectation::antigravity_1_5_31(),
        &fork_req,
        &[parent.session_id.as_str()],
    )
    .expect("fork_session_with_client");

    assert_eq!(forked.parent_session_id(), "ag-parent-1");
    assert_eq!(forked.child_session_id(), "ag-parent-1-fork-1");
    assert!(forked.has_independent_child_id());
    assert_ne!(forked.child_session_id(), forked.parent_session_id());
    assert_eq!(forked.agent_name, TARGET_ANTIGRAVITY_AGENT_NAME);
    assert_eq!(forked.agent_version, TARGET_ANTIGRAVITY_REVISION);
    assert_eq!(forked.protocol_version, ACP_PROTOCOL_VERSION);

    // 3. Verify workspace-filtered `session/list` contains both parent and child (and excludes unrelated).
    let listed = runtime
        .session_list_for_workspace(&workspace, None)
        .expect("filtered session/list");
    assert_eq!(listed.excluded_count, 1);
    let listed_ids: Vec<&str> = listed
        .sessions
        .iter()
        .map(|s| s.session_id.as_str())
        .collect();
    assert!(listed_ids.contains(&"ag-parent-1"));
    assert!(listed_ids.contains(&"ag-parent-1-fork-1"));

    // 4. Mutate child and parent independently; confirm neither contaminates the other.
    let child_turn = runtime
        .prompt(&PromptRequest::text(forked.child_session_id(), "child-only").expect("prompt"))
        .expect("child prompt");
    assert_eq!(
        child_turn.live.agent_text,
        "[ag-parent-1-fork-1] child-only"
    );

    let parent_turn_2 = runtime
        .prompt(&PromptRequest::text(&parent.session_id, "parent-only").expect("prompt"))
        .expect("parent prompt 2");
    assert_eq!(parent_turn_2.live.agent_text, "[ag-parent-1] parent-only");

    let loaded_parent = runtime
        .session_load(&SessionLoadRequest::new(&parent.session_id, workspace.path()))
        .expect("load parent");
    assert!(loaded_parent.agent_text.contains("[ag-parent-1] seed"));
    assert!(loaded_parent.agent_text.contains("[ag-parent-1] parent-only"));
    assert!(!loaded_parent.agent_text.contains("child-only"));

    let loaded_child = runtime
        .session_load(&SessionLoadRequest::new(
            forked.child_session_id(),
            workspace.path(),
        ))
        .expect("load child");
    assert!(loaded_child.agent_text.contains("[ag-parent-1] seed"));
    assert!(
        loaded_child
            .agent_text
            .contains("[ag-parent-1-fork-1] child-only")
    );
    assert!(!loaded_child.agent_text.contains("parent-only"));

    // 5. Closing the child does not close the parent.
    runtime
        .session_close(&SessionCloseRequest::new(forked.child_session_id()))
        .expect("close child");
    let parent_still_alive = runtime
        .session_load(&SessionLoadRequest::new(&parent.session_id, workspace.path()))
        .expect("parent still loadable after child close");
    assert_eq!(parent_still_alive.session_id, parent.session_id);

    let status = runtime.shutdown().expect("clean shutdown");
    assert!(status.success());
}

#[test]
fn wrapper_fork_verified_in_workspace_filters_unrelated_sessions_and_tracks_lineage() {
    let script = r#"
import json, sys

def send(obj):
    sys.stdout.write(json.dumps(obj) + "\n")
    sys.stdout.flush()

fork_calls = []

for raw in sys.stdin:
    line = raw.strip()
    if not line:
        continue
    msg = json.loads(line)
    method = msg.get("method")
    req_id = msg.get("id")
    params = msg.get("params") or {}

    if method == "initialize":
        send({
            "jsonrpc": "2.0",
            "id": req_id,
            "result": {
                "protocolVersion": 1,
                "agentInfo": {"name": "Antigravity ACP Server", "version": "1.5.31"},
                "agentCapabilities": {
                    "sessionCapabilities": {
                        "list": {},
                        "fork": {},
                        "additionalDirectories": {}
                    }
                }
            }
        })
    elif method == "session/list":
        send({
            "jsonrpc": "2.0",
            "id": req_id,
            "result": {
                "sessions": [
                    {"sessionId": "parent-in-target", "cwd": "/workspace/target"},
                    {"sessionId": "parent-in-other", "cwd": "/workspace/other"}
                ]
            }
        })
    elif method == "session/fork":
        fork_calls.append(params["sessionId"])
        send({
            "jsonrpc": "2.0",
            "id": req_id,
            "result": {
                "sessionId": f"{params['sessionId']}-child-{len(fork_calls)}"
            }
        })
"#;

    let target_ws = WorkspaceFilter::exact("/workspace/target").unwrap();
    let mut wrapper =
        AcpForkWrapper::connect(mock_python_command(script), fast_config()).expect("connect");

    // Trying to fork a session that only exists in `/workspace/other` fails closed before
    // `session/fork` is ever sent.
    let cross_ws_req = SessionForkRequest::new("parent-in-other", "/workspace/target");
    assert!(matches!(
        wrapper.fork_verified_in_workspace(&cross_ws_req, &target_ws),
        Err(ForkError::ParentNotFoundInWorkspace {
            ref parent_session_id,
            ref workspace,
        }) if parent_session_id == "parent-in-other" && workspace == "/workspace/target"
    ));

    // Request cwd mismatch against the explicit WorkspaceFilter also fails closed.
    let bad_cwd_req = SessionForkRequest::new("parent-in-target", "/workspace/other");
    assert!(matches!(
        wrapper.fork_verified_in_workspace(&bad_cwd_req, &target_ws),
        Err(ForkError::WorkspaceMismatch { .. })
    ));

    // Forking the parent verified to belong to `/workspace/target` succeeds.
    let valid_req = SessionForkRequest::new("parent-in-target", "/workspace/target");
    let forked = wrapper
        .fork_verified_in_workspace(&valid_req, &target_ws)
        .expect("verified fork succeeds");
    assert_eq!(forked.child_session_id(), "parent-in-target-child-1");
    assert!(
        wrapper
            .lineage()
            .is_independent_pair("parent-in-target", "parent-in-target-child-1")
    );

    let status = wrapper.shutdown().expect("clean shutdown");
    assert!(status.success());
}

#[test]
fn wrapper_rejects_identity_mismatch_and_missing_capabilities() {
    // 1. Wrong agentInfo.version during connect.
    let wrong_version_script = r#"
import json, sys
for raw in sys.stdin:
    msg = json.loads(raw)
    if msg.get("method") == "initialize":
        sys.stdout.write(json.dumps({
            "jsonrpc": "2.0",
            "id": msg["id"],
            "result": {
                "protocolVersion": 1,
                "agentInfo": {"name": "Antigravity ACP Server", "version": "1.5.99"},
                "agentCapabilities": {"sessionCapabilities": {"fork": {}}}
            }
        }) + "\n")
        sys.stdout.flush()
"#;
    assert!(matches!(
        AcpForkWrapper::connect(mock_python_command(wrong_version_script), fast_config()),
        Err(ForkError::IdentityMismatch {
            field: "agentInfo.version",
            ..
        })
    ));

    // 2. Server does not advertise `sessionCapabilities.fork`.
    let no_fork_cap_script = r#"
import json, sys
for raw in sys.stdin:
    msg = json.loads(raw)
    method = msg.get("method")
    if method == "initialize":
        sys.stdout.write(json.dumps({
            "jsonrpc": "2.0",
            "id": msg["id"],
            "result": {
                "protocolVersion": 1,
                "agentInfo": {"name": "Antigravity ACP Server", "version": "1.5.31"},
                "agentCapabilities": {"sessionCapabilities": {"list": {}}}
            }
        }) + "\n")
        sys.stdout.flush()
    elif method == "session/fork":
        raise SystemExit("session/fork must not be sent when fork capability is absent")
"#;
    let mut wrapper =
        AcpForkWrapper::connect(mock_python_command(no_fork_cap_script), fast_config())
            .expect("connect succeeds even without fork cap");
    let req = SessionForkRequest::new("parent-1", "/workspace/target");
    assert!(matches!(
        wrapper.fork(&req),
        Err(ForkError::UnsupportedCapability(SessionCapability::Fork))
    ));
    let status = wrapper.shutdown().expect("clean shutdown");
    assert!(status.success());
}

#[test]
fn wrapper_rejects_echoed_parent_id_collision_rpc_error_malformed_and_eof() {
    // 1. Echoed parent ID, then collision, then RPC error, then malformed result, then EOF.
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
    params = msg.get("params") or {}

    if method == "initialize":
        send({
            "jsonrpc": "2.0",
            "id": req_id,
            "result": {
                "protocolVersion": 1,
                "agentInfo": {"name": "Antigravity ACP Server", "version": "1.5.31"},
                "agentCapabilities": {"sessionCapabilities": {"fork": {}}}
            }
        })
    elif method == "session/fork":
        sid = params["sessionId"]
        if sid == "echo-parent":
            send({"jsonrpc": "2.0", "id": req_id, "result": {"sessionId": "echo-parent"}})
        elif sid == "collide-parent":
            send({"jsonrpc": "2.0", "id": req_id, "result": {"sessionId": "already-known-id"}})
        elif sid == "rpc-error-parent":
            send({
                "jsonrpc": "2.0",
                "id": req_id,
                "error": {"code": -32602, "message": "session not found"}
            })
        elif sid == "malformed-parent":
            send({"jsonrpc": "2.0", "id": req_id, "result": {"models": None}})
        elif sid == "eof-parent":
            sys.exit(0)
"#;

    let mut wrapper =
        AcpForkWrapper::connect(mock_python_command(script), fast_config()).expect("connect");
    wrapper
        .register_session("already-known-id", Some("/workspace/target"))
        .expect("register known id");

    assert!(matches!(
        wrapper.fork(&SessionForkRequest::new("echo-parent", "/workspace/target")),
        Err(ForkError::ChildMatchesParentSessionId { ref session_id }) if session_id == "echo-parent"
    ));

    assert!(matches!(
        wrapper.fork(&SessionForkRequest::new(
            "collide-parent",
            "/workspace/target"
        )),
        Err(ForkError::ChildSessionIdCollision { ref child_session_id }) if child_session_id == "already-known-id"
    ));

    assert!(matches!(
        wrapper.fork(&SessionForkRequest::new(
            "rpc-error-parent",
            "/workspace/target"
        )),
        Err(ForkError::Rpc(ref rpc)) if rpc.code == -32602 && rpc.message == "session not found"
    ));

    assert!(matches!(
        wrapper.fork(&SessionForkRequest::new(
            "malformed-parent",
            "/workspace/target"
        )),
        Err(ForkError::InvalidMessage(_))
    ));

    assert!(matches!(
        wrapper.fork(&SessionForkRequest::new("eof-parent", "/workspace/target")),
        Err(ForkError::Transport(TransportError::UnexpectedEof { ref method })) if method == "session/fork"
    ));
}

#[test]
fn wrapper_fails_closed_when_notifications_dropped_during_fork() {
    let script = r#"
import json, sys

def send(obj):
    sys.stdout.write(json.dumps(obj) + "\n")
    sys.stdout.flush()

for raw in sys.stdin:
    msg = json.loads(raw)
    method = msg.get("method")
    req_id = msg.get("id")
    if method == "initialize":
        send({
            "jsonrpc": "2.0",
            "id": req_id,
            "result": {
                "protocolVersion": 1,
                "agentInfo": {"name": "Antigravity ACP Server", "version": "1.5.31"},
                "agentCapabilities": {"sessionCapabilities": {"fork": {}, "list": {}}}
            }
        })
    elif method in ("session/list", "session/fork"):
        for i in range(4):
            send({
                "jsonrpc": "2.0",
                "method": "session/update",
                "params": {"sessionId": "parent-1", "update": {"sessionUpdate": "plan", "i": i}}
            })
        send({
            "jsonrpc": "2.0",
            "id": req_id,
            "result": {"sessionId": "child-after-flood"}
        })
"#;

    let mut cfg = fast_config();
    cfg.max_notifications = 2;
    let mut wrapper = AcpForkWrapper::connect(mock_python_command(script), cfg).expect("connect");

    let request = SessionForkRequest::new("parent-1", "/workspace/target");
    let workspace = WorkspaceFilter::exact("/workspace/target").unwrap();
    assert!(matches!(
        wrapper.fork_verified_in_workspace(&request, &workspace),
        Err(ForkError::DroppedNotifications {
            operation: "session/list",
            dropped: 2,
        })
    ));

    let err = wrapper
        .fork(&SessionForkRequest::new("parent-1", "/workspace/target"))
        .expect_err("dropped notifications must fail closed");
    assert!(matches!(
        err,
        ForkError::DroppedNotifications {
            operation: "session/fork",
            dropped: 2
        }
    ));

    let status = wrapper.shutdown().expect("clean shutdown");
    assert!(status.success());
}
