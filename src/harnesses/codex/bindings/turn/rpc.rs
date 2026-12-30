//! Typed Codex App Server (`0.179.0`) turn steering and interruption controls.
//!
//! Wire shapes follow `codex-app-server-protocol` (`0.179.0`):
//! - `turn/steer` (`TurnSteerParams` -> `TurnSteerResponse`)
//! - `turn/interrupt` (`TurnInterruptParams` -> `TurnInterruptResponse`)
//! - `turn/started` (`TurnStartedNotification`)
//! - `turn/completed` (`TurnCompletedNotification`)
//!
//! Both operations require an explicit non-empty `threadId` and non-empty expected active turn ID.
//! In particular, `turn/interrupt` rejects empty `turnId` locally so callers can never trigger
//! Codex's untargeted startup interrupt fallback.

use super::super::super::interfaces::app_server::{
    self, AppServerClient, Notification, RpcRequest, RpcResponse,
};
use serde_json::{Map, Value, json};
use std::fmt;
use std::time::{Duration, Instant};

/// Explicit target identity for controlling an in-flight Codex turn.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TurnTarget {
    pub thread_id: String,
    pub expected_turn_id: String,
}

impl TurnTarget {
    /// Construct and validate an explicit `(thread_id, expected_turn_id)` target.
    pub fn new(
        thread_id: impl Into<String>,
        expected_turn_id: impl Into<String>,
    ) -> Result<Self, TurnControlError> {
        let target = Self {
            thread_id: thread_id.into(),
            expected_turn_id: expected_turn_id.into(),
        };
        target.validate()?;
        Ok(target)
    }

    /// Validate that both `thread_id` and `expected_turn_id` are explicit non-empty identifiers.
    pub fn validate(&self) -> Result<(), TurnControlError> {
        validate_identifier("thread_id", &self.thread_id)?;
        validate_identifier("expected_turn_id", &self.expected_turn_id)?;
        Ok(())
    }
}

/// Steering input item (`UserInput` in Codex `0.179.0` v2 protocol).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SteerInputItem {
    Text { text: String },
}

impl SteerInputItem {
    pub fn text(text: impl Into<String>) -> Self {
        Self::Text { text: text.into() }
    }

    fn validate(&self) -> Result<(), TurnControlError> {
        match self {
            Self::Text { text } => {
                if text.trim().is_empty() {
                    return Err(TurnControlError::InvalidInput(
                        "steering text input must not be empty".into(),
                    ));
                }
                if text.contains('\0') {
                    return Err(TurnControlError::InvalidInput(
                        "steering text input must not contain NUL bytes".into(),
                    ));
                }
                Ok(())
            }
        }
    }

    fn to_json(&self) -> Value {
        match self {
            Self::Text { text } => json!({
                "type": "text",
                "text": text,
                "text_elements": [],
            }),
        }
    }
}

/// Typed `turn/steer` request (`TurnSteerParams` in Codex `0.179.0`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TurnSteerRequest {
    pub target: TurnTarget,
    pub input: Vec<SteerInputItem>,
    pub client_user_message_id: Option<String>,
}

impl TurnSteerRequest {
    pub fn text(target: TurnTarget, text: impl Into<String>) -> Self {
        Self {
            target,
            input: vec![SteerInputItem::text(text)],
            client_user_message_id: None,
        }
    }

    pub fn with_client_user_message_id(mut self, id: impl Into<String>) -> Self {
        self.client_user_message_id = Some(id.into());
        self
    }

    pub fn validate(&self) -> Result<(), TurnControlError> {
        self.target.validate()?;
        if self.input.is_empty() {
            return Err(TurnControlError::InvalidInput(
                "turn/steer input must contain at least one item".into(),
            ));
        }
        for item in &self.input {
            item.validate()?;
        }
        if let Some(id) = &self.client_user_message_id {
            validate_identifier("client_user_message_id", id)?;
        }
        Ok(())
    }
}

impl RpcRequest for TurnSteerRequest {
    type Response = TurnSteerResponse;
    const METHOD: &'static str = "turn/steer";

    fn params(&self) -> Option<Value> {
        let mut map = Map::new();
        map.insert(
            "threadId".to_string(),
            Value::String(self.target.thread_id.clone()),
        );
        map.insert(
            "expectedTurnId".to_string(),
            Value::String(self.target.expected_turn_id.clone()),
        );
        map.insert(
            "input".to_string(),
            Value::Array(self.input.iter().map(SteerInputItem::to_json).collect()),
        );
        if let Some(client_user_message_id) = &self.client_user_message_id {
            map.insert(
                "clientUserMessageId".to_string(),
                Value::String(client_user_message_id.clone()),
            );
        }
        Some(Value::Object(map))
    }
}

/// Typed `turn/steer` response (`TurnSteerResponse` in Codex `0.179.0`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TurnSteerResponse {
    pub turn_id: String,
}

impl RpcResponse for TurnSteerResponse {
    fn from_json(value: Value) -> Result<Self, app_server::Error> {
        let obj = value
            .as_object()
            .ok_or_else(|| app_server::Error::InvalidMessage("turn/steer result must be an object".into()))?;
        let turn_id = obj
            .get("turnId")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .ok_or_else(|| {
                app_server::Error::InvalidMessage(
                    "turn/steer result missing non-empty string field `turnId`".into(),
                )
            })?
            .to_owned();
        Ok(Self { turn_id })
    }
}

/// Typed `turn/interrupt` request (`TurnInterruptParams` in Codex `0.179.0`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TurnInterruptRequest {
    pub target: TurnTarget,
}

impl TurnInterruptRequest {
    pub fn new(target: TurnTarget) -> Self {
        Self { target }
    }

    pub fn validate(&self) -> Result<(), TurnControlError> {
        self.target.validate()
    }
}

impl RpcRequest for TurnInterruptRequest {
    type Response = TurnInterruptResponse;
    const METHOD: &'static str = "turn/interrupt";

    fn params(&self) -> Option<Value> {
        Some(json!({
            "threadId": self.target.thread_id,
            "turnId": self.target.expected_turn_id,
        }))
    }
}

/// Typed `turn/interrupt` response (`TurnInterruptResponse = Record<string, never>` in Codex `0.179.0`).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct TurnInterruptResponse {}

impl RpcResponse for TurnInterruptResponse {
    fn from_json(value: Value) -> Result<Self, app_server::Error> {
        let obj = value.as_object().ok_or_else(|| {
            app_server::Error::InvalidMessage("turn/interrupt result must be an object".into())
        })?;
        if !obj.is_empty() {
            return Err(app_server::Error::InvalidMessage(
                "turn/interrupt result must be an empty object".into(),
            ));
        }
        Ok(Self {})
    }
}

/// Turn lifecycle status (`TurnStatus` in Codex `0.179.0`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TurnStatus {
    InProgress,
    Completed,
    Interrupted,
    Failed,
}

impl TurnStatus {
    pub fn from_str_value(raw: &str) -> Result<Self, app_server::Error> {
        match raw {
            "inProgress" => Ok(Self::InProgress),
            "completed" => Ok(Self::Completed),
            "interrupted" => Ok(Self::Interrupted),
            "failed" => Ok(Self::Failed),
            other => Err(app_server::Error::InvalidMessage(format!(
                "unrecognized turn status `{other}`"
            ))),
        }
    }

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::InProgress => "inProgress",
            Self::Completed => "completed",
            Self::Interrupted => "interrupted",
            Self::Failed => "failed",
        }
    }
}

/// Parsed `turn/started` or `turn/completed` server notification.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TurnLifecycleNotification {
    pub thread_id: String,
    pub turn_id: String,
    pub status: TurnStatus,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TurnLifecycleEvent {
    Started(TurnLifecycleNotification),
    Completed(TurnLifecycleNotification),
}

/// Parse a `turn/started` or `turn/completed` notification; returns `Ok(None)` for other methods.
pub fn parse_turn_notification(
    notification: &Notification,
) -> Result<Option<TurnLifecycleEvent>, app_server::Error> {
    let is_started = match notification.method.as_str() {
        "turn/started" => true,
        "turn/completed" => false,
        _ => return Ok(None),
    };
    let params = notification
        .params
        .as_ref()
        .and_then(Value::as_object)
        .ok_or_else(|| {
            app_server::Error::InvalidMessage(format!(
                "{} notification params must be an object",
                notification.method
            ))
        })?;
    let thread_id = params
        .get("threadId")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| {
            app_server::Error::InvalidMessage(format!(
                "{} notification missing string `threadId`",
                notification.method
            ))
        })?
        .to_owned();
    let turn = params
        .get("turn")
        .and_then(Value::as_object)
        .ok_or_else(|| {
            app_server::Error::InvalidMessage(format!(
                "{} notification missing object `turn`",
                notification.method
            ))
        })?;
    let turn_id = turn
        .get("id")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| {
            app_server::Error::InvalidMessage(format!(
                "{} notification missing string `turn.id`",
                notification.method
            ))
        })?
        .to_owned();
    let status_str = turn
        .get("status")
        .and_then(Value::as_str)
        .ok_or_else(|| {
            app_server::Error::InvalidMessage(format!(
                "{} notification missing string `turn.status`",
                notification.method
            ))
        })?;
    let status = TurnStatus::from_str_value(status_str)?;
    let info = TurnLifecycleNotification {
        thread_id,
        turn_id,
        status,
    };
    Ok(Some(if is_started {
        TurnLifecycleEvent::Started(info)
    } else {
        TurnLifecycleEvent::Completed(info)
    }))
}

/// Verified outcome of a `turn/steer` request.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TurnSteerOutcome {
    pub thread_id: String,
    pub turn_id: String,
}

/// Verified outcome of a `turn/interrupt` request.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TurnInterruptOutcome {
    pub thread_id: String,
    pub turn_id: String,
    pub terminal_status: Option<TurnStatus>,
}

impl TurnInterruptOutcome {
    /// Returns true only when `turn/completed` was observed with `status == "interrupted"`.
    pub fn is_interrupted(&self) -> bool {
        self.terminal_status == Some(TurnStatus::Interrupted)
    }
}

/// Errors produced by Codex turn steering or interruption controls.
#[derive(Debug)]
pub enum TurnControlError {
    InvalidTarget(String),
    InvalidInput(String),
    TurnIdMismatch {
        expected: String,
        actual: String,
    },
    InterruptNotConfirmed {
        turn_id: String,
        observed: Option<TurnStatus>,
    },
    Transport(app_server::Error),
}

impl fmt::Display for TurnControlError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidTarget(msg) => write!(f, "invalid turn target: {msg}"),
            Self::InvalidInput(msg) => write!(f, "invalid turn control input: {msg}"),
            Self::TurnIdMismatch { expected, actual } => write!(
                f,
                "server acknowledged unexpected turn id `{actual}` (expected `{expected}`)"
            ),
            Self::InterruptNotConfirmed { turn_id, observed } => match observed {
                Some(status) => write!(
                    f,
                    "turn `{turn_id}` interrupt not confirmed: observed status `{}`",
                    status.as_str()
                ),
                None => write!(
                    f,
                    "turn `{turn_id}` interrupt outcome unconfirmed; inspect thread state before retrying"
                ),
            },
            Self::Transport(err) => write!(f, "{err}"),
        }
    }
}

impl std::error::Error for TurnControlError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Transport(err) => Some(err),
            _ => None,
        }
    }
}

impl From<app_server::Error> for TurnControlError {
    fn from(err: app_server::Error) -> Self {
        Self::Transport(err)
    }
}

/// Steer an explicitly targeted active turn via provider App Server (`turn/steer`).
///
/// Validates target and input locally before issuing the RPC, and verifies that the server's
/// acknowledged `turnId` matches `request.target.expected_turn_id`.
pub fn steer_turn(
    client: &mut AppServerClient,
    request: &TurnSteerRequest,
) -> Result<TurnSteerOutcome, TurnControlError> {
    request.validate()?;
    let response = client.call(request)?;
    if response.turn_id != request.target.expected_turn_id {
        return Err(TurnControlError::TurnIdMismatch {
            expected: request.target.expected_turn_id.clone(),
            actual: response.turn_id,
        });
    }
    Ok(TurnSteerOutcome {
        thread_id: request.target.thread_id.clone(),
        turn_id: response.turn_id,
    })
}

/// Interrupt an explicitly targeted active turn via provider App Server (`turn/interrupt`).
///
/// Validates target locally (rejecting empty `turn_id` so untargeted startup interrupts cannot be
/// issued), sends `turn/interrupt`, and inspects any already-buffered notifications for a matching
/// `turn/completed` event.
pub fn interrupt_turn(
    client: &mut AppServerClient,
    request: &TurnInterruptRequest,
) -> Result<TurnInterruptOutcome, TurnControlError> {
    request.validate()?;
    let _ = client.call(request)?;
    let terminal_status = find_terminal_status(
        &client.drain_notifications(),
        &request.target.thread_id,
        &request.target.expected_turn_id,
    )?;
    Ok(TurnInterruptOutcome {
        thread_id: request.target.thread_id.clone(),
        turn_id: request.target.expected_turn_id.clone(),
        terminal_status,
    })
}

/// Interrupt an explicitly targeted active turn and wait up to `wait_timeout` for the matching
/// `turn/completed` notification to establish the terminal [`TurnStatus`].
pub fn interrupt_turn_and_wait(
    client: &mut AppServerClient,
    request: &TurnInterruptRequest,
    wait_timeout: Duration,
) -> Result<TurnInterruptOutcome, TurnControlError> {
    let mut outcome = interrupt_turn(client, request)?;
    if outcome.terminal_status.is_some() {
        return Ok(outcome);
    }
    let deadline = Instant::now() + wait_timeout;
    loop {
        let Some(remaining) = deadline.checked_duration_since(Instant::now()) else {
            return Err(TurnControlError::Transport(app_server::Error::Timeout {
                method: "turn/completed".to_string(),
                timeout: wait_timeout,
            }));
        };
        let notification = client.read_notification(remaining)?;
        if let Some(TurnLifecycleEvent::Completed(done)) = parse_turn_notification(&notification)?
            && done.thread_id == request.target.thread_id
            && done.turn_id == request.target.expected_turn_id
        {
            outcome.terminal_status = Some(done.status);
            return Ok(outcome);
        }
    }
}

fn find_terminal_status(
    notifications: &[Notification],
    thread_id: &str,
    turn_id: &str,
) -> Result<Option<TurnStatus>, app_server::Error> {
    for notification in notifications {
        if let Some(TurnLifecycleEvent::Completed(done)) = parse_turn_notification(notification)?
            && done.thread_id == thread_id
            && done.turn_id == turn_id
        {
            return Ok(Some(done.status));
        }
    }
    Ok(None)
}

fn validate_identifier(field: &str, value: &str) -> Result<(), TurnControlError> {
    if value.trim().is_empty() {
        return Err(TurnControlError::InvalidTarget(format!(
            "`{field}` must not be empty"
        )));
    }
    if value.chars().any(char::is_control) {
        return Err(TurnControlError::InvalidTarget(format!(
            "`{field}` must not contain control characters"
        )));
    }
    if value.trim() != value {
        return Err(TurnControlError::InvalidTarget(format!(
            "`{field}` must not have leading or trailing whitespace"
        )));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn target_validation_requires_explicit_non_empty_thread_and_turn() {
        assert!(TurnTarget::new("thread-1", "turn-1").is_ok());
        assert!(matches!(
            TurnTarget::new("", "turn-1"),
            Err(TurnControlError::InvalidTarget(_))
        ));
        assert!(matches!(
            TurnTarget::new("   ", "turn-1"),
            Err(TurnControlError::InvalidTarget(_))
        ));
        assert!(matches!(
            TurnTarget::new("thread-1", ""),
            Err(TurnControlError::InvalidTarget(_))
        ));
        assert!(matches!(
            TurnTarget::new("thread-1", "turn-1\n"),
            Err(TurnControlError::InvalidTarget(_))
        ));
        assert!(matches!(
            TurnTarget::new(" thread-1", "turn-1"),
            Err(TurnControlError::InvalidTarget(_))
        ));
    }

    #[test]
    fn steer_request_serializes_v2_wire_shape_and_rejects_empty_input() {
        let target = TurnTarget::new("thr_123", "turn_456").unwrap();
        let req = TurnSteerRequest::text(target.clone(), "focus on tests")
            .with_client_user_message_id("msg_1");
        assert!(req.validate().is_ok());
        assert_eq!(TurnSteerRequest::METHOD, "turn/steer");
        assert_eq!(
            req.params(),
            Some(json!({
                "threadId": "thr_123",
                "expectedTurnId": "turn_456",
                "input": [{
                    "type": "text",
                    "text": "focus on tests",
                    "text_elements": [],
                }],
                "clientUserMessageId": "msg_1",
            }))
        );

        let empty_items = TurnSteerRequest {
            target: target.clone(),
            input: Vec::new(),
            client_user_message_id: None,
        };
        assert!(matches!(
            empty_items.validate(),
            Err(TurnControlError::InvalidInput(_))
        ));

        let blank_text = TurnSteerRequest::text(target.clone(), "   \t\n");
        assert!(matches!(
            blank_text.validate(),
            Err(TurnControlError::InvalidInput(_))
        ));

        let nul_text = TurnSteerRequest::text(target, "bad\0text");
        assert!(matches!(
            nul_text.validate(),
            Err(TurnControlError::InvalidInput(_))
        ));
    }

    #[test]
    fn interrupt_request_serializes_v2_wire_shape_and_decodes_empty_object_only() {
        let target = TurnTarget::new("thr_123", "turn_456").unwrap();
        let req = TurnInterruptRequest::new(target);
        assert!(req.validate().is_ok());
        assert_eq!(TurnInterruptRequest::METHOD, "turn/interrupt");
        assert_eq!(
            req.params(),
            Some(json!({
                "threadId": "thr_123",
                "turnId": "turn_456",
            }))
        );

        assert_eq!(
            TurnInterruptResponse::from_json(json!({})).unwrap(),
            TurnInterruptResponse {}
        );
        assert!(TurnInterruptResponse::from_json(json!({"unexpected": true})).is_err());
        assert!(TurnInterruptResponse::from_json(json!(null)).is_err());
    }

    #[test]
    fn steer_response_and_lifecycle_notifications_decode_strictly() {
        let ok = TurnSteerResponse::from_json(json!({"turnId": "turn_456"})).unwrap();
        assert_eq!(ok.turn_id, "turn_456");
        assert!(TurnSteerResponse::from_json(json!({"turnId": ""})).is_err());
        assert!(TurnSteerResponse::from_json(json!({})).is_err());

        let started = Notification {
            method: "turn/started".to_string(),
            params: Some(json!({
                "threadId": "thr_1",
                "turn": {"id": "turn_1", "status": "inProgress"},
            })),
        };
        assert_eq!(
            parse_turn_notification(&started).unwrap(),
            Some(TurnLifecycleEvent::Started(TurnLifecycleNotification {
                thread_id: "thr_1".to_string(),
                turn_id: "turn_1".to_string(),
                status: TurnStatus::InProgress,
            }))
        );

        let completed = Notification {
            method: "turn/completed".to_string(),
            params: Some(json!({
                "threadId": "thr_1",
                "turn": {"id": "turn_1", "status": "interrupted"},
            })),
        };
        assert_eq!(
            parse_turn_notification(&completed).unwrap(),
            Some(TurnLifecycleEvent::Completed(TurnLifecycleNotification {
                thread_id: "thr_1".to_string(),
                turn_id: "turn_1".to_string(),
                status: TurnStatus::Interrupted,
            }))
        );

        let other = Notification {
            method: "item/agentMessage/delta".to_string(),
            params: Some(json!({"delta": "hi"})),
        };
        assert_eq!(parse_turn_notification(&other).unwrap(), None);
    }
}
