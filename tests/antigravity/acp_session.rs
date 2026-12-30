//! Synthetic JSON-RPC 2.0 ACP v1 protocol fixture tests for Antigravity CLI (`1.5.31`)
//! session operations (`session/new`, `session/list`, `session/load`, `session/resume`,
//! `session/close`), exact workspace filtering, and `session/load` replay handling.
//!
//! Verification scope: pure protocol construction, validation, workspace filtering, and replay
//! accumulation against synthetic fixtures only. No live `agy` / `antigravity` process,
//! transport, host config, or TUI synchrony is exercised here.

use super::support::bindings::acp_session;
use super::support::interfaces::acp::{ACP_PROTOCOL_VERSION, ANTIGRAVITY_REQUIREMENT};
use acp_session::{
    AcpRequest, AcpResponse, AcpSessionError, ContentBlock, JsonRpcError, JsonRpcId,
    METHOD_SESSION_CLOSE, METHOD_SESSION_LIST, METHOD_SESSION_LOAD, METHOD_SESSION_NEW,
    METHOD_SESSION_RESUME, METHOD_SESSION_UPDATE, ServerSessionCapabilities, SessionCapability,
    SessionCloseRequest, SessionCloseResponse, SessionListRequest, SessionListResponse,
    SessionLoadRequest, SessionLoadResponse, SessionNewRequest, SessionNewResponse,
    SessionReplayAccumulator, SessionResumeRequest, SessionResumeResponse, SessionUpdate,
    SessionUpdateKind, TARGET_ANTIGRAVITY_AGENT_NAME, WorkspaceFilter, build_jsonrpc_request,
    parse_jsonrpc_response,
};
use serde_json::{Map, Value, json};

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
                    "systemPrompt": {
                        "append": true
                    }
                }
            }
        }
    })
}

#[test]
fn initialize_capabilities_match_antigravity_1_5_31_probe_fixture() {
    let caps =
        ServerSessionCapabilities::from_initialize_result(&antigravity_1_5_31_initialize_fixture())
            .expect("parse Antigravity 1.5.31 initialize fixture");

    assert_eq!(caps.protocol_version, ACP_PROTOCOL_VERSION);
    assert_eq!(caps.agent_name, TARGET_ANTIGRAVITY_AGENT_NAME);
    assert!(crate::compatibility::allows(
        ANTIGRAVITY_REQUIREMENT,
        &caps.agent_version
    ));
    assert!(caps.is_target_antigravity());

    assert_eq!(SessionNewRequest::CAPABILITY, SessionCapability::New);
    assert_eq!(SessionListRequest::CAPABILITY, SessionCapability::List);
    assert_eq!(SessionLoadRequest::CAPABILITY, SessionCapability::Load);
    assert_eq!(SessionResumeRequest::CAPABILITY, SessionCapability::Resume);
    assert_eq!(SessionCloseRequest::CAPABILITY, SessionCapability::Close);

    for cap in [
        SessionCapability::New,
        SessionCapability::List,
        SessionCapability::Load,
        SessionCapability::Resume,
        SessionCapability::Close,
        SessionCapability::Fork,
        SessionCapability::AdditionalDirectories,
    ] {
        assert!(caps.supports(cap), "expected support for {cap:?}");
        assert!(caps.require(cap).is_ok());
    }
}

#[test]
fn initialize_capabilities_fail_closed_on_missing_or_invalid_fields() {
    let minimal = json!({
        "protocolVersion": 1,
        "agentInfo": {
            "name": "Antigravity ACP Server",
            "version": "1.5.31"
        },
        "agentCapabilities": {
            "sessionCapabilities": {
                "list": {},
                "resume": null
            }
        }
    });
    let caps = ServerSessionCapabilities::from_initialize_result(&minimal)
        .expect("minimal capability fixture");
    assert!(caps.supports(SessionCapability::New));
    assert!(caps.supports(SessionCapability::List));
    assert!(!caps.supports(SessionCapability::Resume));
    assert!(!caps.supports(SessionCapability::Load));
    assert_eq!(
        caps.require(SessionCapability::Resume),
        Err(AcpSessionError::UnsupportedCapability(
            SessionCapability::Resume
        ))
    );

    let wrong_version = json!({
        "protocolVersion": 2,
        "agentInfo": { "name": "Antigravity ACP Server", "version": "1.5.31" }
    });
    assert!(matches!(
        ServerSessionCapabilities::from_initialize_result(&wrong_version),
        Err(AcpSessionError::InvalidMessage(_))
    ));

    let wrong_cap_shape = json!({
        "protocolVersion": 1,
        "agentInfo": { "name": "Antigravity ACP Server", "version": "1.5.31" },
        "agentCapabilities": {
            "sessionCapabilities": {
                "close": true
            }
        }
    });
    assert!(matches!(
        ServerSessionCapabilities::from_initialize_result(&wrong_cap_shape),
        Err(AcpSessionError::InvalidMessage(_))
    ));
}

#[test]
fn session_new_builds_jsonrpc_request_and_validates_probe_shaped_response() {
    let mut meta = Map::new();
    meta.insert("traceId".into(), json!("fixture-new-1"));

    let req = SessionNewRequest::new("/workspaces/alpha")
        .with_additional_directories(vec!["/workspaces/shared-lib".into()])
        .with_meta(meta);

    let id = JsonRpcId::Integer(2);
    let envelope = build_jsonrpc_request(id.clone(), &req).expect("build session/new envelope");
    assert_eq!(
        envelope,
        json!({
            "jsonrpc": "2.0",
            "id": 2,
            "method": METHOD_SESSION_NEW,
            "params": {
                "cwd": "/workspaces/alpha",
                "mcpServers": [],
                "additionalDirectories": ["/workspaces/shared-lib"],
                "_meta": { "traceId": "fixture-new-1" }
            }
        })
    );

    let response_fixture = json!({
        "jsonrpc": "2.0",
        "id": 2,
        "result": {
            "sessionId": "sess-alpha-001",
            "models": {
                "currentModelId": "gemini-2.5-pro",
                "availableModels": [
                    {
                        "modelId": "gemini-2.5-pro",
                        "name": "Gemini 2.5 Pro",
                        "description": "Default reasoning model"
                    }
                ]
            },
            "modes": {
                "currentModeId": "agent",
                "availableModes": [
                    {
                        "id": "agent",
                        "name": "Agent",
                        "description": "Autonomous coding mode"
                    },
                    {
                        "id": "plan",
                        "name": "Plan"
                    }
                ]
            },
            "configOptions": [
                {
                    "id": "reasoning_effort",
                    "name": "Reasoning Effort",
                    "category": "thought_level",
                    "type": "select",
                    "currentValue": "medium",
                    "options": ["low", "medium", "high"]
                }
            ],
            "_meta": {
                "antigravity": { "revision": "1.5.31" }
            }
        }
    });

    let parsed: SessionNewResponse =
        parse_jsonrpc_response(&id, response_fixture).expect("parse session/new response");
    assert_eq!(parsed.session_id, "sess-alpha-001");
    assert_eq!(
        parsed.models.as_ref().expect("models").current_model_id,
        "gemini-2.5-pro"
    );
    assert_eq!(
        parsed.modes.as_ref().expect("modes").current_mode_id,
        "agent"
    );
    assert_eq!(
        parsed.modes.as_ref().expect("modes").available_modes.len(),
        2
    );
    assert_eq!(
        parsed.config_options.as_ref().expect("configOptions").len(),
        1
    );
    assert_eq!(
        parsed.meta.as_ref().expect("_meta")["antigravity"]["revision"],
        json!("1.5.31")
    );
}

#[test]
fn session_new_rejects_invalid_inputs_and_malformed_responses() {
    for bad_cwd in [
        "",
        "relative/path",
        "/workspaces/../etc",
        "/workspaces/a\0b",
    ] {
        let req = SessionNewRequest::new(bad_cwd);
        assert!(
            matches!(req.to_params(), Err(AcpSessionError::InvalidInput(_))),
            "expected InvalidInput for cwd={bad_cwd:?}"
        );
    }

    let bad_mcp = SessionNewRequest::new("/workspaces/alpha").with_mcp_servers(vec![json!("raw")]);
    assert!(matches!(
        bad_mcp.to_params(),
        Err(AcpSessionError::InvalidInput(_))
    ));

    let bad_additional = SessionNewRequest::new("/workspaces/alpha")
        .with_additional_directories(vec!["relative/extra".into()]);
    assert!(matches!(
        bad_additional.to_params(),
        Err(AcpSessionError::InvalidInput(_))
    ));

    // Missing sessionId
    assert!(matches!(
        SessionNewResponse::from_json(json!({})),
        Err(AcpSessionError::InvalidMessage(_))
    ));
    // Empty sessionId
    assert!(matches!(
        SessionNewResponse::from_json(json!({ "sessionId": "   " })),
        Err(AcpSessionError::InvalidMessage(_))
    ));
    // Malformed modes
    assert!(matches!(
        SessionNewResponse::from_json(json!({
            "sessionId": "sess-1",
            "modes": { "currentModeId": "agent" }
        })),
        Err(AcpSessionError::InvalidMessage(_))
    ));
    // Non-object _meta
    assert!(matches!(
        SessionNewResponse::from_json(json!({
            "sessionId": "sess-1",
            "_meta": ["not", "an", "object"]
        })),
        Err(AcpSessionError::InvalidMessage(_))
    ));
}

#[test]
fn jsonrpc_envelope_validation_handles_id_mismatch_rpc_error_and_protocol_violations() {
    let expected = JsonRpcId::Integer(10);

    // Mismatched id
    let mismatched = json!({
        "jsonrpc": "2.0",
        "id": 11,
        "result": { "sessionId": "sess-1" }
    });
    assert_eq!(
        parse_jsonrpc_response::<SessionNewResponse>(&expected, mismatched),
        Err(AcpSessionError::ResponseIdMismatch {
            expected: JsonRpcId::Integer(10),
            actual: Some(JsonRpcId::Integer(11)),
        })
    );

    // RPC error
    let rpc_err = json!({
        "jsonrpc": "2.0",
        "id": 10,
        "error": {
            "code": -32602,
            "message": "Invalid params",
            "data": { "field": "cwd" }
        }
    });
    assert_eq!(
        parse_jsonrpc_response::<SessionNewResponse>(&expected, rpc_err),
        Err(AcpSessionError::Rpc(JsonRpcError {
            code: -32602,
            message: "Invalid params".into(),
            data: Some(json!({ "field": "cwd" })),
        }))
    );

    // Both result and error
    let both = json!({
        "jsonrpc": "2.0",
        "id": 10,
        "result": { "sessionId": "sess-1" },
        "error": { "code": -32000, "message": "conflict" }
    });
    assert!(matches!(
        parse_jsonrpc_response::<SessionNewResponse>(&expected, both),
        Err(AcpSessionError::InvalidMessage(_))
    ));

    // Wrong jsonrpc version
    let wrong_ver = json!({
        "jsonrpc": "1.0",
        "id": 10,
        "result": { "sessionId": "sess-1" }
    });
    assert!(matches!(
        parse_jsonrpc_response::<SessionNewResponse>(&expected, wrong_ver),
        Err(AcpSessionError::InvalidMessage(_))
    ));
}

#[test]
fn session_list_enforces_exact_local_workspace_filtering() {
    let all_req =
        SessionListRequest::all().with_meta(Map::from_iter([("source".into(), json!("fixture"))]));
    assert_eq!(
        all_req.to_params().expect("serialize unfiltered list"),
        json!({ "_meta": { "source": "fixture" } })
    );

    let req = SessionListRequest::for_workspace("/workspaces/alpha").with_cursor("page-1");
    let id = JsonRpcId::String("list-1".into());
    let envelope = build_jsonrpc_request(id.clone(), &req).expect("build session/list");
    assert_eq!(
        envelope,
        json!({
            "jsonrpc": "2.0",
            "id": "list-1",
            "method": METHOD_SESSION_LIST,
            "params": {
                "cwd": "/workspaces/alpha",
                "cursor": "page-1"
            }
        })
    );

    // Synthetic server response simulating Antigravity returning unrelated workspaces alongside
    // exact workspace matches, path normalization variants, prefix collisions, subdirs, and
    // malformed relative cwds.
    let response_fixture = json!({
        "jsonrpc": "2.0",
        "id": "list-1",
        "result": {
            "sessions": [
                {
                    "sessionId": "sess-match-1",
                    "cwd": "/workspaces/alpha",
                    "title": "Exact match",
                    "updatedAt": "2026-12-19T18:00:00Z"
                },
                {
                    "sessionId": "sess-prefix-collision",
                    "cwd": "/workspaces/alpha-2",
                    "title": "Prefix collision must be excluded"
                },
                {
                    "sessionId": "sess-subdir",
                    "cwd": "/workspaces/alpha/subdir",
                    "title": "Subdirectory must be excluded"
                },
                {
                    "sessionId": "sess-parent",
                    "cwd": "/workspaces",
                    "title": "Parent directory must be excluded"
                },
                {
                    "sessionId": "sess-case-mismatch",
                    "cwd": "/WORKSPACES/alpha",
                    "title": "Case mismatch must be excluded"
                },
                {
                    "sessionId": "sess-match-2",
                    "cwd": "/workspaces/alpha/",
                    "title": "Trailing slash normalizes to exact match"
                },
                {
                    "sessionId": "sess-match-3",
                    "cwd": "/workspaces/./alpha/.",
                    "title": "CurDir segment normalizes to exact match"
                },
                {
                    "sessionId": "sess-unrelated",
                    "cwd": "/workspaces/beta",
                    "title": "Unrelated workspace"
                },
                {
                    "sessionId": "sess-relative",
                    "cwd": "workspaces/alpha",
                    "title": "Relative path must never match"
                },
                {
                    "sessionId": "sess-traversal",
                    "cwd": "/workspaces/beta/../alpha",
                    "title": "Parent traversal must never match"
                }
            ],
            "nextCursor": "page-2"
        }
    });

    let list: SessionListResponse =
        parse_jsonrpc_response(&id, response_fixture).expect("parse session/list response");
    assert_eq!(list.sessions.len(), 10);

    let filter =
        WorkspaceFilter::exact("/workspaces/alpha/").expect("valid exact workspace filter");
    assert_eq!(filter.path(), "/workspaces/alpha");

    let filtered = list.filter_workspace(&filter);
    assert_eq!(filtered.workspace, "/workspaces/alpha");
    assert_eq!(filtered.excluded_count, 7);
    assert_eq!(filtered.next_cursor.as_deref(), Some("page-2"));
    let matched_ids: Vec<&str> = filtered
        .sessions
        .iter()
        .map(|s| s.session_id.as_str())
        .collect();
    assert_eq!(
        matched_ids,
        vec!["sess-match-1", "sess-match-2", "sess-match-3"]
    );

    assert!(list.find_in_workspace("sess-match-1", &filter).is_some());
    assert!(
        list.find_in_workspace("sess-unrelated", &filter).is_none(),
        "must not resolve session ID from another workspace"
    );
    assert!(
        list.find_in_workspace("sess-prefix-collision", &filter)
            .is_none()
    );

    // Root path normalization
    let root_filter = WorkspaceFilter::exact("///").expect("root path filter");
    assert_eq!(root_filter.path(), "/");
    assert!(root_filter.matches("/"));
    assert!(!root_filter.matches("/workspaces"));
}

#[test]
fn replay_separates_flagged_messages_from_visible_replies() {
    let req = SessionLoadRequest::new("one", "/workspace");
    let mut replay = SessionReplayAccumulator::for_load(&req).unwrap();
    for (outer, inner, text) in [(true, false, "A"), (false, true, "B"), (false, false, "OK")] {
        let params = json!({
            "sessionId": "one",
            "update": {
                "sessionUpdate": "agent_message_chunk",
                "thought": outer,
                "content": {"type": "text", "thought": inner, "text": text}
            }
        });
        replay.push_notification(METHOD_SESSION_UPDATE, Some(&params)).unwrap();
    }
    assert_eq!(replay.agent_text(), "OK");
    assert_eq!(replay.agent_thought_text(), "AB");
    assert_eq!(replay.agent_message_chunk_count(), 1);
}

#[test]
fn session_load_replays_updates_in_order_and_finalizes_loaded_session() {
    let req = SessionLoadRequest::new("sess-alpha-001", "/workspaces/alpha");
    let id = JsonRpcId::Integer(3);
    let envelope = build_jsonrpc_request(id.clone(), &req).expect("build session/load");
    assert_eq!(
        envelope,
        json!({
            "jsonrpc": "2.0",
            "id": 3,
            "method": METHOD_SESSION_LOAD,
            "params": {
                "sessionId": "sess-alpha-001",
                "cwd": "/workspaces/alpha",
                "mcpServers": []
            }
        })
    );

    let mut replay = SessionReplayAccumulator::for_load(&req).expect("create replay accumulator");
    assert_eq!(replay.session_id(), "sess-alpha-001");

    // Synthetic replay stream arriving before the session/load JSON-RPC response.
    let notifications = [
        json!({
            "jsonrpc": "2.0",
            "method": METHOD_SESSION_UPDATE,
            "params": {
                "sessionId": "sess-alpha-001",
                "update": {
                    "sessionUpdate": "user_message_chunk",
                    "content": { "type": "text", "text": "Summarize the workspace." }
                }
            }
        }),
        json!({
            "jsonrpc": "2.0",
            "method": METHOD_SESSION_UPDATE,
            "params": {
                "sessionId": "sess-alpha-001",
                "update": {
                    "sessionUpdate": "agent_thought_chunk",
                    "content": { "type": "text", "text": "Inspecting files..." }
                }
            }
        }),
        json!({
            "jsonrpc": "2.0",
            "method": METHOD_SESSION_UPDATE,
            "params": {
                "sessionId": "sess-alpha-001",
                "update": {
                    "sessionUpdate": "tool_call",
                    "toolCallId": "tc-1",
                    "title": "Read Cargo.toml"
                }
            }
        }),
        json!({
            "jsonrpc": "2.0",
            "method": METHOD_SESSION_UPDATE,
            "params": {
                "sessionId": "sess-alpha-001",
                "update": {
                    "sessionUpdate": "tool_call_update",
                    "toolCallId": "tc-1",
                    "status": "completed"
                }
            }
        }),
        json!({
            "jsonrpc": "2.0",
            "method": METHOD_SESSION_UPDATE,
            "params": {
                "sessionId": "sess-alpha-001",
                "update": {
                    "sessionUpdate": "agent_message_chunk",
                    "content": { "type": "text", "text": "Workspace summary: " }
                }
            }
        }),
        json!({
            "jsonrpc": "2.0",
            "method": METHOD_SESSION_UPDATE,
            "params": {
                "sessionId": "sess-alpha-001",
                "update": {
                    "sessionUpdate": "agent_message_chunk",
                    "content": { "type": "resource_link", "uri": "file:///workspaces/alpha/Cargo.toml" }
                }
            }
        }),
        json!({
            "jsonrpc": "2.0",
            "method": METHOD_SESSION_UPDATE,
            "params": {
                "sessionId": "sess-alpha-001",
                "update": {
                    "sessionUpdate": "agent_message_chunk",
                    "content": { "type": "text", "text": "Rust CLI crate ✅\n" }
                }
            }
        }),
        json!({
            "jsonrpc": "2.0",
            "method": METHOD_SESSION_UPDATE,
            "params": {
                "sessionId": "sess-alpha-001",
                "update": {
                    "sessionUpdate": "current_mode_update",
                    "currentModeId": "plan"
                }
            }
        }),
        json!({
            "jsonrpc": "2.0",
            "method": METHOD_SESSION_UPDATE,
            "params": {
                "sessionId": "sess-alpha-001",
                "update": {
                    "sessionUpdate": "usage_update",
                    "used": 1024,
                    "size": 128000
                }
            }
        }),
        json!({
            "jsonrpc": "2.0",
            "method": METHOD_SESSION_UPDATE,
            "params": {
                "sessionId": "sess-alpha-001",
                "update": {
                    "sessionUpdate": "future_antigravity_event",
                    "detail": "preserved"
                }
            }
        }),
    ];

    for notif in &notifications {
        replay
            .push_jsonrpc_notification(notif)
            .expect("ingest replayed notification");
    }

    assert_eq!(replay.updates().len(), 10);
    assert_eq!(replay.agent_message_chunk_count(), 3);
    assert_eq!(
        replay.agent_text(),
        "Workspace summary: Rust CLI crate ✅\n"
    );
    assert_eq!(replay.user_text(), "Summarize the workspace.");
    assert_eq!(replay.agent_thought_text(), "Inspecting files...");
    assert_eq!(replay.latest_mode_id(), Some("plan"));

    assert!(matches!(
        &replay.updates()[5].update,
        SessionUpdateKind::AgentMessageChunk {
            content: ContentBlock::Other { block_type, .. }
        } if block_type == "resource_link"
    ));
    assert!(matches!(
        &replay.updates()[9].update,
        SessionUpdateKind::Other { kind, .. } if kind == "future_antigravity_event"
    ));

    let load_response_fixture = json!({
        "jsonrpc": "2.0",
        "id": 3,
        "result": {
            "modes": {
                "currentModeId": "plan",
                "availableModes": [
                    { "id": "agent", "name": "Agent" },
                    { "id": "plan", "name": "Plan" }
                ]
            }
        }
    });
    let response: SessionLoadResponse =
        parse_jsonrpc_response(&id, load_response_fixture).expect("parse session/load response");

    let loaded = replay.finish(response).expect("finalize loaded session");
    assert_eq!(loaded.session_id, "sess-alpha-001");
    assert_eq!(loaded.replayed_updates.len(), 10);
    assert_eq!(loaded.agent_text, "Workspace summary: Rust CLI crate ✅\n");
    assert_eq!(loaded.latest_replayed_mode_id.as_deref(), Some("plan"));
    assert_eq!(
        loaded
            .response
            .modes
            .as_ref()
            .expect("modes")
            .current_mode_id,
        "plan"
    );
}

#[test]
fn session_load_replay_fails_closed_on_cross_session_updates_and_bounds() {
    let mut replay =
        SessionReplayAccumulator::new("sess-target", 2).expect("bounded replay accumulator");

    // Cross-session update must be rejected without mutating accumulator.
    let foreign = json!({
        "jsonrpc": "2.0",
        "method": METHOD_SESSION_UPDATE,
        "params": {
            "sessionId": "sess-other",
            "update": {
                "sessionUpdate": "agent_message_chunk",
                "content": { "type": "text", "text": "leaked" }
            }
        }
    });
    assert_eq!(
        replay.push_jsonrpc_notification(&foreign),
        Err(AcpSessionError::SessionIdMismatch {
            expected: "sess-target".into(),
            actual: "sess-other".into(),
        })
    );
    assert!(replay.updates().is_empty());

    // Notification with unexpected method must be rejected.
    assert_eq!(
        replay.push_notification("other/event", Some(&json!({}))),
        Err(AcpSessionError::UnexpectedMethod {
            expected: METHOD_SESSION_UPDATE.into(),
            actual: "other/event".into(),
        })
    );

    // Notification carrying an `id` is a request, not a notification.
    let request_like = json!({
        "jsonrpc": "2.0",
        "id": 99,
        "method": METHOD_SESSION_UPDATE,
        "params": {
            "sessionId": "sess-target",
            "update": {
                "sessionUpdate": "agent_message_chunk",
                "content": { "type": "text", "text": "bad" }
            }
        }
    });
    assert!(matches!(
        SessionUpdate::from_jsonrpc_notification(&request_like),
        Err(AcpSessionError::InvalidMessage(_))
    ));

    // Bound enforcement: 2 succeed, 3rd fails closed.
    let valid_params = json!({
        "sessionId": "sess-target",
        "update": {
            "sessionUpdate": "agent_message_chunk",
            "content": { "type": "text", "text": "ok" }
        }
    });
    replay
        .push_notification(METHOD_SESSION_UPDATE, Some(&valid_params))
        .expect("update 1");
    replay
        .push_notification(METHOD_SESSION_UPDATE, Some(&valid_params))
        .expect("update 2");
    assert_eq!(
        replay.push_notification(METHOD_SESSION_UPDATE, Some(&valid_params)),
        Err(AcpSessionError::ReplayLimitExceeded { limit: 2 })
    );
    assert_eq!(replay.updates().len(), 2);

    // Mismatched echoed sessionId on finish must fail closed.
    let wrong_load_response =
        SessionLoadResponse::from_json(json!({ "sessionId": "sess-different" }))
            .expect("parse response");
    assert_eq!(
        replay.finish(wrong_load_response),
        Err(AcpSessionError::SessionIdMismatch {
            expected: "sess-target".into(),
            actual: "sess-different".into(),
        })
    );
}

#[test]
fn session_resume_and_close_construct_requests_and_validate_responses() {
    // session/resume
    let resume_req = SessionResumeRequest::new("sess-alpha-001", "/workspaces/alpha");
    let resume_id = JsonRpcId::Integer(4);
    let resume_env =
        build_jsonrpc_request(resume_id.clone(), &resume_req).expect("build session/resume");
    assert_eq!(
        resume_env,
        json!({
            "jsonrpc": "2.0",
            "id": 4,
            "method": METHOD_SESSION_RESUME,
            "params": {
                "sessionId": "sess-alpha-001",
                "cwd": "/workspaces/alpha",
                "mcpServers": []
            }
        })
    );

    let resume_resp_fixture = json!({
        "jsonrpc": "2.0",
        "id": 4,
        "result": {
            "models": {
                "currentModelId": "gemini-2.5-pro",
                "availableModels": [
                    { "modelId": "gemini-2.5-pro", "name": "Gemini 2.5 Pro" }
                ]
            },
            "modes": {
                "currentModeId": "agent",
                "availableModes": [
                    { "id": "agent", "name": "Agent" }
                ]
            }
        }
    });
    let resumed: SessionResumeResponse =
        parse_jsonrpc_response(&resume_id, resume_resp_fixture).expect("parse session/resume");
    resumed
        .verify_session_id("sess-alpha-001")
        .expect("omitted sessionId passes verification");
    assert_eq!(
        resumed.models.as_ref().expect("models").current_model_id,
        "gemini-2.5-pro"
    );

    let mismatched_resume =
        SessionResumeResponse::from_json(json!({ "sessionId": "sess-other" })).expect("parse");
    assert_eq!(
        mismatched_resume.verify_session_id("sess-alpha-001"),
        Err(AcpSessionError::SessionIdMismatch {
            expected: "sess-alpha-001".into(),
            actual: "sess-other".into(),
        })
    );

    // session/close
    let close_req = SessionCloseRequest::new("sess-alpha-001");
    let close_id = JsonRpcId::Integer(5);
    let close_env =
        build_jsonrpc_request(close_id.clone(), &close_req).expect("build session/close");
    assert_eq!(
        close_env,
        json!({
            "jsonrpc": "2.0",
            "id": 5,
            "method": METHOD_SESSION_CLOSE,
            "params": {
                "sessionId": "sess-alpha-001"
            }
        })
    );

    let close_resp_fixture = json!({
        "jsonrpc": "2.0",
        "id": 5,
        "result": {}
    });
    let closed: SessionCloseResponse =
        parse_jsonrpc_response(&close_id, close_resp_fixture).expect("parse session/close");
    assert!(closed.meta.is_none());

    // Verify optional mcpServers and _meta builders on load/resume/close requests.
    let mut meta = Map::new();
    meta.insert("trace".into(), json!("ok"));
    let load_with_opts = SessionLoadRequest::new("sess-alpha-001", "/workspaces/alpha")
        .with_mcp_servers(vec![json!({ "name": "local", "command": "echo" })])
        .with_meta(meta.clone());
    assert_eq!(
        load_with_opts.to_params().expect("load params")["mcpServers"][0]["name"],
        json!("local")
    );
    let resume_with_opts = SessionResumeRequest::new("sess-alpha-001", "/workspaces/alpha")
        .with_mcp_servers(vec![json!({ "name": "local", "command": "echo" })])
        .with_meta(meta.clone());
    assert_eq!(
        resume_with_opts.to_params().expect("resume params")["_meta"]["trace"],
        json!("ok")
    );
    let close_with_meta = SessionCloseRequest::new("sess-alpha-001").with_meta(meta);
    assert_eq!(
        close_with_meta.to_params().expect("close params")["_meta"]["trace"],
        json!("ok")
    );

    // Invalid close inputs & non-object close result
    assert!(matches!(
        SessionCloseRequest::new("   ").to_params(),
        Err(AcpSessionError::InvalidInput(_))
    ));
    assert!(matches!(
        SessionCloseResponse::from_json(Value::Null),
        Err(AcpSessionError::InvalidMessage(_))
    ));
}
