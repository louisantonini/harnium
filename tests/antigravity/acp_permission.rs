use super::support::bindings::acp_permission;
use super::support::interfaces::acp::{ACP_PROTOCOL_VERSION, ANTIGRAVITY_REQUIREMENT};
use acp_permission::{
    METHOD_SESSION_REQUEST_PERMISSION, PermissionDecision, PermissionError, PermissionOptionKind,
    PermissionOutcome, PermissionRequest, PermissionTracker, PermissionTrackerLimits, RequestId,
    StaleReason, VERIFICATION_SCOPE, select_permission_response, validate_jsonrpc_response,
};
use serde_json::{Map, Value, json};

fn standard_options() -> Value {
    json!([
        { "optionId": "allow-once", "name": "Allow once", "kind": "allow_once" },
        { "optionId": "allow-always", "name": "Allow always", "kind": "allow_always" },
        { "optionId": "reject-once", "name": "Reject once", "kind": "reject_once" },
        { "optionId": "reject-always", "name": "Reject always", "kind": "reject_always" }
    ])
}

fn permission_request_frame(
    id: Value,
    session_id: &str,
    tool_call_id: &str,
    options: Value,
) -> Value {
    json!({
        "jsonrpc": "2.0",
        "id": id,
        "method": METHOD_SESSION_REQUEST_PERMISSION,
        "params": {
            "sessionId": session_id,
            "toolCall": {
                "toolCallId": tool_call_id,
                "title": "Run shell command",
                "kind": "execute",
                "status": "pending",
                "rawInput": { "command": "ls -la" },
                "locations": [{ "path": "/workspace/README.md" }],
                "content": [{ "type": "content", "content": { "type": "text", "text": "ls -la" } }]
            },
            "options": options
        }
    })
}

#[test]
fn parses_and_round_trips_valid_permission_request_with_int_and_string_ids() {
    assert!(crate::compatibility::allows(
        ANTIGRAVITY_REQUIREMENT,
        "1.5.31"
    ));
    assert_eq!(ACP_PROTOCOL_VERSION, 1);
    assert_eq!(
        METHOD_SESSION_REQUEST_PERMISSION,
        "session/request_permission"
    );
    assert!(VERIFICATION_SCOPE.contains("synthetic"));

    let mut frame = permission_request_frame(json!(42), "sess-1", "call-01", standard_options());
    frame["params"]["_meta"] = json!({ "source": "synthetic-fixture" });

    let line = frame.to_string();
    let parsed = PermissionRequest::from_jsonrpc_line(&line).expect("valid permission line");
    assert_eq!(parsed.request_id, RequestId::Integer(42));
    assert_eq!(parsed.session_id, "sess-1");
    assert_eq!(parsed.tool_call.tool_call_id, "call-01");
    assert_eq!(parsed.tool_call.title.as_deref(), Some("Run shell command"));
    assert_eq!(parsed.tool_call.kind.as_deref(), Some("execute"));
    assert_eq!(parsed.tool_call.status.as_deref(), Some("pending"));
    assert_eq!(
        parsed.tool_call.raw_input,
        Some(json!({ "command": "ls -la" }))
    );
    assert_eq!(parsed.tool_call.locations.as_ref().map(Vec::len), Some(1));
    assert_eq!(parsed.tool_call.content.as_ref().map(Vec::len), Some(1));
    assert_eq!(
        parsed.meta.as_ref().and_then(|m| m.get("source")),
        Some(&json!("synthetic-fixture"))
    );
    assert_eq!(parsed.options.len(), 4);
    assert_eq!(parsed.once_options().count(), 2);
    assert_eq!(parsed.persistent_options().count(), 2);
    let allow_once = parsed.find_option("allow-once").unwrap();
    let allow_always = parsed.find_option("allow-always").unwrap();
    let reject_once = parsed.find_option("reject-once").unwrap();
    let reject_always = parsed.find_option("reject-always").unwrap();
    assert!(allow_once.is_selectable_once());
    assert!(allow_once.kind.is_allow() && !allow_once.kind.is_deny());
    assert!(!allow_always.is_selectable_once());
    assert!(allow_always.kind.is_allow() && !allow_always.kind.is_deny());
    assert!(reject_once.is_selectable_once());
    assert!(reject_once.kind.is_deny() && !reject_once.kind.is_allow());
    assert!(!reject_always.is_selectable_once());
    assert!(reject_always.kind.is_deny() && !reject_always.kind.is_allow());

    let round_tripped =
        PermissionRequest::from_jsonrpc_request(&parsed.to_jsonrpc_request()).expect("round-trip");
    assert_eq!(round_tripped, parsed);

    // String request IDs are also valid JSON-RPC 2.0 IDs.
    let str_frame =
        permission_request_frame(json!("perm-req-7"), "sess-1", "call-02", standard_options());
    let parsed_str =
        PermissionRequest::from_jsonrpc_request(&str_frame).expect("valid string id request");
    assert_eq!(parsed_str.request_id, RequestId::from("perm-req-7"));
}

#[test]
fn rejects_malformed_permission_requests_and_duplicate_option_ids() {
    // Empty / non-JSON / non-object.
    assert!(matches!(
        PermissionRequest::from_jsonrpc_line("   "),
        Err(PermissionError::MalformedFrame(_))
    ));
    assert!(matches!(
        PermissionRequest::from_jsonrpc_line("{broken"),
        Err(PermissionError::MalformedFrame(_))
    ));
    assert!(matches!(
        PermissionRequest::from_jsonrpc_request(&json!([])),
        Err(PermissionError::MalformedFrame(_))
    ));

    // Wrong jsonrpc version or missing id or invalid id types.
    for bad in [
        json!({ "jsonrpc": "1.0", "id": 1, "method": METHOD_SESSION_REQUEST_PERMISSION, "params": {} }),
        json!({ "jsonrpc": "2.0", "method": METHOD_SESSION_REQUEST_PERMISSION, "params": {} }),
        json!({ "jsonrpc": "2.0", "id": null, "method": METHOD_SESSION_REQUEST_PERMISSION, "params": {} }),
        json!({ "jsonrpc": "2.0", "id": "", "method": METHOD_SESSION_REQUEST_PERMISSION, "params": {} }),
        json!({ "jsonrpc": "2.0", "id": "   ", "method": METHOD_SESSION_REQUEST_PERMISSION, "params": {} }),
        json!({ "jsonrpc": "2.0", "id": true, "method": METHOD_SESSION_REQUEST_PERMISSION, "params": {} }),
        json!({ "jsonrpc": "2.0", "id": 1.5, "method": METHOD_SESSION_REQUEST_PERMISSION, "params": {} }),
        json!({ "jsonrpc": "2.0", "id": 1, "method": "session/prompt", "params": {} }),
    ] {
        assert!(
            matches!(
                PermissionRequest::from_jsonrpc_request(&bad),
                Err(PermissionError::MalformedFrame(_))
            ),
            "expected MalformedFrame for {bad}"
        );
    }

    // Hybrid frame containing result or error is rejected.
    let mut with_result = permission_request_frame(json!(1), "sess-1", "tc-1", standard_options());
    with_result["result"] = json!({});
    assert!(matches!(
        PermissionRequest::from_jsonrpc_request(&with_result),
        Err(PermissionError::MalformedFrame(_))
    ));

    // Empty sessionId, missing toolCallId, empty options, duplicate optionId.
    assert!(matches!(
        PermissionRequest::from_jsonrpc_request(&permission_request_frame(
            json!(1),
            "  ",
            "tc-1",
            standard_options()
        )),
        Err(PermissionError::MalformedFrame(_))
    ));
    assert!(matches!(
        PermissionRequest::from_jsonrpc_request(&permission_request_frame(
            json!(1),
            "sess-1",
            "",
            standard_options()
        )),
        Err(PermissionError::MalformedFrame(_))
    ));
    assert!(matches!(
        PermissionRequest::from_jsonrpc_request(&permission_request_frame(
            json!(1),
            "sess-1",
            "tc-1",
            json!([])
        )),
        Err(PermissionError::MalformedFrame(_))
    ));
    assert!(matches!(
        PermissionRequest::from_jsonrpc_request(&permission_request_frame(
            json!(1),
            "sess-1",
            "tc-1",
            json!([
                { "optionId": "dup", "name": "Allow once", "kind": "allow_once" },
                { "optionId": "dup", "name": "Reject once", "kind": "reject_once" }
            ])
        )),
        Err(PermissionError::MalformedFrame(_))
    ));

    // Wrong types on optional fields.
    let mut bad_locations =
        permission_request_frame(json!(1), "sess-1", "tc-1", standard_options());
    bad_locations["params"]["toolCall"]["locations"] = json!("not-an-array");
    assert!(matches!(
        PermissionRequest::from_jsonrpc_request(&bad_locations),
        Err(PermissionError::MalformedFrame(_))
    ));
}

#[test]
fn selects_explicit_once_choices_deny_and_cancel_with_exact_scope() {
    let req = PermissionRequest::from_jsonrpc_request(&permission_request_frame(
        json!(17),
        "sess-exact",
        "tc-17",
        standard_options(),
    ))
    .expect("valid request");

    // AllowOnce -> allow-once.
    let allow = req
        .select_response(
            &RequestId::from(17),
            "sess-exact",
            &PermissionDecision::AllowOnce,
        )
        .expect("allow once");
    assert_eq!(
        allow.outcome,
        PermissionOutcome::Selected {
            option_id: "allow-once".into(),
            kind: PermissionOptionKind::AllowOnce,
        }
    );
    let allow_wire = allow.to_jsonrpc_response();
    assert_eq!(
        allow_wire,
        json!({
            "jsonrpc": "2.0",
            "id": 17,
            "result": {
                "outcome": {
                    "outcome": "selected",
                    "optionId": "allow-once"
                }
            }
        })
    );

    // DenyOnce -> reject-once.
    let deny = select_permission_response(
        &req,
        &RequestId::from(17),
        "sess-exact",
        &PermissionDecision::DenyOnce,
    )
    .expect("deny once");
    assert_eq!(
        deny.outcome,
        PermissionOutcome::Selected {
            option_id: "reject-once".into(),
            kind: PermissionOptionKind::RejectOnce,
        }
    );

    // Explicit SelectOnceOption works for both allow_once and reject_once.
    let explicit_allow = select_permission_response(
        &req,
        &RequestId::from(17),
        "sess-exact",
        &PermissionDecision::select_once("allow-once"),
    )
    .expect("explicit allow_once");
    assert_eq!(explicit_allow.outcome, allow.outcome);

    let explicit_deny = select_permission_response(
        &req,
        &RequestId::from(17),
        "sess-exact",
        &PermissionDecision::select_once("reject-once"),
    )
    .expect("explicit reject_once");
    assert_eq!(explicit_deny.outcome, deny.outcome);

    // DenyOrCancel picks reject-once when available.
    let deny_or_cancel = select_permission_response(
        &req,
        &RequestId::from(17),
        "sess-exact",
        &PermissionDecision::DenyOrCancel,
    )
    .expect("deny or cancel with reject_once");
    assert_eq!(deny_or_cancel.outcome, deny.outcome);

    // DenyOrCancel falls back to cancelled when only persistent reject_always is offered.
    let persistent_only_req = PermissionRequest::from_jsonrpc_request(&permission_request_frame(
        json!(18),
        "sess-exact",
        "tc-18",
        json!([
            { "optionId": "allow-always", "name": "Allow always", "kind": "allow_always" },
            { "optionId": "reject-always", "name": "Reject always", "kind": "reject_always" }
        ]),
    ))
    .expect("valid persistent-only request");
    let fallback_cancel = select_permission_response(
        &persistent_only_req,
        &RequestId::from(18),
        "sess-exact",
        &PermissionDecision::DenyOrCancel,
    )
    .expect("deny or cancel falls back to cancelled");
    assert_eq!(fallback_cancel.outcome, PermissionOutcome::Cancelled);
    assert_eq!(
        fallback_cancel.to_jsonrpc_response(),
        json!({
            "jsonrpc": "2.0",
            "id": 18,
            "result": {
                "outcome": {
                    "outcome": "cancelled"
                }
            }
        })
    );

    // Explicit Cancel.
    let mut meta = Map::new();
    meta.insert("reason".into(), json!("operator-cancelled"));
    let cancel = select_permission_response(
        &req,
        &RequestId::from(17),
        "sess-exact",
        &PermissionDecision::Cancel,
    )
    .expect("cancel")
    .with_meta(meta);
    assert_eq!(cancel.outcome, PermissionOutcome::Cancelled);
    assert_eq!(
        cancel.to_jsonrpc_response()["result"]["_meta"]["reason"],
        "operator-cancelled"
    );
    assert!(
        cancel
            .to_jsonrpc_line()
            .expect("line")
            .contains("\"cancelled\"")
    );

    // Exact request_id (integer vs string) and session_id scoping.
    assert_eq!(
        select_permission_response(
            &req,
            &RequestId::from(99),
            "sess-exact",
            &PermissionDecision::Cancel,
        ),
        Err(PermissionError::RequestIdMismatch {
            expected: RequestId::Integer(99),
            actual: RequestId::Integer(17),
        })
    );
    assert_eq!(
        select_permission_response(
            &req,
            &RequestId::from("17"),
            "sess-exact",
            &PermissionDecision::Cancel,
        ),
        Err(PermissionError::RequestIdMismatch {
            expected: RequestId::String("17".into()),
            actual: RequestId::Integer(17),
        })
    );
    assert_eq!(
        select_permission_response(
            &req,
            &RequestId::from(17),
            "sess-other",
            &PermissionDecision::Cancel,
        ),
        Err(PermissionError::SessionIdMismatch {
            expected: "sess-other".into(),
            actual: "sess-exact".into(),
        })
    );
    assert!(matches!(
        select_permission_response(&req, &RequestId::from(17), " ", &PermissionDecision::Cancel),
        Err(PermissionError::InvalidInput(_))
    ));
}

#[test]
fn rejects_persistent_unknown_and_ambiguous_decisions() {
    let req = PermissionRequest::from_jsonrpc_request(&permission_request_frame(
        json!(21),
        "sess-policy",
        "tc-21",
        json!([
            { "optionId": "allow-once", "name": "Allow once", "kind": "allow_once" },
            { "optionId": "allow-always", "name": "Allow always", "kind": "allow_always" },
            { "optionId": "reject-once", "name": "Reject once", "kind": "reject_once" },
            { "optionId": "reject-always", "name": "Reject always", "kind": "reject_always" },
            { "optionId": "custom-opt", "name": "Remember for workspace", "kind": "allow_workspace" }
        ]),
    ))
    .expect("valid request");

    // Explicit selection of allow_always or reject_always is rejected.
    assert_eq!(
        select_permission_response(
            &req,
            &RequestId::from(21),
            "sess-policy",
            &PermissionDecision::select_once("allow-always"),
        ),
        Err(PermissionError::PersistentDecisionRejected {
            option_id: "allow-always".into(),
            kind: PermissionOptionKind::AllowAlways,
        })
    );
    assert_eq!(
        select_permission_response(
            &req,
            &RequestId::from(21),
            "sess-policy",
            &PermissionDecision::select_once("reject-always"),
        ),
        Err(PermissionError::PersistentDecisionRejected {
            option_id: "reject-always".into(),
            kind: PermissionOptionKind::RejectAlways,
        })
    );

    // Unknown extension kind is rejected under fail-closed once-only policy.
    assert_eq!(
        select_permission_response(
            &req,
            &RequestId::from(21),
            "sess-policy",
            &PermissionDecision::select_once("custom-opt"),
        ),
        Err(PermissionError::UnsupportedOptionKind {
            option_id: "custom-opt".into(),
            kind: "allow_workspace".into(),
        })
    );

    // Unknown or empty option_id is rejected.
    assert_eq!(
        select_permission_response(
            &req,
            &RequestId::from(21),
            "sess-policy",
            &PermissionDecision::select_once("does-not-exist"),
        ),
        Err(PermissionError::UnknownOption {
            option_id: "does-not-exist".into(),
        })
    );
    assert!(matches!(
        select_permission_response(
            &req,
            &RequestId::from(21),
            "sess-policy",
            &PermissionDecision::select_once("  "),
        ),
        Err(PermissionError::InvalidInput(_))
    ));

    // When only persistent options are offered, AllowOnce and DenyOnce fail closed.
    let persistent_only = PermissionRequest::from_jsonrpc_request(&permission_request_frame(
        json!(22),
        "sess-policy",
        "tc-22",
        json!([
            { "optionId": "allow-always", "name": "Allow always", "kind": "allow_always" },
            { "optionId": "reject-always", "name": "Reject always", "kind": "reject_always" }
        ]),
    ))
    .expect("persistent-only request");
    assert_eq!(
        select_permission_response(
            &persistent_only,
            &RequestId::from(22),
            "sess-policy",
            &PermissionDecision::AllowOnce,
        ),
        Err(PermissionError::NoEligibleOnceOption {
            requested: PermissionOptionKind::AllowOnce,
            available_kinds: vec![
                PermissionOptionKind::AllowAlways,
                PermissionOptionKind::RejectAlways,
            ],
        })
    );
    assert_eq!(
        select_permission_response(
            &persistent_only,
            &RequestId::from(22),
            "sess-policy",
            &PermissionDecision::DenyOnce,
        ),
        Err(PermissionError::NoEligibleOnceOption {
            requested: PermissionOptionKind::RejectOnce,
            available_kinds: vec![
                PermissionOptionKind::AllowAlways,
                PermissionOptionKind::RejectAlways,
            ],
        })
    );

    // Multiple once options of the same kind are ambiguous by intent, but selectable by exact option_id.
    let ambiguous = PermissionRequest::from_jsonrpc_request(&permission_request_frame(
        json!(23),
        "sess-policy",
        "tc-23",
        json!([
            { "optionId": "allow-once-read", "name": "Allow read once", "kind": "allow_once" },
            { "optionId": "allow-once-write", "name": "Allow write once", "kind": "allow_once" },
            { "optionId": "reject-once-a", "name": "Reject once A", "kind": "reject_once" },
            { "optionId": "reject-once-b", "name": "Reject once B", "kind": "reject_once" }
        ]),
    ))
    .expect("ambiguous request");

    assert_eq!(
        select_permission_response(
            &ambiguous,
            &RequestId::from(23),
            "sess-policy",
            &PermissionDecision::AllowOnce,
        ),
        Err(PermissionError::AmbiguousOnceOption {
            requested: PermissionOptionKind::AllowOnce,
            option_ids: vec!["allow-once-read".into(), "allow-once-write".into()],
        })
    );
    assert_eq!(
        select_permission_response(
            &ambiguous,
            &RequestId::from(23),
            "sess-policy",
            &PermissionDecision::DenyOrCancel,
        ),
        Err(PermissionError::AmbiguousOnceOption {
            requested: PermissionOptionKind::RejectOnce,
            option_ids: vec!["reject-once-a".into(), "reject-once-b".into()],
        })
    );
    let chosen = select_permission_response(
        &ambiguous,
        &RequestId::from(23),
        "sess-policy",
        &PermissionDecision::select_once("allow-once-read"),
    )
    .expect("explicit once option resolves ambiguity");
    assert_eq!(
        chosen.outcome,
        PermissionOutcome::Selected {
            option_id: "allow-once-read".into(),
            kind: PermissionOptionKind::AllowOnce,
        }
    );
}

#[test]
fn validates_raw_jsonrpc_responses_and_rejects_persistent_or_mismatched_outcomes() {
    let req = PermissionRequest::from_jsonrpc_request(&permission_request_frame(
        json!(30),
        "sess-resp",
        "tc-30",
        json!([
            { "optionId": "allow-once", "name": "Allow once", "kind": "allow_once" },
            { "optionId": "allow-always", "name": "Allow always", "kind": "allow_always" },
            { "optionId": "reject-always", "name": "Reject always", "kind": "reject_always" },
            { "optionId": "ext-opt", "name": "Extension", "kind": "custom_kind" }
        ]),
    ))
    .expect("valid request");

    // Valid selected once response.
    let ok_selected = validate_jsonrpc_response(
        &json!({
            "jsonrpc": "2.0",
            "id": 30,
            "result": {
                "outcome": { "outcome": "selected", "optionId": "allow-once" },
                "_meta": { "verified": true }
            }
        }),
        &req,
        "sess-resp",
    )
    .expect("valid selected once response");
    assert_eq!(
        ok_selected.outcome,
        PermissionOutcome::Selected {
            option_id: "allow-once".into(),
            kind: PermissionOptionKind::AllowOnce,
        }
    );
    assert_eq!(
        ok_selected.meta.as_ref().and_then(|m| m.get("verified")),
        Some(&json!(true))
    );

    // Valid cancelled response.
    let ok_cancelled = validate_jsonrpc_response(
        &json!({
            "jsonrpc": "2.0",
            "id": 30,
            "result": { "outcome": { "outcome": "cancelled" } }
        }),
        &req,
        "sess-resp",
    )
    .expect("valid cancelled response");
    assert_eq!(ok_cancelled.outcome, PermissionOutcome::Cancelled);

    // Rejects persistent choices in raw response frames.
    assert_eq!(
        validate_jsonrpc_response(
            &json!({
                "jsonrpc": "2.0",
                "id": 30,
                "result": { "outcome": { "outcome": "selected", "optionId": "allow-always" } }
            }),
            &req,
            "sess-resp",
        ),
        Err(PermissionError::PersistentDecisionRejected {
            option_id: "allow-always".into(),
            kind: PermissionOptionKind::AllowAlways,
        })
    );
    assert_eq!(
        validate_jsonrpc_response(
            &json!({
                "jsonrpc": "2.0",
                "id": 30,
                "result": { "outcome": { "outcome": "selected", "optionId": "reject-always" } }
            }),
            &req,
            "sess-resp",
        ),
        Err(PermissionError::PersistentDecisionRejected {
            option_id: "reject-always".into(),
            kind: PermissionOptionKind::RejectAlways,
        })
    );

    // Rejects unsupported kind, unknown option, mismatched ID/session, cancelled+optionId, error frames.
    assert_eq!(
        validate_jsonrpc_response(
            &json!({
                "jsonrpc": "2.0",
                "id": 30,
                "result": { "outcome": { "outcome": "selected", "optionId": "ext-opt" } }
            }),
            &req,
            "sess-resp",
        ),
        Err(PermissionError::UnsupportedOptionKind {
            option_id: "ext-opt".into(),
            kind: "custom_kind".into(),
        })
    );
    assert_eq!(
        validate_jsonrpc_response(
            &json!({
                "jsonrpc": "2.0",
                "id": 30,
                "result": { "outcome": { "outcome": "selected", "optionId": "missing" } }
            }),
            &req,
            "sess-resp",
        ),
        Err(PermissionError::UnknownOption {
            option_id: "missing".into(),
        })
    );
    assert_eq!(
        validate_jsonrpc_response(
            &json!({
                "jsonrpc": "2.0",
                "id": "30",
                "result": { "outcome": { "outcome": "cancelled" } }
            }),
            &req,
            "sess-resp",
        ),
        Err(PermissionError::RequestIdMismatch {
            expected: RequestId::Integer(30),
            actual: RequestId::String("30".into()),
        })
    );
    assert_eq!(
        validate_jsonrpc_response(
            &json!({
                "jsonrpc": "2.0",
                "id": 30,
                "result": { "outcome": { "outcome": "cancelled" } }
            }),
            &req,
            "sess-wrong",
        ),
        Err(PermissionError::SessionIdMismatch {
            expected: "sess-wrong".into(),
            actual: "sess-resp".into(),
        })
    );
    assert!(matches!(
        validate_jsonrpc_response(
            &json!({
                "jsonrpc": "2.0",
                "id": 30,
                "result": { "outcome": { "outcome": "cancelled", "optionId": "allow-once" } }
            }),
            &req,
            "sess-resp",
        ),
        Err(PermissionError::MalformedFrame(_))
    ));
    assert!(matches!(
        validate_jsonrpc_response(
            &json!({
                "jsonrpc": "2.0",
                "id": 30,
                "error": { "code": -32601, "message": "refused" }
            }),
            &req,
            "sess-resp",
        ),
        Err(PermissionError::MalformedFrame(_))
    ));
}

#[test]
fn tracker_enforces_exact_ids_and_preserves_pending_on_rejected_decisions() {
    assert!(matches!(
        PermissionTracker::for_session("   "),
        Err(PermissionError::InvalidInput(_))
    ));

    let mut tracker = PermissionTracker::for_session("sess-main").expect("tracker");
    assert_eq!(tracker.session_id(), "sess-main");
    assert_eq!(tracker.pending_count(), 0);

    // Cross-session incoming request is rejected.
    assert_eq!(
        tracker.register_frame(&permission_request_frame(
            json!(1),
            "sess-foreign",
            "tc-1",
            standard_options(),
        )),
        Err(PermissionError::SessionIdMismatch {
            expected: "sess-main".into(),
            actual: "sess-foreign".into(),
        })
    );
    assert_eq!(tracker.pending_count(), 0);

    // Register two pending requests (integer ID and string ID).
    tracker
        .register_line(
            &permission_request_frame(json!(10), "sess-main", "tc-10", standard_options())
                .to_string(),
        )
        .expect("register 10");
    tracker
        .register_frame(&permission_request_frame(
            json!("req-11"),
            "sess-main",
            "tc-11",
            standard_options(),
        ))
        .expect("register req-11");
    assert_eq!(tracker.pending_count(), 2);

    // Duplicate pending request ID is rejected.
    assert_eq!(
        tracker.register_frame(&permission_request_frame(
            json!(10),
            "sess-main",
            "tc-10-dup",
            standard_options(),
        )),
        Err(PermissionError::DuplicateRequestId {
            request_id: RequestId::Integer(10),
        })
    );

    // Wrong session ID, wrong request ID, string vs integer ID, wrong toolCallId, and persistent
    // decision all fail WITHOUT consuming the pending request.
    assert_eq!(
        tracker.decide(
            &RequestId::from(10),
            "sess-other",
            &PermissionDecision::AllowOnce
        ),
        Err(PermissionError::SessionIdMismatch {
            expected: "sess-main".into(),
            actual: "sess-other".into(),
        })
    );
    assert_eq!(
        tracker.decide(
            &RequestId::from("10"),
            "sess-main",
            &PermissionDecision::AllowOnce
        ),
        Err(PermissionError::UnknownRequest {
            request_id: RequestId::String("10".into()),
        })
    );
    assert_eq!(
        tracker.decide_for_tool_call(
            &RequestId::from(10),
            "sess-main",
            "tc-wrong",
            &PermissionDecision::AllowOnce,
        ),
        Err(PermissionError::ToolCallIdMismatch {
            expected: "tc-wrong".into(),
            actual: "tc-10".into(),
        })
    );
    assert_eq!(
        tracker.decide(
            &RequestId::from(10),
            "sess-main",
            &PermissionDecision::select_once("allow-always"),
        ),
        Err(PermissionError::PersistentDecisionRejected {
            option_id: "allow-always".into(),
            kind: PermissionOptionKind::AllowAlways,
        })
    );
    assert_eq!(tracker.pending_count(), 2);
    assert!(tracker.pending(&RequestId::from(10)).is_some());

    // Valid decision for exact (id=10, session="sess-main", toolCallId="tc-10") succeeds.
    let resp10 = tracker
        .decide_for_tool_call(
            &RequestId::from(10),
            "sess-main",
            "tc-10",
            &PermissionDecision::AllowOnce,
        )
        .expect("decide 10");
    assert_eq!(resp10.request_id, RequestId::Integer(10));
    assert_eq!(resp10.tool_call_id, "tc-10");
    assert_eq!(
        resp10.outcome,
        PermissionOutcome::Selected {
            option_id: "allow-once".into(),
            kind: PermissionOptionKind::AllowOnce,
        }
    );
    assert_eq!(tracker.pending_count(), 1);
    assert_eq!(
        tracker.stale_reason(&RequestId::from(10)),
        Some(StaleReason::AlreadyDecided)
    );

    // Decide string request ID with DenyOnce.
    let resp11 = tracker
        .decide(
            &RequestId::from("req-11"),
            "sess-main",
            &PermissionDecision::DenyOnce,
        )
        .expect("decide req-11");
    assert_eq!(resp11.request_id, RequestId::String("req-11".into()));
    assert_eq!(
        resp11.outcome,
        PermissionOutcome::Selected {
            option_id: "reject-once".into(),
            kind: PermissionOptionKind::RejectOnce,
        }
    );
    assert_eq!(tracker.pending_count(), 0);
}

#[test]
fn tracker_rejects_stale_decisions_across_decided_expired_cancelled_and_closed_lifecycles() {
    let mut tracker = PermissionTracker::for_session("sess-stale").expect("tracker");

    // 1. Already decided -> second decision and server replay both rejected as stale.
    tracker
        .register_frame(&permission_request_frame(
            json!(1),
            "sess-stale",
            "tc-1",
            standard_options(),
        ))
        .unwrap();
    tracker
        .decide(
            &RequestId::from(1),
            "sess-stale",
            &PermissionDecision::Cancel,
        )
        .unwrap();
    assert_eq!(
        tracker.decide(
            &RequestId::from(1),
            "sess-stale",
            &PermissionDecision::AllowOnce
        ),
        Err(PermissionError::StaleRequest {
            request_id: RequestId::Integer(1),
            reason: StaleReason::AlreadyDecided,
        })
    );
    assert_eq!(
        tracker.register_frame(&permission_request_frame(
            json!(1),
            "sess-stale",
            "tc-1-replay",
            standard_options(),
        )),
        Err(PermissionError::StaleRequest {
            request_id: RequestId::Integer(1),
            reason: StaleReason::AlreadyDecided,
        })
    );

    // 2. Single-request expiration.
    tracker
        .register_frame(&permission_request_frame(
            json!(2),
            "sess-stale",
            "tc-2",
            standard_options(),
        ))
        .unwrap();
    tracker
        .expire_request(&RequestId::from(2), "sess-stale")
        .expect("expire 2");
    assert_eq!(
        tracker.decide(
            &RequestId::from(2),
            "sess-stale",
            &PermissionDecision::AllowOnce
        ),
        Err(PermissionError::StaleRequest {
            request_id: RequestId::Integer(2),
            reason: StaleReason::Expired,
        })
    );

    // 3. Session cancellation drains pending requests with cancelled responses and marks them stale.
    tracker
        .register_frame(&permission_request_frame(
            json!(3),
            "sess-stale",
            "tc-3",
            standard_options(),
        ))
        .unwrap();
    tracker
        .register_frame(&permission_request_frame(
            json!(4),
            "sess-stale",
            "tc-4",
            standard_options(),
        ))
        .unwrap();
    let cancelled = tracker.cancel_all_pending(StaleReason::SessionCancelled);
    assert_eq!(cancelled.len(), 2);
    assert_eq!(cancelled[0].request_id, RequestId::Integer(3));
    assert_eq!(cancelled[0].outcome, PermissionOutcome::Cancelled);
    assert_eq!(cancelled[1].request_id, RequestId::Integer(4));
    assert_eq!(cancelled[1].outcome, PermissionOutcome::Cancelled);
    assert_eq!(tracker.pending_count(), 0);
    assert_eq!(
        tracker.decide(
            &RequestId::from(3),
            "sess-stale",
            &PermissionDecision::AllowOnce
        ),
        Err(PermissionError::StaleRequest {
            request_id: RequestId::Integer(3),
            reason: StaleReason::SessionCancelled,
        })
    );

    // 4. Turn ended invalidates pending without emitting responses.
    tracker
        .register_frame(&permission_request_frame(
            json!(5),
            "sess-stale",
            "tc-5",
            standard_options(),
        ))
        .unwrap();
    assert_eq!(tracker.invalidate_pending(StaleReason::TurnEnded), 1);
    assert_eq!(
        tracker.decide(
            &RequestId::from(5),
            "sess-stale",
            &PermissionDecision::DenyOnce
        ),
        Err(PermissionError::StaleRequest {
            request_id: RequestId::Integer(5),
            reason: StaleReason::TurnEnded,
        })
    );

    // 5. Closing the tracker invalidates pending requests and blocks new registrations/decisions.
    tracker
        .register_frame(&permission_request_frame(
            json!(6),
            "sess-stale",
            "tc-6",
            standard_options(),
        ))
        .unwrap();
    assert_eq!(tracker.close(StaleReason::TransportClosed), 1);
    assert!(tracker.is_closed());
    assert_eq!(tracker.closed_reason(), Some(StaleReason::TransportClosed));
    assert_eq!(
        tracker.decide(
            &RequestId::from(6),
            "sess-stale",
            &PermissionDecision::Cancel
        ),
        Err(PermissionError::StaleRequest {
            request_id: RequestId::Integer(6),
            reason: StaleReason::TransportClosed,
        })
    );
    assert_eq!(
        tracker.decide(
            &RequestId::from(999),
            "sess-stale",
            &PermissionDecision::Cancel
        ),
        Err(PermissionError::TrackerClosed {
            reason: StaleReason::TransportClosed,
        })
    );
    assert_eq!(
        tracker.register_frame(&permission_request_frame(
            json!(7),
            "sess-stale",
            "tc-7",
            standard_options(),
        )),
        Err(PermissionError::TrackerClosed {
            reason: StaleReason::TransportClosed,
        })
    );

    // 6. SessionClosed closes a fresh tracker with StaleReason::SessionClosed.
    let mut closing_session = PermissionTracker::for_session("sess-close").expect("tracker");
    closing_session
        .register_frame(&permission_request_frame(
            json!(8),
            "sess-close",
            "tc-8",
            standard_options(),
        ))
        .unwrap();
    assert_eq!(closing_session.close(StaleReason::SessionClosed), 1);
    let err = closing_session
        .decide(
            &RequestId::from(8),
            "sess-close",
            &PermissionDecision::Cancel,
        )
        .unwrap_err();
    assert_eq!(
        err,
        PermissionError::StaleRequest {
            request_id: RequestId::Integer(8),
            reason: StaleReason::SessionClosed,
        }
    );
    assert!(err.to_string().contains("session closed"));
}

#[test]
fn tracker_enforces_pending_and_history_bounds() {
    let mut tracker = PermissionTracker::for_session("sess-bounded")
        .unwrap()
        .with_limits(PermissionTrackerLimits {
            max_pending_requests: 2,
            max_resolved_history: 2,
        });

    tracker
        .register_frame(&permission_request_frame(
            json!(1),
            "sess-bounded",
            "tc-1",
            standard_options(),
        ))
        .unwrap();
    tracker
        .register_frame(&permission_request_frame(
            json!(2),
            "sess-bounded",
            "tc-2",
            standard_options(),
        ))
        .unwrap();
    assert_eq!(
        tracker.register_frame(&permission_request_frame(
            json!(3),
            "sess-bounded",
            "tc-3",
            standard_options(),
        )),
        Err(PermissionError::PendingLimitExceeded { limit: 2 })
    );
    assert_eq!(tracker.pending_requests().len(), 2);

    // Resolve 1 and 2, then register & resolve 3: history bound (2) evicts oldest (1).
    tracker
        .decide(
            &RequestId::from(1),
            "sess-bounded",
            &PermissionDecision::Cancel,
        )
        .unwrap();
    tracker
        .decide(
            &RequestId::from(2),
            "sess-bounded",
            &PermissionDecision::Cancel,
        )
        .unwrap();
    tracker
        .register_frame(&permission_request_frame(
            json!(3),
            "sess-bounded",
            "tc-3",
            standard_options(),
        ))
        .unwrap();
    tracker
        .decide(
            &RequestId::from(3),
            "sess-bounded",
            &PermissionDecision::Cancel,
        )
        .unwrap();

    assert_eq!(tracker.stale_reason(&RequestId::from(1)), None);
    assert_eq!(
        tracker.stale_reason(&RequestId::from(2)),
        Some(StaleReason::AlreadyDecided)
    );
    assert_eq!(
        tracker.stale_reason(&RequestId::from(3)),
        Some(StaleReason::AlreadyDecided)
    );
}
