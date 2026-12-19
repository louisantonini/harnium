//! Dedicated synthetic ACP v1 regression suite for Antigravity CLI (`1.5.31`) covering:
//! - Cross-session leakage across `session/load` replay, `Idle`, `session/prompt`, and `Finished`
//! - Exact local workspace scope filtering for `session/list`
//! - Mismatched JSON-RPC request/response IDs and echoed `sessionId` validation
//! - Duplicate updates, duplicate terminal responses, and per-phase bound enforcement
//! - Strict `session/load` replay versus live `session/prompt` turn boundaries
//!
//! Verification scope: synthetic JSON-RPC 2.0 ACP protocol fixtures only (`protocolVersion: 1`,
//! `Antigravity ACP Server` `1.5.31`). No transport, no live `agy` / `antigravity` subprocess,
//! no user data or host configuration, and no live TUI synchrony guarantee.

#[path = "../src/harnesses/antigravity/capabilities/acp_session.rs"]
#[allow(dead_code)]
mod acp_session;

#[path = "../src/harnesses/antigravity/capabilities/acp_turn.rs"]
#[allow(dead_code)]
mod acp_turn;

use acp_session::{
    AcpResponse, AcpSessionError, JsonRpcId, METHOD_SESSION_LIST, METHOD_SESSION_LOAD,
    METHOD_SESSION_NEW, METHOD_SESSION_UPDATE, ServerSessionCapabilities, SessionCapability,
    SessionListResponse, SessionLoadRequest, SessionLoadResponse, SessionNewRequest,
    SessionNewResponse, SessionReplayAccumulator, WorkspaceFilter, build_jsonrpc_request,
    parse_jsonrpc_response,
};
use acp_turn::{
    ACP_PROTOCOL_VERSION, AggregatorLimits, AggregatorState, IngestDisposition, PromptResponse,
    RequestId, SessionUpdate, StopReason, TARGET_ANTIGRAVITY_REVISION, TerminalFailure,
    TurnAggregator, TurnError, TurnOutcome, UpdateOrigin, VERIFICATION_SCOPE,
};
use serde_json::{Value, json};

fn update_frame(session_id: &str, update: Value) -> Value {
    json!({
        "jsonrpc": "2.0",
        "method": METHOD_SESSION_UPDATE,
        "params": {
            "sessionId": session_id,
            "update": update,
        }
    })
}

fn agent_chunk(session_id: &str, text: &str) -> Value {
    update_frame(
        session_id,
        json!({
            "sessionUpdate": "agent_message_chunk",
            "content": { "type": "text", "text": text }
        }),
    )
}

fn user_chunk(session_id: &str, text: &str) -> Value {
    update_frame(
        session_id,
        json!({
            "sessionUpdate": "user_message_chunk",
            "content": { "type": "text", "text": text }
        }),
    )
}

fn thought_chunk(session_id: &str, text: &str) -> Value {
    update_frame(
        session_id,
        json!({
            "sessionUpdate": "agent_thought_chunk",
            "content": { "type": "text", "text": text }
        }),
    )
}

fn mode_update(session_id: &str, mode_id: &str) -> Value {
    update_frame(
        session_id,
        json!({
            "sessionUpdate": "current_mode_update",
            "currentModeId": mode_id
        }),
    )
}

fn usage_update(session_id: &str, used: u64, size: u64) -> Value {
    update_frame(
        session_id,
        json!({
            "sessionUpdate": "usage_update",
            "used": used,
            "size": size
        }),
    )
}

fn ok_response(id: Value, result: Value) -> Value {
    json!({
        "jsonrpc": "2.0",
        "id": id,
        "result": result,
    })
}

fn err_response(id: Value, code: i64, message: &str) -> Value {
    json!({
        "jsonrpc": "2.0",
        "id": id,
        "error": {
            "code": code,
            "message": message,
        }
    })
}

#[test]
fn cross_session_updates_never_leak_across_replay_idle_prompt_or_finished() {
    // 1. SessionReplayAccumulator rejects prefix-similar, whitespace-padded, and foreign IDs.
    let load_req = SessionLoadRequest::new("sess-alpha", "/workspaces/alpha");
    let mut replay_acc = SessionReplayAccumulator::for_load(&load_req).expect("replay accumulator");

    for foreign_id in ["sess-beta", "sess-alpha-2", " sess-alpha", "sess-alpha "] {
        let foreign = agent_chunk(foreign_id, "SECRET FOREIGN DATA");
        assert_eq!(
            replay_acc.push_jsonrpc_notification(&foreign),
            Err(AcpSessionError::SessionIdMismatch {
                expected: "sess-alpha".into(),
                actual: foreign_id.into(),
            })
        );
    }
    assert!(replay_acc.updates().is_empty());
    assert!(replay_acc.agent_text().is_empty());

    replay_acc
        .push_jsonrpc_notification(&agent_chunk("sess-alpha", "Alpha history"))
        .expect("matching replay chunk");
    let loaded = replay_acc
        .finish(
            SessionLoadResponse::from_json(json!({ "sessionId": "sess-alpha" }))
                .expect("matching load response"),
        )
        .expect("finalize matching session");
    assert_eq!(loaded.agent_text, "Alpha history");

    // 2. Two independent TurnAggregators observing the same interleaved wire stream stay isolated.
    let mut alpha = TurnAggregator::for_load("sess-alpha", 10).expect("alpha aggregator");
    let mut beta = TurnAggregator::for_load("sess-beta", 20).expect("beta aggregator");

    let replay_stream = [
        agent_chunk("sess-alpha", "A-old-1 "),
        agent_chunk("sess-beta", "B-old-1 "),
        mode_update("sess-beta", "plan"),
        agent_chunk("sess-alpha-2", "prefix-collision-noise"),
        agent_chunk("sess-alpha", "A-old-2"),
        agent_chunk("sess-beta", "B-old-2"),
        ok_response(json!(10), json!({ "sessionId": "sess-alpha" })),
        ok_response(json!(20), json!({ "sessionId": "sess-beta" })),
    ];

    for frame in &replay_stream {
        alpha.ingest_frame(frame).expect("alpha ingest replay");
        beta.ingest_frame(frame).expect("beta ingest replay");
    }

    assert_eq!(alpha.state(), &AggregatorState::Idle);
    assert_eq!(beta.state(), &AggregatorState::Idle);
    assert_eq!(alpha.replay().agent_text, "A-old-1 A-old-2");
    assert_eq!(alpha.replay().current_mode_id, None);
    assert_eq!(beta.replay().agent_text, "B-old-1 B-old-2");
    assert_eq!(beta.replay().current_mode_id.as_deref(), Some("plan"));

    // Foreign update while Idle counts as session_mismatch, not out_of_turn_updates.
    assert_eq!(
        alpha
            .ingest_frame(&agent_chunk("sess-beta", "beta idle noise"))
            .expect("idle foreign update"),
        IngestDisposition::IgnoredSessionMismatch {
            received_session_id: "sess-beta".into()
        }
    );

    alpha.begin_prompt(11).expect("alpha prompt");
    beta.begin_prompt(21).expect("beta prompt");

    let live_stream = [
        agent_chunk("sess-beta", "B-live-1 "),
        agent_chunk("sess-alpha", "A-live-1 "),
        usage_update("sess-beta", 500, 100_000),
        agent_chunk("sess-alpha", "A-live-2"),
        ok_response(json!(11), json!({ "stopReason": "end_turn" })),
        agent_chunk("sess-beta", "B-live-2"),
        ok_response(json!(21), json!({ "stopReason": "end_turn" })),
    ];

    for frame in &live_stream {
        alpha.ingest_frame(frame).expect("alpha ingest live");
        beta.ingest_frame(frame).expect("beta ingest live");
    }

    // Foreign update after Finished still counts as session_mismatch and never mutates state.
    assert_eq!(
        alpha
            .ingest_frame(&agent_chunk("sess-beta", "post-terminal foreign"))
            .expect("post-terminal foreign"),
        IngestDisposition::IgnoredSessionMismatch {
            received_session_id: "sess-beta".into()
        }
    );

    let alpha_summary = alpha.into_summary();
    let beta_summary = beta.into_summary();

    assert_eq!(alpha_summary.replay.agent_text, "A-old-1 A-old-2");
    assert_eq!(alpha_summary.live.agent_text, "A-live-1 A-live-2");
    assert!(alpha_summary.live.usage_updates.is_empty());
    assert!(alpha_summary.ignored.session_mismatch >= 6);

    assert_eq!(beta_summary.replay.agent_text, "B-old-1 B-old-2");
    assert_eq!(beta_summary.live.agent_text, "B-live-1 B-live-2");
    assert_eq!(beta_summary.live.usage_updates.len(), 1);
    assert!(beta_summary.ignored.session_mismatch >= 5);
}

#[test]
fn cross_session_echoed_session_id_in_load_or_prompt_response_fails_closed() {
    // 1. session/load response echoing a different sessionId must fail closed and block begin_prompt.
    let mut load_agg = TurnAggregator::for_load("sess-expected", 1).expect("load aggregator");
    load_agg
        .ingest_frame(&agent_chunk("sess-expected", "Replayed chunk"))
        .expect("replay chunk");

    let mismatched_load_resp = ok_response(json!(1), json!({ "sessionId": "sess-other" }));
    assert!(matches!(
        load_agg.ingest_frame(&mismatched_load_resp),
        Err(TurnError::MalformedFrame(_))
    ));
    assert_eq!(load_agg.state(), &AggregatorState::Finished);
    assert!(matches!(
        load_agg.begin_prompt(2),
        Err(TurnError::InvalidState(_))
    ));

    let load_summary = load_agg.into_summary();
    assert!(!load_summary.replay_completed);
    assert!(matches!(
        load_summary.replay_failure,
        Some(TerminalFailure::ProtocolViolation(_))
    ));

    // 2. session/prompt response echoing a different sessionId must fail closed as ProtocolViolation.
    let mut prompt_agg = TurnAggregator::for_prompt("sess-expected", 2).expect("prompt aggregator");
    prompt_agg
        .ingest_frame(&agent_chunk("sess-expected", "Live chunk"))
        .expect("live chunk");

    let mismatched_prompt_resp = ok_response(
        json!(2),
        json!({
            "sessionId": "sess-other",
            "stopReason": "end_turn"
        }),
    );
    let disp = prompt_agg
        .ingest_frame(&mismatched_prompt_resp)
        .expect("mismatched prompt response terminates with ProtocolViolation");
    assert!(matches!(
        disp,
        IngestDisposition::TurnFinished(TurnOutcome::Failed(TerminalFailure::ProtocolViolation(_)))
    ));
    assert_eq!(prompt_agg.state(), &AggregatorState::Finished);

    // 3. Matching echoed sessionId on session/prompt succeeds normally.
    let mut ok_prompt_agg =
        TurnAggregator::for_prompt("sess-expected", 3).expect("ok prompt aggregator");
    let matching_prompt_resp = ok_response(
        json!(3),
        json!({
            "sessionId": "sess-expected",
            "stopReason": "end_turn"
        }),
    );
    let ok_disp = ok_prompt_agg
        .ingest_frame(&matching_prompt_resp)
        .expect("matching prompt response");
    assert!(matches!(
        ok_disp,
        IngestDisposition::TurnFinished(TurnOutcome::Completed(ref r))
            if r.stop_reason == StopReason::EndTurn
    ));
}

#[test]
fn scope_filtering_excludes_unrelated_workspaces_prefix_collisions_and_conflicting_ids() {
    let list_id = JsonRpcId::Integer(5);
    let raw_list = json!({
        "jsonrpc": "2.0",
        "id": 5,
        "result": {
            "sessions": [
                { "sessionId": "sess-shared-id", "cwd": "/workspaces/other" },
                { "sessionId": "sess-prefix-dash", "cwd": "/workspaces/app-2" },
                { "sessionId": "sess-prefix-under", "cwd": "/workspaces/app_extra" },
                { "sessionId": "sess-child", "cwd": "/workspaces/app/nested" },
                { "sessionId": "sess-parent", "cwd": "/workspaces" },
                { "sessionId": "sess-case", "cwd": "/Workspaces/app" },
                { "sessionId": "sess-rel", "cwd": "workspaces/app" },
                { "sessionId": "sess-trav", "cwd": "/workspaces/other/../app" },
                { "sessionId": "sess-nul", "cwd": "/workspaces/app\0" },
                { "sessionId": "sess-shared-id", "cwd": "/workspaces/app/" },
                { "sessionId": "sess-exact", "cwd": "/workspaces//app/." }
            ],
            "nextCursor": "cursor-2"
        }
    });

    let list: SessionListResponse =
        parse_jsonrpc_response(&list_id, raw_list).expect("parse session/list");
    let filter = WorkspaceFilter::exact("/workspaces/app").expect("exact workspace filter");

    let filtered = list.filter_workspace(&filter);
    assert_eq!(filtered.workspace, "/workspaces/app");
    assert_eq!(filtered.excluded_count, 9);
    assert_eq!(filtered.next_cursor.as_deref(), Some("cursor-2"));

    let matched_ids: Vec<&str> = filtered
        .sessions
        .iter()
        .map(|s| s.session_id.as_str())
        .collect();
    assert_eq!(matched_ids, vec!["sess-shared-id", "sess-exact"]);

    // find_in_workspace resolves the target-workspace entry even when an earlier entry had the
    // same sessionId in another workspace, and never resolves IDs that exist only elsewhere.
    let resolved = list
        .find_in_workspace("sess-shared-id", &filter)
        .expect("resolve target-workspace session");
    assert_eq!(resolved.cwd, "/workspaces/app/");
    assert!(
        list.find_in_workspace("sess-prefix-dash", &filter)
            .is_none()
    );
    assert!(list.find_in_workspace("sess-child", &filter).is_none());

    // When every session on a page is from another workspace, pagination cursor is still preserved.
    let unrelated_page: SessionListResponse = parse_jsonrpc_response(
        &list_id,
        json!({
            "jsonrpc": "2.0",
            "id": 5,
            "result": {
                "sessions": [
                    { "sessionId": "sess-other-1", "cwd": "/workspaces/beta" },
                    { "sessionId": "sess-other-2", "cwd": "/workspaces/gamma" }
                ],
                "nextCursor": "cursor-3"
            }
        }),
    )
    .expect("parse unrelated page");
    let empty_filtered = unrelated_page.filter_workspace(&filter);
    assert!(empty_filtered.sessions.is_empty());
    assert_eq!(empty_filtered.excluded_count, 2);
    assert_eq!(empty_filtered.next_cursor.as_deref(), Some("cursor-3"));
}

#[test]
fn mismatched_ids_and_invalid_id_shapes_are_rejected_or_ignored_without_state_corruption() {
    // 1. acp_session rejects empty/whitespace string IDs, type mismatches, missing/null IDs,
    //    and response envelopes carrying `method`.
    let new_req = SessionNewRequest::new("/workspaces/app");
    assert!(matches!(
        build_jsonrpc_request(JsonRpcId::String("".into()), &new_req),
        Err(AcpSessionError::InvalidInput(_))
    ));
    assert!(matches!(
        build_jsonrpc_request(JsonRpcId::String("   ".into()), &new_req),
        Err(AcpSessionError::InvalidInput(_))
    ));
    assert_eq!(JsonRpcId::from_json(&json!("")), None);
    assert_eq!(JsonRpcId::from_json(&json!("   ")), None);
    assert_eq!(JsonRpcId::from_json(&json!(1.5)), None);
    assert_eq!(JsonRpcId::from_json(&Value::Null), None);

    // Integer 7 vs string "7" must never match.
    assert_eq!(
        parse_jsonrpc_response::<SessionNewResponse>(
            &JsonRpcId::Integer(7),
            ok_response(json!("7"), json!({ "sessionId": "sess-1" })),
        ),
        Err(AcpSessionError::ResponseIdMismatch {
            expected: JsonRpcId::Integer(7),
            actual: Some(JsonRpcId::String("7".into())),
        })
    );
    // Missing `id` fails with ResponseIdMismatch { actual: None }.
    assert_eq!(
        parse_jsonrpc_response::<SessionNewResponse>(
            &JsonRpcId::Integer(7),
            json!({ "jsonrpc": "2.0", "result": { "sessionId": "sess-1" } }),
        ),
        Err(AcpSessionError::ResponseIdMismatch {
            expected: JsonRpcId::Integer(7),
            actual: None,
        })
    );
    // Envelope with `method` + `id` + `result` is rejected as InvalidMessage.
    assert!(matches!(
        parse_jsonrpc_response::<SessionNewResponse>(
            &JsonRpcId::Integer(7),
            json!({
                "jsonrpc": "2.0",
                "id": 7,
                "method": METHOD_SESSION_NEW,
                "result": { "sessionId": "sess-1" }
            }),
        ),
        Err(AcpSessionError::InvalidMessage(_))
    ));

    // 2. acp_turn rejects whitespace-only string RequestIds and ignores mismatched response IDs.
    assert!(matches!(
        TurnAggregator::for_load("sess-1", "   "),
        Err(TurnError::InvalidInput(_))
    ));
    assert!(matches!(
        TurnAggregator::for_prompt("sess-1", "   "),
        Err(TurnError::InvalidInput(_))
    ));
    assert!(matches!(
        RequestId::from_json(&json!("   ")),
        Err(TurnError::MalformedFrame(_))
    ));

    let mut agg = TurnAggregator::for_load("sess-id", 100).expect("load agg");
    // Mismatched integer, string-typed "100", and unrelated RPC error do not end replay.
    assert_eq!(
        agg.ingest_frame(&ok_response(json!(99), json!({})))
            .unwrap(),
        IngestDisposition::IgnoredRequestMismatch {
            received_id: RequestId::Integer(99)
        }
    );
    assert_eq!(
        agg.ingest_frame(&ok_response(json!("100"), json!({})))
            .unwrap(),
        IngestDisposition::IgnoredRequestMismatch {
            received_id: RequestId::String("100".into())
        }
    );
    assert_eq!(
        agg.ingest_frame(&err_response(json!(101), -32603, "other error"))
            .unwrap(),
        IngestDisposition::IgnoredRequestMismatch {
            received_id: RequestId::Integer(101)
        }
    );
    assert_eq!(
        agg.state(),
        &AggregatorState::Replaying {
            request_id: RequestId::Integer(100)
        }
    );

    // Malformed session/load result (non-object or empty sessionId) is rejected without entering Idle.
    assert!(matches!(
        agg.ingest_frame(&ok_response(json!(100), Value::Null)),
        Err(TurnError::MalformedFrame(_))
    ));
    assert!(matches!(
        agg.ingest_frame(&ok_response(json!(100), json!("not-an-object"))),
        Err(TurnError::MalformedFrame(_))
    ));
    assert!(matches!(
        agg.ingest_frame(&ok_response(json!(100), json!({ "sessionId": "   " }))),
        Err(TurnError::MalformedFrame(_))
    ));
    assert_eq!(
        agg.state(),
        &AggregatorState::Replaying {
            request_id: RequestId::Integer(100)
        }
    );

    // Matching valid session/load response transitions to Idle.
    assert_eq!(
        agg.ingest_frame(&ok_response(json!(100), json!({})))
            .unwrap(),
        IngestDisposition::ReplayCompleted
    );
    assert_eq!(agg.state(), &AggregatorState::Idle);

    // Reusing load_request_id or whitespace id in begin_prompt is rejected.
    assert!(matches!(
        agg.begin_prompt(100),
        Err(TurnError::InvalidInput(_))
    ));
    assert!(matches!(
        agg.begin_prompt("  "),
        Err(TurnError::InvalidInput(_))
    ));

    agg.begin_prompt(101).expect("begin prompt");

    // Stale load response ID (100) and string "101" during Prompting are ignored.
    assert_eq!(
        agg.ingest_frame(&ok_response(
            json!(100),
            json!({ "stopReason": "end_turn" })
        ))
        .unwrap(),
        IngestDisposition::IgnoredRequestMismatch {
            received_id: RequestId::Integer(100)
        }
    );
    assert_eq!(
        agg.ingest_frame(&ok_response(
            json!("101"),
            json!({ "stopReason": "end_turn" })
        ))
        .unwrap(),
        IngestDisposition::IgnoredRequestMismatch {
            received_id: RequestId::String("101".into())
        }
    );
    // Malformed echoed sessionId on prompt result is rejected as MalformedFrame.
    assert!(matches!(
        PromptResponse::from_json(&json!({ "sessionId": "", "stopReason": "end_turn" })),
        Err(TurnError::MalformedFrame(_))
    ));
    assert!(matches!(
        agg.ingest_frame(&ok_response(
            json!(101),
            json!({ "sessionId": 42, "stopReason": "end_turn" })
        )),
        Err(TurnError::MalformedFrame(_))
    ));
    // Aggregator is still Prompting and can complete cleanly on the real response.
    assert!(matches!(
        agg.ingest_frame(&ok_response(
            json!(101),
            json!({ "stopReason": "end_turn" })
        ))
        .unwrap(),
        IngestDisposition::TurnFinished(TurnOutcome::Completed(_))
    ));
    assert_eq!(agg.ignored().request_mismatch, 5);
}

#[test]
fn duplicate_updates_preserve_legitimate_repeated_chunks_and_bound_floods() {
    // 1. Legitimate repeated identical text chunks (e.g. "ha"+"ha", "0"+"0") are preserved
    //    in both replay and live phases, and duplicate mode updates are idempotent.
    let mut agg = TurnAggregator::for_load("sess-dup", 1).expect("load agg");
    for _ in 0..3 {
        assert!(matches!(
            agg.ingest_frame(&agent_chunk("sess-dup", "0")).unwrap(),
            IngestDisposition::ReplayUpdate(SessionUpdate::AgentMessageChunk(_))
        ));
    }
    agg.ingest_frame(&mode_update("sess-dup", "agent")).unwrap();
    agg.ingest_frame(&mode_update("sess-dup", "agent")).unwrap();
    agg.ingest_frame(&ok_response(json!(1), json!({}))).unwrap();

    // Duplicate session/load response while Idle is ignored.
    assert_eq!(
        agg.ingest_frame(&ok_response(json!(1), json!({}))).unwrap(),
        IngestDisposition::IgnoredRequestMismatch {
            received_id: RequestId::Integer(1)
        }
    );

    agg.begin_prompt(2).expect("begin prompt");
    for _ in 0..2 {
        assert!(matches!(
            agg.ingest_frame(&agent_chunk("sess-dup", "ha")).unwrap(),
            IngestDisposition::LiveUpdate(SessionUpdate::AgentMessageChunk(_))
        ));
    }
    agg.ingest_frame(&mode_update("sess-dup", "plan")).unwrap();
    agg.ingest_frame(&mode_update("sess-dup", "plan")).unwrap();
    agg.ingest_frame(&ok_response(json!(2), json!({ "stopReason": "end_turn" })))
        .unwrap();

    // Duplicate terminal prompt responses (conflicting stopReason or RPC error) cannot overwrite outcome.
    assert_eq!(
        agg.ingest_frame(&ok_response(json!(2), json!({ "stopReason": "cancelled" })))
            .unwrap(),
        IngestDisposition::IgnoredAfterTerminal
    );
    assert_eq!(
        agg.ingest_frame(&err_response(json!(2), -32603, "late duplicate error"))
            .unwrap(),
        IngestDisposition::IgnoredAfterTerminal
    );

    let summary = agg.into_summary();
    assert_eq!(summary.replay.agent_text, "000");
    assert_eq!(summary.replay.agent_chunks.len(), 3);
    assert_eq!(summary.replay.current_mode_id.as_deref(), Some("agent"));
    assert_eq!(summary.live.agent_text, "haha");
    assert_eq!(summary.live.agent_chunks.len(), 2);
    assert_eq!(summary.live.current_mode_id.as_deref(), Some("plan"));
    assert!(matches!(
        summary.outcome,
        Some(TurnOutcome::Completed(ref r)) if r.stop_reason == StopReason::EndTurn
    ));
    assert_eq!(summary.ignored.request_mismatch, 1);
    assert_eq!(summary.ignored.post_terminal_responses, 2);

    // 2. Duplicate replay update flood hits ReplayLimitExceeded in SessionReplayAccumulator.
    let mut bounded_replay =
        SessionReplayAccumulator::new("sess-flood", 3).expect("bounded replay");
    for _ in 0..3 {
        bounded_replay
            .push_jsonrpc_notification(&agent_chunk("sess-flood", "x"))
            .expect("within replay bound");
    }
    assert_eq!(
        bounded_replay.push_jsonrpc_notification(&agent_chunk("sess-flood", "x")),
        Err(AcpSessionError::ReplayLimitExceeded { limit: 3 })
    );
    assert_eq!(bounded_replay.agent_text(), "xxx");

    // 3. Duplicate replay update flood in TurnAggregator fails closed and blocks begin_prompt.
    let mut agg_flood = TurnAggregator::for_load("sess-flood", 10)
        .expect("load flood agg")
        .with_limits(AggregatorLimits {
            max_updates_per_phase: 2,
            max_text_bytes_per_phase: 100,
        });
    agg_flood
        .ingest_frame(&agent_chunk("sess-flood", "dup"))
        .unwrap();
    agg_flood
        .ingest_frame(&agent_chunk("sess-flood", "dup"))
        .unwrap();
    assert!(matches!(
        agg_flood.ingest_frame(&agent_chunk("sess-flood", "dup")),
        Err(TurnError::MalformedFrame(_))
    ));
    assert_eq!(agg_flood.state(), &AggregatorState::Finished);
    assert!(matches!(
        agg_flood.begin_prompt(11),
        Err(TurnError::InvalidState(_))
    ));
    let flood_summary = agg_flood.into_summary();
    assert_eq!(flood_summary.replay.agent_text, "dupdup");
    assert!(!flood_summary.replay_completed);
    assert!(matches!(
        flood_summary.replay_failure,
        Some(TerminalFailure::ProtocolViolation(_))
    ));
}

#[test]
fn replay_versus_live_turn_boundaries_isolate_transcripts_metadata_and_phase_budgets() {
    // Verify Antigravity 1.5.31 capability fixture matches probe expectations.
    let init_caps = ServerSessionCapabilities::from_initialize_result(&json!({
        "protocolVersion": ACP_PROTOCOL_VERSION,
        "agentInfo": {
            "name": "Antigravity ACP Server",
            "version": TARGET_ANTIGRAVITY_REVISION
        },
        "agentCapabilities": {
            "sessionCapabilities": {
                "resume": {},
                "close": {},
                "load": {},
                "list": {},
                "additionalDirectories": {},
                "fork": {}
            }
        }
    }))
    .expect("parse Antigravity 1.5.31 capabilities");
    assert!(init_caps.is_target_antigravity());
    assert!(init_caps.supports(SessionCapability::Load));
    assert!(init_caps.supports(SessionCapability::List));
    assert_eq!(METHOD_SESSION_LIST, "session/list");
    assert_eq!(METHOD_SESSION_LOAD, "session/load");

    // Per-phase limits: replay uses its full budget (3 updates / 12 bytes) without reducing
    // the live turn's independent budget (also 3 updates / 12 bytes).
    let mut agg = TurnAggregator::for_load("sess-boundary", "load-req")
        .expect("load agg")
        .with_limits(AggregatorLimits {
            max_updates_per_phase: 3,
            max_text_bytes_per_phase: 12,
        });

    // Phase 1: Replaying
    agg.ingest_frame(&user_chunk("sess-boundary", "old?"))
        .unwrap();
    agg.ingest_frame(&thought_chunk("sess-boundary", "hmm"))
        .unwrap();
    agg.ingest_frame(&agent_chunk("sess-boundary", "old!"))
        .unwrap();
    assert_eq!(
        agg.ingest_frame(&ok_response(
            json!("load-req"),
            json!({ "sessionId": "sess-boundary" })
        ))
        .unwrap(),
        IngestDisposition::ReplayCompleted
    );
    assert_eq!(agg.state(), &AggregatorState::Idle);

    // Phase 2: Idle boundary (between session/load completion and session/prompt start).
    // Updates here must enter neither replay nor live.
    assert_eq!(
        agg.ingest_frame(&agent_chunk("sess-boundary", "idle-leak"))
            .unwrap(),
        IngestDisposition::IgnoredNoActivePrompt
    );
    assert_eq!(
        agg.ingest_frame(&mode_update("sess-boundary", "idle-mode"))
            .unwrap(),
        IngestDisposition::IgnoredNoActivePrompt
    );
    assert_eq!(
        agg.ingest_frame(&usage_update("sess-boundary", 999, 1000))
            .unwrap(),
        IngestDisposition::IgnoredNoActivePrompt
    );

    // Phase 3: LivePrompting with its own full independent budget.
    agg.begin_prompt("prompt-req").expect("begin prompt");
    assert_eq!(
        agg.ingest_frame(&agent_chunk("sess-boundary", "new-1 "))
            .unwrap(),
        IngestDisposition::LiveUpdate(SessionUpdate::AgentMessageChunk(
            acp_turn::ContentBlock::text("new-1 ")
        ))
    );
    assert_eq!(
        agg.ingest_frame(&agent_chunk("sess-boundary", "new-2!"))
            .unwrap(),
        IngestDisposition::LiveUpdate(SessionUpdate::AgentMessageChunk(
            acp_turn::ContentBlock::text("new-2!")
        ))
    );
    assert!(matches!(
        agg.ingest_frame(&mode_update("sess-boundary", "code"))
            .unwrap(),
        IngestDisposition::LiveUpdate(SessionUpdate::CurrentModeUpdate { .. })
    ));

    assert!(matches!(
        agg.ingest_frame(&ok_response(
            json!("prompt-req"),
            json!({ "stopReason": "end_turn" })
        ))
        .unwrap(),
        IngestDisposition::TurnFinished(TurnOutcome::Completed(ref r))
            if r.stop_reason == StopReason::EndTurn
    ));

    // Phase 4: Finished boundary. Late updates cannot mutate live or replay transcripts.
    assert_eq!(
        agg.ingest_frame(&agent_chunk("sess-boundary", "post-terminal-leak"))
            .unwrap(),
        IngestDisposition::IgnoredAfterTerminal
    );
    assert_eq!(
        agg.ingest_frame(&mode_update("sess-boundary", "post-mode"))
            .unwrap(),
        IngestDisposition::IgnoredAfterTerminal
    );

    let summary = agg.into_summary();
    assert!(summary.replay_completed);
    assert_eq!(summary.replay.origin, UpdateOrigin::Replay);
    assert_eq!(summary.replay.user_text, "old?");
    assert_eq!(summary.replay.thought_text, "hmm");
    assert_eq!(summary.replay.agent_text, "old!");
    assert_eq!(summary.replay.current_mode_id, None);
    assert!(summary.replay.usage_updates.is_empty());

    assert_eq!(summary.live.origin, UpdateOrigin::LiveReply);
    assert_eq!(summary.live.user_text, "");
    assert_eq!(summary.live.thought_text, "");
    assert_eq!(summary.live.agent_text, "new-1 new-2!");
    assert_eq!(summary.live.current_mode_id.as_deref(), Some("code"));
    assert!(summary.live.usage_updates.is_empty());

    assert_eq!(summary.ignored.out_of_turn_updates, 3);
    assert_eq!(summary.ignored.post_terminal_updates, 2);
    assert_eq!(summary.verification_scope, VERIFICATION_SCOPE);
    assert!(summary.verification_scope.contains("synthetic"));
    assert!(summary.verification_scope.contains("no TUI synchrony"));
}
