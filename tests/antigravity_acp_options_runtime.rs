//! Synthetic local-mock integration tests connecting `capabilities::acp_options` to
//! `acp_runtime::AcpSessionRuntime` via `acp_options_runtime::AcpOptionsRuntime`.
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
    AcpOptionsRuntime, OptionsRuntimeError, ReadbackRequest, ReadbackVerification, SetModeGuard,
    VERIFICATION_SCOPE,
};
use acp_runtime::{AcpRuntimeError, AcpSessionRuntime};
use capabilities::acp_options::{
    ModelSource, OptionsError, ResolvedModelState, SelectionStatus, SetModeOutcome,
    UpdateDisposition,
};
use capabilities::acp_session::{
    AcpSessionError, METHOD_SESSION_LOAD, METHOD_SESSION_RESUME, SessionCapability,
    SessionLoadRequest, SessionNewRequest,
};
use capabilities::acp_turn::PromptRequest;
use interfaces::acp::Config;
use serde_json::{Map, Value};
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
fn guarded_set_mode_confirmed_with_resume_readback_and_foreign_update_isolation() {
    assert!(VERIFICATION_SCOPE.contains("synthetic"));
    assert!(VERIFICATION_SCOPE.contains("no live Antigravity CLI"));
    assert!(VERIFICATION_SCOPE.contains("no TUI synchrony"));

    let script = r#"
import json, sys

def send(obj):
    sys.stdout.write(json.dumps(obj) + "\n")
    sys.stdout.flush()

mode = "code"
thought = "medium"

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
                "models": {
                    "currentModelId": "gemini-2.5-pro",
                    "availableModels": [
                        {"modelId": "gemini-2.5-pro", "name": "Gemini 2.5 Pro"}
                    ]
                },
                "modes": {
                    "currentModeId": mode,
                    "availableModes": [
                        {"id": "code", "name": "Code"},
                        {"id": "plan", "name": "Plan"}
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
                            {"value": "gemini-2.5-pro", "name": "Gemini 2.5 Pro"}
                        ]
                    },
                    {
                        "id": "thought",
                        "name": "Thought Level",
                        "category": "thought_level",
                        "type": "select",
                        "currentValue": thought,
                        "options": ["low", "medium", "high"]
                    }
                ]
            }
        })
    elif method == "session/set_mode":
        assert params["sessionId"] == "ag-sess-1"
        assert params["modeId"] == "plan"
        assert params.get("_meta") == {"reason": "planning"}
        mode = params["modeId"]
        thought = "high"
        # Foreign-session update must be ignored.
        send({
            "jsonrpc": "2.0",
            "method": "session/update",
            "params": {
                "sessionId": "ag-sess-foreign",
                "update": {
                    "sessionUpdate": "current_mode_update",
                    "currentModeId": "code"
                }
            }
        })
        # Matching-session updates must be applied.
        send({
            "jsonrpc": "2.0",
            "method": "session/update",
            "params": {
                "sessionId": "ag-sess-1",
                "update": {
                    "sessionUpdate": "current_mode_update",
                    "currentModeId": mode
                }
            }
        })
        send({
            "jsonrpc": "2.0",
            "method": "session/update",
            "params": {
                "sessionId": "ag-sess-1",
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
                        },
                        {
                            "id": "thought",
                            "name": "Thought Level",
                            "category": "thought_level",
                            "type": "select",
                            "currentValue": thought,
                            "options": ["low", "medium", "high"]
                        }
                    ]
                }
            }
        })
        send({"jsonrpc": "2.0", "id": req_id, "result": {}})
    elif method == "session/resume":
        assert params["sessionId"] == "ag-sess-1"
        send({
            "jsonrpc": "2.0",
            "id": req_id,
            "result": {
                "sessionId": "ag-sess-1",
                "modes": {
                    "currentModeId": mode,
                    "availableModes": [
                        {"id": "code", "name": "Code"},
                        {"id": "plan", "name": "Plan"}
                    ]
                },
                "models": {
                    "currentModelId": "gemini-2.5-pro",
                    "availableModels": [
                        {"modelId": "gemini-2.5-pro", "name": "Gemini 2.5 Pro"}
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
                            {"value": "gemini-2.5-pro", "name": "Gemini 2.5 Pro"}
                        ]
                    },
                    {
                        "id": "thought",
                        "name": "Thought Level",
                        "category": "thought_level",
                        "type": "select",
                        "currentValue": thought,
                        "options": ["low", "medium", "high"]
                    }
                ]
            }
        })
"#;

    let mut runtime = AcpSessionRuntime::connect(mock_python_command(script), fast_config())
        .expect("connect mock ACP runtime");
    let (created, mut options) =
        AcpOptionsRuntime::open_session(&mut runtime, &SessionNewRequest::new("/tmp/ws-mode"))
            .expect("open session");

    assert_eq!(created.session_id, "ag-sess-1");
    assert_eq!(options.current_mode_id(), Some("code"));
    assert_eq!(options.mode_selection_status(), SelectionStatus::Known);
    assert_eq!(
        options.resolved_model(),
        ResolvedModelState::Known {
            model_id: "gemini-2.5-pro".into(),
            source: ModelSource::BothAgree,
        }
    );
    assert_eq!(
        options
            .thought_level_option()
            .unwrap()
            .current_level
            .as_deref(),
        Some("medium")
    );

    let mut meta = Map::new();
    meta.insert("reason".into(), Value::String("planning".into()));
    let guard = SetModeGuard::expect_current("code").with_meta(meta);
    let readback = ReadbackRequest::resume("ag-sess-1", "/tmp/ws-mode");

    let report = options
        .set_mode_with_readback(&mut runtime, "plan", &guard, &readback)
        .expect("guarded set_mode with readback");

    assert!(report.is_verified());
    assert_eq!(
        report.outcome,
        SetModeOutcome::Confirmed {
            mode_id: "plan".into(),
            status: SelectionStatus::Known,
        }
    );
    assert_eq!(
        report.readback,
        ReadbackVerification::Confirmed {
            mode_id: "plan".into(),
            status: SelectionStatus::Known,
            source_method: METHOD_SESSION_RESUME,
        }
    );
    assert_eq!(report.updates.ignored_foreign_session_updates, 1);
    assert_eq!(report.updates.applied_mode_updates, 1);
    assert_eq!(report.updates.applied_config_option_updates, 1);
    assert_eq!(options.current_mode_id(), Some("plan"));
    assert_eq!(
        options
            .thought_level_option()
            .unwrap()
            .current_level
            .as_deref(),
        Some("high")
    );

    let status = runtime.shutdown().expect("shutdown");
    assert!(status.success());
}

#[test]
fn guarded_set_mode_fails_closed_before_wire_traffic_on_precondition_violations() {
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
                "sessionId": "ag-sess-guard",
                "modes": {
                    "currentModeId": "code",
                    "availableModes": [
                        {"id": "code", "name": "Code"},
                        {"id": "plan", "name": "Plan"}
                    ]
                }
            }
        })
    elif method == "session/set_mode":
        # Must never be reached by any guarded precondition failure.
        raise SystemExit(99)
"#;

    let mut runtime = AcpSessionRuntime::connect(mock_python_command(script), fast_config())
        .expect("connect mock ACP runtime");

    // 1. Unknown mode catalog must fail closed before wire traffic.
    let mut untracked = AcpOptionsRuntime::new("ag-sess-unknown").expect("new tracker");
    let err = untracked
        .set_mode(&mut runtime, "plan", &SetModeGuard::new())
        .expect_err("unknown mode catalog must fail closed");
    assert!(matches!(
        err,
        OptionsRuntimeError::Options(OptionsError::UnknownModeState { ref session_id })
            if session_id == "ag-sess-unknown"
    ));

    // Seed known session.
    let (_created, mut options) =
        AcpOptionsRuntime::open_session(&mut runtime, &SessionNewRequest::new("/tmp/ws-guard"))
            .expect("open session");

    // 2. Unlisted target mode must fail closed before wire traffic.
    let err = options
        .set_mode(&mut runtime, "turbo", &SetModeGuard::new())
        .expect_err("unlisted target mode must fail closed");
    assert!(matches!(
        err,
        OptionsRuntimeError::Options(OptionsError::UnknownMode { ref requested, .. })
            if requested == "turbo"
    ));

    // 3. Expected current mode mismatch must fail closed before wire traffic.
    let err = options
        .set_mode(&mut runtime, "plan", &SetModeGuard::expect_current("plan"))
        .expect_err("expected current mode mismatch must fail closed");
    assert!(matches!(
        err,
        OptionsRuntimeError::ExpectedModeMismatch {
            ref session_id,
            ref expected,
            ref actual,
        } if session_id == "ag-sess-guard"
            && expected == "plan"
            && actual.as_deref() == Some("code")
    ));

    // 4. Readback session ID mismatch must fail closed before sending session/set_mode.
    let wrong_readback = ReadbackRequest::load("ag-sess-other", "/tmp/ws-guard");
    let err = options
        .set_mode_with_readback(&mut runtime, "plan", &SetModeGuard::new(), &wrong_readback)
        .expect_err("mismatched readback session id must fail closed");
    assert!(matches!(
        err,
        OptionsRuntimeError::Options(OptionsError::SessionIdMismatch { .. })
    ));

    // 5. Unsupported readback capability (resume not advertised) must fail closed before set_mode.
    let unsupported_readback = ReadbackRequest::resume("ag-sess-guard", "/tmp/ws-guard");
    let err = options
        .set_mode_with_readback(
            &mut runtime,
            "plan",
            &SetModeGuard::new(),
            &unsupported_readback,
        )
        .expect_err("unsupported readback capability must fail closed");
    assert!(matches!(
        err,
        OptionsRuntimeError::Runtime(AcpRuntimeError::Session(
            AcpSessionError::UnsupportedCapability(SessionCapability::Resume)
        ))
    ));

    let status = runtime.shutdown().expect("shutdown");
    assert!(status.success(), "mock must not have received set_mode");
}

#[test]
fn accepted_unconfirmed_set_mode_reconciles_truthfully_across_readback_outcomes() {
    let script = r#"
import json, sys

def send(obj):
    sys.stdout.write(json.dumps(obj) + "\n")
    sys.stdout.flush()

resume_count = 0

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
                "agentCapabilities": {
                    "sessionCapabilities": {"resume": {}}
                }
            }
        })
    elif method == "session/new":
        send({
            "jsonrpc": "2.0",
            "id": req_id,
            "result": {
                "sessionId": "ag-sess-rb",
                "modes": {
                    "currentModeId": "code",
                    "availableModes": [
                        {"id": "code", "name": "Code"},
                        {"id": "plan", "name": "Plan"}
                    ]
                }
            }
        })
    elif method == "session/set_mode":
        # Deliberately emit ONLY a foreign-session update and no matching current_mode_update.
        send({
            "jsonrpc": "2.0",
            "method": "session/update",
            "params": {
                "sessionId": "ag-sess-other",
                "update": {
                    "sessionUpdate": "current_mode_update",
                    "currentModeId": "plan"
                }
            }
        })
        send({"jsonrpc": "2.0", "id": req_id, "result": {}})
    elif method == "session/resume":
        resume_count += 1
        if resume_count == 1:
            # Readback confirms mode changed to plan.
            send({
                "jsonrpc": "2.0",
                "id": req_id,
                "result": {
                    "sessionId": "ag-sess-rb",
                    "modes": {
                        "currentModeId": "plan",
                        "availableModes": [
                            {"id": "code", "name": "Code"},
                            {"id": "plan", "name": "Plan"}
                        ]
                    }
                }
            })
        elif resume_count == 2:
            # Readback reveals server kept mode as plan even though code was requested.
            send({
                "jsonrpc": "2.0",
                "id": req_id,
                "result": {
                    "sessionId": "ag-sess-rb",
                    "modes": {
                        "currentModeId": "plan",
                        "availableModes": [
                            {"id": "code", "name": "Code"},
                            {"id": "plan", "name": "Plan"}
                        ]
                    }
                }
            })
        else:
            # Readback omits modes -> ModeUnknown.
            send({
                "jsonrpc": "2.0",
                "id": req_id,
                "result": {
                    "sessionId": "ag-sess-rb"
                }
            })
"#;

    let mut runtime = AcpSessionRuntime::connect(mock_python_command(script), fast_config())
        .expect("connect mock ACP runtime");
    let (_created, mut options) =
        AcpOptionsRuntime::open_session(&mut runtime, &SessionNewRequest::new("/tmp/ws-rb"))
            .expect("open session");

    let readback = ReadbackRequest::resume("ag-sess-rb", "/tmp/ws-rb");

    // Case 1: AcceptedUnconfirmed (foreign update ignored) + readback Confirmed => verified.
    let report1 = options
        .set_mode_with_readback(&mut runtime, "plan", &SetModeGuard::new(), &readback)
        .expect("set_mode + readback confirm");
    assert_eq!(
        report1.outcome,
        SetModeOutcome::AcceptedUnconfirmed {
            requested_mode_id: "plan".into(),
            last_observed_mode_id: Some("code".into()),
        }
    );
    assert_eq!(report1.updates.ignored_foreign_session_updates, 1);
    assert_eq!(
        report1.readback,
        ReadbackVerification::Confirmed {
            mode_id: "plan".into(),
            status: SelectionStatus::Known,
            source_method: METHOD_SESSION_RESUME,
        }
    );
    assert!(report1.is_verified());

    // Case 2: AcceptedUnconfirmed + readback Mismatch => NOT verified.
    let report2 = options
        .set_mode_with_readback(&mut runtime, "code", &SetModeGuard::new(), &readback)
        .expect("set_mode + readback mismatch");
    assert_eq!(
        report2.readback,
        ReadbackVerification::Mismatch {
            expected: "code".into(),
            observed: "plan".into(),
            status: SelectionStatus::Known,
            source_method: METHOD_SESSION_RESUME,
        }
    );
    assert!(!report2.is_verified());

    // Case 3: AcceptedUnconfirmed + readback omits modes => ModeUnknown, NOT verified.
    let report3 = options
        .set_mode_with_readback(&mut runtime, "code", &SetModeGuard::new(), &readback)
        .expect("set_mode + readback unknown");
    assert_eq!(
        report3.readback,
        ReadbackVerification::ModeUnknown {
            expected: "code".into(),
            source_method: METHOD_SESSION_RESUME,
        }
    );
    assert!(!report3.is_verified());

    let status = runtime.shutdown().expect("shutdown");
    assert!(status.success());
}

#[test]
fn rejected_observed_different_and_malformed_updates_fail_truthfully_without_wedging_tracker() {
    let script = r#"
import json, sys

def send(obj):
    sys.stdout.write(json.dumps(obj) + "\n")
    sys.stdout.flush()

set_mode_calls = 0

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
                "agentCapabilities": {
                    "sessionCapabilities": {"resume": {}}
                }
            }
        })
    elif method == "session/new":
        send({
            "jsonrpc": "2.0",
            "id": req_id,
            "result": {
                "sessionId": "ag-sess-err",
                "modes": {
                    "currentModeId": "code",
                    "availableModes": [
                        {"id": "code", "name": "Code"},
                        {"id": "plan", "name": "Plan"},
                        {"id": "review", "name": "Review"}
                    ]
                }
            }
        })
    elif method == "session/set_mode":
        set_mode_calls += 1
        if set_mode_calls == 1:
            # RPC error rejection.
            send({
                "jsonrpc": "2.0",
                "id": req_id,
                "error": {"code": -32602, "message": "mode locked by policy"}
            })
        elif set_mode_calls == 2:
            # Server emits a different mode than requested.
            send({
                "jsonrpc": "2.0",
                "method": "session/update",
                "params": {
                    "sessionId": "ag-sess-err",
                    "update": {
                        "sessionUpdate": "current_mode_update",
                        "currentModeId": "review"
                    }
                }
            })
            send({"jsonrpc": "2.0", "id": req_id, "result": {}})
        elif set_mode_calls == 3:
            # Malformed session/update (empty currentModeId) must fail closed and clear pending.
            send({
                "jsonrpc": "2.0",
                "method": "session/update",
                "params": {
                    "sessionId": "ag-sess-err",
                    "update": {
                        "sessionUpdate": "current_mode_update",
                        "currentModeId": ""
                    }
                }
            })
            send({"jsonrpc": "2.0", "id": req_id, "result": {}})
        else:
            # Follow-up valid set_mode proves tracker was not wedged.
            send({
                "jsonrpc": "2.0",
                "method": "session/update",
                "params": {
                    "sessionId": "ag-sess-err",
                    "update": {
                        "sessionUpdate": "current_mode_update",
                        "currentModeId": "plan"
                    }
                }
            })
            send({"jsonrpc": "2.0", "id": req_id, "result": {}})
    elif method == "session/resume":
        raise SystemExit(88)
"#;

    let mut runtime = AcpSessionRuntime::connect(mock_python_command(script), fast_config())
        .expect("connect mock ACP runtime");
    let (_created, mut options) =
        AcpOptionsRuntime::open_session(&mut runtime, &SessionNewRequest::new("/tmp/ws-err"))
            .expect("open session");

    // 1. Rejected -> readback skipped, mode unchanged.
    let readback = ReadbackRequest::resume("ag-sess-err", "/tmp/ws-err");
    let rejected = options
        .set_mode_with_readback(&mut runtime, "plan", &SetModeGuard::new(), &readback)
        .expect("rejected outcome");
    assert!(matches!(
        rejected.outcome,
        SetModeOutcome::Rejected { ref requested_mode_id, ref error }
            if requested_mode_id == "plan" && error.code == -32602
    ));
    assert!(matches!(
        rejected.readback,
        ReadbackVerification::Skipped { .. }
    ));
    assert!(!rejected.is_verified());
    assert_eq!(options.current_mode_id(), Some("code"));

    // 2. ObservedDifferentMode -> NOT verified, tracker reflects observed mode.
    let different = options
        .set_mode(&mut runtime, "plan", &SetModeGuard::new())
        .expect("observed different outcome");
    assert_eq!(
        different.outcome,
        SetModeOutcome::ObservedDifferentMode {
            requested_mode_id: "plan".into(),
            observed_mode_id: "review".into(),
            status: SelectionStatus::Known,
        }
    );
    assert!(!different.is_verified());
    assert_eq!(options.current_mode_id(), Some("review"));

    // 3. Malformed notification -> Err(OptionsError::InvalidMessage), pending cleared.
    let err = options
        .set_mode(&mut runtime, "plan", &SetModeGuard::new())
        .expect_err("malformed update must fail closed");
    assert!(matches!(
        err,
        OptionsRuntimeError::Options(OptionsError::InvalidMessage(_))
    ));
    assert!(!options.tracker().has_pending_set_mode());

    // 4. Subsequent valid set_mode succeeds cleanly.
    let ok = options
        .set_mode(&mut runtime, "plan", &SetModeGuard::new())
        .expect("subsequent set_mode after malformed error");
    assert!(ok.is_verified());
    assert_eq!(options.current_mode_id(), Some("plan"));

    let status = runtime.shutdown().expect("shutdown");
    assert!(status.success());
}

#[test]
fn set_mode_eof_reports_truthful_unknown_outcome() {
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
                "agentInfo": {"name": "Antigravity ACP Server", "version": "1.5.31"},
                "agentCapabilities": {"sessionCapabilities": {"resume": {}}}
            }
        })
    elif method == "session/new":
        send({
            "jsonrpc": "2.0",
            "id": req_id,
            "result": {
                "sessionId": "ag-sess-eof",
                "modes": {
                    "currentModeId": "code",
                    "availableModes": [
                        {"id": "code", "name": "Code"},
                        {"id": "plan", "name": "Plan"}
                    ]
                }
            }
        })
    elif method == "session/set_mode":
        # Close stdout immediately without replying.
        sys.exit(0)
"#;

    let mut runtime = AcpSessionRuntime::connect(mock_python_command(script), fast_config())
        .expect("connect mock ACP runtime");
    let (_created, mut options) =
        AcpOptionsRuntime::open_session(&mut runtime, &SessionNewRequest::new("/tmp/ws-eof"))
            .expect("open session");

    let readback = ReadbackRequest::resume("ag-sess-eof", "/tmp/ws-eof");
    let report = options
        .set_mode_with_readback(&mut runtime, "plan", &SetModeGuard::new(), &readback)
        .expect("EOF produces truthful Unknown outcome");

    assert!(matches!(
        report.outcome,
        SetModeOutcome::Unknown { ref requested_mode_id, .. } if requested_mode_id == "plan"
    ));
    assert!(matches!(
        report.readback,
        ReadbackVerification::Skipped { .. }
    ));
    assert!(!report.is_verified());
    assert!(!options.tracker().has_pending_set_mode());

    let _ = runtime.shutdown();
}

#[test]
fn load_session_replay_turn_sync_and_load_readback_connect_end_to_end() {
    let script = r#"
import json, sys

def send(obj):
    sys.stdout.write(json.dumps(obj) + "\n")
    sys.stdout.flush()

mode = "code"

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
                "agentCapabilities": {"sessionCapabilities": {"load": {}}}
            }
        })
    elif method == "session/load":
        sid = params["sessionId"]
        send({
            "jsonrpc": "2.0",
            "method": "session/update",
            "params": {
                "sessionId": sid,
                "update": {
                    "sessionUpdate": "current_mode_update",
                    "currentModeId": mode
                }
            }
        })
        send({
            "jsonrpc": "2.0",
            "id": req_id,
            "result": {
                "sessionId": sid,
                "modes": {
                    "currentModeId": mode,
                    "availableModes": [
                        {"id": "code", "name": "Code"},
                        {"id": "plan", "name": "Plan"}
                    ]
                }
            }
        })
    elif method == "session/prompt":
        sid = params["sessionId"]
        mode = "plan"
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
                    "sessionUpdate": "config_option_update",
                    "configOptions": [
                        {
                            "id": "thought",
                            "name": "Thought",
                            "category": "thought_level",
                            "type": "select",
                            "currentValue": "high",
                            "options": ["low", "high"]
                        }
                    ]
                }
            }
        })
        send({
            "jsonrpc": "2.0",
            "id": req_id,
            "result": {"stopReason": "end_turn"}
        })
    elif method == "session/set_mode":
        mode = params["modeId"]
        send({"jsonrpc": "2.0", "id": req_id, "result": {}})
"#;

    let mut runtime = AcpSessionRuntime::connect(mock_python_command(script), fast_config())
        .expect("connect mock ACP runtime");

    let (_loaded, mut options, replayed) = AcpOptionsRuntime::load_session(
        &mut runtime,
        &SessionLoadRequest::new("ag-sess-load", "/tmp/ws-load"),
    )
    .expect("load session");
    assert_eq!(replayed.applied_mode_updates, 1);
    assert_eq!(options.current_mode_id(), Some("code"));

    // Mid-turn mode + config_option updates sync into options runtime.
    let turn = runtime
        .prompt(&PromptRequest::text("ag-sess-load", "switch to plan").unwrap())
        .expect("prompt");
    let turn_sync = options.sync_from_turn(&turn).expect("sync from turn");
    assert_eq!(turn_sync.applied_mode_updates, 1);
    assert_eq!(turn_sync.applied_config_option_updates, 1);
    assert_eq!(options.current_mode_id(), Some("plan"));
    assert_eq!(
        options
            .thought_level_option()
            .unwrap()
            .current_level
            .as_deref(),
        Some("high")
    );

    // Guarded set_mode back to "code" verified via session/load readback.
    let readback = ReadbackRequest::load("ag-sess-load", "/tmp/ws-load");
    let report = options
        .set_mode_with_readback(
            &mut runtime,
            "code",
            &SetModeGuard::expect_current("plan"),
            &readback,
        )
        .expect("set_mode with load readback");
    assert!(report.is_verified());
    assert_eq!(
        report.readback,
        ReadbackVerification::Confirmed {
            mode_id: "code".into(),
            status: SelectionStatus::Known,
            source_method: METHOD_SESSION_LOAD,
        }
    );

    let status = runtime.shutdown().expect("shutdown");
    assert!(status.success());
}

#[test]
fn dropped_notifications_during_set_mode_fail_closed() {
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
                "agentInfo": {"name": "Antigravity ACP Server", "version": "1.5.31"},
                "agentCapabilities": {"sessionCapabilities": {"resume": {}}}
            }
        })
    elif method == "session/new":
        send({
            "jsonrpc": "2.0",
            "id": req_id,
            "result": {
                "sessionId": "ag-sess-drop",
                "modes": {
                    "currentModeId": "code",
                    "availableModes": [
                        {"id": "code", "name": "Code"},
                        {"id": "plan", "name": "Plan"}
                    ]
                }
            }
        })
    elif method in ("session/set_mode", "session/resume"):
        for i in range(3):
            send({
                "jsonrpc": "2.0",
                "method": "session/update",
                "params": {
                    "sessionId": "ag-sess-drop",
                    "update": {
                        "sessionUpdate": "agent_message_chunk",
                        "content": {"type": "text", "text": f"msg-{i}"}
                    }
                }
            })
        send({"jsonrpc": "2.0", "id": req_id, "result": {}})
"#;

    let config = Config {
        max_notifications: 1,
        ..fast_config()
    };
    let mut runtime = AcpSessionRuntime::connect(mock_python_command(script), config)
        .expect("connect mock ACP runtime");
    let (_created, mut options) =
        AcpOptionsRuntime::open_session(&mut runtime, &SessionNewRequest::new("/tmp/ws-drop"))
            .expect("open session");

    let err = options
        .set_mode(&mut runtime, "plan", &SetModeGuard::new())
        .expect_err("dropped notifications must fail closed");
    assert!(matches!(
        err,
        OptionsRuntimeError::DroppedNotifications {
            operation: "session/set_mode",
            dropped: 2,
        }
    ));
    assert!(!options.tracker().has_pending_set_mode());

    let resume = ReadbackRequest::resume("ag-sess-drop", "/tmp/ws-drop");
    assert!(matches!(
        options.readback(&mut runtime, &resume),
        Err(OptionsRuntimeError::DroppedNotifications {
            operation: "session/resume",
            dropped: 2,
        })
    ));

    let status = runtime.shutdown().expect("shutdown");
    assert!(status.success());
}

#[test]
fn preflight_drains_stale_update_so_it_cannot_confirm_subsequent_set_mode() {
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
                "agentInfo": {"name": "Antigravity ACP Server", "version": "1.5.31"},
                "agentCapabilities": {"sessionCapabilities": {}}
            }
        })
    elif method == "session/new":
        # Emit an unsolicited update before session/new finishes so it stays buffered on client.
        send({
            "jsonrpc": "2.0",
            "method": "session/update",
            "params": {
                "sessionId": "ag-sess-stale",
                "update": {
                    "sessionUpdate": "current_mode_update",
                    "currentModeId": "plan"
                }
            }
        })
        send({
            "jsonrpc": "2.0",
            "id": req_id,
            "result": {
                "sessionId": "ag-sess-stale",
                "modes": {
                    "currentModeId": "code",
                    "availableModes": [
                        {"id": "code", "name": "Code"},
                        {"id": "plan", "name": "Plan"}
                    ]
                }
            }
        })
    elif method == "session/set_mode":
        # Reply without emitting any new current_mode_update.
        send({"jsonrpc": "2.0", "id": req_id, "result": {}})
"#;

    let mut runtime = AcpSessionRuntime::connect(mock_python_command(script), fast_config())
        .expect("connect mock ACP runtime");
    let (_created, mut options) =
        AcpOptionsRuntime::open_session(&mut runtime, &SessionNewRequest::new("/tmp/ws-stale"))
            .expect("open session");

    // The stale buffered update ("plan") is drained in preflight, NOT counted as confirmation
    // for the new set_mode("plan") request.
    let report = options
        .set_mode(&mut runtime, "plan", &SetModeGuard::new())
        .expect("set_mode");
    assert_eq!(report.preflight_updates.applied_mode_updates, 1);
    assert_eq!(
        report.preflight_updates.dispositions,
        vec![UpdateDisposition::AppliedCurrentMode {
            current_mode_id: "plan".into(),
            status: SelectionStatus::Known,
        }]
    );
    assert_eq!(report.updates.total_processed(), 0);
    assert_eq!(
        report.outcome,
        SetModeOutcome::AcceptedUnconfirmed {
            requested_mode_id: "plan".into(),
            last_observed_mode_id: Some("plan".into()),
        }
    );
    assert!(!report.is_verified());

    let status = runtime.shutdown().expect("shutdown");
    assert!(status.success());
}
