//! Codex loaded-thread model switch capability for subsequent turns via a local App Server
//! daemon socket (`0.179.0`).
//!
//! Pre-flight guard:
//! - Calls read-only `thread/read` (`includeTurns: false`) over [`DaemonClient`] to confirm exact
//!   thread identity, verify that the thread is currently loaded (`status.type` is `"idle"` or
//!   `"active"`, refusing `"notLoaded"` and `"systemError"` without calling `thread/resume`), and
//!   optionally verify `--expect CURRENT_MODEL` before mutating.
//!
//! Mutation and readback:
//! - Calls experimental `thread/settings/update` (`capabilities.experimentalApi = true`) with
//!   explicit `threadId` and `model` only (all other thread settings omitted so they remain
//!   unchanged; affects subsequent turns without altering an already in-flight turn).
//! - Strictly validates `ThreadSettingsUpdateResponse` as an empty JSON object (`{}`).
//! - Confirms the effective live model via an explicit read-only `thread/read` (`includeTurns: false`)
//!   readback on the same daemon socket (failing closed if `thread.model` does not match the
//!   requested model) and reports `Effect::Edit` (`meta.outcome = "confirmed"`).

use crate::core::{Implementation, Operation, Output, Result, Target, contract::*};
use crate::harnesses::codex::interfaces::daemon::{DaemonClient, Error as DaemonError};
use clap::{Arg, ArgMatches};
use serde_json::{Value, json};
use std::fmt;

pub const SELECTOR: &str = "thread/settings/update";

const STRING_SHAPE: Shape = Shape::String;
const NULLABLE_STRING: Shape = Shape::Nullable(&STRING_SHAPE);
const DAEMON_SHAPE: Shape = Shape::Object(&[
    ("socket", Shape::String),
    ("version", Shape::String),
    ("user_agent", Shape::String),
    ("codex_home", Shape::String),
    ("platform_family", Shape::String),
    ("platform_os", Shape::String),
]);

pub const RESPONSE_SHAPE: Shape = Shape::Object(&[
    ("thread_id", Shape::String),
    ("model", Shape::String),
    ("previous_model", NULLABLE_STRING),
    ("changed", Shape::Boolean),
    ("thread_status", Shape::String),
    ("reasoning_effort", NULLABLE_STRING),
    ("model_provider", Shape::String),
    ("scope", Shape::String),
    ("daemon", DAEMON_SHAPE),
]);

pub fn arguments() -> Vec<Arg> {
    vec![
        option("socket", "PATH").required(true),
        option("thread", "THREAD_ID").required(true),
        option("model", "MODEL").required(true),
        option("expect", "CURRENT_MODEL"),
    ]
}

pub const SWITCH_MODEL: Operation = Operation::new(
    "session.thread.model.set",
    "Switch the model for subsequent turns of a loaded thread via a local daemon socket with pre-flight state check and readback confirmation [experimental]",
    "app-server client->server thread/settings/update (model) + thread/read · app-server-protocol/src/protocol/common.rs#ClientRequest::ThreadSettingsUpdate · app-server-protocol/src/protocol/v2/thread.rs#ThreadSettingsUpdateParams · app-server-protocol/src/protocol/common.rs#ClientRequest::ThreadRead · app-server-transport/src/transport/unix_socket.rs#start_control_socket_acceptor",
    &Implementation {
        id: "daemon",
        interface: "App Server daemon socket",
        custom: false,
        target: Target::Socket(SELECTOR),
        tested: None,
    }
    .tested_on(
        "0.179.0",
        "tests/codex_switch_model.py",
        "idle and active loaded thread model switch via thread/settings/update with thread/read readback and subsequent-turn verification on an isolated daemon with fake local Responses",
    ),
)
.bind(Contract {
    path: "app-server session model",
    args: arguments,
    effect: Effect::Edit,
    response: Response::Json(RESPONSE_SHAPE),
});

pub const OPERATIONS: &[Operation] = &[SWITCH_MODEL];

pub fn handles(selector: &str) -> bool {
    selector == SELECTOR
}

/// Typed `thread/settings/update` model-switch request (`ThreadSettingsUpdateParams` in `0.179.0`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SwitchModelRequest {
    pub thread_id: String,
    pub model: String,
    pub expected_model: Option<String>,
}

impl SwitchModelRequest {
    pub fn new(thread_id: impl Into<String>, model: impl Into<String>) -> Self {
        Self {
            thread_id: thread_id.into(),
            model: model.into(),
            expected_model: None,
        }
    }

    pub fn with_expected_model(mut self, expected: impl Into<String>) -> Self {
        self.expected_model = Some(expected.into());
        self
    }

    pub fn validate(&self) -> std::result::Result<(), SwitchModelError> {
        validate_identifier("thread_id", &self.thread_id)?;
        validate_identifier("model", &self.model)?;
        if let Some(expected) = &self.expected_model {
            validate_identifier("expected_model", expected)?;
        }
        Ok(())
    }

    pub fn params(&self) -> Value {
        json!({
            "threadId": self.thread_id,
            "model": self.model,
        })
    }
}

/// Confirmed outcome of switching a loaded thread's model for subsequent turns.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SwitchModelOutcome {
    pub thread_id: String,
    pub model: String,
    pub previous_model: Option<String>,
    pub changed: bool,
    pub thread_status: String,
    pub reasoning_effort: Option<String>,
    pub model_provider: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct ThreadSnapshot {
    status_type: String,
    model: Option<String>,
    reasoning_effort: Option<String>,
    model_provider: String,
}

/// Errors produced when guarding, executing, and confirming `thread/settings/update` (model).
#[derive(Debug)]
pub enum SwitchModelError {
    InvalidIdentifier {
        field: &'static str,
        detail: String,
    },
    ThreadIdMismatch {
        expected: String,
        actual: String,
    },
    ThreadNotLoaded {
        thread_id: String,
    },
    ThreadSystemError {
        thread_id: String,
    },
    UnexpectedCurrentModel {
        thread_id: String,
        expected: String,
        actual: Option<String>,
    },
    ReadbackMismatch {
        thread_id: String,
        expected: String,
        actual: Option<String>,
    },
    InvalidResponse(String),
    Daemon(DaemonError),
}

impl fmt::Display for SwitchModelError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidIdentifier { field, detail } => write!(f, "invalid `{field}`: {detail}"),
            Self::ThreadIdMismatch { expected, actual } => write!(
                f,
                "daemon returned mismatched thread ID: expected `{expected}`, got `{actual}`"
            ),
            Self::ThreadNotLoaded { thread_id } => write!(
                f,
                "thread `{thread_id}` is not loaded on the target daemon; refusing to implicitly resume"
            ),
            Self::ThreadSystemError { thread_id } => write!(
                f,
                "thread `{thread_id}` is in `systemError` state and cannot switch model"
            ),
            Self::UnexpectedCurrentModel {
                thread_id,
                expected,
                actual,
            } => write!(
                f,
                "thread `{thread_id}` current model mismatch before update: expected `{expected}`, got {}",
                actual
                    .as_deref()
                    .map_or_else(|| "null".to_string(), |m| format!("`{m}`"))
            ),
            Self::ReadbackMismatch {
                thread_id,
                expected,
                actual,
            } => write!(
                f,
                "thread `{thread_id}` readback model mismatch after thread/settings/update: expected `{expected}`, got {}",
                actual
                    .as_deref()
                    .map_or_else(|| "null".to_string(), |m| format!("`{m}`"))
            ),
            Self::InvalidResponse(msg) => {
                write!(f, "invalid daemon thread/settings/update response: {msg}")
            }
            Self::Daemon(err) => write!(f, "{err}"),
        }
    }
}

impl std::error::Error for SwitchModelError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Daemon(err) => Some(err),
            _ => None,
        }
    }
}

impl From<DaemonError> for SwitchModelError {
    fn from(err: DaemonError) -> Self {
        Self::Daemon(err)
    }
}

fn validate_identifier(
    field: &'static str,
    value: &str,
) -> std::result::Result<(), SwitchModelError> {
    if value.is_empty() {
        return Err(SwitchModelError::InvalidIdentifier {
            field,
            detail: "must not be empty".into(),
        });
    }
    if value != value.trim()
        || value
            .chars()
            .any(|ch| ch.is_whitespace() || ch.is_control())
    {
        return Err(SwitchModelError::InvalidIdentifier {
            field,
            detail: "must not contain whitespace or control characters".into(),
        });
    }
    Ok(())
}

pub fn parse_switch_model_request(matches: &ArgMatches) -> Result<SwitchModelRequest> {
    let socket = matches
        .get_one::<String>("socket")
        .ok_or("missing --socket PATH")?;
    if socket.trim().is_empty() || socket.contains('\0') {
        return Err("invalid `--socket`: must be a non-empty path without NUL bytes".into());
    }
    let thread_id = matches
        .get_one::<String>("thread")
        .ok_or("missing --thread THREAD_ID")?;
    let model = matches
        .get_one::<String>("model")
        .ok_or("missing --model MODEL")?;
    let mut request = SwitchModelRequest::new(thread_id.clone(), model.clone());
    if let Some(expected) = matches.get_one::<String>("expect") {
        request = request.with_expected_model(expected.clone());
    }
    request.validate()?;
    Ok(request)
}

pub fn validate_args(selector: &str, matches: &ArgMatches) -> Result<()> {
    if selector != SELECTOR {
        return Err(format!("unsupported daemon model-switch selector `{selector}`").into());
    }
    let _ = parse_switch_model_request(matches)?;
    Ok(())
}

/// Guard, update `model` via `thread/settings/update`, and confirm via `thread/read` readback.
pub fn switch_model_daemon(
    client: &mut DaemonClient,
    request: &SwitchModelRequest,
) -> std::result::Result<SwitchModelOutcome, SwitchModelError> {
    request.validate()?;

    // 1. Pre-flight read-only check: verify exact thread ID, loaded state, and optional --expect.
    let pre_raw = client.request_raw(
        "thread/read",
        Some(json!({
            "threadId": request.thread_id,
            "includeTurns": false,
        })),
    )?;
    let pre_snapshot = parse_loaded_thread_snapshot(&request.thread_id, &pre_raw)?;
    if let Some(expected) = &request.expected_model
        && pre_snapshot.model.as_deref() != Some(expected.as_str())
    {
        return Err(SwitchModelError::UnexpectedCurrentModel {
            thread_id: request.thread_id.clone(),
            expected: expected.clone(),
            actual: pre_snapshot.model,
        });
    }

    // Discard any pre-mutation notifications before issuing thread/settings/update.
    let _ = client.drain_notifications();

    // 2. Mutate thread model for subsequent turns.
    let raw_update = client.request_raw(SELECTOR, Some(request.params()))?;
    parse_empty_update_response(&raw_update)?;

    // If a matching thread/settings/updated notification arrived during the RPC, verify it agrees.
    for notif in client.drain_notifications() {
        if notif.method == "thread/settings/updated"
            && let Some(params) = notif.params.as_ref().and_then(Value::as_object)
            && params.get("threadId").and_then(Value::as_str) == Some(request.thread_id.as_str())
        {
            let notif_model = params
                .get("threadSettings")
                .and_then(Value::as_object)
                .and_then(|s| s.get("model"))
                .and_then(Value::as_str)
                .map(ToOwned::to_owned);
            if notif_model.as_deref() != Some(request.model.as_str()) {
                return Err(SwitchModelError::ReadbackMismatch {
                    thread_id: request.thread_id.clone(),
                    expected: request.model.clone(),
                    actual: notif_model,
                });
            }
        }
    }

    // 3. Authoritative synchronous readback of the loaded thread's configured model.
    let post_raw = client.request_raw(
        "thread/read",
        Some(json!({
            "threadId": request.thread_id,
            "includeTurns": false,
        })),
    )?;
    let post_snapshot = parse_loaded_thread_snapshot(&request.thread_id, &post_raw)?;
    let Some(effective_model) = post_snapshot.model else {
        return Err(SwitchModelError::ReadbackMismatch {
            thread_id: request.thread_id.clone(),
            expected: request.model.clone(),
            actual: None,
        });
    };
    if effective_model != request.model {
        return Err(SwitchModelError::ReadbackMismatch {
            thread_id: request.thread_id.clone(),
            expected: request.model.clone(),
            actual: Some(effective_model),
        });
    }

    let changed = pre_snapshot.model.as_deref() != Some(effective_model.as_str());
    Ok(SwitchModelOutcome {
        thread_id: request.thread_id.clone(),
        model: effective_model,
        previous_model: pre_snapshot.model,
        changed,
        thread_status: post_snapshot.status_type,
        reasoning_effort: post_snapshot.reasoning_effort,
        model_provider: post_snapshot.model_provider,
    })
}

fn parse_loaded_thread_snapshot(
    expected_thread_id: &str,
    raw: &Value,
) -> std::result::Result<ThreadSnapshot, SwitchModelError> {
    let obj = raw.as_object().ok_or_else(|| {
        SwitchModelError::InvalidResponse("thread/read result must be an object".into())
    })?;
    let thread = obj
        .get("thread")
        .and_then(Value::as_object)
        .ok_or_else(|| {
            SwitchModelError::InvalidResponse("thread/read result missing `thread` object".into())
        })?;
    let actual_id = thread
        .get("id")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| {
            SwitchModelError::InvalidResponse("thread/read `thread` missing string `id`".into())
        })?;
    if actual_id != expected_thread_id {
        return Err(SwitchModelError::ThreadIdMismatch {
            expected: expected_thread_id.to_owned(),
            actual: actual_id.to_owned(),
        });
    }
    let status_obj = thread
        .get("status")
        .and_then(Value::as_object)
        .ok_or_else(|| {
            SwitchModelError::InvalidResponse("thread/read `thread` missing `status` object".into())
        })?;
    let status_type = status_obj
        .get("type")
        .and_then(Value::as_str)
        .ok_or_else(|| {
            SwitchModelError::InvalidResponse(
                "thread/read `thread.status` missing string `type`".into(),
            )
        })?;
    match status_type {
        "idle" | "active" => {}
        "notLoaded" => {
            return Err(SwitchModelError::ThreadNotLoaded {
                thread_id: expected_thread_id.to_owned(),
            });
        }
        "systemError" => {
            return Err(SwitchModelError::ThreadSystemError {
                thread_id: expected_thread_id.to_owned(),
            });
        }
        other => {
            return Err(SwitchModelError::InvalidResponse(format!(
                "unrecognized thread/read `thread.status.type` `{other}`"
            )));
        }
    }

    let model = match thread.get("model") {
        None | Some(Value::Null) => None,
        Some(Value::String(s)) if !s.is_empty() => Some(s.clone()),
        Some(Value::String(_)) => {
            return Err(SwitchModelError::InvalidResponse(
                "thread/read `thread.model` must not be an empty string".into(),
            ));
        }
        Some(_) => {
            return Err(SwitchModelError::InvalidResponse(
                "thread/read `thread.model` must be a string or null".into(),
            ));
        }
    };

    let reasoning_effort = match thread.get("reasoningEffort") {
        None | Some(Value::Null) => None,
        Some(Value::String(s)) if !s.is_empty() => Some(s.clone()),
        Some(_) => {
            return Err(SwitchModelError::InvalidResponse(
                "thread/read `thread.reasoningEffort` must be a non-empty string or null".into(),
            ));
        }
    };

    let model_provider = thread
        .get("modelProvider")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| {
            SwitchModelError::InvalidResponse(
                "thread/read `thread` missing string `modelProvider`".into(),
            )
        })?
        .to_owned();

    Ok(ThreadSnapshot {
        status_type: status_type.to_owned(),
        model,
        reasoning_effort,
        model_provider,
    })
}

fn parse_empty_update_response(raw: &Value) -> std::result::Result<(), SwitchModelError> {
    let obj = raw.as_object().ok_or_else(|| {
        SwitchModelError::InvalidResponse("result must be an empty JSON object".into())
    })?;
    if !obj.is_empty() {
        return Err(SwitchModelError::InvalidResponse(format!(
            "expected empty object `{{}}`, got keys: {}",
            obj.keys().cloned().collect::<Vec<_>>().join(", ")
        )));
    }
    Ok(())
}

fn daemon_metadata(client: &DaemonClient) -> Value {
    let init = client.initialize_response();
    json!({
        "socket": client.socket_path().display().to_string(),
        "version": init.version,
        "user_agent": init.user_agent,
        "codex_home": init.codex_home,
        "platform_family": init.platform_family,
        "platform_os": init.platform_os,
    })
}

pub fn execute(client: &mut DaemonClient, selector: &str, matches: &ArgMatches) -> Result<Output> {
    if selector != SELECTOR {
        return Err(format!("unsupported daemon model-switch selector `{selector}`").into());
    }
    let request = parse_switch_model_request(matches)?;
    let outcome = switch_model_daemon(client, &request)?;
    Ok(Output::Json(json!({
        "thread_id": outcome.thread_id,
        "model": outcome.model,
        "previous_model": outcome.previous_model,
        "changed": outcome.changed,
        "thread_status": outcome.thread_status,
        "reasoning_effort": outcome.reasoning_effort,
        "model_provider": outcome.model_provider,
        "scope": "subsequent_turns",
        "daemon": daemon_metadata(client),
    })))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(args: &[&str]) -> Result<ArgMatches> {
        Ok(SWITCH_MODEL
            .contract
            .unwrap()
            .parser()
            .try_get_matches_from(
                std::iter::once("app-server session model").chain(args.iter().copied()),
            )?)
    }

    #[test]
    fn contract_requires_socket_thread_and_valid_model() {
        assert!(parse(&[]).is_err());
        assert!(parse(&["--socket", "/tmp/d.sock", "--thread", "t1"]).is_err());
        assert!(parse(&["--socket", "/tmp/d.sock", "--model", "gpt-5.4"]).is_err());
        assert!(parse(&["--thread", "t1", "--model", "gpt-5.4"]).is_err());

        let ok = parse(&[
            "--socket",
            "/tmp/d.sock",
            "--thread",
            "thr_1",
            "--model",
            "gpt-5.4",
        ])
        .unwrap();
        let req = parse_switch_model_request(&ok).unwrap();
        assert_eq!(req.thread_id, "thr_1");
        assert_eq!(req.model, "gpt-5.4");
        assert_eq!(req.expected_model, None);
        assert_eq!(
            req.params(),
            json!({ "threadId": "thr_1", "model": "gpt-5.4" })
        );
        assert!(validate_args(SELECTOR, &ok).is_ok());

        let with_expect = parse(&[
            "--socket",
            "/tmp/d.sock",
            "--thread",
            "thr_1",
            "--model",
            "gpt-5.4",
            "--expect",
            "gpt-5.3",
        ])
        .unwrap();
        let req_expect = parse_switch_model_request(&with_expect).unwrap();
        assert_eq!(req_expect.expected_model.as_deref(), Some("gpt-5.3"));

        for bad in [
            ["--socket", "", "--thread", "thr_1", "--model", "gpt-5.4"],
            ["--socket", "   ", "--thread", "thr_1", "--model", "gpt-5.4"],
            [
                "--socket",
                "/tmp/d.sock",
                "--thread",
                "",
                "--model",
                "gpt-5.4",
            ],
            [
                "--socket",
                "/tmp/d.sock",
                "--thread",
                "thr 1",
                "--model",
                "gpt-5.4",
            ],
            [
                "--socket",
                "/tmp/d.sock",
                "--thread",
                "thr_1",
                "--model",
                "",
            ],
            [
                "--socket",
                "/tmp/d.sock",
                "--thread",
                "thr_1",
                "--model",
                " gpt-5.4",
            ],
            [
                "--socket",
                "/tmp/d.sock",
                "--thread",
                "thr_1",
                "--model",
                "gpt 5.4",
            ],
            [
                "--socket",
                "/tmp/d.sock",
                "--thread",
                "thr_1",
                "--model",
                "gpt-5.4\n",
            ],
        ] {
            let m = parse(&bad).unwrap();
            assert!(validate_args(SELECTOR, &m).is_err(), "{bad:?}");
        }
    }

    #[test]
    fn guard_accepts_idle_and_active_loaded_threads_and_rejects_unloaded_or_error() {
        for status in [
            json!({ "type": "idle" }),
            json!({ "type": "active", "activeFlags": [] }),
        ] {
            let ok = json!({
                "thread": {
                    "id": "thr-1",
                    "modelProvider": "openai",
                    "model": "gpt-5.4",
                    "reasoningEffort": "medium",
                    "status": status,
                }
            });
            let snap = parse_loaded_thread_snapshot("thr-1", &ok).unwrap();
            assert_eq!(snap.model.as_deref(), Some("gpt-5.4"));
            assert_eq!(snap.reasoning_effort.as_deref(), Some("medium"));
            assert_eq!(snap.model_provider, "openai");
        }

        let mismatch = json!({
            "thread": {
                "id": "thr-2",
                "modelProvider": "openai",
                "model": "gpt-5.4",
                "status": { "type": "idle" },
            }
        });
        assert!(matches!(
            parse_loaded_thread_snapshot("thr-1", &mismatch),
            Err(SwitchModelError::ThreadIdMismatch { .. })
        ));

        let not_loaded = json!({
            "thread": {
                "id": "thr-1",
                "modelProvider": "openai",
                "model": "gpt-5.4",
                "status": { "type": "notLoaded" },
            }
        });
        assert!(matches!(
            parse_loaded_thread_snapshot("thr-1", &not_loaded),
            Err(SwitchModelError::ThreadNotLoaded { .. })
        ));

        let sys_err = json!({
            "thread": {
                "id": "thr-1",
                "modelProvider": "openai",
                "model": "gpt-5.4",
                "status": { "type": "systemError" },
            }
        });
        assert!(matches!(
            parse_loaded_thread_snapshot("thr-1", &sys_err),
            Err(SwitchModelError::ThreadSystemError { .. })
        ));
    }

    #[test]
    fn empty_update_response_parser_rejects_non_empty_or_non_object() {
        assert!(parse_empty_update_response(&json!({})).is_ok());
        for bad in [json!(null), json!([]), json!("ok"), json!({"extra": 1})] {
            assert!(parse_empty_update_response(&bad).is_err(), "{bad:?}");
        }
    }

    #[test]
    fn response_shape_accepts_expected_payload() {
        let payload = json!({
            "thread_id": "thr-1",
            "model": "gpt-5.4",
            "previous_model": "gpt-5.3",
            "changed": true,
            "thread_status": "idle",
            "reasoning_effort": "medium",
            "model_provider": "openai",
            "scope": "subsequent_turns",
            "daemon": {
                "socket": "/tmp/daemon.sock",
                "version": "0.179.0",
                "user_agent": "harnctl/0.179.0",
                "codex_home": "/tmp/codex_home",
                "platform_family": "unix",
                "platform_os": "macos",
            }
        });
        assert!(RESPONSE_SHAPE.accepts(&payload));
    }
}
