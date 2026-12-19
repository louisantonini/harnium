//! Adapter-local integration connecting the bounded ACP stdio client (`interfaces::acp`) with
//! typed `session/request_permission` validation and once-only selection
//! (`capabilities::acp_permission`).
//!
//! # Security and verification boundary
//!
//! - Fail-closed default: [`PermissionHandlingPolicy::FailClosed`] refuses every server-initiated
//!   client request with JSON-RPC `-32601` and aborts without sending any permission outcome.
//! - No automatic grants: answering a `session/request_permission` request requires an explicit
//!   caller-supplied [`ExplicitPermissionDecision`] bound to an exact `request_id`, exact
//!   `session_id`, optional exact `tool_call_id`, and an explicit once-only or cancel
//!   [`PermissionDecision`].
//! - One-shot enforcement: a decision is consumed by value for a single ACP RPC and can answer at
//!   most one matching request. Duplicate requests, second requests, mismatched IDs, persistent
//!   options (`allow_always`, `reject_always`), malformed frames, and non-permission client
//!   requests all fail closed.
//! - Permission decisions are exercised against synthetic ACP stdio fixtures.

use serde_json::{Map, Value, json};
use std::fmt;
use std::time::Duration;

use super::capabilities::acp_permission::{
    JSONRPC_VERSION, METHOD_SESSION_REQUEST_PERMISSION, PermissionDecision, PermissionError,
    PermissionRequest, PermissionResponse, PermissionTracker, RequestId as PermissionRequestId,
    validate_jsonrpc_response,
};
use super::capabilities::acp_turn::{
    METHOD_SESSION_PROMPT, PromptRequest, RequestId as TurnRequestId, TerminalFailure,
    TurnAggregator, TurnError, TurnOutcome, TurnSummary,
};
use super::interfaces::acp::{
    AcpClient, ClientRequest, ClientRequestAction, Error as RpcError, Notification,
    RequestId as RpcRequestId,
};

/// Truthful verification boundary for this permission client integration module.
pub const VERIFICATION_SCOPE: &str = "synthetic ACP stdio mock subprocess only (no live Antigravity CLI process, no account/user session access, no automatic grants, no TUI synchrony guarantee)";

/// Explicit opt-in, one-shot permission decision bound to an exact server-initiated
/// `session/request_permission` request.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExplicitPermissionDecision {
    request_id: PermissionRequestId,
    session_id: String,
    tool_call_id: Option<String>,
    decision: PermissionDecision,
}

impl ExplicitPermissionDecision {
    /// Construct a validated one-shot decision matching exact `request_id` and `session_id`.
    pub fn new(
        request_id: impl Into<PermissionRequestId>,
        session_id: impl Into<String>,
        decision: PermissionDecision,
    ) -> Result<Self, PermissionError> {
        let request_id = request_id.into();
        if let PermissionRequestId::String(ref id) = request_id
            && id.trim().is_empty()
        {
            return Err(PermissionError::InvalidInput(
                "request_id string must not be empty".into(),
            ));
        }

        let session_id = session_id.into();
        if session_id.trim().is_empty() {
            return Err(PermissionError::InvalidInput(
                "session_id must not be empty".into(),
            ));
        }

        if let PermissionDecision::SelectOnceOption { ref option_id } = decision
            && option_id.trim().is_empty()
        {
            return Err(PermissionError::InvalidInput(
                "option_id must not be empty".into(),
            ));
        }

        Ok(Self {
            request_id,
            session_id,
            tool_call_id: None,
            decision,
        })
    }

    /// Further bind this one-shot decision to an exact `toolCallId`.
    pub fn with_tool_call_id(
        mut self,
        tool_call_id: impl Into<String>,
    ) -> Result<Self, PermissionError> {
        let tool_call_id = tool_call_id.into();
        if tool_call_id.trim().is_empty() {
            return Err(PermissionError::InvalidInput(
                "tool_call_id must not be empty".into(),
            ));
        }
        self.tool_call_id = Some(tool_call_id);
        Ok(self)
    }

    pub fn request_id(&self) -> &PermissionRequestId {
        &self.request_id
    }

    pub fn session_id(&self) -> &str {
        &self.session_id
    }

    pub fn tool_call_id(&self) -> Option<&str> {
        self.tool_call_id.as_deref()
    }

    pub fn decision(&self) -> &PermissionDecision {
        &self.decision
    }
}

/// Explicit per-RPC policy for server-initiated client requests.
///
/// Defaults to [`Self::FailClosed`]: no server-initiated request is ever answered without explicit
/// caller opt-in.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub enum PermissionHandlingPolicy {
    /// Default fail-closed behavior: refuse every server-initiated client request with JSON-RPC
    /// `-32601` and abort.
    #[default]
    FailClosed,
    /// Explicit opt-in one-shot exact-request matcher: answer at most one
    /// `session/request_permission` request matching the exact `request_id`, `session_id`, and
    /// optional `tool_call_id`. Every other request, mismatch, duplicate, persistent option, or
    /// subsequent request fails closed.
    OneShotExact(ExplicitPermissionDecision),
}

/// Truthful evidence of the single `session/request_permission` request handled during an RPC.
#[derive(Debug, Clone, PartialEq)]
pub struct HandledPermission {
    pub request: PermissionRequest,
    pub response: PermissionResponse,
}

/// Outcome of an ACP RPC executed with an explicit [`PermissionHandlingPolicy`].
#[derive(Debug, Clone, PartialEq)]
pub struct PermissionRpcOutcome {
    /// Raw JSON-RPC `result` returned for the outer client request.
    pub result: Value,
    /// `Some` if and only if an exact matching `session/request_permission` request was received,
    /// validated, and answered during this RPC; `None` if no permission request occurred.
    pub handled_permission: Option<HandledPermission>,
}

/// Validated outcome of a typed `session/prompt` executed with an explicit
/// [`PermissionHandlingPolicy`].
#[derive(Debug, Clone, PartialEq)]
pub struct PermissionPromptOutcome {
    /// Validated JSON-RPC `result` returned for `session/prompt`.
    pub result: Value,
    /// Aggregated live turn updates and validated terminal state from [`TurnAggregator`].
    pub turn: TurnSummary,
    /// `Some` if and only if an exact matching `session/request_permission` request was received,
    /// validated, and answered during this prompt; `None` if no permission request occurred.
    pub handled_permission: Option<HandledPermission>,
}

/// Errors produced by permission-aware ACP RPC execution.
#[derive(Debug)]
pub enum PermissionClientError {
    /// Underlying ACP stdio transport or JSON-RPC error.
    Transport(RpcError),
    /// Permission frame validation, exact-scope check, staleness check, or once-only policy
    /// violation. When triggered by an inbound server request, the client already sent a
    /// `-32601` JSON-RPC rejection frame and aborted fail-closed.
    Permission(PermissionError),
    /// Typed `session/prompt` reply or `session/update` aggregation failed validation.
    Turn(TurnError),
    /// Bounded notification queue evicted messages before or during `session/prompt`.
    DroppedNotifications {
        operation: &'static str,
        dropped: usize,
    },
    /// Server sent a non-permission client request, which is always refused fail-closed even when
    /// a one-shot permission decision is configured.
    UnexpectedClientRequest {
        id: RpcRequestId,
        method: String,
        params: Option<Value>,
    },
    /// Server sent a second distinct `session/request_permission` after the one-shot decision was
    /// already consumed; refused fail-closed with no automatic grant or reuse.
    OneShotAlreadyConsumed {
        consumed_request_id: PermissionRequestId,
        incoming_request_id: PermissionRequestId,
    },
    /// Interactive permission decision was not received before the explicit wall-clock deadline.
    DecisionTimeout { timeout: Duration },
    /// Interactive stdin already had buffered bytes before `permission_request` was emitted.
    PrematureDecisionInput,
    /// Interactive permission decision input was missing, malformed, or violated binding rules.
    DecisionInput(String),
}

impl fmt::Display for PermissionClientError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Transport(err) => write!(f, "ACP transport error: {err}"),
            Self::Permission(err) => write!(f, "ACP permission error: {err}"),
            Self::Turn(err) => write!(f, "ACP turn error: {err}"),
            Self::DroppedNotifications { operation, dropped } => write!(
                f,
                "ACP notification buffer dropped {dropped} notification(s) during `{operation}`"
            ),
            Self::UnexpectedClientRequest { id, method, .. } => write!(
                f,
                "refused unexpected server-initiated client request `{method}` (id {id}); only exact `{METHOD_SESSION_REQUEST_PERMISSION}` opt-in is permitted"
            ),
            Self::OneShotAlreadyConsumed {
                consumed_request_id,
                incoming_request_id,
            } => write!(
                f,
                "refused second `{METHOD_SESSION_REQUEST_PERMISSION}` (id {incoming_request_id}); one-shot decision was already consumed by id {consumed_request_id}"
            ),
            Self::DecisionTimeout { timeout } => write!(
                f,
                "timed out after {} ms waiting for explicit permission decision",
                timeout.as_millis()
            ),
            Self::PrematureDecisionInput => write!(
                f,
                "refused premature permission decision input buffered before request was emitted"
            ),
            Self::DecisionInput(reason) => {
                write!(f, "invalid explicit permission decision input: {reason}")
            }
        }
    }
}

impl std::error::Error for PermissionClientError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Transport(err) => Some(err),
            Self::Permission(err) => Some(err),
            Self::Turn(err) => Some(err),
            Self::DroppedNotifications { .. }
            | Self::UnexpectedClientRequest { .. }
            | Self::OneShotAlreadyConsumed { .. }
            | Self::DecisionTimeout { .. }
            | Self::PrematureDecisionInput
            | Self::DecisionInput(_) => None,
        }
    }
}

impl From<RpcError> for PermissionClientError {
    fn from(err: RpcError) -> Self {
        Self::Transport(err)
    }
}

impl From<PermissionError> for PermissionClientError {
    fn from(err: PermissionError) -> Self {
        Self::Permission(err)
    }
}

impl From<TurnError> for PermissionClientError {
    fn from(err: TurnError) -> Self {
        Self::Turn(err)
    }
}

/// Execute an ACP JSON-RPC request on [`AcpClient`] using the client's configured default timeout
/// and an explicit [`PermissionHandlingPolicy`].
///
/// The policy is consumed by value for this single RPC and never persisted on [`AcpClient`].
pub fn request_with_permission_policy(
    client: &mut AcpClient,
    method: &str,
    params: Option<Value>,
    policy: PermissionHandlingPolicy,
) -> Result<PermissionRpcOutcome, PermissionClientError> {
    let timeout = client.default_timeout();
    request_with_timeout_and_permission_policy(client, method, params, timeout, policy)
}

/// Execute an ACP JSON-RPC request on [`AcpClient`] with an explicit wall-clock deadline and
/// [`PermissionHandlingPolicy`].
///
/// The policy is consumed by value for this single RPC and never persisted on [`AcpClient`].
pub fn request_with_timeout_and_permission_policy(
    client: &mut AcpClient,
    method: &str,
    params: Option<Value>,
    timeout: Duration,
    policy: PermissionHandlingPolicy,
) -> Result<PermissionRpcOutcome, PermissionClientError> {
    match policy {
        PermissionHandlingPolicy::FailClosed => {
            let result = client.request_with_timeout(method, params, timeout)?;
            Ok(PermissionRpcOutcome {
                result,
                handled_permission: None,
            })
        }
        PermissionHandlingPolicy::OneShotExact(rule) => {
            let mut tracker = PermissionTracker::for_session(rule.session_id())?;
            let mut remaining_rule = Some(rule);
            let mut consumed_request_id: Option<PermissionRequestId> = None;
            let mut handled_permission: Option<HandledPermission> = None;
            let mut handler_error: Option<PermissionClientError> = None;

            let rpc_result = client.request_with_client_request_handler(
                method,
                params,
                timeout,
                |incoming| {
                    handle_client_request(
                        incoming,
                        &mut tracker,
                        &mut remaining_rule,
                        &mut consumed_request_id,
                        &mut handled_permission,
                        &mut handler_error,
                    )
                },
            );

            if let Err(err) = rpc_result {
                if !matches!(err, RpcError::ClientRequestRefused { .. }) {
                    return Err(PermissionClientError::Transport(err));
                }
                if let Some(handler_err) = handler_error {
                    return Err(handler_err);
                }
                return Err(PermissionClientError::Transport(err));
            }
            if let Some(err) = handler_error {
                return Err(err);
            }
            let result = rpc_result.expect("checked ok above");
            Ok(PermissionRpcOutcome {
                result,
                handled_permission,
            })
        }
    }
}

/// Execute a typed `session/prompt` request on [`AcpClient`] with an explicit
/// [`PermissionHandlingPolicy`], validating the prompt response and aggregating live
/// `session/update` notifications via [`TurnAggregator`].
///
/// Fails closed if:
/// - a [`PermissionHandlingPolicy::OneShotExact`] decision's `session_id` does not match
///   `prompt.session_id` (checked before any wire traffic),
/// - bounded notification buffering dropped updates before or during `session/prompt`, or
/// - `session/update` notifications or the terminal `session/prompt` result fail
///   [`TurnAggregator`] validation (including missing/invalid `stopReason` or echoed
///   `sessionId` mismatch).
pub fn prompt_with_permission_policy(
    client: &mut AcpClient,
    prompt: &PromptRequest,
    policy: PermissionHandlingPolicy,
) -> Result<PermissionPromptOutcome, PermissionClientError> {
    if let PermissionHandlingPolicy::OneShotExact(ref rule) = policy
        && rule.session_id() != prompt.session_id
    {
        return Err(PermissionClientError::Permission(
            PermissionError::SessionIdMismatch {
                expected: prompt.session_id.clone(),
                actual: rule.session_id().to_owned(),
            },
        ));
    }

    let pre_dropped = client.take_dropped_notifications();
    if pre_dropped > 0 {
        return Err(PermissionClientError::DroppedNotifications {
            operation: METHOD_SESSION_PROMPT,
            dropped: pre_dropped,
        });
    }

    let prompt_id = TurnRequestId::Integer(1);
    let mut aggregator = TurnAggregator::for_prompt(prompt.session_id.clone(), prompt_id.clone())?;

    let outcome = request_with_permission_policy(
        client,
        METHOD_SESSION_PROMPT,
        Some(prompt.to_params_json()),
        policy,
    )?;

    let dropped = client.take_dropped_notifications();
    if dropped > 0 {
        return Err(PermissionClientError::DroppedNotifications {
            operation: METHOD_SESSION_PROMPT,
            dropped,
        });
    }

    let notifications = client.drain_notifications();
    for notification in &notifications {
        let frame = notification_to_jsonrpc_frame(notification);
        aggregator.ingest_frame(&frame)?;
    }

    let response_frame = json!({
        "jsonrpc": JSONRPC_VERSION,
        "id": prompt_id.to_json(),
        "result": outcome.result,
    });
    aggregator.ingest_frame(&response_frame)?;

    let turn = aggregator.into_summary();
    if let Some(TurnOutcome::Failed(failure)) = &turn.outcome {
        let msg = match failure {
            TerminalFailure::ProtocolViolation(reason) => reason.clone(),
            TerminalFailure::RpcError(err) => err.to_string(),
            TerminalFailure::UnexpectedEof { request_id } => {
                format!("unexpected EOF waiting for session/prompt response (id {request_id})")
            }
        };
        return Err(PermissionClientError::Turn(TurnError::MalformedFrame(msg)));
    }

    Ok(PermissionPromptOutcome {
        result: outcome.result,
        turn,
        handled_permission: outcome.handled_permission,
    })
}

/// Execute a typed `session/prompt` request on [`AcpClient`] with a one-time interactive
/// permission callback invoked only when a valid `session/request_permission` request arrives.
///
/// Security invariants:
/// - No automatic grants: the callback must return an [`ExplicitPermissionDecision`] bound to
///   the exact `request_id`, exact `session_id`, and exact `tool_call_id` (required).
/// - One-shot enforcement: at most one `session/request_permission` request is presented to the
///   callback; any second permission request or any non-permission client request is refused
///   fail-closed with JSON-RPC `-32601`.
/// - Any callback error (timeout, premature stdin, malformed JSON, mismatch, persistent option)
///   refuses the server request with JSON-RPC `-32601` and aborts fail-closed.
pub fn prompt_with_one_shot_permission_interaction<F>(
    client: &mut AcpClient,
    prompt: &PromptRequest,
    rpc_timeout: Duration,
    mut on_permission_request: F,
) -> Result<PermissionPromptOutcome, PermissionClientError>
where
    F: FnMut(&PermissionRequest) -> Result<ExplicitPermissionDecision, PermissionClientError>,
{
    let pre_dropped = client.take_dropped_notifications();
    if pre_dropped > 0 {
        return Err(PermissionClientError::DroppedNotifications {
            operation: METHOD_SESSION_PROMPT,
            dropped: pre_dropped,
        });
    }

    let prompt_id = TurnRequestId::Integer(1);
    let mut aggregator = TurnAggregator::for_prompt(prompt.session_id.clone(), prompt_id.clone())?;
    let mut tracker = PermissionTracker::for_session(&prompt.session_id)?;
    let mut consumed_request_id: Option<PermissionRequestId> = None;
    let mut handled_permission: Option<HandledPermission> = None;
    let mut handler_error: Option<PermissionClientError> = None;

    let rpc_result = client.request_with_client_request_handler(
        METHOD_SESSION_PROMPT,
        Some(prompt.to_params_json()),
        rpc_timeout,
        |incoming| {
            handle_interactive_client_request(
                incoming,
                &prompt.session_id,
                &mut tracker,
                &mut consumed_request_id,
                &mut handled_permission,
                &mut handler_error,
                &mut on_permission_request,
            )
        },
    );

    if let Err(err) = rpc_result {
        if !matches!(err, RpcError::ClientRequestRefused { .. }) {
            return Err(PermissionClientError::Transport(err));
        }
        if let Some(handler_err) = handler_error {
            return Err(handler_err);
        }
        return Err(PermissionClientError::Transport(err));
    }
    if let Some(err) = handler_error {
        return Err(err);
    }
    let result = rpc_result.expect("checked ok above");

    let dropped = client.take_dropped_notifications();
    if dropped > 0 {
        return Err(PermissionClientError::DroppedNotifications {
            operation: METHOD_SESSION_PROMPT,
            dropped,
        });
    }

    let notifications = client.drain_notifications();
    for notification in &notifications {
        let frame = notification_to_jsonrpc_frame(notification);
        aggregator.ingest_frame(&frame)?;
    }

    let response_frame = json!({
        "jsonrpc": JSONRPC_VERSION,
        "id": prompt_id.to_json(),
        "result": result,
    });
    aggregator.ingest_frame(&response_frame)?;

    let turn = aggregator.into_summary();
    if let Some(TurnOutcome::Failed(failure)) = &turn.outcome {
        let msg = match failure {
            TerminalFailure::ProtocolViolation(reason) => reason.clone(),
            TerminalFailure::RpcError(err) => err.to_string(),
            TerminalFailure::UnexpectedEof { request_id } => {
                format!("unexpected EOF waiting for session/prompt response (id {request_id})")
            }
        };
        return Err(PermissionClientError::Turn(TurnError::MalformedFrame(msg)));
    }

    Ok(PermissionPromptOutcome {
        result,
        turn,
        handled_permission,
    })
}

fn handle_interactive_client_request<F>(
    incoming: ClientRequest,
    expected_session_id: &str,
    tracker: &mut PermissionTracker,
    consumed_request_id: &mut Option<PermissionRequestId>,
    handled_permission: &mut Option<HandledPermission>,
    handler_error: &mut Option<PermissionClientError>,
    on_permission_request: &mut F,
) -> ClientRequestAction
where
    F: FnMut(&PermissionRequest) -> Result<ExplicitPermissionDecision, PermissionClientError>,
{
    if incoming.method != METHOD_SESSION_REQUEST_PERMISSION {
        *handler_error = Some(PermissionClientError::UnexpectedClientRequest {
            id: incoming.id,
            method: incoming.method,
            params: incoming.params,
        });
        return ClientRequestAction::Refuse;
    }

    let raw_frame = client_request_to_jsonrpc_value(&incoming);
    let parsed = match PermissionRequest::from_jsonrpc_request(&raw_frame) {
        Ok(req) => req,
        Err(err) => {
            *handler_error = Some(PermissionClientError::Permission(err));
            return ClientRequestAction::Refuse;
        }
    };

    if let Err(err) = tracker.register_request(parsed.clone()) {
        *handler_error = Some(PermissionClientError::Permission(err));
        return ClientRequestAction::Refuse;
    }

    if let Some(consumed) = consumed_request_id.as_ref() {
        *handler_error = Some(PermissionClientError::OneShotAlreadyConsumed {
            consumed_request_id: consumed.clone(),
            incoming_request_id: parsed.request_id,
        });
        return ClientRequestAction::Refuse;
    }

    let decision = match on_permission_request(&parsed) {
        Ok(decision) => decision,
        Err(err) => {
            *handler_error = Some(err);
            return ClientRequestAction::Refuse;
        }
    };

    if decision.request_id() != &parsed.request_id {
        *handler_error = Some(PermissionClientError::Permission(
            PermissionError::RequestIdMismatch {
                expected: parsed.request_id,
                actual: decision.request_id().clone(),
            },
        ));
        return ClientRequestAction::Refuse;
    }

    if decision.session_id() != expected_session_id {
        *handler_error = Some(PermissionClientError::Permission(
            PermissionError::SessionIdMismatch {
                expected: expected_session_id.to_owned(),
                actual: decision.session_id().to_owned(),
            },
        ));
        return ClientRequestAction::Refuse;
    }

    let Some(tool_call_id) = decision.tool_call_id() else {
        *handler_error = Some(PermissionClientError::DecisionInput(
            "explicit permission decision must bind exact `tool_call_id`".into(),
        ));
        return ClientRequestAction::Refuse;
    };

    let response = match tracker.decide_for_tool_call(
        decision.request_id(),
        decision.session_id(),
        tool_call_id,
        decision.decision(),
    ) {
        Ok(resp) => resp,
        Err(err) => {
            *handler_error = Some(PermissionClientError::Permission(err));
            return ClientRequestAction::Refuse;
        }
    };

    if let Err(err) =
        validate_jsonrpc_response(&response.to_jsonrpc_response(), &parsed, expected_session_id)
    {
        *handler_error = Some(PermissionClientError::Permission(err));
        return ClientRequestAction::Refuse;
    }

    *consumed_request_id = Some(parsed.request_id.clone());
    let result_json = response.to_result_json();
    *handled_permission = Some(HandledPermission {
        request: parsed,
        response,
    });
    ClientRequestAction::RespondResult(result_json)
}

fn handle_client_request(
    incoming: ClientRequest,
    tracker: &mut PermissionTracker,
    remaining_rule: &mut Option<ExplicitPermissionDecision>,
    consumed_request_id: &mut Option<PermissionRequestId>,
    handled_permission: &mut Option<HandledPermission>,
    handler_error: &mut Option<PermissionClientError>,
) -> ClientRequestAction {
    if incoming.method != METHOD_SESSION_REQUEST_PERMISSION {
        *handler_error = Some(PermissionClientError::UnexpectedClientRequest {
            id: incoming.id,
            method: incoming.method,
            params: incoming.params,
        });
        return ClientRequestAction::Refuse;
    }

    let raw_frame = client_request_to_jsonrpc_value(&incoming);
    let parsed = match PermissionRequest::from_jsonrpc_request(&raw_frame) {
        Ok(req) => req,
        Err(err) => {
            *handler_error = Some(PermissionClientError::Permission(err));
            return ClientRequestAction::Refuse;
        }
    };

    if let Err(err) = tracker.register_request(parsed.clone()) {
        *handler_error = Some(PermissionClientError::Permission(err));
        return ClientRequestAction::Refuse;
    }

    let Some(rule) = remaining_rule.as_ref() else {
        let consumed = consumed_request_id
            .clone()
            .expect("consumed_request_id recorded when one-shot rule was consumed");
        *handler_error = Some(PermissionClientError::OneShotAlreadyConsumed {
            consumed_request_id: consumed,
            incoming_request_id: parsed.request_id,
        });
        return ClientRequestAction::Refuse;
    };

    if &parsed.request_id != rule.request_id() {
        *handler_error = Some(PermissionClientError::Permission(
            PermissionError::RequestIdMismatch {
                expected: rule.request_id().clone(),
                actual: parsed.request_id,
            },
        ));
        return ClientRequestAction::Refuse;
    }

    let response = match rule.tool_call_id() {
        Some(tool_call_id) => tracker.decide_for_tool_call(
            rule.request_id(),
            rule.session_id(),
            tool_call_id,
            rule.decision(),
        ),
        None => tracker.decide(rule.request_id(), rule.session_id(), rule.decision()),
    };

    let response = match response {
        Ok(resp) => resp,
        Err(err) => {
            *handler_error = Some(PermissionClientError::Permission(err));
            return ClientRequestAction::Refuse;
        }
    };

    if let Err(err) =
        validate_jsonrpc_response(&response.to_jsonrpc_response(), &parsed, rule.session_id())
    {
        *handler_error = Some(PermissionClientError::Permission(err));
        return ClientRequestAction::Refuse;
    }

    *consumed_request_id = Some(parsed.request_id.clone());
    *remaining_rule = None;
    let result_json = response.to_result_json();
    *handled_permission = Some(HandledPermission {
        request: parsed,
        response,
    });
    ClientRequestAction::RespondResult(result_json)
}

fn client_request_to_jsonrpc_value(incoming: &ClientRequest) -> Value {
    let mut map = Map::new();
    map.insert(
        "jsonrpc".to_string(),
        Value::String(JSONRPC_VERSION.to_string()),
    );
    map.insert("id".to_string(), incoming.id.to_json());
    map.insert("method".to_string(), Value::String(incoming.method.clone()));
    if let Some(params) = &incoming.params {
        map.insert("params".to_string(), params.clone());
    }
    Value::Object(map)
}

fn notification_to_jsonrpc_frame(notification: &Notification) -> Value {
    let mut map = Map::new();
    map.insert(
        "jsonrpc".to_string(),
        Value::String(JSONRPC_VERSION.to_string()),
    );
    map.insert(
        "method".to_string(),
        Value::String(notification.method.clone()),
    );
    if let Some(params) = &notification.params {
        map.insert("params".to_string(), params.clone());
    }
    Value::Object(map)
}
