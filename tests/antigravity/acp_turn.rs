use super::support::bindings::acp_turn;
use super::support::interfaces::acp::{ACP_PROTOCOL_VERSION, ANTIGRAVITY_REQUIREMENT};
use acp_turn::{
    AggregatorLimits, AggregatorState, CancelNotification, ContentBlock, IngestDisposition,
    METHOD_SESSION_CANCEL, METHOD_SESSION_LOAD, METHOD_SESSION_PROMPT, PromptRequest,
    RPC_ERROR_REQUEST_CANCELLED, RequestId, SessionUpdate, StopReason, TerminalFailure,
    TurnAggregator, TurnError, TurnOutcome, UpdateOrigin, VERIFICATION_SCOPE,
};
use serde_json::{Map, Value, json};

fn update_frame(session_id: &str, update: Value) -> Value {
    json!({
        "jsonrpc": "2.0",
        "method": "session/update",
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

fn thought_chunk(session_id: &str, text: &str) -> Value {
    update_frame(
        session_id,
        json!({
            "sessionUpdate": "agent_thought_chunk",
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

fn ok_response(id: Value, result: Value) -> Value {
    json!({
        "jsonrpc": "2.0",
        "id": id,
        "result": result,
    })
}

fn err_response(id: Value, code: i64, message: &str, data: Option<Value>) -> Value {
    let mut err = Map::new();
    err.insert("code".into(), Value::from(code));
    err.insert("message".into(), Value::String(message.into()));
    if let Some(d) = data {
        err.insert("data".into(), d);
    }
    json!({
        "jsonrpc": "2.0",
        "id": id,
        "error": Value::Object(err),
    })
}

#[test]
fn prompt_request_payload_round_trip_and_validation() {
    let mut meta = Map::new();
    meta.insert("traceId".into(), json!("trace-01"));

    let req = PromptRequest::new(
        "sess-1",
        vec![
            ContentBlock::text("Explain ACP turns."),
            ContentBlock::ResourceLink {
                uri: "file:///workspace/README.md".into(),
                name: "README.md".into(),
                mime_type: Some("text/markdown".into()),
                title: Some("Readme".into()),
                description: None,
            },
            ContentBlock::Image {
                data: "iVBORw0KGgo=".into(),
                mime_type: "image/png".into(),
            },
        ],
    )
    .expect("valid prompt request")
    .with_meta(meta);

    let id = RequestId::from(7);
    let wire = req.to_jsonrpc_request(&id);
    assert_eq!(wire["jsonrpc"], "2.0");
    assert_eq!(wire["id"], 7);
    assert_eq!(wire["method"], METHOD_SESSION_PROMPT);
    assert_eq!(wire["params"]["sessionId"], "sess-1");
    assert_eq!(wire["params"]["_meta"]["traceId"], "trace-01");

    let (parsed_id, parsed_req) =
        PromptRequest::from_jsonrpc_request(&wire).expect("round-trip prompt request");
    assert_eq!(parsed_id, id);
    assert_eq!(parsed_req, req);

    // String request ids are also valid JSON-RPC 2.0 ids.
    let str_id = RequestId::from("req-abc");
    let wire_str = req.to_jsonrpc_request(&str_id);
    let (parsed_str_id, _) =
        PromptRequest::from_jsonrpc_request(&wire_str).expect("round-trip string id");
    assert_eq!(parsed_str_id, str_id);

    // Validation rejects degenerate payloads.
    assert!(matches!(
        PromptRequest::text("   ", "hi"),
        Err(TurnError::InvalidInput(_))
    ));
    assert!(matches!(
        PromptRequest::text("sess-1", ""),
        Err(TurnError::InvalidInput(_))
    ));
    assert!(matches!(
        PromptRequest::new("sess-1", vec![]),
        Err(TurnError::InvalidInput(_))
    ));
    assert!(matches!(
        PromptRequest::new(
            "sess-1",
            vec![ContentBlock::Image {
                data: "".into(),
                mime_type: "image/png".into(),
            }]
        ),
        Err(TurnError::InvalidInput(_))
    ));
    assert!(matches!(
        PromptRequest::new(
            "sess-1",
            vec![ContentBlock::ResourceLink {
                uri: "file:///a".into(),
                name: " ".into(),
                mime_type: None,
                title: None,
                description: None,
            }]
        ),
        Err(TurnError::InvalidInput(_))
    ));
}

#[test]
fn cancel_notification_payload_and_validation() {
    let cancel = CancelNotification::new("sess-cancel").expect("valid cancel");
    let wire = cancel.to_jsonrpc_notification();
    assert_eq!(wire["jsonrpc"], "2.0");
    assert_eq!(wire["method"], METHOD_SESSION_CANCEL);
    assert!(wire.get("id").is_none());
    assert_eq!(wire["params"]["sessionId"], "sess-cancel");

    assert!(matches!(
        CancelNotification::new(""),
        Err(TurnError::InvalidInput(_))
    ));
}

#[test]
fn live_turn_streams_chunks_metadata_and_completes_end_turn() {
    let mut agg = TurnAggregator::for_prompt("sess-live", 11).expect("aggregator");
    assert_eq!(
        agg.state(),
        &AggregatorState::Prompting {
            request_id: RequestId::Integer(11),
            cancel_requested: false,
        }
    );

    let lines = [
        thought_chunk("sess-live", "Thinking... ").to_string(),
        thought_chunk("sess-live", "done.").to_string(),
        update_frame(
            "sess-live",
            json!({
                "sessionUpdate": "current_mode_update",
                "currentModeId": "code"
            }),
        )
        .to_string(),
        update_frame(
            "sess-live",
            json!({
                "sessionUpdate": "tool_call",
                "toolCallId": "tc-1",
                "title": "Read file",
                "kind": "read",
                "status": "in_progress"
            }),
        )
        .to_string(),
        update_frame(
            "sess-live",
            json!({
                "sessionUpdate": "tool_call_update",
                "toolCallId": "tc-1",
                "status": "completed"
            }),
        )
        .to_string(),
        agent_chunk("sess-live", "Hello, ").to_string(),
        agent_chunk("sess-live", "world! 🌍").to_string(),
        update_frame(
            "sess-live",
            json!({
                "sessionUpdate": "usage_update",
                "used": 1200,
                "size": 200000,
                "cost": { "amount": 0.015, "currency": "USD" }
            }),
        )
        .to_string(),
        update_frame(
            "sess-live",
            json!({
                "sessionUpdate": "future_extension_event",
                "detail": 42
            }),
        )
        .to_string(),
    ];

    for line in &lines {
        let disp = agg.ingest_line(line).expect("ingest line");
        assert!(matches!(disp, IngestDisposition::LiveUpdate(_)));
    }

    let final_resp = ok_response(
        json!(11),
        json!({
            "stopReason": "end_turn",
            "usage": {
                "inputTokens": 40,
                "outputTokens": 12,
                "totalTokens": 52,
                "cachedReadTokens": 10,
                "thoughtTokens": 5
            },
            "_meta": { "source": "synthetic-fixture" }
        }),
    );
    let disp = agg.ingest_frame(&final_resp).expect("ingest final");
    match disp {
        IngestDisposition::TurnFinished(TurnOutcome::Completed(resp)) => {
            assert_eq!(resp.stop_reason, StopReason::EndTurn);
            assert_eq!(resp.stop_reason.as_str(), "end_turn");
            assert!(resp.stop_reason.is_end_turn());
            let usage = resp.usage.expect("prompt usage");
            assert_eq!(usage.input_tokens, Some(40));
            assert_eq!(usage.output_tokens, Some(12));
            assert_eq!(usage.total_tokens, Some(52));
            assert_eq!(usage.cached_read_tokens, Some(10));
            assert_eq!(usage.thought_tokens, Some(5));
            assert_eq!(
                resp.meta.as_ref().and_then(|m| m.get("source")),
                Some(&json!("synthetic-fixture"))
            );
        }
        other => panic!("expected Completed, got {other:?}"),
    }

    assert_eq!(agg.session_id(), "sess-live");
    assert!(agg.outcome().is_some());
    assert_eq!(agg.ignored().session_mismatch, 0);

    let summary = agg.into_summary();
    assert_eq!(summary.session_id, "sess-live");
    assert_eq!(summary.live.origin, UpdateOrigin::LiveReply);
    assert_eq!(summary.replay.origin, UpdateOrigin::Replay);
    assert!(summary.replay.updates.is_empty());
    assert_eq!(summary.live.agent_text, "Hello, world! 🌍");
    assert_eq!(summary.live.agent_chunks.len(), 2);
    assert_eq!(summary.live.thought_text, "Thinking... done.");
    assert_eq!(summary.live.current_mode_id.as_deref(), Some("code"));
    assert_eq!(summary.live.usage_updates.len(), 1);
    assert_eq!(summary.live.usage_updates[0].used, Some(1200));
    assert_eq!(summary.live.usage_updates[0].size, Some(200000));
    assert_eq!(
        summary.live.usage_updates[0]
            .cost
            .as_ref()
            .map(|c| (c.amount, c.currency.as_str())),
        Some((0.015, "USD"))
    );
    assert!(matches!(
        summary.live.updates.last(),
        Some(SessionUpdate::Other { kind, .. }) if kind == "future_extension_event"
    ));
    assert!(crate::compatibility::allows(
        ANTIGRAVITY_REQUIREMENT,
        "1.5.31"
    ));
    assert_eq!(ACP_PROTOCOL_VERSION, 1);
    assert_eq!(summary.verification_scope, VERIFICATION_SCOPE);
}

#[test]
fn distinguishes_session_load_replay_from_live_reply() {
    let mut agg = TurnAggregator::for_load("sess-hist", 100).expect("load aggregator");
    assert_eq!(
        agg.state(),
        &AggregatorState::Replaying {
            request_id: RequestId::Integer(100)
        }
    );

    // Historical replay during session/load.
    assert!(matches!(
        agg.ingest_frame(&user_chunk("sess-hist", "Old question"))
            .unwrap(),
        IngestDisposition::ReplayUpdate(SessionUpdate::UserMessageChunk(_))
    ));
    assert!(matches!(
        agg.ingest_frame(&agent_chunk("sess-hist", "Old replayed "))
            .unwrap(),
        IngestDisposition::ReplayUpdate(SessionUpdate::AgentMessageChunk(_))
    ));
    assert!(matches!(
        agg.ingest_frame(&agent_chunk("sess-hist", "answer."))
            .unwrap(),
        IngestDisposition::ReplayUpdate(SessionUpdate::AgentMessageChunk(_))
    ));

    // Cannot begin_prompt before session/load finishes.
    assert!(matches!(
        agg.begin_prompt(101),
        Err(TurnError::InvalidState(_))
    ));

    // session/load completes.
    assert_eq!(METHOD_SESSION_LOAD, "session/load");
    assert_eq!(
        agg.ingest_frame(&ok_response(json!(100), json!({})))
            .unwrap(),
        IngestDisposition::ReplayCompleted
    );
    assert_eq!(agg.state(), &AggregatorState::Idle);
    assert_eq!(agg.replay().agent_text, "Old replayed answer.");

    // Out-of-turn update while Idle must NOT enter replay OR live!
    assert_eq!(
        agg.ingest_frame(&agent_chunk("sess-hist", "Unsolicited noise"))
            .unwrap(),
        IngestDisposition::IgnoredNoActivePrompt
    );

    // Reusing load_request_id for prompt is rejected.
    assert!(matches!(
        agg.begin_prompt(100),
        Err(TurnError::InvalidInput(_))
    ));

    // Start live session/prompt with a fresh request id.
    agg.begin_prompt(101).expect("begin prompt");
    assert!(matches!(
        agg.ingest_frame(&agent_chunk("sess-hist", "Fresh "))
            .unwrap(),
        IngestDisposition::LiveUpdate(SessionUpdate::AgentMessageChunk(_))
    ));
    assert!(matches!(
        agg.ingest_frame(&agent_chunk("sess-hist", "reply."))
            .unwrap(),
        IngestDisposition::LiveUpdate(SessionUpdate::AgentMessageChunk(_))
    ));

    assert!(matches!(
        agg.ingest_frame(&ok_response(
            json!(101),
            json!({ "stopReason": "end_turn" })
        ))
        .unwrap(),
        IngestDisposition::TurnFinished(TurnOutcome::Completed(_))
    ));

    let summary = agg.into_summary();
    assert!(summary.replay_completed);
    assert_eq!(summary.replay.origin, UpdateOrigin::Replay);
    assert_eq!(summary.replay.user_text, "Old question");
    assert_eq!(summary.replay.agent_text, "Old replayed answer.");

    assert_eq!(summary.live.origin, UpdateOrigin::LiveReply);
    assert_eq!(summary.live.agent_text, "Fresh reply.");
    assert!(summary.live.user_text.is_empty());
    assert_eq!(summary.ignored.out_of_turn_updates, 1);
}

#[test]
fn replay_never_leaks_into_live_reply_when_prompt_fails_with_zero_chunks() {
    let mut agg = TurnAggregator::for_load("sess-hist", "load-1").unwrap();
    agg.ingest_frame(&agent_chunk("sess-hist", "Historical assistant text"))
        .unwrap();
    agg.ingest_frame(&ok_response(json!("load-1"), json!({})))
        .unwrap();

    agg.begin_prompt("prompt-2").unwrap();
    let disp = agg
        .ingest_frame(&err_response(
            json!("prompt-2"),
            -32603,
            "backend error",
            None,
        ))
        .unwrap();
    assert!(matches!(
        disp,
        IngestDisposition::TurnFinished(TurnOutcome::Failed(TerminalFailure::RpcError(_)))
    ));

    let summary = agg.into_summary();
    assert_eq!(summary.replay.agent_text, "Historical assistant text");
    assert_eq!(summary.live.agent_text, "");
    assert!(summary.live.updates.is_empty());
}

#[test]
fn rejects_malformed_updates_only_for_the_active_session() {
    let mut agg = TurnAggregator::for_prompt("target", 42).unwrap();
    let malformed = json!({"sessionUpdate": "agent_message_chunk"});
    assert_eq!(
        agg.ingest_frame(&update_frame("other", malformed.clone())).unwrap(),
        IngestDisposition::IgnoredSessionMismatch {
            received_session_id: "other".into(),
        }
    );
    for id in ["target", ""] {
        assert!(matches!(
            agg.ingest_frame(&update_frame(id, malformed.clone())),
            Err(TurnError::MalformedFrame(_))
        ));
    }
    assert!(matches!(
        agg.ingest_frame(&update_frame("other", Value::Null)),
        Err(TurnError::MalformedFrame(_))
    ));
    assert_eq!(agg.ignored().session_mismatch, 1);
    assert!(agg.live().updates.is_empty());
}

#[test]
fn scopes_strictly_to_matching_session_and_request_and_ignores_post_terminal() {
    let mut agg = TurnAggregator::for_prompt("sess-target", 42).unwrap();

    // Update from another session is ignored.
    assert_eq!(
        agg.ingest_frame(&agent_chunk("sess-other", "Wrong session!"))
            .unwrap(),
        IngestDisposition::IgnoredSessionMismatch {
            received_session_id: "sess-other".into()
        }
    );

    // Response for a different request id (different integer and string vs integer) is ignored.
    assert_eq!(
        agg.ingest_frame(&ok_response(json!(99), json!({ "stopReason": "end_turn" })))
            .unwrap(),
        IngestDisposition::IgnoredRequestMismatch {
            received_id: RequestId::Integer(99)
        }
    );
    assert_eq!(
        agg.ingest_frame(&ok_response(
            json!("42"),
            json!({ "stopReason": "end_turn" })
        ))
        .unwrap(),
        IngestDisposition::IgnoredRequestMismatch {
            received_id: RequestId::String("42".into())
        }
    );

    // Non-session/update notifications and server requests are observed without breaking the turn.
    assert_eq!(
        agg.ingest_frame(&json!({
            "jsonrpc": "2.0",
            "method": "$/progress",
            "params": { "token": "t1" }
        }))
        .unwrap(),
        IngestDisposition::IgnoredNotification {
            method: "$/progress".into()
        }
    );
    assert_eq!(
        agg.ingest_frame(&json!({
            "jsonrpc": "2.0",
            "id": 500,
            "method": "session/request_permission",
            "params": { "sessionId": "sess-target" }
        }))
        .unwrap(),
        IngestDisposition::ServerRequest {
            id: RequestId::Integer(500),
            method: "session/request_permission".into()
        }
    );

    // Matching live chunk and matching response complete the turn.
    agg.ingest_frame(&agent_chunk("sess-target", "Scoped reply"))
        .unwrap();
    agg.ingest_frame(&ok_response(json!(42), json!({ "stopReason": "end_turn" })))
        .unwrap();
    assert_eq!(agg.state(), &AggregatorState::Finished);

    // Post-terminal updates and duplicate responses are ignored and do not mutate state.
    assert_eq!(
        agg.ingest_frame(&agent_chunk("sess-target", " Late trailing chunk"))
            .unwrap(),
        IngestDisposition::IgnoredAfterTerminal
    );
    assert_eq!(
        agg.ingest_frame(&ok_response(
            json!(42),
            json!({ "stopReason": "cancelled" })
        ))
        .unwrap(),
        IngestDisposition::IgnoredAfterTerminal
    );

    let summary = agg.into_summary();
    assert_eq!(summary.live.agent_text, "Scoped reply");
    assert!(matches!(
        summary.outcome,
        Some(TurnOutcome::Completed(ref r)) if r.stop_reason == StopReason::EndTurn
    ));
    assert_eq!(summary.ignored.session_mismatch, 1);
    assert_eq!(summary.ignored.request_mismatch, 2);
    assert_eq!(summary.ignored.other_notifications, 1);
    assert_eq!(summary.ignored.server_requests, 1);
    assert_eq!(summary.ignored.post_terminal_updates, 1);
    assert_eq!(summary.ignored.post_terminal_responses, 1);
}

#[test]
fn handles_client_and_server_cancellation_and_race_outcomes() {
    // 1. Client requests cancel, in-flight chunk arrives, server replies stopReason=cancelled.
    let mut agg = TurnAggregator::for_prompt("sess-c1", 1).unwrap();
    agg.ingest_frame(&agent_chunk("sess-c1", "Partial "))
        .unwrap();
    let cancel_notif = agg.request_cancel().expect("cancel notification");
    assert_eq!(cancel_notif.session_id, "sess-c1");
    assert!(agg.cancel_requested());

    agg.ingest_frame(&agent_chunk("sess-c1", "in-flight"))
        .unwrap();
    let disp = agg
        .ingest_frame(&ok_response(json!(1), json!({ "stopReason": "cancelled" })))
        .unwrap();
    match disp {
        IngestDisposition::TurnFinished(TurnOutcome::Cancelled {
            response: Some(resp),
            rpc_error: None,
            client_requested: true,
        }) => {
            assert!(resp.stop_reason.is_cancelled());
        }
        other => panic!("expected Cancelled with response, got {other:?}"),
    }
    assert_eq!(agg.live().agent_text, "Partial in-flight");
    assert!(matches!(
        agg.request_cancel(),
        Err(TurnError::InvalidState(_))
    ));

    // 2. Client requests cancel, server replies with JSON-RPC -32800 RequestCancelled error.
    let mut agg2 = TurnAggregator::for_prompt("sess-c2", 2).unwrap();
    agg2.request_cancel().unwrap();
    let disp2 = agg2
        .ingest_frame(&err_response(
            json!(2),
            RPC_ERROR_REQUEST_CANCELLED,
            "Request cancelled",
            None,
        ))
        .unwrap();
    assert!(matches!(
        disp2,
        IngestDisposition::TurnFinished(TurnOutcome::Cancelled {
            response: None,
            rpc_error: Some(ref err),
            client_requested: true,
        }) if err.code == RPC_ERROR_REQUEST_CANCELLED
    ));

    // 3. Server cancels without client_requested flag.
    let mut agg3 = TurnAggregator::for_prompt("sess-c3", 3).unwrap();
    let disp3 = agg3
        .ingest_frame(&ok_response(json!(3), json!({ "stopReason": "cancelled" })))
        .unwrap();
    assert!(matches!(
        disp3,
        IngestDisposition::TurnFinished(TurnOutcome::Cancelled {
            response: Some(_),
            rpc_error: None,
            client_requested: false,
        })
    ));

    // 4. Race: client requested cancel, but server already completed with end_turn.
    let mut agg4 = TurnAggregator::for_prompt("sess-c4", 4).unwrap();
    agg4.request_cancel().unwrap();
    let disp4 = agg4
        .ingest_frame(&ok_response(json!(4), json!({ "stopReason": "end_turn" })))
        .unwrap();
    assert!(matches!(
        disp4,
        IngestDisposition::TurnFinished(TurnOutcome::Completed(ref r)) if r.stop_reason == StopReason::EndTurn
    ));
    assert!(agg4.cancel_requested());

    // 5. Client requested cancel, but server returned a non-cancel internal error (-32603).
    let mut agg5 = TurnAggregator::for_prompt("sess-c5", 5).unwrap();
    agg5.request_cancel().unwrap();
    let disp5 = agg5
        .ingest_frame(&err_response(
            json!(5),
            -32603,
            "internal failure",
            Some(json!({ "detail": "crash" })),
        ))
        .unwrap();
    assert!(matches!(
        disp5,
        IngestDisposition::TurnFinished(TurnOutcome::Failed(TerminalFailure::RpcError(ref err)))
            if err.code == -32603 && err.data == Some(json!({ "detail": "crash" }))
    ));
}

#[test]
fn handles_terminal_failures_eof_replay_error_and_limits() {
    // 1. Premature EOF during prompt (even if cancel was requested).
    let mut agg = TurnAggregator::for_prompt("sess-eof", 77).unwrap();
    agg.ingest_frame(&agent_chunk("sess-eof", "Before crash"))
        .unwrap();
    agg.request_cancel().unwrap();
    let eof_outcome = agg.mark_eof().expect("mark eof").expect("turn outcome");
    assert_eq!(
        eof_outcome,
        TurnOutcome::Failed(TerminalFailure::UnexpectedEof {
            request_id: RequestId::Integer(77),
        })
    );
    assert_eq!(agg.live().agent_text, "Before crash");
    assert!(matches!(agg.mark_eof(), Err(TurnError::InvalidState(_))));

    // 2. Replay fails with JSON-RPC error.
    let mut load_agg = TurnAggregator::for_load("sess-bad-load", 10).unwrap();
    load_agg
        .ingest_frame(&agent_chunk("sess-bad-load", "Partial replay"))
        .unwrap();
    let disp = load_agg
        .ingest_frame(&err_response(json!(10), -32001, "session not found", None))
        .unwrap();
    assert!(matches!(
        disp,
        IngestDisposition::ReplayFailed(ref err) if err.code == -32001
    ));
    assert_eq!(load_agg.state(), &AggregatorState::Finished);
    assert!(matches!(
        load_agg.begin_prompt(11),
        Err(TurnError::InvalidState(_))
    ));
    let summary = load_agg.into_summary();
    assert!(!summary.replay_completed);
    assert!(matches!(
        summary.replay_failure,
        Some(TerminalFailure::RpcError(_))
    ));
    assert_eq!(summary.replay.agent_text, "Partial replay");
    assert!(summary.live.agent_text.is_empty());

    // 3. Premature EOF during replay.
    let mut load_eof = TurnAggregator::for_load("sess-load-eof", 12).unwrap();
    assert_eq!(load_eof.mark_eof().expect("replay eof"), None);
    assert_eq!(load_eof.state(), &AggregatorState::Finished);
    let summary = load_eof.into_summary();
    assert_eq!(
        summary.replay_failure,
        Some(TerminalFailure::UnexpectedEof {
            request_id: RequestId::Integer(12),
        })
    );

    // 4. Update count bound terminates live turn with ProtocolViolation.
    let mut bounded = TurnAggregator::for_prompt("sess-bound", 20)
        .unwrap()
        .with_limits(AggregatorLimits {
            max_updates_per_phase: 2,
            max_text_bytes_per_phase: 1024,
        });
    assert!(matches!(
        bounded
            .ingest_frame(&agent_chunk("sess-bound", "a"))
            .unwrap(),
        IngestDisposition::LiveUpdate(_)
    ));
    assert!(matches!(
        bounded
            .ingest_frame(&agent_chunk("sess-bound", "b"))
            .unwrap(),
        IngestDisposition::LiveUpdate(_)
    ));
    let overflow = bounded
        .ingest_frame(&agent_chunk("sess-bound", "c"))
        .unwrap();
    assert!(matches!(
        overflow,
        IngestDisposition::TurnFinished(TurnOutcome::Failed(TerminalFailure::ProtocolViolation(_)))
    ));
    assert_eq!(bounded.state(), &AggregatorState::Finished);
    assert_eq!(bounded.live().agent_text, "ab");

    // 5. Text byte bound terminates live turn with ProtocolViolation.
    let mut byte_bounded = TurnAggregator::for_prompt("sess-bytes", 21)
        .unwrap()
        .with_limits(AggregatorLimits {
            max_updates_per_phase: 100,
            max_text_bytes_per_phase: 5,
        });
    assert!(matches!(
        byte_bounded
            .ingest_frame(&agent_chunk("sess-bytes", "12345"))
            .unwrap(),
        IngestDisposition::LiveUpdate(_)
    ));
    let byte_overflow = byte_bounded
        .ingest_frame(&agent_chunk("sess-bytes", "6"))
        .unwrap();
    assert!(matches!(
        byte_overflow,
        IngestDisposition::TurnFinished(TurnOutcome::Failed(TerminalFailure::ProtocolViolation(_)))
    ));
    assert_eq!(byte_bounded.live().agent_text, "12345");
}

#[test]
fn rejects_malformed_jsonrpc_frames() {
    let mut agg = TurnAggregator::for_prompt("sess-err", 1).unwrap();

    // Empty line / non-JSON / non-object.
    assert!(matches!(
        agg.ingest_line("   "),
        Err(TurnError::MalformedFrame(_))
    ));
    assert!(matches!(
        agg.ingest_line("{not json"),
        Err(TurnError::MalformedFrame(_))
    ));
    assert!(matches!(
        agg.ingest_frame(&json!([1, 2, 3])),
        Err(TurnError::MalformedFrame(_))
    ));

    // Missing or wrong jsonrpc version.
    assert!(matches!(
        agg.ingest_frame(&json!({ "id": 1, "result": { "stopReason": "end_turn" } })),
        Err(TurnError::MalformedFrame(_))
    ));
    assert!(matches!(
        agg.ingest_frame(&json!({ "jsonrpc": "1.0", "id": 1, "result": {} })),
        Err(TurnError::MalformedFrame(_))
    ));

    // Response with both result and error, or neither.
    assert!(matches!(
        agg.ingest_frame(&json!({
            "jsonrpc": "2.0",
            "id": 1,
            "result": { "stopReason": "end_turn" },
            "error": { "code": -32603, "message": "oops" }
        })),
        Err(TurnError::MalformedFrame(_))
    ));
    assert!(matches!(
        agg.ingest_frame(&json!({ "jsonrpc": "2.0", "id": 1 })),
        Err(TurnError::MalformedFrame(_))
    ));

    // Response missing stopReason.
    assert!(matches!(
        agg.ingest_frame(&ok_response(json!(1), json!({}))),
        Err(TurnError::MalformedFrame(_))
    ));

    // session/update missing sessionId.
    assert!(matches!(
        agg.ingest_frame(&json!({
            "jsonrpc": "2.0",
            "method": "session/update",
            "params": {
                "update": { "sessionUpdate": "agent_message_chunk", "content": { "type": "text", "text": "x" } }
            }
        })),
        Err(TurnError::MalformedFrame(_))
    ));
}

#[test]
fn embedded_text_resource_round_trip_and_validation() {
    let block = ContentBlock::resource_text("file:///tmp/project/context.txt", "secret marker 123");
    let json_val = block.to_json();
    assert_eq!(
        json_val,
        json!({
            "type": "resource",
            "resource": {
                "uri": "file:///tmp/project/context.txt",
                "text": "secret marker 123"
            }
        })
    );
    let parsed = ContentBlock::from_json(&json_val).expect("parse resource block");
    assert_eq!(parsed, block);
    assert!(parsed.validate_for_prompt().is_ok());
    let blob = json!({"type":"resource","resource":{"uri":"file:///x","blob":"aGk="}});
    assert_eq!(ContentBlock::from_json(&blob).unwrap().to_json(), blob);

    assert!(matches!(
        ContentBlock::resource_text("   ", "hello").validate_for_prompt(),
        Err(TurnError::InvalidInput(_))
    ));
    assert!(matches!(
        ContentBlock::resource_text("file:///tmp/a.txt", "").validate_for_prompt(),
        Err(TurnError::InvalidInput(_))
    ));
}
