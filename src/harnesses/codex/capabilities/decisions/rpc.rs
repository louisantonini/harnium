//! Typed Codex App Server (`0.179.0`) command and file-change approval parsing and exact-ID replies.
//!
//! Wire shapes follow `codex-app-server-protocol` (`0.179.0`):
//! - `item/commandExecution/requestApproval` (`CommandExecutionRequestApprovalParams` -> `CommandExecutionRequestApprovalResponse`)
//! - `item/fileChange/requestApproval` (`FileChangeRequestApprovalParams` -> `FileChangeRequestApprovalResponse`)
//! - `serverRequest/resolved` (`ServerRequestResolvedNotification`)
//!
//! Only one-time allow (`"accept"`) and one-time deny (`"decline"`) decisions are supported.
//! Session-scoped approvals, execpolicy amendments, network policy amendments, and cancel are
//! intentionally excluded. Non-approval server requests fail closed and are never misclassified.

use super::super::super::interfaces::app_server::{
    Config, InitializeResponse, Notification, RequestId, RpcError, RpcResponse,
};
use serde_json::{Map, Value, json};
use std::collections::{HashMap, HashSet, VecDeque};
use std::fmt;
use std::io::{Read, Write};
use std::os::fd::AsRawFd;
use std::process::{Child, ChildStdin, ChildStdout, Command, ExitStatus, Stdio};
use std::time::{Duration, Instant};

/// Provider method for v2 command execution approval requests (`0.179.0`).
pub const COMMAND_EXECUTION_APPROVAL_METHOD: &str = "item/commandExecution/requestApproval";

/// Provider method for v2 file change approval requests (`0.179.0`).
pub const FILE_CHANGE_APPROVAL_METHOD: &str = "item/fileChange/requestApproval";

/// Provider notification indicating that a pending server request was resolved (`0.179.0`).
pub const SERVER_REQUEST_RESOLVED_METHOD: &str = "serverRequest/resolved";

const UNSUPPORTED_SERVER_REQUEST_CODE: i64 = -32601;
const UNSUPPORTED_SERVER_REQUEST_MESSAGE: &str =
    "client only accepts command execution and file change approval requests";
const READ_CHUNK_BYTES: usize = 8192;
const SHUTDOWN_POLL_INTERVAL: Duration = Duration::from_millis(10);

/// Kind of command execution approval (`CommandExecutionApprovalKind` in Codex `0.179.0`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CommandExecutionApprovalKind {
    Command,
    HumanCommand,
    WriteStdin,
}

impl CommandExecutionApprovalKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Command => "command",
            Self::HumanCommand => "humanCommand",
            Self::WriteStdin => "writeStdin",
        }
    }

    fn parse(raw: &str) -> Result<Self, DecisionError> {
        match raw {
            "command" => Ok(Self::Command),
            "humanCommand" => Ok(Self::HumanCommand),
            "writeStdin" => Ok(Self::WriteStdin),
            other => Err(DecisionError::InvalidRequest(format!(
                "unknown command approval kind `{other}`"
            ))),
        }
    }
}

/// Provider-advertised command execution decision option (`CommandExecutionApprovalDecision`).
///
/// Parsed solely to inspect `availableDecisions`; [`OneTimeDecision`] restricts replies to
/// one-time allow (`"accept"`) or deny (`"decline"`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AvailableCommandDecision {
    Accept,
    AcceptForSession,
    AcceptWithExecpolicyAmendment,
    ApplyNetworkPolicyAmendment,
    Decline,
    Cancel,
}

impl AvailableCommandDecision {
    fn from_json(value: &Value) -> Result<Self, DecisionError> {
        match value {
            Value::String(s) => match s.as_str() {
                "accept" => Ok(Self::Accept),
                "acceptForSession" => Ok(Self::AcceptForSession),
                "decline" => Ok(Self::Decline),
                "cancel" => Ok(Self::Cancel),
                other => Err(DecisionError::InvalidRequest(format!(
                    "unknown availableDecisions string `{other}`"
                ))),
            },
            Value::Object(map) => {
                if map.len() != 1 {
                    return Err(DecisionError::InvalidRequest(
                        "availableDecisions object variant must have exactly one key".into(),
                    ));
                }
                if map.contains_key("acceptWithExecpolicyAmendment") {
                    Ok(Self::AcceptWithExecpolicyAmendment)
                } else if map.contains_key("applyNetworkPolicyAmendment") {
                    Ok(Self::ApplyNetworkPolicyAmendment)
                } else {
                    Err(DecisionError::InvalidRequest(
                        "unknown availableDecisions object variant".into(),
                    ))
                }
            }
            _ => Err(DecisionError::InvalidRequest(
                "availableDecisions entry must be a string or object".into(),
            )),
        }
    }
}

/// Typed `item/commandExecution/requestApproval` server request (`0.179.0`).
#[derive(Debug, Clone, PartialEq)]
pub struct CommandApprovalRequest {
    pub request_id: RequestId,
    pub kind: CommandExecutionApprovalKind,
    pub thread_id: String,
    pub turn_id: String,
    pub item_id: String,
    pub started_at_ms: i64,
    pub approval_id: Option<String>,
    pub environment_id: Option<String>,
    pub reason: Option<String>,
    pub command: Option<String>,
    pub cwd: Option<String>,
    pub available_decisions: Option<Vec<AvailableCommandDecision>>,
    pub network_approval_context: Option<Value>,
    pub has_proposed_execpolicy_amendment: bool,
    pub has_proposed_network_policy_amendments: bool,
}

impl CommandApprovalRequest {
    /// Returns whether this command approval request permits the requested one-time decision.
    ///
    /// One-time deny (`"decline"`) is always accepted by Codex `0.179.0` even when the UI hint
    /// `availableDecisions` lists `["accept", "cancel"]`. One-time allow (`"accept"`) is
    /// permitted unless `availableDecisions` is present and omits `"accept"`.
    pub fn supports_decision(&self, decision: OneTimeDecision) -> bool {
        match decision {
            OneTimeDecision::Deny => true,
            OneTimeDecision::Allow => match &self.available_decisions {
                None => true,
                Some(available) => available.contains(&AvailableCommandDecision::Accept),
            },
        }
    }
}

/// Typed `item/fileChange/requestApproval` server request (`0.179.0`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FileChangeApprovalRequest {
    pub request_id: RequestId,
    pub thread_id: String,
    pub turn_id: String,
    pub item_id: String,
    pub started_at_ms: i64,
    pub reason: Option<String>,
    pub grant_root: Option<String>,
}

/// Typed provider approval request accepted by the decisions capability.
#[derive(Debug, Clone, PartialEq)]
pub enum ApprovalRequest {
    CommandExecution(CommandApprovalRequest),
    FileChange(FileChangeApprovalRequest),
}

impl ApprovalRequest {
    pub fn request_id(&self) -> &RequestId {
        match self {
            Self::CommandExecution(req) => &req.request_id,
            Self::FileChange(req) => &req.request_id,
        }
    }

    pub fn method(&self) -> &'static str {
        match self {
            Self::CommandExecution(_) => COMMAND_EXECUTION_APPROVAL_METHOD,
            Self::FileChange(_) => FILE_CHANGE_APPROVAL_METHOD,
        }
    }

    pub fn kind_label(&self) -> &'static str {
        match self {
            Self::CommandExecution(_) => "command_execution",
            Self::FileChange(_) => "file_change",
        }
    }

    pub fn thread_id(&self) -> &str {
        match self {
            Self::CommandExecution(req) => &req.thread_id,
            Self::FileChange(req) => &req.thread_id,
        }
    }

    pub fn turn_id(&self) -> &str {
        match self {
            Self::CommandExecution(req) => &req.turn_id,
            Self::FileChange(req) => &req.turn_id,
        }
    }

    pub fn item_id(&self) -> &str {
        match self {
            Self::CommandExecution(req) => &req.item_id,
            Self::FileChange(req) => &req.item_id,
        }
    }

    pub fn supports_decision(&self, decision: OneTimeDecision) -> bool {
        match self {
            Self::CommandExecution(req) => req.supports_decision(decision),
            Self::FileChange(_) => true,
        }
    }
}

/// One-time approval decision.
///
/// Only one-time allow (`"accept"`) and one-time deny (`"decline"`) are representable.
/// Session-wide approvals, policy amendments, and cancel decisions are excluded by design.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OneTimeDecision {
    Allow,
    Deny,
}

impl OneTimeDecision {
    /// Exact Codex `0.179.0` wire decision string.
    pub fn wire_value(self) -> &'static str {
        match self {
            Self::Allow => "accept",
            Self::Deny => "decline",
        }
    }
}

/// Exact-ID JSON-RPC reply to a Codex command or file-change approval request.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ApprovalReply {
    pub request_id: RequestId,
    pub method: &'static str,
    pub decision: OneTimeDecision,
}

impl ApprovalReply {
    /// Encode as a Codex App Server JSON-RPC response frame (no `"jsonrpc"` field).
    pub fn to_wire_json(&self) -> Value {
        json!({
            "id": request_id_to_json(&self.request_id),
            "result": {
                "decision": self.decision.wire_value(),
            }
        })
    }

    /// Encode as a single JSON line without trailing newline.
    pub fn to_wire_line(&self) -> Result<String, DecisionError> {
        serde_json::to_string(&self.to_wire_json()).map_err(DecisionError::Json)
    }
}

/// Typed `serverRequest/resolved` notification (`ServerRequestResolvedNotification` in `0.179.0`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ServerRequestResolved {
    pub thread_id: String,
    pub request_id: RequestId,
}

/// Errors produced while parsing approval requests, building exact-ID replies, or running a session.
#[derive(Debug)]
pub enum DecisionError {
    InvalidRequest(String),
    UnsupportedServerRequest {
        id: RequestId,
        method: String,
    },
    RequestIdMismatch {
        expected: RequestId,
        actual: RequestId,
    },
    DuplicateRequestId(RequestId),
    UnknownRequestId(RequestId),
    AlreadyResolved(RequestId),
    DecisionNotAvailable {
        request_id: RequestId,
        decision: OneTimeDecision,
    },
    Io(std::io::Error),
    Json(serde_json::Error),
    Timeout {
        context: String,
        timeout: Duration,
    },
    UnexpectedEof {
        context: String,
    },
    FrameTooLarge {
        limit: usize,
    },
    SkippedMessageLimit {
        context: String,
        limit: usize,
    },
    Rpc(RpcError),
    ShutdownTimeout {
        timeout: Duration,
    },
    Closed,
}

impl fmt::Display for DecisionError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidRequest(msg) => write!(f, "invalid approval request: {msg}"),
            Self::UnsupportedServerRequest { id, method } => {
                write!(f, "unsupported server request `{method}` (id {id})")
            }
            Self::RequestIdMismatch { expected, actual } => {
                write!(
                    f,
                    "approval request id mismatch: expected {expected}, got {actual}"
                )
            }
            Self::DuplicateRequestId(id) => {
                write!(f, "duplicate pending approval request id {id}")
            }
            Self::UnknownRequestId(id) => {
                write!(f, "no pending approval request with exact id {id}")
            }
            Self::AlreadyResolved(id) => {
                write!(f, "approval request {id} was already resolved")
            }
            Self::DecisionNotAvailable {
                request_id,
                decision,
            } => write!(
                f,
                "decision `{}` is not available for approval request {request_id}",
                decision.wire_value()
            ),
            Self::Io(err) => write!(f, "approval session I/O error: {err}"),
            Self::Json(err) => write!(f, "approval session JSON error: {err}"),
            Self::Timeout { context, timeout } => {
                write!(f, "approval session timed out during `{context}` after {timeout:?}")
            }
            Self::UnexpectedEof { context } => {
                write!(f, "app-server closed stdout during `{context}`")
            }
            Self::FrameTooLarge { limit } => {
                write!(f, "app-server frame exceeded {limit} byte limit")
            }
            Self::SkippedMessageLimit { context, limit } => {
                write!(
                    f,
                    "app-server exceeded {limit} non-matching messages during `{context}`"
                )
            }
            Self::Rpc(err) => write!(f, "app-server {err}"),
            Self::ShutdownTimeout { timeout } => {
                write!(
                    f,
                    "app-server did not exit within {timeout:?}; process was terminated"
                )
            }
            Self::Closed => write!(f, "approval session is closed"),
        }
    }
}

impl std::error::Error for DecisionError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Io(err) => Some(err),
            Self::Json(err) => Some(err),
            _ => None,
        }
    }
}

impl From<std::io::Error> for DecisionError {
    fn from(err: std::io::Error) -> Self {
        Self::Io(err)
    }
}

impl From<serde_json::Error> for DecisionError {
    fn from(err: serde_json::Error) -> Self {
        Self::Json(err)
    }
}

/// Parse a raw JSON-RPC line representing a Codex server->client approval request.
pub fn parse_server_request_frame(line: &str) -> Result<ApprovalRequest, DecisionError> {
    let value: Value = serde_json::from_str(line)?;
    parse_server_request_value(&value)
}

/// Parse a decoded JSON value representing a Codex server->client approval request.
pub fn parse_server_request_value(value: &Value) -> Result<ApprovalRequest, DecisionError> {
    let obj = value
        .as_object()
        .ok_or_else(|| DecisionError::InvalidRequest("server request must be a JSON object".into()))?;
    let id_val = obj
        .get("id")
        .filter(|v| !v.is_null())
        .ok_or_else(|| DecisionError::InvalidRequest("server request missing non-null `id`".into()))?;
    let id = parse_request_id(id_val)?;
    let method = obj
        .get("method")
        .and_then(Value::as_str)
        .ok_or_else(|| DecisionError::InvalidRequest("server request missing string `method`".into()))?;
    let params = obj.get("params");
    parse_server_request(id, method, params)
}

/// Parse a server->client request given its already-decoded `(id, method, params)`.
pub fn parse_server_request(
    id: RequestId,
    method: &str,
    params: Option<&Value>,
) -> Result<ApprovalRequest, DecisionError> {
    validate_request_id(&id)?;
    match method {
        COMMAND_EXECUTION_APPROVAL_METHOD => {
            let params = require_params_object(method, params)?;
            Ok(ApprovalRequest::CommandExecution(
                parse_command_approval_params(id, params)?,
            ))
        }
        FILE_CHANGE_APPROVAL_METHOD => {
            let params = require_params_object(method, params)?;
            Ok(ApprovalRequest::FileChange(
                parse_file_change_approval_params(id, params)?,
            ))
        }
        other => Err(DecisionError::UnsupportedServerRequest {
            id,
            method: other.to_string(),
        }),
    }
}

/// Parse a `serverRequest/resolved` notification, returning `Ok(None)` for unrelated notifications.
pub fn parse_server_request_resolved(
    notification: &Notification,
) -> Result<Option<ServerRequestResolved>, DecisionError> {
    if notification.method != SERVER_REQUEST_RESOLVED_METHOD {
        return Ok(None);
    }
    let params = require_params_object(SERVER_REQUEST_RESOLVED_METHOD, notification.params.as_ref())?;
    let thread_id = require_non_empty_string(params, "threadId")?;
    let id_val = params.get("requestId").ok_or_else(|| {
        DecisionError::InvalidRequest("serverRequest/resolved missing `requestId`".into())
    })?;
    let request_id = parse_request_id(id_val)?;
    Ok(Some(ServerRequestResolved {
        thread_id,
        request_id,
    }))
}

/// Build an exact-ID one-time approval reply after verifying `expected_id` matches `request`.
pub fn build_reply(
    request: &ApprovalRequest,
    expected_id: &RequestId,
    decision: OneTimeDecision,
) -> Result<ApprovalReply, DecisionError> {
    validate_request_id(expected_id)?;
    if request.request_id() != expected_id {
        return Err(DecisionError::RequestIdMismatch {
            expected: expected_id.clone(),
            actual: request.request_id().clone(),
        });
    }
    if !request.supports_decision(decision) {
        return Err(DecisionError::DecisionNotAvailable {
            request_id: request.request_id().clone(),
            decision,
        });
    }
    Ok(ApprovalReply {
        request_id: request.request_id().clone(),
        method: request.method(),
        decision,
    })
}

/// Exact-ID pending approval registry that prevents duplicate, stale, or mismatched replies.
#[derive(Debug, Default)]
pub struct PendingApprovals {
    pending: HashMap<RequestId, ApprovalRequest>,
    resolved: HashSet<RequestId>,
}

impl PendingApprovals {
    pub fn new() -> Self {
        Self::default()
    }

    /// Record an incoming approval request. Rejects duplicate active or already-resolved IDs.
    pub fn register(&mut self, request: ApprovalRequest) -> Result<(), DecisionError> {
        let id = request.request_id().clone();
        validate_request_id(&id)?;
        if self.pending.contains_key(&id) {
            return Err(DecisionError::DuplicateRequestId(id));
        }
        if self.resolved.contains(&id) {
            return Err(DecisionError::AlreadyResolved(id));
        }
        self.pending.insert(id, request);
        Ok(())
    }

    pub fn get(&self, id: &RequestId) -> Option<&ApprovalRequest> {
        self.pending.get(id)
    }

    pub fn len(&self) -> usize {
        self.pending.len()
    }

    pub fn is_empty(&self) -> bool {
        self.pending.is_empty()
    }

    /// Build a one-time reply for the exact pending `request_id` and mark it resolved.
    pub fn reply(
        &mut self,
        request_id: &RequestId,
        decision: OneTimeDecision,
    ) -> Result<ApprovalReply, DecisionError> {
        validate_request_id(request_id)?;
        if self.resolved.contains(request_id) {
            return Err(DecisionError::AlreadyResolved(request_id.clone()));
        }
        let Some(request) = self.pending.get(request_id) else {
            return Err(DecisionError::UnknownRequestId(request_id.clone()));
        };
        let reply = build_reply(request, request_id, decision)?;
        self.pending.remove(request_id);
        self.resolved.insert(request_id.clone());
        Ok(reply)
    }

    /// Record a `serverRequest/resolved` notification. Returns `true` if a pending request was cleared.
    pub fn mark_resolved(&mut self, resolved: &ServerRequestResolved) -> bool {
        let removed = self.pending.remove(&resolved.request_id).is_some();
        self.resolved.insert(resolved.request_id.clone());
        removed
    }
}

/// Inbound event yielded by [`ApprovalSession::next_event`].
#[derive(Debug, Clone, PartialEq)]
pub enum SessionEvent {
    Approval(Box<ApprovalRequest>),
    Notification(Notification),
    RejectedServerRequest { id: RequestId, method: String },
}

enum IncomingFrame {
    Response {
        id: RequestId,
        result: Value,
    },
    Error {
        id: RequestId,
        error: RpcError,
    },
    Notification(Notification),
    ServerRequest {
        id: RequestId,
        method: String,
        params: Option<Value>,
    },
}

/// Bounded synchronous stdio App Server session that surfaces command/file approval requests
/// for explicit exact-ID one-time replies while failing closed on unsupported server requests.
pub struct ApprovalSession {
    child: Child,
    stdin: Option<ChildStdin>,
    stdout: Option<ChildStdout>,
    read_buf: Vec<u8>,
    next_id: i64,
    config: Config,
    initialize_response: InitializeResponse,
    pending: PendingApprovals,
    buffered_events: VecDeque<SessionEvent>,
    closed: bool,
}

impl ApprovalSession {
    /// Spawn a disposable local `codex app-server --listen stdio://` child and perform the
    /// `initialize` / `initialized` handshake.
    pub fn connect(mut command: Command, config: Config) -> Result<Self, DecisionError> {
        command
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null());
        let mut child = command.spawn()?;
        let stdin = child.stdin.take().ok_or_else(|| {
            DecisionError::InvalidRequest("child stdin pipe unavailable".into())
        })?;
        let stdout = child.stdout.take().ok_or_else(|| {
            DecisionError::InvalidRequest("child stdout pipe unavailable".into())
        })?;

        let mut session = Self {
            child,
            stdin: Some(stdin),
            stdout: Some(stdout),
            read_buf: Vec::new(),
            next_id: 1,
            config,
            initialize_response: InitializeResponse {
                user_agent: String::new(),
                codex_home: String::new(),
                platform_family: String::new(),
                platform_os: String::new(),
            },
            pending: PendingApprovals::new(),
            buffered_events: VecDeque::new(),
            closed: false,
        };

        let init_params = build_initialize_params(&session.config);
        let init_value = match session.request_raw("initialize", Some(init_params)) {
            Ok(value) => value,
            Err(err) => {
                session.force_cleanup();
                return Err(err);
            }
        };
        let init_resp = match InitializeResponse::from_json(init_value) {
            Ok(resp) => resp,
            Err(err) => {
                session.force_cleanup();
                return Err(DecisionError::InvalidRequest(err.to_string()));
            }
        };
        session.initialize_response = init_resp;

        if let Err(err) = session.notify("initialized", None) {
            session.force_cleanup();
            return Err(err);
        }

        Ok(session)
    }

    pub fn initialize_response(&self) -> &InitializeResponse {
        &self.initialize_response
    }

    pub fn pending_approvals(&self) -> &PendingApprovals {
        &self.pending
    }

    /// Send a JSON-RPC request and return its matching `result` payload.
    ///
    /// Notifications and approval requests arriving while awaiting the response are buffered and
    /// later returned by [`Self::next_event`]. Unsupported server requests are rejected fail-closed.
    pub fn request_raw(&mut self, method: &str, params: Option<Value>) -> Result<Value, DecisionError> {
        if self.closed {
            return Err(DecisionError::Closed);
        }
        let id = self.next_id;
        self.next_id = self
            .next_id
            .checked_add(1)
            .ok_or_else(|| DecisionError::InvalidRequest("request id counter overflow".into()))?;
        let expected_id = RequestId::Integer(id);

        let mut payload = Map::new();
        payload.insert("id".to_string(), Value::from(id));
        payload.insert("method".to_string(), Value::String(method.to_string()));
        if let Some(params) = params {
            payload.insert("params".to_string(), params);
        }
        self.write_frame(&Value::Object(payload))?;

        let deadline = Instant::now() + self.config.timeout;
        let mut skipped = 0usize;

        loop {
            let line = self.read_line_until(method, deadline)?;
            let trimmed = line.trim();
            if trimmed.is_empty() {
                continue;
            }
            match parse_incoming_frame(trimmed)? {
                IncomingFrame::Response { id, result } => {
                    if id == expected_id {
                        return Ok(result);
                    }
                    skipped += 1;
                }
                IncomingFrame::Error { id, error } => {
                    if id == expected_id {
                        return Err(DecisionError::Rpc(error));
                    }
                    skipped += 1;
                }
                IncomingFrame::Notification(notification) => {
                    self.record_notification(notification)?;
                    skipped += 1;
                }
                IncomingFrame::ServerRequest { id, method, params } => {
                    let event = self.handle_server_request(id, method, params)?;
                    self.push_event(event);
                    skipped += 1;
                }
            }
            if skipped > self.config.max_skipped_messages {
                return Err(DecisionError::SkippedMessageLimit {
                    context: method.to_string(),
                    limit: self.config.max_skipped_messages,
                });
            }
        }
    }

    /// Send a JSON-RPC notification (no `id`).
    pub fn notify(&mut self, method: &str, params: Option<Value>) -> Result<(), DecisionError> {
        if self.closed {
            return Err(DecisionError::Closed);
        }
        let mut payload = Map::new();
        payload.insert("method".to_string(), Value::String(method.to_string()));
        if let Some(params) = params {
            payload.insert("params".to_string(), params);
        }
        self.write_frame(&Value::Object(payload))
    }

    /// Return the next buffered or newly read [`SessionEvent`] within `timeout`.
    pub fn next_event(&mut self, timeout: Duration) -> Result<SessionEvent, DecisionError> {
        if let Some(event) = self.buffered_events.pop_front() {
            return Ok(event);
        }
        if self.closed {
            return Err(DecisionError::Closed);
        }
        let deadline = Instant::now() + timeout;
        let mut skipped = 0usize;
        loop {
            let line = match self.read_line_until("event", deadline) {
                Ok(line) => line,
                Err(DecisionError::Timeout { context, .. }) => {
                    return Err(DecisionError::Timeout { context, timeout });
                }
                Err(err) => return Err(err),
            };
            let trimmed = line.trim();
            if trimmed.is_empty() {
                continue;
            }
            match parse_incoming_frame(trimmed)? {
                IncomingFrame::Notification(notification) => {
                    if let Some(resolved) = parse_server_request_resolved(&notification)? {
                        self.pending.mark_resolved(&resolved);
                    }
                    return Ok(SessionEvent::Notification(notification));
                }
                IncomingFrame::ServerRequest { id, method, params } => {
                    return self.handle_server_request(id, method, params);
                }
                IncomingFrame::Response { .. } | IncomingFrame::Error { .. } => {
                    skipped += 1;
                    if skipped > self.config.max_skipped_messages {
                        return Err(DecisionError::SkippedMessageLimit {
                            context: "event".to_string(),
                            limit: self.config.max_skipped_messages,
                        });
                    }
                }
            }
        }
    }

    /// Send an exact-ID one-time allow or deny reply for a pending approval request.
    pub fn reply(
        &mut self,
        request_id: &RequestId,
        decision: OneTimeDecision,
    ) -> Result<ApprovalReply, DecisionError> {
        if self.closed {
            return Err(DecisionError::Closed);
        }
        let reply = self.pending.reply(request_id, decision)?;
        self.write_frame(&reply.to_wire_json())?;
        Ok(reply)
    }

    /// Cleanly shut down the disposable child process.
    pub fn shutdown(mut self) -> Result<ExitStatus, DecisionError> {
        self.closed = true;
        self.stdin.take();
        self.stdout.take();

        if let Some(status) = wait_with_timeout(&mut self.child, self.config.shutdown_timeout)? {
            return Ok(status);
        }

        terminate_and_reap(&mut self.child, self.config.shutdown_timeout);
        Err(DecisionError::ShutdownTimeout {
            timeout: self.config.shutdown_timeout,
        })
    }

    fn record_notification(&mut self, notification: Notification) -> Result<(), DecisionError> {
        if let Some(resolved) = parse_server_request_resolved(&notification)? {
            self.pending.mark_resolved(&resolved);
        }
        self.push_event(SessionEvent::Notification(notification));
        Ok(())
    }

    fn handle_server_request(
        &mut self,
        id: RequestId,
        method: String,
        params: Option<Value>,
    ) -> Result<SessionEvent, DecisionError> {
        match parse_server_request(id, &method, params.as_ref()) {
            Ok(approval) => {
                self.pending.register(approval.clone())?;
                Ok(SessionEvent::Approval(Box::new(approval)))
            }
            Err(DecisionError::UnsupportedServerRequest { id, method }) => {
                let reject = json!({
                    "id": request_id_to_json(&id),
                    "error": {
                        "code": UNSUPPORTED_SERVER_REQUEST_CODE,
                        "message": UNSUPPORTED_SERVER_REQUEST_MESSAGE,
                    }
                });
                let _ = self.write_frame(&reject);
                Ok(SessionEvent::RejectedServerRequest { id, method })
            }
            Err(err) => Err(err),
        }
    }

    fn push_event(&mut self, event: SessionEvent) {
        if self.config.max_notifications == 0 {
            return;
        }
        if self.buffered_events.len() >= self.config.max_notifications {
            self.buffered_events.pop_front();
        }
        self.buffered_events.push_back(event);
    }

    fn write_frame(&mut self, value: &Value) -> Result<(), DecisionError> {
        let stdin = self.stdin.as_mut().ok_or(DecisionError::Closed)?;
        let mut bytes = serde_json::to_vec(value)?;
        bytes.push(b'\n');
        stdin.write_all(&bytes)?;
        stdin.flush()?;
        Ok(())
    }

    fn read_line_until(&mut self, context: &str, deadline: Instant) -> Result<String, DecisionError> {
        loop {
            if let Some(newline_pos) = self.read_buf.iter().position(|&b| b == b'\n') {
                if newline_pos > self.config.max_line_bytes {
                    return Err(DecisionError::FrameTooLarge {
                        limit: self.config.max_line_bytes,
                    });
                }
                let mut line_bytes: Vec<u8> = self.read_buf.drain(..=newline_pos).collect();
                line_bytes.pop();
                if line_bytes.last() == Some(&b'\r') {
                    line_bytes.pop();
                }
                return String::from_utf8(line_bytes)
                    .map_err(|err| DecisionError::InvalidRequest(format!("non-UTF-8 frame: {err}")));
            }

            if self.read_buf.len() > self.config.max_line_bytes {
                return Err(DecisionError::FrameTooLarge {
                    limit: self.config.max_line_bytes,
                });
            }

            let stdout = self.stdout.as_mut().ok_or(DecisionError::Closed)?;
            if !poll_readable_until(stdout.as_raw_fd(), deadline)? {
                return Err(DecisionError::Timeout {
                    context: context.to_string(),
                    timeout: self.config.timeout,
                });
            }

            let mut chunk = [0u8; READ_CHUNK_BYTES];
            let n = match stdout.read(&mut chunk) {
                Ok(n) => n,
                Err(err) if err.kind() == std::io::ErrorKind::Interrupted => continue,
                Err(err) => return Err(DecisionError::Io(err)),
            };
            if n == 0 {
                if !self.read_buf.is_empty() {
                    if self.read_buf.len() > self.config.max_line_bytes {
                        return Err(DecisionError::FrameTooLarge {
                            limit: self.config.max_line_bytes,
                        });
                    }
                    let trailing = std::mem::take(&mut self.read_buf);
                    return String::from_utf8(trailing).map_err(|err| {
                        DecisionError::InvalidRequest(format!("non-UTF-8 trailing frame: {err}"))
                    });
                }
                return Err(DecisionError::UnexpectedEof {
                    context: context.to_string(),
                });
            }
            self.read_buf.extend_from_slice(&chunk[..n]);
        }
    }

    fn force_cleanup(&mut self) {
        if self.closed {
            return;
        }
        self.closed = true;
        self.stdin.take();
        self.stdout.take();
        let grace = self.config.shutdown_timeout.min(Duration::from_millis(200));
        if matches!(wait_with_timeout(&mut self.child, grace), Ok(Some(_))) {
            return;
        }
        terminate_and_reap(&mut self.child, grace);
    }
}

impl Drop for ApprovalSession {
    fn drop(&mut self) {
        self.force_cleanup();
    }
}

fn build_initialize_params(config: &Config) -> Value {
    let client_info = json!({
        "name": config.client_info.name,
        "title": config.client_info.title,
        "version": config.client_info.version,
    });
    let capabilities = config.capabilities.as_ref().map(|caps| {
        let mut map = Map::new();
        map.insert("experimentalApi".to_string(), Value::Bool(caps.experimental_api));
        map.insert(
            "requestAttestation".to_string(),
            Value::Bool(caps.request_attestation),
        );
        if !caps.opt_out_notification_methods.is_empty() {
            map.insert(
                "optOutNotificationMethods".to_string(),
                Value::Array(
                    caps.opt_out_notification_methods
                        .iter()
                        .cloned()
                        .map(Value::String)
                        .collect(),
                ),
            );
        }
        Value::Object(map)
    });
    json!({
        "clientInfo": client_info,
        "capabilities": capabilities,
    })
}

fn parse_command_approval_params(
    request_id: RequestId,
    params: &Map<String, Value>,
) -> Result<CommandApprovalRequest, DecisionError> {
    let kind = match params.get("kind") {
        None | Some(Value::Null) => CommandExecutionApprovalKind::Command,
        Some(Value::String(raw)) => CommandExecutionApprovalKind::parse(raw)?,
        Some(_) => {
            return Err(DecisionError::InvalidRequest(
                "command approval `kind` must be a string".into(),
            ));
        }
    };
    let thread_id = require_non_empty_string(params, "threadId")?;
    let turn_id = require_non_empty_string(params, "turnId")?;
    let item_id = require_non_empty_string(params, "itemId")?;
    let started_at_ms = require_i64(params, "startedAtMs")?;
    let approval_id = optional_non_empty_string(params, "approvalId")?;
    let environment_id = optional_string(params, "environmentId")?;
    let reason = optional_string(params, "reason")?;
    let command = optional_string(params, "command")?;
    let cwd = optional_string(params, "cwd")?;
    let available_decisions = match params.get("availableDecisions") {
        None | Some(Value::Null) => None,
        Some(Value::Array(items)) => {
            let mut parsed = Vec::with_capacity(items.len());
            for item in items {
                parsed.push(AvailableCommandDecision::from_json(item)?);
            }
            Some(parsed)
        }
        Some(_) => {
            return Err(DecisionError::InvalidRequest(
                "command approval `availableDecisions` must be an array or null".into(),
            ));
        }
    };
    let network_approval_context = match params.get("networkApprovalContext") {
        None | Some(Value::Null) => None,
        Some(v @ Value::Object(_)) => Some(v.clone()),
        Some(_) => {
            return Err(DecisionError::InvalidRequest(
                "command approval `networkApprovalContext` must be an object or null".into(),
            ));
        }
    };
    let has_proposed_execpolicy_amendment = match params.get("proposedExecpolicyAmendment") {
        None | Some(Value::Null) => false,
        Some(Value::Array(_)) => true,
        Some(_) => {
            return Err(DecisionError::InvalidRequest(
                "command approval `proposedExecpolicyAmendment` must be an array or null".into(),
            ));
        }
    };
    let has_proposed_network_policy_amendments = match params.get("proposedNetworkPolicyAmendments")
    {
        None | Some(Value::Null) => false,
        Some(Value::Array(arr)) => !arr.is_empty(),
        Some(_) => {
            return Err(DecisionError::InvalidRequest(
                "command approval `proposedNetworkPolicyAmendments` must be an array or null"
                    .into(),
            ));
        }
    };

    Ok(CommandApprovalRequest {
        request_id,
        kind,
        thread_id,
        turn_id,
        item_id,
        started_at_ms,
        approval_id,
        environment_id,
        reason,
        command,
        cwd,
        available_decisions,
        network_approval_context,
        has_proposed_execpolicy_amendment,
        has_proposed_network_policy_amendments,
    })
}

fn parse_file_change_approval_params(
    request_id: RequestId,
    params: &Map<String, Value>,
) -> Result<FileChangeApprovalRequest, DecisionError> {
    let thread_id = require_non_empty_string(params, "threadId")?;
    let turn_id = require_non_empty_string(params, "turnId")?;
    let item_id = require_non_empty_string(params, "itemId")?;
    let started_at_ms = require_i64(params, "startedAtMs")?;
    let reason = optional_string(params, "reason")?;
    let grant_root = optional_string(params, "grantRoot")?;

    Ok(FileChangeApprovalRequest {
        request_id,
        thread_id,
        turn_id,
        item_id,
        started_at_ms,
        reason,
        grant_root,
    })
}

fn require_params_object<'a>(
    method: &str,
    params: Option<&'a Value>,
) -> Result<&'a Map<String, Value>, DecisionError> {
    params
        .and_then(Value::as_object)
        .ok_or_else(|| DecisionError::InvalidRequest(format!("`{method}` params must be an object")))
}

fn require_non_empty_string(
    map: &Map<String, Value>,
    field: &str,
) -> Result<String, DecisionError> {
    let value = map
        .get(field)
        .and_then(Value::as_str)
        .ok_or_else(|| DecisionError::InvalidRequest(format!("missing string field `{field}`")))?;
    if value.trim().is_empty() {
        return Err(DecisionError::InvalidRequest(format!(
            "field `{field}` must not be empty"
        )));
    }
    if value.contains('\0') {
        return Err(DecisionError::InvalidRequest(format!(
            "field `{field}` must not contain NUL bytes"
        )));
    }
    Ok(value.to_string())
}

fn optional_string(map: &Map<String, Value>, field: &str) -> Result<Option<String>, DecisionError> {
    match map.get(field) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(s)) => Ok(Some(s.clone())),
        Some(_) => Err(DecisionError::InvalidRequest(format!(
            "field `{field}` must be a string or null"
        ))),
    }
}

fn optional_non_empty_string(
    map: &Map<String, Value>,
    field: &str,
) -> Result<Option<String>, DecisionError> {
    match optional_string(map, field)? {
        None => Ok(None),
        Some(s) if s.trim().is_empty() => Err(DecisionError::InvalidRequest(format!(
            "field `{field}` must not be empty when present"
        ))),
        Some(s) if s.contains('\0') => Err(DecisionError::InvalidRequest(format!(
            "field `{field}` must not contain NUL bytes"
        ))),
        Some(s) => Ok(Some(s)),
    }
}

fn require_i64(map: &Map<String, Value>, field: &str) -> Result<i64, DecisionError> {
    map.get(field)
        .and_then(Value::as_i64)
        .ok_or_else(|| DecisionError::InvalidRequest(format!("missing integer field `{field}`")))
}

fn parse_request_id(value: &Value) -> Result<RequestId, DecisionError> {
    let id = match value {
        Value::Number(n) => n
            .as_i64()
            .map(RequestId::Integer)
            .ok_or_else(|| DecisionError::InvalidRequest("request `id` integer out of i64 range".into()))?,
        Value::String(s) => RequestId::String(s.clone()),
        _ => {
            return Err(DecisionError::InvalidRequest(
                "request `id` must be an integer or string".into(),
            ));
        }
    };
    validate_request_id(&id)?;
    Ok(id)
}

fn validate_request_id(id: &RequestId) -> Result<(), DecisionError> {
    if let RequestId::String(s) = id {
        if s.trim().is_empty() {
            return Err(DecisionError::InvalidRequest(
                "string request `id` must not be empty".into(),
            ));
        }
        if s.contains('\0') {
            return Err(DecisionError::InvalidRequest(
                "string request `id` must not contain NUL bytes".into(),
            ));
        }
    }
    Ok(())
}

fn request_id_to_json(id: &RequestId) -> Value {
    match id {
        RequestId::Integer(n) => Value::from(*n),
        RequestId::String(s) => Value::String(s.clone()),
    }
}

fn parse_incoming_frame(line: &str) -> Result<IncomingFrame, DecisionError> {
    let value: Value = serde_json::from_str(line)?;
    let Value::Object(mut map) = value else {
        return Err(DecisionError::InvalidRequest(
            "JSON-RPC message must be a JSON object".into(),
        ));
    };

    if let Some(method_val) = map.remove("method") {
        let Value::String(method) = method_val else {
            return Err(DecisionError::InvalidRequest(
                "JSON-RPC `method` field must be a string".into(),
            ));
        };
        let params = map.remove("params");
        if let Some(id_val) = map.remove("id")
            && !id_val.is_null()
        {
            let id = parse_request_id(&id_val)?;
            return Ok(IncomingFrame::ServerRequest { id, method, params });
        }
        return Ok(IncomingFrame::Notification(Notification { method, params }));
    }

    let id_val = map
        .remove("id")
        .ok_or_else(|| DecisionError::InvalidRequest("response missing `id` field".into()))?;
    let id = parse_request_id(&id_val)?;

    if let Some(error_val) = map.remove("error") {
        let error = parse_rpc_error(error_val)?;
        return Ok(IncomingFrame::Error { id, error });
    }
    if let Some(result) = map.remove("result") {
        return Ok(IncomingFrame::Response { id, result });
    }
    Err(DecisionError::InvalidRequest(
        "response missing both `result` and `error`".into(),
    ))
}

fn parse_rpc_error(value: Value) -> Result<RpcError, DecisionError> {
    let Value::Object(mut map) = value else {
        return Err(DecisionError::InvalidRequest(
            "JSON-RPC `error` field must be an object".into(),
        ));
    };
    let code = map
        .remove("code")
        .and_then(|v| v.as_i64())
        .ok_or_else(|| DecisionError::InvalidRequest("JSON-RPC `error.code` must be an integer".into()))?;
    let message = map
        .remove("message")
        .and_then(|v| match v {
            Value::String(s) => Some(s),
            _ => None,
        })
        .ok_or_else(|| DecisionError::InvalidRequest("JSON-RPC `error.message` must be a string".into()))?;
    let data = map.remove("data");
    Ok(RpcError {
        code,
        message,
        data,
    })
}

fn poll_readable_until(fd: i32, deadline: Instant) -> Result<bool, DecisionError> {
    loop {
        let Some(remaining) = deadline.checked_duration_since(Instant::now()) else {
            return Ok(false);
        };
        let timeout_ms = remaining.as_millis().max(1).min(i32::MAX as u128) as libc::c_int;
        let mut pfd = libc::pollfd {
            fd,
            events: libc::POLLIN,
            revents: 0,
        };
        // SAFETY: `pfd` is a valid single-element pollfd struct for the duration of `poll`.
        let rc = unsafe { libc::poll(&mut pfd, 1, timeout_ms) };
        if rc < 0 {
            let err = std::io::Error::last_os_error();
            if err.kind() == std::io::ErrorKind::Interrupted {
                continue;
            }
            return Err(DecisionError::Io(err));
        }
        if rc == 0 {
            return Ok(false);
        }
        if pfd.revents & (libc::POLLIN | libc::POLLHUP | libc::POLLERR | libc::POLLNVAL) != 0 {
            return Ok(true);
        }
    }
}

fn wait_with_timeout(
    child: &mut Child,
    timeout: Duration,
) -> Result<Option<ExitStatus>, DecisionError> {
    let deadline = Instant::now() + timeout;
    loop {
        if let Some(status) = child.try_wait()? {
            return Ok(Some(status));
        }
        let Some(remaining) = deadline.checked_duration_since(Instant::now()) else {
            return Ok(None);
        };
        std::thread::sleep(remaining.min(SHUTDOWN_POLL_INTERVAL));
    }
}

fn terminate_and_reap(child: &mut Child, budget: Duration) {
    if let Ok(pid) = i32::try_from(child.id()) {
        // SAFETY: sending SIGTERM to our own still-unreaped direct child PID.
        unsafe {
            libc::kill(pid, libc::SIGTERM);
        }
        let term_grace = budget.min(Duration::from_millis(250));
        if matches!(wait_with_timeout(child, term_grace), Ok(Some(_))) {
            return;
        }
    }
    let _ = child.kill();
    let _ = child.wait();
}
