//! Synthetic protocol and local-mock stdio tests for typed ACP session model selection,
//! exact model validation, and readback verification via `AcpOptionsRuntime`.
//!
//! Verification scope: synthetic protocol fixtures and local Python stdio mock processes only.
//! Never invokes `agy` or `antigravity`, never accesses host user sessions or external networks,
//! and makes no live TUI synchrony claim.

#[path = "../src/harnesses/antigravity/interfaces"]
mod interfaces {
    #[allow(dead_code)]
    pub mod acp;
}

#[path = "../src/harnesses/antigravity/bindings"]
mod bindings {
    #[allow(dead_code)]
    pub mod acp_options;
    #[allow(dead_code)]
    pub mod acp_session;
    #[allow(dead_code)]
    pub mod acp_turn;
}

#[allow(dead_code)]
#[path = "../src/harnesses/antigravity/acp_runtime.rs"]
mod acp_runtime;

#[allow(dead_code)]
#[path = "../src/harnesses/antigravity/acp_options_runtime.rs"]
mod acp_options_runtime;

use acp_options_runtime::{
    AcpOptionsRuntime, ModelReadbackVerification, OptionsRuntimeError, ReadbackRequest,
    SetModelGuard, VERIFICATION_SCOPE,
};
use acp_runtime::AcpSessionRuntime;
use bindings::acp_options::{
    METHOD_SESSION_SET_CONFIG_OPTION, METHOD_SESSION_SET_MODEL, ModelSelectionMethod, ModelSource,
    OptionsError, RequestId, ResolvedModelState, SelectionStatus, SessionOptionsTracker,
    SetConfigOptionRequest, SetConfigOptionResponse, SetModelOutcome, SetModelRequest,
    SetModelResponse,
};
use bindings::acp_session::{METHOD_SESSION_LOAD, METHOD_SESSION_RESUME, SessionNewRequest};
use interfaces::acp::Config;
use serde_json::json;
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
fn exact_model_validation_rejects_case_substring_whitespace_and_unknown_catalogs() {
    // Unknown catalog fails closed.
    let mut empty = SessionOptionsTracker::new("ag-sess-empty").unwrap();
    assert!(matches!(
        empty.prepare_set_model(
            RequestId::from(1),
            "gemini-2.5-pro",
            ModelSelectionMethod::model_config(),
            None
        ),
        Err(OptionsError::UnknownModelState { .. })
    ));

    // Catalog with both `models` and `configOptions[category="model"]`.
    let snapshot = json!({
        "sessionId": "ag-sess-1",
        "models": {
            "currentModelId": "gemini-2.5-pro",
            "availableModels": [
                {"modelId": "gemini-2.5-pro", "name": "Gemini 2.5 Pro"},
                {"modelId": "gemini-2.5-flash", "name": "Gemini 2.5 Flash"}
            ]
        },
        "configOptions": [
            {
                "id": "model",
                "name": "Model",
                "category": "model",
                "type": "select",
                "currentValue": "gemini-2.5-pro",
                "options": [
                    {"value": "gemini-2.5-pro", "name": "Gemini 2.5 Pro"},
                    {"value": "gemini-2.5-flash", "name": "Gemini 2.5 Flash"}
                ]
            }
        ]
    });
    let mut tracker = SessionOptionsTracker::from_session_result("ag-sess-1", &snapshot).unwrap();

    // Case mismatch, substring, leading/trailing space, empty string all fail closed.
    for bad in [
        "Gemini-2.5-Pro",
        "gemini-2.5",
        " gemini-2.5-flash",
        "gemini-2.5-flash ",
        "claude-sonnet-4",
    ] {
        assert!(
            matches!(
                tracker.prepare_set_model(
                    RequestId::from(1),
                    bad,
                    ModelSelectionMethod::model_config(),
                    None
                ),
                Err(OptionsError::UnknownModel { .. })
            ),
            "expected UnknownModel for `{bad}`"
        );
    }
    assert!(matches!(
        tracker.prepare_set_model(
            RequestId::from(1),
            "   ",
            ModelSelectionMethod::model_config(),
            None
        ),
        Err(OptionsError::InvalidInput(_))
    ));
    assert!(!tracker.has_pending_set_model());

    // Exact match succeeds via `session/set_config_option`.
    let (method, frame) = tracker
        .prepare_set_model(
            RequestId::from(10),
            "gemini-2.5-flash",
            ModelSelectionMethod::model_config(),
            None,
        )
        .unwrap();
    assert_eq!(
        method,
        ModelSelectionMethod::SetConfigOption {
            config_id: "model".into()
        }
    );
    let (parsed_id, parsed_req) = SetConfigOptionRequest::from_jsonrpc_request(&frame).unwrap();
    assert_eq!(parsed_id, RequestId::Integer(10));
    assert_eq!(parsed_req.session_id, "ag-sess-1");
    assert_eq!(parsed_req.config_id, "model");
    assert_eq!(parsed_req.value, "gemini-2.5-flash");

    // Second concurrent request fails closed.
    assert!(matches!(
        tracker.prepare_set_model(
            RequestId::from(11),
            "gemini-2.5-pro",
            ModelSelectionMethod::model_config(),
            None
        ),
        Err(OptionsError::PendingModelRequestActive { .. })
    ));

    // Response ID mismatch leaves pending request active.
    assert!(matches!(
        tracker.complete_set_model(&json!({"jsonrpc": "2.0", "id": 999, "result": {}})),
        Err(OptionsError::ResponseIdMismatch { .. })
    ));
    assert!(tracker.has_pending_set_model());

    // Valid response confirms the change.
    let outcome = tracker
        .complete_set_model(&json!({
            "jsonrpc": "2.0",
            "id": 10,
            "result": {
                "configOptions": [
                    {
                        "id": "model",
                        "name": "Model",
                        "category": "model",
                        "type": "select",
                        "currentValue": "gemini-2.5-flash",
                        "options": [
                            {"value": "gemini-2.5-pro", "name": "Gemini 2.5 Pro"},
                            {"value": "gemini-2.5-flash", "name": "Gemini 2.5 Flash"}
                        ]
                    }
                ]
            }
        }))
        .unwrap();
    assert_eq!(
        outcome,
        SetModelOutcome::Confirmed {
            model_id: "gemini-2.5-flash".into(),
            method: ModelSelectionMethod::SetConfigOption {
                config_id: "model".into()
            },
            status: SelectionStatus::Known,
        }
    );
    assert!(!tracker.has_pending_set_model());
}

#[test]
fn set_model_and_set_config_option_wire_roundtrip_and_catalog_disagreement() {
    let req = SetModelRequest::new("ag-sess-2", "gemini-2.5-pro").unwrap();
    let frame = req.to_jsonrpc_request(&RequestId::from("req-1"));
    let (id, parsed) = SetModelRequest::from_jsonrpc_request(&frame).unwrap();
    assert_eq!(id, RequestId::String("req-1".into()));
    assert_eq!(parsed, req);

    let resp = SetModelResponse::parse_jsonrpc_response(
        &RequestId::from("req-1"),
        &json!({"jsonrpc": "2.0", "id": "req-1", "result": {}}),
    )
    .unwrap();
    assert!(resp.meta.is_none());

    let cfg_resp = SetConfigOptionResponse::parse_jsonrpc_response(
        &RequestId::from(7),
        &json!({"jsonrpc": "2.0", "id": 7, "result": null}),
    )
    .unwrap();
    assert!(cfg_resp.config_options.is_none());

    // Distinct namespaces between `models.availableModels` (e.g. model+effort IDs) and
    // `configOptions[category="model"]` (base model IDs): default selection uses the single
    // `configOptions` namespace without cross-validating against `models`.
    let distinct_namespaces = json!({
        "sessionId": "ag-sess-3",
        "models": {
            "currentModelId": "gemini-4-neon-high",
            "availableModels": [
                {"modelId": "gemini-4-neon-high", "name": "Gemini 4 Neon High"},
                {"modelId": "gemini-4-neon-low", "name": "Gemini 4 Neon Low"},
                {"modelId": "gemini-4-carbon-medium", "name": "Gemini 4 Carbon Medium"}
            ]
        },
        "configOptions": [
            {
                "id": "model",
                "name": "Model",
                "category": "model",
                "type": "select",
                "currentValue": "gemini-4-neon",
                "options": [
                    {"value": "gemini-4-neon", "name": "Gemini 4 Neon"},
                    {"value": "gemini-4-carbon", "name": "Gemini 4 Carbon"}
                ]
            }
        ]
    });
    let mut tracker =
        SessionOptionsTracker::from_session_result("ag-sess-3", &distinct_namespaces).unwrap();
    // ID from `models` namespace is rejected by `configOptions` namespace.
    assert!(matches!(
        tracker.prepare_set_model(
            RequestId::from(1),
            "gemini-4-neon-low",
            ModelSelectionMethod::model_config(),
            None
        ),
        Err(OptionsError::UnknownModel { .. })
    ));
    // ID from `configOptions` namespace succeeds via `session/set_config_option`.
    let (method, frame) = tracker
        .prepare_set_model(
            RequestId::from(2),
            "gemini-4-carbon",
            ModelSelectionMethod::model_config(),
            None,
        )
        .unwrap();
    assert_eq!(
        method,
        ModelSelectionMethod::SetConfigOption {
            config_id: "model".into()
        }
    );
    let (_, parsed_cfg) = SetConfigOptionRequest::from_jsonrpc_request(&frame).unwrap();
    assert_eq!(parsed_cfg.value, "gemini-4-carbon");
}

#[test]
fn runtime_set_model_via_config_option_with_resume_readback_and_foreign_isolation() {
    assert!(VERIFICATION_SCOPE.contains("synthetic"));
    assert!(VERIFICATION_SCOPE.contains("no live Antigravity CLI"));
    assert!(VERIFICATION_SCOPE.contains("no TUI synchrony"));

    let script = r#"
import json, sys

def send(obj):
    sys.stdout.write(json.dumps(obj) + "\n")
    sys.stdout.flush()

current_model = "gemini-2.5-pro"

def make_models():
    return {
        "currentModelId": current_model,
        "availableModels": [
            {"modelId": "gemini-2.5-pro", "name": "Gemini 2.5 Pro"},
            {"modelId": "gemini-2.5-flash", "name": "Gemini 2.5 Flash"}
        ]
    }

def make_config_options():
    return [
        {
            "id": "model",
            "name": "Model",
            "category": "model",
            "type": "select",
            "currentValue": current_model,
            "options": [
                {"value": "gemini-2.5-pro", "name": "Gemini 2.5 Pro"},
                {"value": "gemini-2.5-flash", "name": "Gemini 2.5 Flash"}
            ]
        }
    ]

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
                    "sessionCapabilities": {"resume": {}, "load": {}, "list": {}, "close": {}}
                }
            }
        })
    elif method == "session/new":
        send({
            "jsonrpc": "2.0",
            "id": req_id,
            "result": {
                "sessionId": "ag-sess-1",
                "models": make_models(),
                "configOptions": make_config_options()
            }
        })
    elif method == "session/set_config_option":
        assert params["sessionId"] == "ag-sess-1"
        assert params["configId"] == "model"
        # Foreign-session notification must be ignored and never mutate this session.
        send({
            "jsonrpc": "2.0",
            "method": "session/update",
            "params": {
                "sessionId": "ag-foreign-999",
                "update": {
                    "sessionUpdate": "config_option_update",
                    "configOptions": [
                        {
                            "id": "model",
                            "name": "Model",
                            "category": "model",
                            "type": "select",
                            "currentValue": "gemini-2.5-pro",
                            "options": [
                                {"value": "gemini-2.5-pro", "name": "Gemini 2.5 Pro"}
                            ]
                        }
                    ]
                }
            }
        })
        current_model = params["value"]
        send({
            "jsonrpc": "2.0",
            "id": req_id,
            "result": {"configOptions": make_config_options()}
        })
    elif method == "session/resume":
        assert params["sessionId"] == "ag-sess-1"
        send({
            "jsonrpc": "2.0",
            "id": req_id,
            "result": {
                "sessionId": "ag-sess-1",
                "models": make_models(),
                "configOptions": make_config_options()
            }
        })
"#;

    let mut runtime =
        AcpSessionRuntime::connect(mock_python_command(script), fast_config()).unwrap();
    let (_, mut options) =
        AcpOptionsRuntime::open_session(&mut runtime, &SessionNewRequest::new("/tmp/workspace"))
            .unwrap();

    // Guarded mismatch fails closed BEFORE any wire traffic.
    let err = options
        .set_model_with_readback(
            &mut runtime,
            "gemini-2.5-flash",
            &SetModelGuard::new(ModelSelectionMethod::model_config())
                .with_expected_current("wrong-model"),
            &ReadbackRequest::resume("ag-sess-1", "/tmp/workspace"),
        )
        .unwrap_err();
    assert!(matches!(
        err,
        OptionsRuntimeError::ExpectedModelMismatch { .. }
    ));

    // Unknown target model fails closed BEFORE any wire traffic.
    let err = options
        .set_model_with_readback(
            &mut runtime,
            "gemini-2.5-FLASH",
            &SetModelGuard::new(ModelSelectionMethod::model_config())
                .with_expected_current("gemini-2.5-pro"),
            &ReadbackRequest::resume("ag-sess-1", "/tmp/workspace"),
        )
        .unwrap_err();
    assert!(matches!(
        err,
        OptionsRuntimeError::Options(OptionsError::UnknownModel { .. })
    ));

    // Exact guarded change succeeds and is verified via `session/resume` readback.
    let report = options
        .set_model_with_available_readback(
            &mut runtime,
            "gemini-2.5-flash",
            &SetModelGuard::new(ModelSelectionMethod::model_config())
                .with_expected_current("gemini-2.5-pro"),
            "/tmp/workspace",
        )
        .unwrap();
    assert!(report.is_verified());
    assert_eq!(report.method.rpc_method(), METHOD_SESSION_SET_CONFIG_OPTION);
    assert_eq!(report.updates.ignored_foreign_session_updates, 1);
    assert_eq!(
        report.readback,
        ModelReadbackVerification::Confirmed {
            model_id: "gemini-2.5-flash".into(),
            source: ModelSource::ConfigOption,
            status: SelectionStatus::Known,
            source_method: METHOD_SESSION_RESUME,
        }
    );
    assert_eq!(
        report.resolved_model,
        ResolvedModelState::Known {
            model_id: "gemini-2.5-flash".into(),
            source: ModelSource::BothAgree,
        }
    );
}

#[test]
fn runtime_set_model_direct_with_load_readback_and_unavailable_readback_truthfulness() {
    // Case 1: Only `models` (no `configOptions`) and only `load` readback (no `resume`).
    let load_only_script = r#"
import json, sys

def send(obj):
    sys.stdout.write(json.dumps(obj) + "\n")
    sys.stdout.flush()

current_model = "gemini-2.5-pro"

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
                    "sessionCapabilities": {"load": {}}
                }
            }
        })
    elif method == "session/new":
        send({
            "jsonrpc": "2.0",
            "id": req_id,
            "result": {
                "sessionId": "ag-sess-load",
                "models": {
                    "currentModelId": current_model,
                    "availableModels": [
                        {"modelId": "gemini-2.5-pro", "name": "Gemini 2.5 Pro"},
                        {"modelId": "gemini-2.5-flash", "name": "Gemini 2.5 Flash"}
                    ]
                }
            }
        })
    elif method == "session/set_model":
        assert params["sessionId"] == "ag-sess-load"
        current_model = params["modelId"]
        send({"jsonrpc": "2.0", "id": req_id, "result": {}})
    elif method == "session/load":
        assert params["sessionId"] == "ag-sess-load"
        send({
            "jsonrpc": "2.0",
            "id": req_id,
            "result": {
                "sessionId": "ag-sess-load",
                "models": {
                    "currentModelId": current_model,
                    "availableModels": [
                        {"modelId": "gemini-2.5-pro", "name": "Gemini 2.5 Pro"},
                        {"modelId": "gemini-2.5-flash", "name": "Gemini 2.5 Flash"}
                    ]
                }
            }
        })
"#;

    let mut rt =
        AcpSessionRuntime::connect(mock_python_command(load_only_script), fast_config()).unwrap();
    let (_, mut opts) =
        AcpOptionsRuntime::open_session(&mut rt, &SessionNewRequest::new("/tmp/workspace"))
            .unwrap();
    let report = opts
        .set_model_with_available_readback(
            &mut rt,
            "gemini-2.5-flash",
            &SetModelGuard::new(ModelSelectionMethod::SetModel),
            "/tmp/workspace",
        )
        .unwrap();
    assert_eq!(report.method.rpc_method(), METHOD_SESSION_SET_MODEL);
    assert!(matches!(
        report.outcome,
        SetModelOutcome::AcceptedUnconfirmed { .. }
    ));
    assert_eq!(
        report.readback,
        ModelReadbackVerification::Confirmed {
            model_id: "gemini-2.5-flash".into(),
            source: ModelSource::SessionModels,
            status: SelectionStatus::Known,
            source_method: METHOD_SESSION_LOAD,
        }
    );
    assert!(report.is_verified());

    // Case 2: Neither `resume` nor `load` advertised; `session/set_model` returns `{}` with no
    // notification => `readback` is `Unavailable` and `is_verified()` is `false` (truthful!).
    let no_readback_script = r#"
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
                "agentInfo": {"name": "Antigravity ACP Server", "version": "1.5.31"},
                "agentCapabilities": {"sessionCapabilities": {}}
            }
        })
    elif method == "session/new":
        send({
            "jsonrpc": "2.0",
            "id": req_id,
            "result": {
                "sessionId": "ag-sess-noread",
                "models": {
                    "currentModelId": "gemini-2.5-pro",
                    "availableModels": [
                        {"modelId": "gemini-2.5-pro", "name": "Gemini 2.5 Pro"},
                        {"modelId": "gemini-2.5-flash", "name": "Gemini 2.5 Flash"}
                    ]
                }
            }
        })
    elif method == "session/set_model":
        send({"jsonrpc": "2.0", "id": req_id, "result": {}})
"#;

    let mut rt2 =
        AcpSessionRuntime::connect(mock_python_command(no_readback_script), fast_config()).unwrap();
    let (_, mut opts2) =
        AcpOptionsRuntime::open_session(&mut rt2, &SessionNewRequest::new("/tmp/workspace"))
            .unwrap();
    let report2 = opts2
        .set_model_with_available_readback(
            &mut rt2,
            "gemini-2.5-flash",
            &SetModelGuard::new(ModelSelectionMethod::SetModel),
            "/tmp/workspace",
        )
        .unwrap();
    assert!(matches!(
        report2.readback,
        ModelReadbackVerification::Unavailable { .. }
    ));
    assert!(!report2.is_verified());
}

#[test]
fn runtime_set_model_readback_mismatch_conflict_unknown_and_rpc_rejection() {
    let script = r#"
import json, sys

def send(obj):
    sys.stdout.write(json.dumps(obj) + "\n")
    sys.stdout.flush()

step = 0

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
                "agentCapabilities": {"sessionCapabilities": {"resume": {}}}
            }
        })
    elif method == "session/new":
        send({
            "jsonrpc": "2.0",
            "id": req_id,
            "result": {
                "sessionId": "ag-sess-edge",
                "models": {
                    "currentModelId": "gemini-2.5-pro",
                    "availableModels": [
                        {"modelId": "gemini-2.5-pro", "name": "Gemini 2.5 Pro"},
                        {"modelId": "gemini-2.5-flash", "name": "Gemini 2.5 Flash"}
                    ]
                },
                "configOptions": [
                    {
                        "id": "model",
                        "name": "Model",
                        "category": "model",
                        "type": "select",
                        "currentValue": "gemini-2.5-pro",
                        "options": [
                            {"value": "gemini-2.5-pro", "name": "Gemini 2.5 Pro"},
                            {"value": "gemini-2.5-flash", "name": "Gemini 2.5 Flash"}
                        ]
                    }
                ]
            }
        })
    elif method == "session/set_config_option":
        step += 1
        if step == 4:
            send({
                "jsonrpc": "2.0",
                "id": req_id,
                "error": {"code": -32602, "message": "model change denied"}
            })
        else:
            send({
                "jsonrpc": "2.0",
                "id": req_id,
                "result": {
                    "configOptions": [
                        {
                            "id": "model",
                            "name": "Model",
                            "category": "model",
                            "type": "select",
                            "currentValue": params["value"],
                            "options": [
                                {"value": "gemini-2.5-pro", "name": "Gemini 2.5 Pro"},
                                {"value": "gemini-2.5-flash", "name": "Gemini 2.5 Flash"}
                            ]
                        }
                    ]
                }
            })
    elif method == "session/resume":
        if step == 1:
            # Mismatch: readback configOptions still reports old model.
            send({
                "jsonrpc": "2.0",
                "id": req_id,
                "result": {
                    "sessionId": "ag-sess-edge",
                    "configOptions": [
                        {
                            "id": "model",
                            "name": "Model",
                            "category": "model",
                            "type": "select",
                            "currentValue": "gemini-2.5-pro",
                            "options": [
                                {"value": "gemini-2.5-pro", "name": "Gemini 2.5 Pro"},
                                {"value": "gemini-2.5-flash", "name": "Gemini 2.5 Flash"}
                            ]
                        }
                    ]
                }
            })
        elif step == 2:
            # ModelUnknown: readback omits configOptions (even if models is present).
            send({
                "jsonrpc": "2.0",
                "id": req_id,
                "result": {
                    "sessionId": "ag-sess-edge",
                    "models": {
                        "currentModelId": "gemini-2.5-pro",
                        "availableModels": [
                            {"modelId": "gemini-2.5-pro", "name": "Gemini 2.5 Pro"},
                            {"modelId": "gemini-2.5-flash", "name": "Gemini 2.5 Flash"}
                        ]
                    }
                }
            })
        elif step == 3:
            # ModelUnknown: readback omits both models and configOptions.
            send({
                "jsonrpc": "2.0",
                "id": req_id,
                "result": {"sessionId": "ag-sess-edge"}
            })
"#;

    let mut rt = AcpSessionRuntime::connect(mock_python_command(script), fast_config()).unwrap();
    let (_, mut opts) =
        AcpOptionsRuntime::open_session(&mut rt, &SessionNewRequest::new("/tmp/workspace"))
            .unwrap();
    let rb = ReadbackRequest::resume("ag-sess-edge", "/tmp/workspace");

    // 1. Mismatch on readback -> not verified.
    let r1 = opts
        .set_model_with_readback(
            &mut rt,
            "gemini-2.5-flash",
            &SetModelGuard::new(ModelSelectionMethod::model_config()),
            &rb,
        )
        .unwrap();
    assert!(matches!(
        r1.readback,
        ModelReadbackVerification::Mismatch { .. }
    ));
    assert!(!r1.is_verified());

    // 2. Omitted matching namespace (`configOptions`) on readback -> ModelUnknown, not verified.
    let r2 = opts
        .set_model_with_readback(
            &mut rt,
            "gemini-2.5-flash",
            &SetModelGuard::new(ModelSelectionMethod::model_config()),
            &rb,
        )
        .unwrap();
    assert!(matches!(
        r2.readback,
        ModelReadbackVerification::ModelUnknown { .. }
    ));
    assert!(!r2.is_verified());

    // 3. Omitted model state on readback -> ModelUnknown, not falsely confirmed from cache!
    let r3 = opts
        .set_model_with_readback(
            &mut rt,
            "gemini-2.5-flash",
            &SetModelGuard::new(ModelSelectionMethod::model_config()),
            &rb,
        )
        .unwrap();
    assert!(matches!(
        r3.readback,
        ModelReadbackVerification::ModelUnknown { .. }
    ));
    assert!(!r3.is_verified());

    // 4. RPC error -> Rejected, readback Skipped, not verified.
    let r4 = opts
        .set_model_with_readback(
            &mut rt,
            "gemini-2.5-flash",
            &SetModelGuard::new(ModelSelectionMethod::model_config()),
            &rb,
        )
        .unwrap();
    assert!(matches!(r4.outcome, SetModelOutcome::Rejected { .. }));
    assert!(matches!(
        r4.readback,
        ModelReadbackVerification::Skipped { .. }
    ));
    assert!(!r4.is_verified());
}

#[test]
fn runtime_distinct_config_options_and_models_namespaces_select_and_readback_cleanly() {
    let script = r#"
import json, sys

def send(obj):
    sys.stdout.write(json.dumps(obj) + "\n")
    sys.stdout.flush()

cfg_model = "gemini-4-neon"
models_current = "gemini-4-neon-high"

def make_models():
    return {
        "currentModelId": models_current,
        "availableModels": [
            {"modelId": "gemini-4-neon-high", "name": "Gemini 4 Neon High"},
            {"modelId": "gemini-4-neon-low", "name": "Gemini 4 Neon Low"},
            {"modelId": "gemini-4-carbon-medium", "name": "Gemini 4 Carbon Medium"},
            {"modelId": "gemini-4-carbon-high", "name": "Gemini 4 Carbon High"},
            {"modelId": "gemini-4-carbon-low", "name": "Gemini 4 Carbon Low"}
        ]
    }

def make_config_options():
    return [
        {
            "id": "model",
            "name": "Model",
            "category": "model",
            "type": "select",
            "currentValue": cfg_model,
            "options": [
                {"value": "gemini-4-neon", "name": "Gemini 4 Neon"},
                {"value": "gemini-4-carbon", "name": "Gemini 4 Carbon"}
            ]
        }
    ]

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
                "agentCapabilities": {"sessionCapabilities": {"resume": {}}}
            }
        })
    elif method == "session/new":
        send({
            "jsonrpc": "2.0",
            "id": req_id,
            "result": {
                "sessionId": "ag-sess-ns",
                "models": make_models(),
                "configOptions": make_config_options()
            }
        })
    elif method == "session/set_config_option":
        assert params["configId"] == "model"
        cfg_model = params["value"]
        models_current = f"{cfg_model}-medium"
        send({
            "jsonrpc": "2.0",
            "id": req_id,
            "result": {"configOptions": make_config_options()}
        })
    elif method == "session/set_model":
        models_current = params["modelId"]
        cfg_model = "gemini-4-neon" if models_current.startswith("gemini-4-neon") else "gemini-4-carbon"
        send({"jsonrpc": "2.0", "id": req_id, "result": {}})
    elif method == "session/resume":
        send({
            "jsonrpc": "2.0",
            "id": req_id,
            "result": {
                "sessionId": "ag-sess-ns",
                "models": make_models(),
                "configOptions": make_config_options()
            }
        })
"#;

    let mut rt = AcpSessionRuntime::connect(mock_python_command(script), fast_config()).unwrap();
    let (_, mut opts) =
        AcpOptionsRuntime::open_session(&mut rt, &SessionNewRequest::new("/tmp/workspace"))
            .unwrap();

    // 1. Selected namespace (`configOptions`): rejects `models`-namespace ID before wire traffic.
    let err = opts
        .set_model_with_available_readback(
            &mut rt,
            "gemini-4-neon-low",
            &SetModelGuard::new(ModelSelectionMethod::model_config()),
            "/tmp/workspace",
        )
        .unwrap_err();
    assert!(matches!(
        err,
        OptionsRuntimeError::Options(OptionsError::UnknownModel { .. })
    ));

    // 2. Selected namespace (`configOptions`): guarded change with base model ID succeeds and
    //    confirms on readback even though `models.currentModelId` is `"gemini-4-carbon-medium"`.
    let r1 = opts
        .set_model_with_available_readback(
            &mut rt,
            "gemini-4-carbon",
            &SetModelGuard::new(ModelSelectionMethod::model_config())
                .with_expected_current("gemini-4-neon"),
            "/tmp/workspace",
        )
        .unwrap();
    assert!(r1.is_verified());
    assert_eq!(r1.method.rpc_method(), METHOD_SESSION_SET_CONFIG_OPTION);
    assert_eq!(
        r1.readback,
        ModelReadbackVerification::Confirmed {
            model_id: "gemini-4-carbon".into(),
            source: ModelSource::ConfigOption,
            status: SelectionStatus::Known,
            source_method: METHOD_SESSION_RESUME,
        }
    );

    // 3. Explicit `SetModel` namespace: guarded change with model+effort ID succeeds and
    //    confirms on readback against `models.currentModelId`.
    let r2 = opts
        .set_model_with_available_readback(
            &mut rt,
            "gemini-4-neon-low",
            &SetModelGuard::new(ModelSelectionMethod::SetModel)
                .with_expected_current("gemini-4-carbon-medium"),
            "/tmp/workspace",
        )
        .unwrap();
    assert!(r2.is_verified());
    assert_eq!(r2.method.rpc_method(), METHOD_SESSION_SET_MODEL);
    assert_eq!(
        r2.readback,
        ModelReadbackVerification::Confirmed {
            model_id: "gemini-4-neon-low".into(),
            source: ModelSource::SessionModels,
            status: SelectionStatus::Known,
            source_method: METHOD_SESSION_RESUME,
        }
    );
}
