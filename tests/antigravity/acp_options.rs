//! Synthetic JSON-RPC 2.0 ACP v1 protocol fixture tests for Antigravity CLI (`1.5.31`)
//! session modes, `model` and `thought_level` configuration options, explicit `session/set_mode`
//! requests, session-scoped `current_mode_update` / `config_option_update` notifications, and
//! unknown state handling.
//!
//! Verification scope: pure protocol parsing, validation, request/response handling, and
//! session-scoped state tracking against synthetic fixtures only. No live `agy` / `antigravity`
//! process, transport, host config, or TUI synchrony is exercised here.

use super::support::bindings::acp_options;
use super::support::interfaces::acp::{ACP_PROTOCOL_VERSION, ANTIGRAVITY_REQUIREMENT};
use acp_options::{
    ConfigOptionCategory, ConfigOptionType, ConfigOptionValue, METHOD_SESSION_SET_MODE,
    METHOD_SESSION_UPDATE, ModelSource, OptionsError, RequestId, ResolvedModelState,
    SelectionStatus, SessionConfigOption, SessionModeState, SessionModelState,
    SessionOptionsSnapshot, SessionOptionsTracker, SetModeOutcome, SetModeRequest, SetModeResponse,
    UPDATE_CONFIG_OPTION, UPDATE_CURRENT_MODE, UpdateDisposition, VERIFICATION_SCOPE,
};
use serde_json::{Map, Value, json};

fn session_new_result_fixture(session_id: &str) -> Value {
    json!({
        "sessionId": session_id,
        "models": {
            "currentModelId": "gemini-2.5-pro",
            "availableModels": [
                {
                    "modelId": "gemini-2.5-pro",
                    "name": "Gemini 2.5 Pro",
                    "description": "Default reasoning model"
                },
                {
                    "modelId": "gemini-2.5-flash",
                    "name": "Gemini 2.5 Flash",
                    "description": "Low-latency model"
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
                    "name": "Plan",
                    "description": "Read-only planning mode"
                },
                {
                    "id": "ask",
                    "name": "Ask"
                }
            ]
        },
        "configOptions": [
            {
                "id": "model",
                "name": "Model",
                "description": "Active language model",
                "category": "model",
                "type": "select",
                "currentValue": "gemini-2.5-pro",
                "options": [
                    {
                        "group": "gemini",
                        "name": "Gemini",
                        "options": [
                            {
                                "value": "gemini-2.5-pro",
                                "name": "Gemini 2.5 Pro",
                                "description": "Default reasoning model"
                            },
                            {
                                "value": "gemini-2.5-flash",
                                "name": "Gemini 2.5 Flash"
                            }
                        ]
                    }
                ]
            },
            {
                "id": "reasoning_effort",
                "name": "Reasoning Effort",
                "description": "Controls thinking budget",
                "category": "thought_level",
                "type": "select",
                "currentValue": "medium",
                "options": ["low", "medium", "high"]
            },
            {
                "id": "auto_compact",
                "name": "Auto Compact",
                "category": "memory",
                "type": "boolean",
                "currentValue": true
            }
        ],
        "_meta": {
            "antigravity": {
                "revision": "1.5.31"
            }
        }
    })
}

fn current_mode_update_frame(session_id: &str, mode_id: &str) -> Value {
    json!({
        "jsonrpc": "2.0",
        "method": METHOD_SESSION_UPDATE,
        "params": {
            "sessionId": session_id,
            "update": {
                "sessionUpdate": UPDATE_CURRENT_MODE,
                "currentModeId": mode_id
            }
        }
    })
}

fn config_option_update_frame(session_id: &str, config_options: Value) -> Value {
    json!({
        "jsonrpc": "2.0",
        "method": METHOD_SESSION_UPDATE,
        "params": {
            "sessionId": session_id,
            "update": {
                "sessionUpdate": UPDATE_CONFIG_OPTION,
                "configOptions": config_options
            }
        }
    })
}

#[test]
fn parses_modes_models_and_config_options_from_probe_shaped_session_result() {
    assert_eq!(ACP_PROTOCOL_VERSION, 1);
    assert!(crate::compatibility::allows(
        ANTIGRAVITY_REQUIREMENT,
        "1.5.31"
    ));
    assert!(VERIFICATION_SCOPE.contains("synthetic"));
    assert!(VERIFICATION_SCOPE.contains("no TUI synchrony"));

    let snapshot =
        SessionOptionsSnapshot::from_session_result(&session_new_result_fixture("sess-opt-1"))
            .expect("parse session/new options snapshot");

    assert_eq!(snapshot.session_id.as_deref(), Some("sess-opt-1"));
    assert_eq!(snapshot.mode_selection_status(), SelectionStatus::Known);
    assert!(snapshot.mode_selection_status().is_known());
    assert!(!snapshot.mode_selection_status().is_unknown_or_unlisted());

    let modes = snapshot.modes.as_ref().expect("modes");
    assert_eq!(modes.current_mode_id, "agent");
    assert_eq!(modes.available_modes.len(), 3);
    assert!(modes.available_modes_known);
    assert!(modes.contains_mode("plan"));
    assert!(!modes.contains_mode("nonexistent"));
    assert_eq!(
        modes.validate_current_known().expect("known mode").name,
        "Agent"
    );

    // Grouped select model option
    let model_opt = snapshot.model_option().expect("model config option");
    assert_eq!(model_opt.option_id, "model");
    assert_eq!(
        model_opt.current_model_id.as_deref(),
        Some("gemini-2.5-pro")
    );
    assert_eq!(model_opt.status, SelectionStatus::Known);
    assert_eq!(model_opt.available_models.len(), 2);
    assert_eq!(
        model_opt.available_models[0].group.as_deref(),
        Some("gemini")
    );
    assert_eq!(
        model_opt.available_models[0].group_name.as_deref(),
        Some("Gemini")
    );

    let raw_model_opt = snapshot.config_option("model").expect("raw model option");
    assert_eq!(raw_model_opt.category.as_str(), Some("model"));
    assert_eq!(raw_model_opt.option_type.as_str(), Some("select"));
    assert!(raw_model_opt.is_valid_choice("gemini-2.5-flash"));
    assert!(!raw_model_opt.is_valid_choice("unknown-model"));
    assert_eq!(
        raw_model_opt
            .current_select_choice()
            .expect("current select choice")
            .name,
        "Gemini 2.5 Pro"
    );

    // Both `models` and `configOptions[category="model"]` agree
    assert_eq!(
        snapshot.resolved_model(),
        ResolvedModelState::Known {
            model_id: "gemini-2.5-pro".into(),
            source: ModelSource::BothAgree,
        }
    );

    // Flat string array thought_level option
    let thought = snapshot
        .thought_level_option()
        .expect("thought_level config option");
    assert_eq!(thought.option_id, "reasoning_effort");
    assert_eq!(thought.current_level.as_deref(), Some("medium"));
    assert_eq!(thought.status, SelectionStatus::Known);
    assert_eq!(thought.available_levels.len(), 3);
    assert_eq!(snapshot.resolved_thought_level(), SelectionStatus::Known);

    // Non-standard category + boolean option preserved cleanly
    let compact = snapshot
        .config_option("auto_compact")
        .expect("auto_compact");
    assert_eq!(
        compact.category,
        ConfigOptionCategory::Other("memory".into())
    );
    assert_eq!(compact.category.as_str(), Some("memory"));
    assert_eq!(compact.option_type, ConfigOptionType::Boolean);
    assert_eq!(compact.option_type.as_str(), Some("boolean"));
    assert_eq!(compact.current_value, ConfigOptionValue::Bool(true));
    assert_eq!(compact.current_value.as_bool(), Some(true));
    assert_eq!(compact.selection_status(), SelectionStatus::Known);
}

#[test]
fn rejects_malformed_modes_models_and_config_option_schemas() {
    // Duplicate mode IDs
    let dup_modes = json!({
        "currentModeId": "agent",
        "availableModes": [
            { "id": "agent", "name": "Agent" },
            { "id": "agent", "name": "Agent Duplicate" }
        ]
    });
    assert!(matches!(
        SessionModeState::from_json(&dup_modes),
        Err(OptionsError::InvalidMessage(_))
    ));

    // Empty currentModeId
    let empty_mode = json!({
        "currentModeId": "   ",
        "availableModes": [{ "id": "agent", "name": "Agent" }]
    });
    assert!(matches!(
        SessionModeState::from_json(&empty_mode),
        Err(OptionsError::InvalidMessage(_))
    ));

    // Duplicate model IDs
    let dup_models = json!({
        "currentModelId": "m1",
        "availableModels": [
            { "modelId": "m1", "name": "Model 1" },
            { "modelId": "m1", "name": "Model 1 Again" }
        ]
    });
    assert!(matches!(
        SessionModelState::from_json(&dup_models),
        Err(OptionsError::InvalidMessage(_))
    ));

    // Duplicate configOption IDs in session result
    let dup_config_ids = json!({
        "configOptions": [
            { "id": "effort", "name": "Effort 1", "category": "thought_level", "type": "select", "currentValue": "low", "options": ["low"] },
            { "id": "effort", "name": "Effort 2", "category": "thought_level", "type": "select", "currentValue": "high", "options": ["high"] }
        ]
    });
    assert!(matches!(
        SessionOptionsSnapshot::from_session_result(&dup_config_ids),
        Err(OptionsError::InvalidMessage(_))
    ));

    // Duplicate choice value across select groups
    let dup_grouped_choice = json!({
        "id": "model",
        "name": "Model",
        "category": "model",
        "type": "select",
        "currentValue": "m1",
        "options": [
            { "group": "g1", "name": "Group 1", "options": [{ "value": "m1", "name": "M1" }] },
            { "group": "g2", "name": "Group 2", "options": [{ "value": "m1", "name": "M1 Dup" }] }
        ]
    });
    assert!(matches!(
        SessionConfigOption::from_json(&dup_grouped_choice),
        Err(OptionsError::InvalidMessage(_))
    ));

    // Select option with non-string currentValue
    let bad_select_val = json!({
        "id": "reasoning_effort",
        "name": "Reasoning Effort",
        "category": "thought_level",
        "type": "select",
        "currentValue": 42,
        "options": ["low", "high"]
    });
    assert!(matches!(
        SessionConfigOption::from_json(&bad_select_val),
        Err(OptionsError::InvalidMessage(_))
    ));

    // Boolean option with string currentValue
    let bad_bool_val = json!({
        "id": "flag",
        "name": "Flag",
        "type": "boolean",
        "currentValue": "true"
    });
    assert!(matches!(
        SessionConfigOption::from_json(&bad_bool_val),
        Err(OptionsError::InvalidMessage(_))
    ));

    // Empty category string rejected
    let empty_category = json!({
        "id": "x",
        "name": "X",
        "category": "",
        "type": "select",
        "options": ["a"]
    });
    assert!(matches!(
        SessionConfigOption::from_json(&empty_category),
        Err(OptionsError::InvalidMessage(_))
    ));

    // Empty string choice in select options rejected
    let empty_choice = json!({
        "id": "reasoning_effort",
        "name": "Reasoning Effort",
        "category": "thought_level",
        "type": "select",
        "options": ["low", ""]
    });
    assert!(matches!(
        SessionConfigOption::from_json(&empty_choice),
        Err(OptionsError::InvalidMessage(_))
    ));
}

#[test]
fn represents_unknown_unlisted_and_conflicting_option_states_explicitly() {
    // 1. Fresh tracker starts completely unknown.
    let mut tracker = SessionOptionsTracker::new("sess-unknown").expect("create tracker");
    assert_eq!(tracker.session_id(), "sess-unknown");
    assert_eq!(tracker.mode_selection_status(), SelectionStatus::Unknown);
    assert!(tracker.mode_selection_status().is_unknown_or_unlisted());
    assert_eq!(tracker.resolved_model(), ResolvedModelState::Unknown);
    assert_eq!(tracker.resolved_thought_level(), SelectionStatus::Unknown);
    assert!(tracker.current_mode_id().is_none());
    assert!(tracker.models().is_none());
    assert!(tracker.config_options().is_none());
    assert!(tracker.config_option("model").is_none());

    // Setting mode fails closed while availableModes is unknown.
    assert!(matches!(
        tracker.prepare_set_mode(RequestId::Integer(1), "plan"),
        Err(OptionsError::UnknownModeState { ref session_id }) if session_id == "sess-unknown"
    ));

    // 2. Observing current_mode_update before any catalog records the mode as Unlisted and still
    //    blocks validated set_mode because availableModes is unknown.
    let disp = tracker
        .ingest_notification(&current_mode_update_frame("sess-unknown", "experimental"))
        .expect("ingest current_mode_update");
    assert_eq!(
        disp,
        UpdateDisposition::AppliedCurrentMode {
            current_mode_id: "experimental".into(),
            status: SelectionStatus::Unlisted,
        }
    );
    assert_eq!(tracker.current_mode_id(), Some("experimental"));
    assert_eq!(tracker.mode_selection_status(), SelectionStatus::Unlisted);
    assert!(!tracker.modes().expect("modes").available_modes_known);
    assert!(matches!(
        tracker.prepare_set_mode(RequestId::Integer(2), "plan"),
        Err(OptionsError::UnknownModeState { .. })
    ));

    // 3. Snapshot with unlisted currentModeId, conflicting model IDs, unlisted thought_level,
    //    and unknown option type.
    let conflict_snapshot = json!({
        "sessionId": "sess-unknown",
        "models": {
            "currentModelId": "gemini-2.5-pro",
            "availableModels": [
                { "modelId": "gemini-2.5-pro", "name": "Gemini 2.5 Pro" }
            ]
        },
        "modes": {
            "currentModeId": "custom-unlisted",
            "availableModes": [
                { "id": "agent", "name": "Agent" },
                { "id": "plan", "name": "Plan" }
            ]
        },
        "configOptions": [
            {
                "id": "model",
                "name": "Model",
                "category": "model",
                "type": "select",
                "currentValue": "gemini-2.5-flash",
                "options": [
                    { "value": "gemini-2.5-flash", "name": "Gemini 2.5 Flash" }
                ]
            },
            {
                "id": "reasoning_effort",
                "name": "Reasoning Effort",
                "category": "thought_level",
                "type": "select",
                "currentValue": "max_unlisted",
                "options": ["low", "medium", "high"]
            },
            {
                "id": "future_knob",
                "name": "Future Knob",
                "category": "experimental",
                "type": "slider",
                "currentValue": 7,
                "options": { "min": 0, "max": 10 }
            }
        ]
    });

    let parsed = SessionOptionsSnapshot::from_session_result(&conflict_snapshot)
        .expect("parse conflict snapshot");
    assert_eq!(parsed.mode_selection_status(), SelectionStatus::Unlisted);
    assert!(matches!(
        parsed.modes.as_ref().expect("modes").validate_current_known(),
        Err(OptionsError::UnknownMode { ref requested, .. }) if requested == "custom-unlisted"
    ));
    assert_eq!(
        parsed.resolved_model(),
        ResolvedModelState::Conflict {
            models_current: "gemini-2.5-pro".into(),
            config_option_current: "gemini-2.5-flash".into(),
        }
    );
    assert_eq!(parsed.resolved_thought_level(), SelectionStatus::Unlisted);
    assert_eq!(
        parsed
            .config_option("future_knob")
            .expect("future_knob")
            .selection_status(),
        SelectionStatus::Unlisted
    );

    // 4. Snapshot with null currentValue on thought_level yields Unknown, and unlisted model in
    //    `models` alone yields ResolvedModelState::Unlisted.
    let partial_snapshot = json!({
        "models": {
            "currentModelId": "unlisted-model-x",
            "availableModels": [
                { "modelId": "gemini-2.5-pro", "name": "Gemini 2.5 Pro" }
            ]
        },
        "configOptions": [
            {
                "id": "reasoning_effort",
                "name": "Reasoning Effort",
                "category": "thought_level",
                "type": "select",
                "currentValue": null,
                "options": ["low", "medium", "high"]
            }
        ]
    });
    let partial = SessionOptionsSnapshot::from_session_result(&partial_snapshot)
        .expect("parse partial snapshot");
    assert_eq!(
        partial.resolved_model(),
        ResolvedModelState::Unlisted {
            model_id: "unlisted-model-x".into(),
            source: ModelSource::SessionModels,
        }
    );
    assert_eq!(partial.resolved_thought_level(), SelectionStatus::Unknown);
}

#[test]
fn explicit_set_mode_request_validation_and_confirmed_transition() {
    // Round-trip explicit request construction with _meta.
    let mut meta = Map::new();
    meta.insert("reason".into(), json!("switch-to-plan"));
    let req = SetModeRequest::new("sess-1", "plan")
        .expect("valid request")
        .with_meta(meta);
    let wire = req.to_jsonrpc_request(&RequestId::Integer(11));
    assert_eq!(
        wire,
        json!({
            "jsonrpc": "2.0",
            "id": 11,
            "method": METHOD_SESSION_SET_MODE,
            "params": {
                "sessionId": "sess-1",
                "modeId": "plan",
                "_meta": { "reason": "switch-to-plan" }
            }
        })
    );
    let (decoded_id, decoded_req) =
        SetModeRequest::from_jsonrpc_request(&wire).expect("round-trip set_mode request");
    assert_eq!(decoded_id, RequestId::Integer(11));
    assert_eq!(decoded_req, req);

    // Empty inputs fail closed.
    assert!(matches!(
        SetModeRequest::new("", "plan"),
        Err(OptionsError::InvalidInput(_))
    ));
    assert!(matches!(
        SetModeRequest::new("sess-1", "  "),
        Err(OptionsError::InvalidInput(_))
    ));

    // Tracker-driven validated transition: prepare -> scoped current_mode_update -> ok response.
    let mut tracker =
        SessionOptionsTracker::from_session_result("sess-1", &session_new_result_fixture("sess-1"))
            .expect("init tracker");

    // Unknown target mode is rejected before sending.
    assert!(matches!(
        tracker.prepare_set_mode(RequestId::Integer(12), "nonexistent"),
        Err(OptionsError::UnknownMode { ref requested, ref available })
            if requested == "nonexistent" && available == &vec!["agent".to_string(), "plan".to_string(), "ask".to_string()]
    ));
    assert!(!tracker.has_pending_set_mode());

    let frame = tracker
        .prepare_set_mode(RequestId::Integer(12), "plan")
        .expect("prepare valid set_mode");
    assert_eq!(frame["method"], json!(METHOD_SESSION_SET_MODE));
    assert_eq!(frame["params"]["sessionId"], json!("sess-1"));
    assert_eq!(frame["params"]["modeId"], json!("plan"));
    assert!(tracker.has_pending_set_mode());

    // Second concurrent set_mode is blocked until the first completes.
    assert!(matches!(
        tracker.prepare_set_mode(RequestId::Integer(13), "ask"),
        Err(OptionsError::PendingRequestActive {
            in_flight: RequestId::Integer(12)
        })
    ));

    // Foreign session current_mode_update must NOT confirm or mutate this tracker.
    let foreign = tracker
        .ingest_notification(&current_mode_update_frame("sess-other", "plan"))
        .expect("ignore foreign");
    assert_eq!(
        foreign,
        UpdateDisposition::IgnoredForeignSession {
            session_id: "sess-other".into(),
        }
    );
    assert_eq!(tracker.current_mode_id(), Some("agent"));

    // Matching session current_mode_update updates mode and records confirmation.
    let applied = tracker
        .ingest_notification(&current_mode_update_frame("sess-1", "plan"))
        .expect("apply scoped mode update");
    assert_eq!(
        applied,
        UpdateDisposition::AppliedCurrentMode {
            current_mode_id: "plan".into(),
            status: SelectionStatus::Known,
        }
    );

    // Mismatched response ID fails closed without clearing pending request.
    let wrong_id_resp = json!({
        "jsonrpc": "2.0",
        "id": 999,
        "result": {}
    });
    assert!(matches!(
        tracker.complete_set_mode(&wrong_id_resp),
        Err(OptionsError::ResponseIdMismatch {
            expected: RequestId::Integer(12),
            actual: Some(RequestId::Integer(999)),
        })
    ));
    assert!(tracker.has_pending_set_mode());

    // Matching ok response confirms the transition.
    let ok_resp = json!({
        "jsonrpc": "2.0",
        "id": 12,
        "result": {}
    });
    let outcome = tracker
        .complete_set_mode(&ok_resp)
        .expect("complete set_mode");
    assert_eq!(
        outcome,
        SetModeOutcome::Confirmed {
            mode_id: "plan".into(),
            status: SelectionStatus::Known,
        }
    );
    assert!(!tracker.has_pending_set_mode());
    assert_eq!(tracker.current_mode_id(), Some("plan"));
    assert_eq!(tracker.mode_selection_status(), SelectionStatus::Known);
}

#[test]
fn set_mode_handles_unconfirmed_divergent_rejected_and_aborted_outcomes() {
    let mut tracker =
        SessionOptionsTracker::from_session_result("sess-2", &session_new_result_fixture("sess-2"))
            .expect("init tracker");

    // 1. Server returns success result without emitting current_mode_update -> AcceptedUnconfirmed.
    let _ = tracker
        .prepare_set_mode(RequestId::String("req-a".into()), "plan")
        .expect("prepare");
    let outcome = tracker
        .complete_set_mode(&json!({
            "jsonrpc": "2.0",
            "id": "req-a",
            "result": {}
        }))
        .expect("complete unconfirmed");
    assert_eq!(
        outcome,
        SetModeOutcome::AcceptedUnconfirmed {
            requested_mode_id: "plan".into(),
            last_observed_mode_id: Some("agent".into()),
        }
    );
    // Mode was not fabricated to "plan" without evidence.
    assert_eq!(tracker.current_mode_id(), Some("agent"));

    // 2. Server emits a different mode (and unlisted!) than requested -> ObservedDifferentMode.
    let _ = tracker
        .prepare_set_mode(RequestId::Integer(20), "plan")
        .expect("prepare");
    let _ = tracker
        .ingest_notification(&current_mode_update_frame("sess-2", "readonly-fallback"))
        .expect("ingest divergent mode");
    let outcome = tracker
        .complete_set_mode(&json!({
            "jsonrpc": "2.0",
            "id": 20,
            "result": null
        }))
        .expect("complete divergent");
    assert_eq!(
        outcome,
        SetModeOutcome::ObservedDifferentMode {
            requested_mode_id: "plan".into(),
            observed_mode_id: "readonly-fallback".into(),
            status: SelectionStatus::Unlisted,
        }
    );

    // 3. Server rejects unchecked set_mode with JSON-RPC error -> Rejected.
    let _ = tracker
        .prepare_set_mode_unchecked(RequestId::Integer(21), "forbidden-mode")
        .expect("prepare unchecked");
    let outcome = tracker
        .complete_set_mode(&json!({
            "jsonrpc": "2.0",
            "id": 21,
            "error": {
                "code": -32602,
                "message": "Unknown mode id",
                "data": { "modeId": "forbidden-mode" }
            }
        }))
        .expect("complete rejected");
    assert!(matches!(
        outcome,
        SetModeOutcome::Rejected {
            ref requested_mode_id,
            ref error,
        } if requested_mode_id == "forbidden-mode" && error.code == -32602
    ));
    assert!(!tracker.has_pending_set_mode());

    // 4. Aborted pending request (e.g. EOF or timeout) -> Unknown outcome.
    let _ = tracker
        .prepare_set_mode(RequestId::Integer(22), "ask")
        .expect("prepare");
    let outcome = tracker
        .abort_pending_set_mode("ACP request timed out after 10s")
        .expect("abort");
    assert_eq!(
        outcome,
        SetModeOutcome::Unknown {
            requested_mode_id: "ask".into(),
            reason: "ACP request timed out after 10s".into(),
        }
    );
    assert!(!tracker.has_pending_set_mode());

    // Completing or aborting when idle returns NoPendingRequest.
    assert_eq!(
        tracker.complete_set_mode(&json!({"jsonrpc": "2.0", "id": 22, "result": {}})),
        Err(OptionsError::NoPendingRequest)
    );
    assert_eq!(
        tracker.abort_pending_set_mode("idle"),
        Err(OptionsError::NoPendingRequest)
    );
}

#[test]
fn config_option_update_is_strictly_session_scoped_and_updates_model_and_thought_level() {
    let mut tracker =
        SessionOptionsTracker::from_session_result("sess-3", &session_new_result_fixture("sess-3"))
            .expect("init tracker");

    // Foreign session config_option_update is ignored completely.
    let foreign_update = config_option_update_frame(
        "sess-foreign",
        json!([
            {
                "id": "reasoning_effort",
                "name": "Reasoning Effort",
                "category": "thought_level",
                "type": "select",
                "currentValue": "high",
                "options": ["low", "medium", "high"]
            }
        ]),
    );
    assert_eq!(
        tracker
            .ingest_notification(&foreign_update)
            .expect("ignore foreign config update"),
        UpdateDisposition::IgnoredForeignSession {
            session_id: "sess-foreign".into(),
        }
    );
    assert_eq!(
        tracker
            .thought_level_option()
            .expect("unchanged thought_level")
            .current_level
            .as_deref(),
        Some("medium")
    );

    // Unrelated notification method and unrelated session/update kind are ignored cleanly.
    assert_eq!(
        tracker
            .ingest_notification(&json!({
                "jsonrpc": "2.0",
                "method": "notifications/progress",
                "params": { "progress": 50 }
            }))
            .expect("ignore other method"),
        UpdateDisposition::IgnoredOtherMethod {
            method: "notifications/progress".into(),
        }
    );
    assert_eq!(
        tracker
            .ingest_notification(&json!({
                "jsonrpc": "2.0",
                "method": METHOD_SESSION_UPDATE,
                "params": {
                    "sessionId": "sess-3",
                    "update": {
                        "sessionUpdate": "agent_message_chunk",
                        "content": { "type": "text", "text": "hello" }
                    }
                }
            }))
            .expect("ignore agent_message_chunk"),
        UpdateDisposition::IgnoredOtherUpdate {
            kind: "agent_message_chunk".into(),
        }
    );

    // Matching session config_option_update replaces configOptions with new model and thought_level.
    let scoped_update = config_option_update_frame(
        "sess-3",
        json!([
            {
                "id": "model",
                "name": "Model",
                "category": "model",
                "type": "select",
                "currentValue": "gemini-2.5-flash",
                "options": [
                    { "value": "gemini-2.5-pro", "name": "Gemini 2.5 Pro" },
                    { "value": "gemini-2.5-flash", "name": "Gemini 2.5 Flash" }
                ]
            },
            {
                "id": "reasoning_effort",
                "name": "Reasoning Effort",
                "category": "thought_level",
                "type": "select",
                "currentValue": "high",
                "options": [
                    { "value": "low", "name": "Low" },
                    { "value": "medium", "name": "Medium" },
                    { "value": "high", "name": "High" }
                ]
            }
        ]),
    );
    assert_eq!(
        tracker
            .ingest_notification(&scoped_update)
            .expect("apply scoped config_option_update"),
        UpdateDisposition::AppliedConfigOptions {
            option_count: 2,
            model_status: SelectionStatus::Known,
            thought_level_status: SelectionStatus::Known,
        }
    );
    assert_eq!(
        tracker
            .thought_level_option()
            .expect("updated thought_level")
            .current_level
            .as_deref(),
        Some("high")
    );
    assert_eq!(
        tracker
            .model_option()
            .expect("updated model option")
            .current_model_id
            .as_deref(),
        Some("gemini-2.5-flash")
    );
    // Because initial `models` still reports `gemini-2.5-pro` while `configOptions` moved to
    // `gemini-2.5-flash`, `resolved_model()` truthfully surfaces the conflict.
    assert_eq!(
        tracker.models().expect("initial models").current_model_id,
        "gemini-2.5-pro"
    );
    assert_eq!(tracker.config_options().expect("config_options").len(), 2);
    assert_eq!(
        tracker
            .config_option("reasoning_effort")
            .expect("reasoning_effort")
            .current_value
            .as_str(),
        Some("high")
    );
    assert_eq!(
        tracker.resolved_model(),
        ResolvedModelState::Conflict {
            models_current: "gemini-2.5-pro".into(),
            config_option_current: "gemini-2.5-flash".into(),
        }
    );

    // Config-option-only tracker resolves model via ModelSource::ConfigOption.
    let mut config_only = SessionOptionsTracker::new("sess-cfg-only").expect("tracker");
    let _ = config_only
        .ingest_notification(&config_option_update_frame(
            "sess-cfg-only",
            json!([
                {
                    "id": "model",
                    "name": "Model",
                    "category": "model",
                    "type": "select",
                    "currentValue": "gemini-2.5-flash",
                    "options": ["gemini-2.5-pro", "gemini-2.5-flash"]
                }
            ]),
        ))
        .expect("apply config-only model");
    assert_eq!(
        config_only.resolved_model(),
        ResolvedModelState::Known {
            model_id: "gemini-2.5-flash".into(),
            source: ModelSource::ConfigOption,
        }
    );
}

#[test]
fn rejects_mismatched_snapshot_session_id_and_malformed_envelopes() {
    assert!(matches!(
        SessionOptionsTracker::from_session_result(
            "sess-expected",
            &session_new_result_fixture("sess-other")
        ),
        Err(OptionsError::SessionIdMismatch { ref expected, ref actual })
            if expected == "sess-expected" && actual == "sess-other"
    ));

    let mut tracker = SessionOptionsTracker::new("sess-err").expect("tracker");

    // Notification with an `id` field is rejected.
    assert!(matches!(
        tracker.ingest_notification(&json!({
            "jsonrpc": "2.0",
            "id": 1,
            "method": METHOD_SESSION_UPDATE,
            "params": {
                "sessionId": "sess-err",
                "update": {
                    "sessionUpdate": UPDATE_CURRENT_MODE,
                    "currentModeId": "plan"
                }
            }
        })),
        Err(OptionsError::InvalidMessage(_))
    ));

    // Malformed config_option_update missing configOptions array is rejected.
    assert!(matches!(
        tracker.ingest_notification(&json!({
            "jsonrpc": "2.0",
            "method": METHOD_SESSION_UPDATE,
            "params": {
                "sessionId": "sess-err",
                "update": {
                    "sessionUpdate": UPDATE_CONFIG_OPTION
                }
            }
        })),
        Err(OptionsError::InvalidMessage(_))
    ));

    // Response with both result and error is rejected.
    assert!(matches!(
        SetModeResponse::parse_jsonrpc_response(
            &RequestId::Integer(1),
            &json!({
                "jsonrpc": "2.0",
                "id": 1,
                "result": {},
                "error": { "code": -1, "message": "both" }
            })
        ),
        Err(OptionsError::InvalidMessage(_))
    ));

    // Response with neither result nor error is rejected.
    assert!(matches!(
        SetModeResponse::parse_jsonrpc_response(
            &RequestId::Integer(1),
            &json!({
                "jsonrpc": "2.0",
                "id": 1
            })
        ),
        Err(OptionsError::InvalidMessage(_))
    ));
}
