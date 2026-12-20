//! Typed ACP `session/request_permission` validation, exact-ID scoping, and response selection
//! for Antigravity CLI (`1.5.31`).
//!
//! # Scope and verification boundary
//!
//! This module implements pure protocol data types and a bounded stateful tracker for
//! ACP (`protocolVersion: 1`, JSON-RPC 2.0 newline-delimited frames):
//! - Typed parsing and validation of server-initiated `session/request_permission` requests.
//! - Exact request ID (`RequestId`) and session ID (`sessionId`) scoping (and optional exact
//!   `toolCallId` scoping).
//! - Fail-closed response selection permitting only explicit one-shot choices (`allow_once`,
//!   `reject_once`) or cancellation (`cancelled`), rejecting persistent choices (`allow_always`,
//!   `reject_always`), unknown option kinds, ambiguous intent matches, and stale or duplicate
//!   requests.
//! - Validation of outbound/synthetic JSON-RPC 2.0 `session/request_permission` responses
//!   against the originating request.
//!
//! No transport, subprocess spawning, or live Antigravity CLI interaction is included here.
//! Verification is bounded to synthetic protocol fixtures only, and no live TUI synchrony is
//! claimed or guaranteed.

use serde_json::{Map, Value, json};
use std::collections::{HashMap, HashSet, VecDeque};
use std::fmt;

/// Target Antigravity CLI revision observed in the ACP probe.
pub const TARGET_ANTIGRAVITY_REVISION: &str = env!("ANTIGRAVITY_REVISION");

/// ACP protocol version observed during `initialize`.
pub const ACP_PROTOCOL_VERSION: u64 = 1;

/// JSON-RPC 2.0 version tag required on ACP stdio frames.
pub const JSONRPC_VERSION: &str = "2.0";

/// JSON-RPC method for server-initiated permission prompts.
pub const METHOD_SESSION_REQUEST_PERMISSION: &str = "session/request_permission";

/// Truthful verification boundary for this module.
pub const VERIFICATION_SCOPE: &str = "synthetic ACP protocol fixtures only (no transport, no live Antigravity CLI process, no TUI synchrony guarantee)";

/// Default maximum number of concurrently pending permission requests tracked per session.
pub const DEFAULT_MAX_PENDING_REQUESTS: usize = 64;

/// Default maximum number of resolved/invalidated request IDs retained for stale-request detection.
pub const DEFAULT_MAX_RESOLVED_HISTORY: usize = 256;

/// JSON-RPC 2.0 request identifier (integer or non-empty string).
///
/// Matches JSON-RPC 2.0 typing strictly: `RequestId::Integer(42)` is distinct from
/// `RequestId::String("42".into())`.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum RequestId {
    Integer(i64),
    String(String),
}

impl RequestId {
    pub fn from_json(value: &Value) -> Result<Self, PermissionError> {
        if let Some(n) = value.as_i64() {
            return Ok(Self::Integer(n));
        }
        if let Some(s) = value.as_str() {
            if s.trim().is_empty() {
                return Err(PermissionError::MalformedFrame(
                    "JSON-RPC id string must not be empty or whitespace".into(),
                ));
            }
            return Ok(Self::String(s.to_owned()));
        }
        Err(PermissionError::MalformedFrame(
            "JSON-RPC id must be an integer or non-empty string".into(),
        ))
    }

    pub fn to_json(&self) -> Value {
        match self {
            Self::Integer(n) => Value::from(*n),
            Self::String(s) => Value::String(s.clone()),
        }
    }
}

impl From<i64> for RequestId {
    fn from(value: i64) -> Self {
        Self::Integer(value)
    }
}

impl From<String> for RequestId {
    fn from(value: String) -> Self {
        Self::String(value)
    }
}

impl From<&str> for RequestId {
    fn from(value: &str) -> Self {
        Self::String(value.to_owned())
    }
}

impl fmt::Display for RequestId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Integer(n) => write!(f, "{n}"),
            Self::String(s) => f.write_str(s),
        }
    }
}

/// ACP permission option kind advertised on a `session/request_permission` option.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum PermissionOptionKind {
    AllowOnce,
    AllowAlways,
    RejectOnce,
    RejectAlways,
    Other(String),
}

impl PermissionOptionKind {
    pub fn parse(raw: &str) -> Result<Self, PermissionError> {
        if raw.trim().is_empty() {
            return Err(PermissionError::MalformedFrame(
                "permission option `kind` must not be empty".into(),
            ));
        }
        Ok(match raw {
            "allow_once" => Self::AllowOnce,
            "allow_always" => Self::AllowAlways,
            "reject_once" => Self::RejectOnce,
            "reject_always" => Self::RejectAlways,
            other => Self::Other(other.to_owned()),
        })
    }

    pub fn as_str(&self) -> &str {
        match self {
            Self::AllowOnce => "allow_once",
            Self::AllowAlways => "allow_always",
            Self::RejectOnce => "reject_once",
            Self::RejectAlways => "reject_always",
            Self::Other(s) => s.as_str(),
        }
    }

    /// Returns `true` only for explicit single-use choices (`allow_once` or `reject_once`).
    pub fn is_once(&self) -> bool {
        matches!(self, Self::AllowOnce | Self::RejectOnce)
    }

    /// Returns `true` for persistent policy-mutating choices (`allow_always` or `reject_always`).
    pub fn is_persistent(&self) -> bool {
        matches!(self, Self::AllowAlways | Self::RejectAlways)
    }

    pub fn is_allow(&self) -> bool {
        matches!(self, Self::AllowOnce | Self::AllowAlways)
    }

    pub fn is_deny(&self) -> bool {
        matches!(self, Self::RejectOnce | Self::RejectAlways)
    }
}

impl fmt::Display for PermissionOptionKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Reason why a permission request is considered stale and can no longer be decided.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum StaleReason {
    /// A response was already selected and emitted for this request ID.
    AlreadyDecided,
    /// The session or active turn was cancelled (`session/cancel`).
    SessionCancelled,
    /// The active turn finished before a decision was made.
    TurnEnded,
    /// The session was closed (`session/close`).
    SessionClosed,
    /// The underlying ACP child/transport closed or reached EOF.
    TransportClosed,
    /// The request was explicitly expired or superseded.
    Expired,
}

impl fmt::Display for StaleReason {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::AlreadyDecided => f.write_str("already decided"),
            Self::SessionCancelled => f.write_str("session cancelled"),
            Self::TurnEnded => f.write_str("turn ended"),
            Self::SessionClosed => f.write_str("session closed"),
            Self::TransportClosed => f.write_str("transport closed"),
            Self::Expired => f.write_str("expired"),
        }
    }
}

/// Errors produced while parsing, validating, tracking, or answering ACP permission requests.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PermissionError {
    /// Caller supplied an invalid argument (e.g., empty session ID or option ID).
    InvalidInput(String),
    /// Inbound or outbound JSON-RPC 2.0 frame violated ACP schema invariants.
    MalformedFrame(String),
    /// Request ID did not match the expected request ID.
    RequestIdMismatch {
        expected: RequestId,
        actual: RequestId,
    },
    /// Session ID did not match the expected session ID.
    SessionIdMismatch { expected: String, actual: String },
    /// Tool call ID did not match the expected tool call ID.
    ToolCallIdMismatch { expected: String, actual: String },
    /// No pending permission request exists for the specified request ID.
    UnknownRequest { request_id: RequestId },
    /// A pending permission request already exists with the same request ID.
    DuplicateRequestId { request_id: RequestId },
    /// The permission request was already decided, cancelled, expired, or invalidated.
    StaleRequest {
        request_id: RequestId,
        reason: StaleReason,
    },
    /// The permission tracker is closed and no longer accepts requests or decisions.
    TrackerClosed { reason: StaleReason },
    /// Pending permission request count reached the configured bound.
    PendingLimitExceeded { limit: usize },
    /// Requested `optionId` is not present in the permission request's options.
    UnknownOption { option_id: String },
    /// Persistent permission choices (`allow_always`, `reject_always`) are forbidden.
    PersistentDecisionRejected {
        option_id: String,
        kind: PermissionOptionKind,
    },
    /// Option kind is unrecognized and cannot be selected under fail-closed once-only policy.
    UnsupportedOptionKind { option_id: String, kind: String },
    /// No eligible once-only option of the requested kind was offered by the server.
    NoEligibleOnceOption {
        requested: PermissionOptionKind,
        available_kinds: Vec<PermissionOptionKind>,
    },
    /// Multiple once-only options of the same kind were offered; caller must select an explicit
    /// `optionId` or cancel.
    AmbiguousOnceOption {
        requested: PermissionOptionKind,
        option_ids: Vec<String>,
    },
}

impl fmt::Display for PermissionError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidInput(msg) => write!(f, "invalid ACP permission input: {msg}"),
            Self::MalformedFrame(msg) => write!(f, "malformed ACP permission frame: {msg}"),
            Self::RequestIdMismatch { expected, actual } => write!(
                f,
                "ACP permission request id mismatch: expected {expected}, got {actual}"
            ),
            Self::SessionIdMismatch { expected, actual } => write!(
                f,
                "ACP permission sessionId mismatch: expected `{expected}`, got `{actual}`"
            ),
            Self::ToolCallIdMismatch { expected, actual } => write!(
                f,
                "ACP permission toolCallId mismatch: expected `{expected}`, got `{actual}`"
            ),
            Self::UnknownRequest { request_id } => {
                write!(f, "unknown pending ACP permission request id {request_id}")
            }
            Self::DuplicateRequestId { request_id } => {
                write!(
                    f,
                    "duplicate pending ACP permission request id {request_id}"
                )
            }
            Self::StaleRequest { request_id, reason } => {
                write!(f, "stale ACP permission request id {request_id} ({reason})")
            }
            Self::TrackerClosed { reason } => {
                write!(f, "ACP permission tracker is closed ({reason})")
            }
            Self::PendingLimitExceeded { limit } => write!(
                f,
                "pending ACP permission request count exceeded limit of {limit}"
            ),
            Self::UnknownOption { option_id } => {
                write!(f, "unknown ACP permission optionId `{option_id}`")
            }
            Self::PersistentDecisionRejected { option_id, kind } => write!(
                f,
                "persistent ACP permission option `{option_id}` (`{kind}`) is rejected; only explicit once choices or cancel are allowed"
            ),
            Self::UnsupportedOptionKind { option_id, kind } => write!(
                f,
                "unsupported ACP permission option `{option_id}` kind `{kind}`; only explicit once choices or cancel are allowed"
            ),
            Self::NoEligibleOnceOption {
                requested,
                available_kinds,
            } => write!(
                f,
                "no eligible `{requested}` option available (offered kinds: {:?})",
                available_kinds
                    .iter()
                    .map(PermissionOptionKind::as_str)
                    .collect::<Vec<_>>()
            ),
            Self::AmbiguousOnceOption {
                requested,
                option_ids,
            } => write!(
                f,
                "multiple `{requested}` options offered ({option_ids:?}); select an explicit optionId or cancel"
            ),
        }
    }
}

impl std::error::Error for PermissionError {}

/// One selectable permission option advertised by the server in `session/request_permission`.
#[derive(Debug, Clone, PartialEq)]
pub struct PermissionOption {
    pub option_id: String,
    pub name: String,
    pub kind: PermissionOptionKind,
    pub meta: Option<Map<String, Value>>,
}

impl PermissionOption {
    pub fn from_json(value: &Value) -> Result<Self, PermissionError> {
        let obj = value.as_object().ok_or_else(|| {
            PermissionError::MalformedFrame("permission option must be a JSON object".into())
        })?;
        let option_id = required_non_empty_str(obj, "optionId", "permission option")?.to_owned();
        let name = required_non_empty_str(obj, "name", "permission option")?.to_owned();
        let kind_raw = required_non_empty_str(obj, "kind", "permission option")?;
        let kind = PermissionOptionKind::parse(kind_raw)?;
        let meta = optional_object(obj, "_meta", "permission option")?;
        Ok(Self {
            option_id,
            name,
            kind,
            meta,
        })
    }

    pub fn to_json(&self) -> Value {
        let mut map = Map::new();
        map.insert("optionId".into(), Value::String(self.option_id.clone()));
        map.insert("name".into(), Value::String(self.name.clone()));
        map.insert("kind".into(), Value::String(self.kind.as_str().to_owned()));
        if let Some(meta) = &self.meta {
            map.insert("_meta".into(), Value::Object(meta.clone()));
        }
        Value::Object(map)
    }

    /// Returns `true` if this option may be selected under the explicit once-only policy.
    pub fn is_selectable_once(&self) -> bool {
        self.kind.is_once()
    }
}

/// Typed view of `params.toolCall` on a `session/request_permission` request.
#[derive(Debug, Clone, PartialEq)]
pub struct ToolCallSummary {
    pub tool_call_id: String,
    pub title: Option<String>,
    pub kind: Option<String>,
    pub status: Option<String>,
    pub raw_input: Option<Value>,
    pub raw_output: Option<Value>,
    pub locations: Option<Vec<Value>>,
    pub content: Option<Vec<Value>>,
    pub raw: Value,
}

impl ToolCallSummary {
    pub fn from_json(value: &Value) -> Result<Self, PermissionError> {
        let obj = value.as_object().ok_or_else(|| {
            PermissionError::MalformedFrame(
                "session/request_permission `toolCall` must be an object".into(),
            )
        })?;
        let tool_call_id =
            required_non_empty_str(obj, "toolCallId", "session/request_permission toolCall")?
                .to_owned();
        let title = optional_str(obj, "title", "toolCall")?;
        let kind = optional_str(obj, "kind", "toolCall")?;
        let status = optional_str(obj, "status", "toolCall")?;
        let raw_input = obj.get("rawInput").filter(|v| !v.is_null()).cloned();
        let raw_output = obj.get("rawOutput").filter(|v| !v.is_null()).cloned();
        let locations = optional_array(obj, "locations", "toolCall")?;
        let content = optional_array(obj, "content", "toolCall")?;
        Ok(Self {
            tool_call_id,
            title,
            kind,
            status,
            raw_input,
            raw_output,
            locations,
            content,
            raw: value.clone(),
        })
    }
}

/// Validated server-initiated ACP `session/request_permission` JSON-RPC 2.0 request.
#[derive(Debug, Clone, PartialEq)]
pub struct PermissionRequest {
    pub request_id: RequestId,
    pub session_id: String,
    pub tool_call: ToolCallSummary,
    pub options: Vec<PermissionOption>,
    pub meta: Option<Map<String, Value>>,
}

impl PermissionRequest {
    /// Parse and validate a newline-delimited JSON-RPC 2.0 `session/request_permission` line.
    pub fn from_jsonrpc_line(line: &str) -> Result<Self, PermissionError> {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            return Err(PermissionError::MalformedFrame(
                "empty ACP permission frame line".into(),
            ));
        }
        let value: Value = serde_json::from_str(trimmed).map_err(|err| {
            PermissionError::MalformedFrame(format!("invalid JSON in ACP permission frame: {err}"))
        })?;
        Self::from_jsonrpc_request(&value)
    }

    /// Parse and validate a JSON-RPC 2.0 `session/request_permission` request object.
    pub fn from_jsonrpc_request(value: &Value) -> Result<Self, PermissionError> {
        let obj = validate_jsonrpc_object(value)?;
        if obj.contains_key("result") || obj.contains_key("error") {
            return Err(PermissionError::MalformedFrame(
                "session/request_permission request must not contain `result` or `error`".into(),
            ));
        }
        let id_val = obj.get("id").ok_or_else(|| {
            PermissionError::MalformedFrame(
                "session/request_permission request missing `id`".into(),
            )
        })?;
        let request_id = RequestId::from_json(id_val)?;

        let method = required_non_empty_str(obj, "method", "session/request_permission request")?;
        if method != METHOD_SESSION_REQUEST_PERMISSION {
            return Err(PermissionError::MalformedFrame(format!(
                "expected method `{METHOD_SESSION_REQUEST_PERMISSION}`, got `{method}`"
            )));
        }

        let params = obj
            .get("params")
            .and_then(Value::as_object)
            .ok_or_else(|| {
                PermissionError::MalformedFrame(
                    "session/request_permission request missing object `params`".into(),
                )
            })?;

        let session_id =
            required_non_empty_str(params, "sessionId", "session/request_permission params")?
                .to_owned();

        let tool_call_val = params.get("toolCall").ok_or_else(|| {
            PermissionError::MalformedFrame(
                "session/request_permission params missing `toolCall`".into(),
            )
        })?;
        let tool_call = ToolCallSummary::from_json(tool_call_val)?;

        let options_arr = params
            .get("options")
            .and_then(Value::as_array)
            .ok_or_else(|| {
                PermissionError::MalformedFrame(
                    "session/request_permission params missing array `options`".into(),
                )
            })?;
        if options_arr.is_empty() {
            return Err(PermissionError::MalformedFrame(
                "session/request_permission `options` must not be empty".into(),
            ));
        }

        let mut options = Vec::with_capacity(options_arr.len());
        let mut seen_option_ids = HashSet::with_capacity(options_arr.len());
        for item in options_arr {
            let option = PermissionOption::from_json(item)?;
            if !seen_option_ids.insert(option.option_id.clone()) {
                return Err(PermissionError::MalformedFrame(format!(
                    "duplicate permission optionId `{}` in request",
                    option.option_id
                )));
            }
            options.push(option);
        }

        let meta = optional_object(params, "_meta", "session/request_permission params")?;

        Ok(Self {
            request_id,
            session_id,
            tool_call,
            options,
            meta,
        })
    }

    /// Serialize this permission request back to a JSON-RPC 2.0 request object.
    pub fn to_jsonrpc_request(&self) -> Value {
        let mut params = Map::new();
        params.insert("sessionId".into(), Value::String(self.session_id.clone()));
        params.insert("toolCall".into(), self.tool_call.raw.clone());
        params.insert(
            "options".into(),
            Value::Array(self.options.iter().map(PermissionOption::to_json).collect()),
        );
        if let Some(meta) = &self.meta {
            params.insert("_meta".into(), Value::Object(meta.clone()));
        }
        json!({
            "jsonrpc": JSONRPC_VERSION,
            "id": self.request_id.to_json(),
            "method": METHOD_SESSION_REQUEST_PERMISSION,
            "params": Value::Object(params),
        })
    }

    /// Look up an option by exact `optionId`.
    pub fn find_option(&self, option_id: &str) -> Option<&PermissionOption> {
        self.options.iter().find(|opt| opt.option_id == option_id)
    }

    /// Iterate over options that are selectable under the explicit once-only policy.
    pub fn once_options(&self) -> impl Iterator<Item = &PermissionOption> {
        self.options.iter().filter(|opt| opt.is_selectable_once())
    }

    /// Iterate over persistent options (`allow_always`, `reject_always`) that are forbidden.
    pub fn persistent_options(&self) -> impl Iterator<Item = &PermissionOption> {
        self.options.iter().filter(|opt| opt.kind.is_persistent())
    }

    /// Verify that this request matches the exact expected request ID and session ID.
    pub fn validate_scope(
        &self,
        expected_request_id: &RequestId,
        expected_session_id: &str,
    ) -> Result<(), PermissionError> {
        validate_non_empty_session_id(expected_session_id)?;
        if &self.request_id != expected_request_id {
            return Err(PermissionError::RequestIdMismatch {
                expected: expected_request_id.clone(),
                actual: self.request_id.clone(),
            });
        }
        if self.session_id != expected_session_id {
            return Err(PermissionError::SessionIdMismatch {
                expected: expected_session_id.to_owned(),
                actual: self.session_id.clone(),
            });
        }
        Ok(())
    }

    /// Validate scope and select a response for this request.
    pub fn select_response(
        &self,
        expected_request_id: &RequestId,
        expected_session_id: &str,
        decision: &PermissionDecision,
    ) -> Result<PermissionResponse, PermissionError> {
        select_permission_response(self, expected_request_id, expected_session_id, decision)
    }
}

/// Explicit caller decision for a `session/request_permission` request.
///
/// Persistent choices (`allow_always`, `reject_always`) are intentionally unsupported and
/// rejected even when explicitly referenced by `option_id`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PermissionDecision {
    /// Select the unique `allow_once` option offered by the request.
    /// Never falls back to `allow_always`.
    AllowOnce,
    /// Select the unique `reject_once` option offered by the request.
    /// Never falls back to `reject_always`.
    DenyOnce,
    /// Select a specific `optionId` offered by the request, which must have kind
    /// `allow_once` or `reject_once`.
    SelectOnceOption { option_id: String },
    /// Select the unique `reject_once` option if present; otherwise return `cancelled`.
    /// Never falls back to `reject_always`, and fails closed if multiple `reject_once`
    /// options make the choice ambiguous.
    DenyOrCancel,
    /// Cancel the permission request (`outcome: "cancelled"`).
    Cancel,
}

impl PermissionDecision {
    pub fn select_once(option_id: impl Into<String>) -> Self {
        Self::SelectOnceOption {
            option_id: option_id.into(),
        }
    }
}

/// Selected outcome returned in a `session/request_permission` JSON-RPC 2.0 response.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PermissionOutcome {
    Selected {
        option_id: String,
        kind: PermissionOptionKind,
    },
    Cancelled,
}

impl PermissionOutcome {
    pub fn to_json(&self) -> Value {
        match self {
            Self::Selected { option_id, .. } => json!({
                "outcome": "selected",
                "optionId": option_id,
            }),
            Self::Cancelled => json!({
                "outcome": "cancelled",
            }),
        }
    }
}

/// Typed ACP `session/request_permission` JSON-RPC 2.0 response bound to exact request, session,
/// and tool call IDs.
#[derive(Debug, Clone, PartialEq)]
pub struct PermissionResponse {
    pub request_id: RequestId,
    pub session_id: String,
    pub tool_call_id: String,
    pub outcome: PermissionOutcome,
    pub meta: Option<Map<String, Value>>,
}

impl PermissionResponse {
    pub fn with_meta(mut self, meta: Map<String, Value>) -> Self {
        self.meta = Some(meta);
        self
    }

    pub fn to_result_json(&self) -> Value {
        let mut result = Map::new();
        result.insert("outcome".into(), self.outcome.to_json());
        if let Some(meta) = &self.meta {
            result.insert("_meta".into(), Value::Object(meta.clone()));
        }
        Value::Object(result)
    }

    pub fn to_jsonrpc_response(&self) -> Value {
        json!({
            "jsonrpc": JSONRPC_VERSION,
            "id": self.request_id.to_json(),
            "result": self.to_result_json(),
        })
    }

    pub fn to_jsonrpc_line(&self) -> Result<String, PermissionError> {
        serde_json::to_string(&self.to_jsonrpc_response()).map_err(|err| {
            PermissionError::MalformedFrame(format!(
                "failed to serialize ACP permission response: {err}"
            ))
        })
    }
}

/// Stateless validation and response selection for a single `session/request_permission` request.
///
/// Enforces:
/// - Exact `request_id` match (integer vs string types are distinct).
/// - Exact `session_id` match.
/// - Only explicit once choices (`allow_once`, `reject_once`) or `cancelled`.
/// - Rejection of persistent (`allow_always`, `reject_always`), unknown, or ambiguous options.
pub fn select_permission_response(
    request: &PermissionRequest,
    expected_request_id: &RequestId,
    expected_session_id: &str,
    decision: &PermissionDecision,
) -> Result<PermissionResponse, PermissionError> {
    request.validate_scope(expected_request_id, expected_session_id)?;

    let outcome = match decision {
        PermissionDecision::Cancel => PermissionOutcome::Cancelled,
        PermissionDecision::AllowOnce => {
            select_unique_once_option(request, PermissionOptionKind::AllowOnce)?
        }
        PermissionDecision::DenyOnce => {
            select_unique_once_option(request, PermissionOptionKind::RejectOnce)?
        }
        PermissionDecision::DenyOrCancel => {
            let matches: Vec<&PermissionOption> = request
                .options
                .iter()
                .filter(|opt| opt.kind == PermissionOptionKind::RejectOnce)
                .collect();
            match matches.as_slice() {
                [] => PermissionOutcome::Cancelled,
                [only] => PermissionOutcome::Selected {
                    option_id: only.option_id.clone(),
                    kind: PermissionOptionKind::RejectOnce,
                },
                many => {
                    return Err(PermissionError::AmbiguousOnceOption {
                        requested: PermissionOptionKind::RejectOnce,
                        option_ids: many.iter().map(|opt| opt.option_id.clone()).collect(),
                    });
                }
            }
        }
        PermissionDecision::SelectOnceOption { option_id } => {
            if option_id.trim().is_empty() {
                return Err(PermissionError::InvalidInput(
                    "option_id must not be empty".into(),
                ));
            }
            let option =
                request
                    .find_option(option_id)
                    .ok_or_else(|| PermissionError::UnknownOption {
                        option_id: option_id.clone(),
                    })?;
            validate_selectable_once_option(option)?;
            PermissionOutcome::Selected {
                option_id: option.option_id.clone(),
                kind: option.kind.clone(),
            }
        }
    };

    Ok(PermissionResponse {
        request_id: request.request_id.clone(),
        session_id: request.session_id.clone(),
        tool_call_id: request.tool_call.tool_call_id.clone(),
        outcome,
        meta: None,
    })
}

/// Validate a raw JSON-RPC 2.0 `session/request_permission` response against the originating
/// [`PermissionRequest`] and expected `session_id`.
///
/// Rejects:
/// - Malformed JSON-RPC 2.0 frames or error/method frames.
/// - Mismatched request ID or session ID.
/// - Unknown `optionId`s.
/// - Persistent (`allow_always`, `reject_always`) or unsupported option kinds.
/// - `cancelled` outcomes that erroneously include an `optionId`.
pub fn validate_jsonrpc_response(
    value: &Value,
    request: &PermissionRequest,
    expected_session_id: &str,
) -> Result<PermissionResponse, PermissionError> {
    validate_non_empty_session_id(expected_session_id)?;
    if request.session_id != expected_session_id {
        return Err(PermissionError::SessionIdMismatch {
            expected: expected_session_id.to_owned(),
            actual: request.session_id.clone(),
        });
    }

    let obj = validate_jsonrpc_object(value)?;
    if obj.contains_key("method") {
        return Err(PermissionError::MalformedFrame(
            "session/request_permission response must not contain `method`".into(),
        ));
    }
    if obj.contains_key("error") {
        return Err(PermissionError::MalformedFrame(
            "session/request_permission response must not contain `error`".into(),
        ));
    }
    let id_val = obj.get("id").ok_or_else(|| {
        PermissionError::MalformedFrame("session/request_permission response missing `id`".into())
    })?;
    let actual_id = RequestId::from_json(id_val)?;
    if actual_id != request.request_id {
        return Err(PermissionError::RequestIdMismatch {
            expected: request.request_id.clone(),
            actual: actual_id,
        });
    }

    let result = obj
        .get("result")
        .and_then(Value::as_object)
        .ok_or_else(|| {
            PermissionError::MalformedFrame(
                "session/request_permission response missing object `result`".into(),
            )
        })?;
    let outcome_obj = result
        .get("outcome")
        .and_then(Value::as_object)
        .ok_or_else(|| {
            PermissionError::MalformedFrame(
                "session/request_permission result missing object `outcome`".into(),
            )
        })?;
    let outcome_tag =
        required_non_empty_str(outcome_obj, "outcome", "session/request_permission outcome")?;

    let outcome = match outcome_tag {
        "cancelled" => {
            if outcome_obj.get("optionId").is_some_and(|v| !v.is_null()) {
                return Err(PermissionError::MalformedFrame(
                    "cancelled permission outcome must not include `optionId`".into(),
                ));
            }
            PermissionOutcome::Cancelled
        }
        "selected" => {
            let option_id =
                required_non_empty_str(outcome_obj, "optionId", "selected permission outcome")?;
            let option =
                request
                    .find_option(option_id)
                    .ok_or_else(|| PermissionError::UnknownOption {
                        option_id: option_id.to_owned(),
                    })?;
            validate_selectable_once_option(option)?;
            PermissionOutcome::Selected {
                option_id: option.option_id.clone(),
                kind: option.kind.clone(),
            }
        }
        other => {
            return Err(PermissionError::MalformedFrame(format!(
                "unsupported permission outcome `{other}`; expected `selected` or `cancelled`"
            )));
        }
    };

    let meta = optional_object(result, "_meta", "session/request_permission result")?;
    Ok(PermissionResponse {
        request_id: request.request_id.clone(),
        session_id: request.session_id.clone(),
        tool_call_id: request.tool_call.tool_call_id.clone(),
        outcome,
        meta,
    })
}

/// Resource bounds for [`PermissionTracker`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PermissionTrackerLimits {
    pub max_pending_requests: usize,
    pub max_resolved_history: usize,
}

impl Default for PermissionTrackerLimits {
    fn default() -> Self {
        Self {
            max_pending_requests: DEFAULT_MAX_PENDING_REQUESTS,
            max_resolved_history: DEFAULT_MAX_RESOLVED_HISTORY,
        }
    }
}

/// Bounded stateful tracker for pending `session/request_permission` requests scoped to a single
/// ACP session.
///
/// Tracks pending requests by exact [`RequestId`] and retains a bounded FIFO history of decided,
/// cancelled, expired, and invalidated request IDs so duplicate or stale decisions are rejected
/// deterministically.
#[derive(Debug, Clone)]
pub struct PermissionTracker {
    session_id: String,
    limits: PermissionTrackerLimits,
    pending: Vec<PermissionRequest>,
    stale: HashMap<RequestId, StaleReason>,
    stale_order: VecDeque<RequestId>,
    closed_reason: Option<StaleReason>,
}

impl PermissionTracker {
    /// Create a tracker strictly scoped to `session_id`.
    pub fn for_session(session_id: impl Into<String>) -> Result<Self, PermissionError> {
        let session_id = session_id.into();
        validate_non_empty_session_id(&session_id)?;
        Ok(Self {
            session_id,
            limits: PermissionTrackerLimits::default(),
            pending: Vec::new(),
            stale: HashMap::new(),
            stale_order: VecDeque::new(),
            closed_reason: None,
        })
    }

    pub fn with_limits(mut self, limits: PermissionTrackerLimits) -> Self {
        self.limits = limits;
        self
    }

    pub fn session_id(&self) -> &str {
        &self.session_id
    }

    pub fn is_closed(&self) -> bool {
        self.closed_reason.is_some()
    }

    pub fn closed_reason(&self) -> Option<StaleReason> {
        self.closed_reason
    }

    pub fn pending_count(&self) -> usize {
        self.pending.len()
    }

    pub fn pending(&self, request_id: &RequestId) -> Option<&PermissionRequest> {
        self.pending
            .iter()
            .find(|req| &req.request_id == request_id)
    }

    pub fn pending_requests(&self) -> &[PermissionRequest] {
        &self.pending
    }

    pub fn stale_reason(&self, request_id: &RequestId) -> Option<StaleReason> {
        self.stale.get(request_id).copied()
    }

    /// Parse, validate, and register a newline-delimited `session/request_permission` frame.
    pub fn register_line(&mut self, line: &str) -> Result<&PermissionRequest, PermissionError> {
        let request = PermissionRequest::from_jsonrpc_line(line)?;
        self.register_request(request)
    }

    /// Parse, validate, and register a JSON-RPC 2.0 `session/request_permission` frame.
    pub fn register_frame(&mut self, value: &Value) -> Result<&PermissionRequest, PermissionError> {
        let request = PermissionRequest::from_jsonrpc_request(value)?;
        self.register_request(request)
    }

    /// Register a pre-parsed [`PermissionRequest`], enforcing session scope, uniqueness,
    /// non-stale request IDs, and pending bounds.
    pub fn register_request(
        &mut self,
        request: PermissionRequest,
    ) -> Result<&PermissionRequest, PermissionError> {
        if let Some(reason) = self.closed_reason {
            return Err(PermissionError::TrackerClosed { reason });
        }
        if request.session_id != self.session_id {
            return Err(PermissionError::SessionIdMismatch {
                expected: self.session_id.clone(),
                actual: request.session_id,
            });
        }
        if let Some(reason) = self.stale.get(&request.request_id).copied() {
            return Err(PermissionError::StaleRequest {
                request_id: request.request_id,
                reason,
            });
        }
        if self.pending(&request.request_id).is_some() {
            return Err(PermissionError::DuplicateRequestId {
                request_id: request.request_id,
            });
        }
        if self.pending.len() >= self.limits.max_pending_requests {
            return Err(PermissionError::PendingLimitExceeded {
                limit: self.limits.max_pending_requests,
            });
        }
        self.pending.push(request);
        Ok(self.pending.last().expect("just pushed pending request"))
    }

    /// Decide on a pending permission request identified by exact `request_id` and `session_id`.
    ///
    /// On any validation or policy error (wrong session, persistent option rejected, ambiguous
    /// choice, unknown option), the pending request is NOT consumed so the caller may still
    /// submit a valid once choice or cancel. Once decided, the request ID is marked stale.
    pub fn decide(
        &mut self,
        request_id: &RequestId,
        session_id: &str,
        decision: &PermissionDecision,
    ) -> Result<PermissionResponse, PermissionError> {
        self.decide_inner(request_id, session_id, None, decision)
    }

    /// Decide on a pending permission request identified by exact `request_id`, `session_id`, and
    /// `tool_call_id`.
    pub fn decide_for_tool_call(
        &mut self,
        request_id: &RequestId,
        session_id: &str,
        tool_call_id: &str,
        decision: &PermissionDecision,
    ) -> Result<PermissionResponse, PermissionError> {
        if tool_call_id.trim().is_empty() {
            return Err(PermissionError::InvalidInput(
                "tool_call_id must not be empty".into(),
            ));
        }
        self.decide_inner(request_id, session_id, Some(tool_call_id), decision)
    }

    fn decide_inner(
        &mut self,
        request_id: &RequestId,
        session_id: &str,
        expected_tool_call_id: Option<&str>,
        decision: &PermissionDecision,
    ) -> Result<PermissionResponse, PermissionError> {
        validate_non_empty_session_id(session_id)?;
        if session_id != self.session_id {
            return Err(PermissionError::SessionIdMismatch {
                expected: self.session_id.clone(),
                actual: session_id.to_owned(),
            });
        }
        if let Some(reason) = self.stale.get(request_id).copied() {
            return Err(PermissionError::StaleRequest {
                request_id: request_id.clone(),
                reason,
            });
        }
        if let Some(reason) = self.closed_reason {
            return Err(PermissionError::TrackerClosed { reason });
        }

        let pos = self
            .pending
            .iter()
            .position(|req| &req.request_id == request_id)
            .ok_or_else(|| PermissionError::UnknownRequest {
                request_id: request_id.clone(),
            })?;

        if let Some(expected_tc) = expected_tool_call_id {
            let actual_tc = &self.pending[pos].tool_call.tool_call_id;
            if actual_tc != expected_tc {
                return Err(PermissionError::ToolCallIdMismatch {
                    expected: expected_tc.to_owned(),
                    actual: actual_tc.clone(),
                });
            }
        }

        let response =
            select_permission_response(&self.pending[pos], request_id, session_id, decision)?;

        let resolved = self.pending.remove(pos);
        self.record_stale(resolved.request_id, StaleReason::AlreadyDecided);
        Ok(response)
    }

    /// Expire a single pending request so any later decision for it is rejected as stale.
    pub fn expire_request(
        &mut self,
        request_id: &RequestId,
        session_id: &str,
    ) -> Result<(), PermissionError> {
        validate_non_empty_session_id(session_id)?;
        if session_id != self.session_id {
            return Err(PermissionError::SessionIdMismatch {
                expected: self.session_id.clone(),
                actual: session_id.to_owned(),
            });
        }
        if let Some(reason) = self.stale.get(request_id).copied() {
            return Err(PermissionError::StaleRequest {
                request_id: request_id.clone(),
                reason,
            });
        }
        let pos = self
            .pending
            .iter()
            .position(|req| &req.request_id == request_id)
            .ok_or_else(|| PermissionError::UnknownRequest {
                request_id: request_id.clone(),
            })?;
        let expired = self.pending.remove(pos);
        self.record_stale(expired.request_id, StaleReason::Expired);
        Ok(())
    }

    /// Invalidate all currently pending permission requests with `reason` and return `cancelled`
    /// responses for each in arrival order.
    pub fn cancel_all_pending(&mut self, reason: StaleReason) -> Vec<PermissionResponse> {
        let drained = std::mem::take(&mut self.pending);
        let mut responses = Vec::with_capacity(drained.len());
        for req in drained {
            responses.push(PermissionResponse {
                request_id: req.request_id.clone(),
                session_id: req.session_id,
                tool_call_id: req.tool_call.tool_call_id,
                outcome: PermissionOutcome::Cancelled,
                meta: None,
            });
            self.record_stale(req.request_id, reason);
        }
        responses
    }

    /// Invalidate all currently pending permission requests with `reason` without constructing
    /// responses (for example, when the turn ended or transport closed).
    pub fn invalidate_pending(&mut self, reason: StaleReason) -> usize {
        let drained = std::mem::take(&mut self.pending);
        let count = drained.len();
        for req in drained {
            self.record_stale(req.request_id, reason);
        }
        count
    }

    /// Close the tracker, invalidating all pending requests with `reason` and rejecting any
    /// subsequent registrations or decisions.
    pub fn close(&mut self, reason: StaleReason) -> usize {
        self.closed_reason = Some(reason);
        self.invalidate_pending(reason)
    }

    fn record_stale(&mut self, request_id: RequestId, reason: StaleReason) {
        if self.limits.max_resolved_history == 0 {
            return;
        }
        if let Some(existing) = self.stale.get_mut(&request_id) {
            *existing = reason;
            return;
        }
        while self.stale_order.len() >= self.limits.max_resolved_history {
            if let Some(oldest) = self.stale_order.pop_front() {
                self.stale.remove(&oldest);
            }
        }
        self.stale.insert(request_id.clone(), reason);
        self.stale_order.push_back(request_id);
    }
}

fn select_unique_once_option(
    request: &PermissionRequest,
    requested: PermissionOptionKind,
) -> Result<PermissionOutcome, PermissionError> {
    debug_assert!(requested.is_once());
    let matches: Vec<&PermissionOption> = request
        .options
        .iter()
        .filter(|opt| opt.kind == requested)
        .collect();
    match matches.as_slice() {
        [] => Err(PermissionError::NoEligibleOnceOption {
            requested,
            available_kinds: request.options.iter().map(|opt| opt.kind.clone()).collect(),
        }),
        [only] => Ok(PermissionOutcome::Selected {
            option_id: only.option_id.clone(),
            kind: only.kind.clone(),
        }),
        many => Err(PermissionError::AmbiguousOnceOption {
            requested,
            option_ids: many.iter().map(|opt| opt.option_id.clone()).collect(),
        }),
    }
}

fn validate_selectable_once_option(option: &PermissionOption) -> Result<(), PermissionError> {
    match &option.kind {
        PermissionOptionKind::AllowOnce | PermissionOptionKind::RejectOnce => Ok(()),
        PermissionOptionKind::AllowAlways | PermissionOptionKind::RejectAlways => {
            Err(PermissionError::PersistentDecisionRejected {
                option_id: option.option_id.clone(),
                kind: option.kind.clone(),
            })
        }
        PermissionOptionKind::Other(kind) => Err(PermissionError::UnsupportedOptionKind {
            option_id: option.option_id.clone(),
            kind: kind.clone(),
        }),
    }
}

fn validate_non_empty_session_id(session_id: &str) -> Result<(), PermissionError> {
    if session_id.trim().is_empty() {
        return Err(PermissionError::InvalidInput(
            "session_id must not be empty".into(),
        ));
    }
    Ok(())
}

fn validate_jsonrpc_object(value: &Value) -> Result<&Map<String, Value>, PermissionError> {
    let obj = value.as_object().ok_or_else(|| {
        PermissionError::MalformedFrame("JSON-RPC frame must be a JSON object".into())
    })?;
    let version = obj.get("jsonrpc").and_then(Value::as_str).ok_or_else(|| {
        PermissionError::MalformedFrame("JSON-RPC frame missing string `jsonrpc`".into())
    })?;
    if version != JSONRPC_VERSION {
        return Err(PermissionError::MalformedFrame(format!(
            "unsupported JSON-RPC version `{version}`, expected `{JSONRPC_VERSION}`"
        )));
    }
    Ok(obj)
}

fn required_non_empty_str<'a>(
    obj: &'a Map<String, Value>,
    key: &str,
    context: &str,
) -> Result<&'a str, PermissionError> {
    let val = obj.get(key).and_then(Value::as_str).ok_or_else(|| {
        PermissionError::MalformedFrame(format!("{context} missing string `{key}`"))
    })?;
    if val.trim().is_empty() {
        return Err(PermissionError::MalformedFrame(format!(
            "{context} `{key}` must not be empty"
        )));
    }
    Ok(val)
}

fn optional_str(
    obj: &Map<String, Value>,
    key: &str,
    context: &str,
) -> Result<Option<String>, PermissionError> {
    match obj.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(v) => v.as_str().map(|s| Some(s.to_owned())).ok_or_else(|| {
            PermissionError::MalformedFrame(format!("{context} `{key}` must be a string"))
        }),
    }
}

fn optional_object(
    obj: &Map<String, Value>,
    key: &str,
    context: &str,
) -> Result<Option<Map<String, Value>>, PermissionError> {
    match obj.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(v) => v.as_object().cloned().map(Some).ok_or_else(|| {
            PermissionError::MalformedFrame(format!("{context} `{key}` must be an object"))
        }),
    }
}

fn optional_array(
    obj: &Map<String, Value>,
    key: &str,
    context: &str,
) -> Result<Option<Vec<Value>>, PermissionError> {
    match obj.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(v) => v.as_array().cloned().map(Some).ok_or_else(|| {
            PermissionError::MalformedFrame(format!("{context} `{key}` must be an array"))
        }),
    }
}
