//! Typed Codex App Server (`0.179.0`) `item/tool/requestUserInput` parsing and exact-ID replies.
//!
//! Wire shapes follow `codex-app-server-protocol` (`0.179.0`):
//! - `item/tool/requestUserInput` (`ToolRequestUserInputParams` -> `ToolRequestUserInputResponse`)
//! - `serverRequest/resolved` (`ServerRequestResolvedNotification`)
//!
//! Offered choices are strictly validated against each question's declared option labels, and free
//! text is explicitly distinguished from offered choices both in Rust types (`QuestionAnswer::Choice`
//! vs `QuestionAnswer::FreeText`) and on the wire (exact option label vs `user_note: <text>`).
//! Non-`requestUserInput` server requests fail closed and are never misclassified.

use super::super::super::interfaces::app_server::{
    Config, InitializeResponse, Notification, RequestId, RpcError, RpcResponse,
};
use serde_json::{Map, Value, json};
use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};
use std::fmt;
use std::io::{Read, Write};
use std::os::fd::AsRawFd;
use std::process::{Child, ChildStdin, ChildStdout, Command, ExitStatus, Stdio};
use std::time::{Duration, Instant};

/// Provider method for v2 tool clarification user-input requests (`0.179.0`).
pub const REQUEST_USER_INPUT_METHOD: &str = "item/tool/requestUserInput";

/// Provider notification indicating that a pending server request was resolved (`0.179.0`).
pub const SERVER_REQUEST_RESOLVED_METHOD: &str = "serverRequest/resolved";

/// Wire prefix Codex clients use to distinguish free-form user notes/text from offered choice labels.
pub const USER_NOTE_PREFIX: &str = "user_note: ";

const UNSUPPORTED_SERVER_REQUEST_CODE: i64 = -32601;
const UNSUPPORTED_SERVER_REQUEST_MESSAGE: &str =
    "client only accepts item/tool/requestUserInput server requests";
const READ_CHUNK_BYTES: usize = 8192;
const SHUTDOWN_POLL_INTERVAL: Duration = Duration::from_millis(10);

/// Selectable option offered for a clarification question (`ToolRequestUserInputOption`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UserInputOption {
    pub label: String,
    pub description: String,
}

/// Input mode permitted by a clarification question.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum QuestionInputMode {
    /// Question offers fixed choices and disallows free text (`isOther == false`).
    ChoiceOnly,
    /// Question offers fixed choices and also permits explicit free text (`isOther == true`).
    ChoiceOrFreeText,
    /// Question offers no fixed choices and requires free text (`options` is `None` or empty).
    FreeTextOnly,
}

/// Single clarification question (`ToolRequestUserInputQuestion` in Codex `0.179.0`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UserInputQuestion {
    pub id: String,
    pub header: String,
    pub question: String,
    pub is_other: bool,
    pub is_secret: bool,
    pub options: Option<Vec<UserInputOption>>,
}

impl UserInputQuestion {
    /// Offered choices, if any.
    pub fn offered_options(&self) -> &[UserInputOption] {
        self.options.as_deref().unwrap_or(&[])
    }

    /// Whether this question offers selectable choices.
    pub fn has_offered_choices(&self) -> bool {
        !self.offered_options().is_empty()
    }

    /// Whether this question permits explicit free-text answers.
    pub fn allows_free_text(&self) -> bool {
        !self.has_offered_choices() || self.is_other
    }

    /// Input mode derived from `options` and `is_other`.
    pub fn input_mode(&self) -> QuestionInputMode {
        if !self.has_offered_choices() {
            QuestionInputMode::FreeTextOnly
        } else if self.is_other {
            QuestionInputMode::ChoiceOrFreeText
        } else {
            QuestionInputMode::ChoiceOnly
        }
    }

    /// Whether `label` exactly matches one of the offered choices.
    pub fn has_option_label(&self, label: &str) -> bool {
        self.offered_options().iter().any(|opt| opt.label == label)
    }
}

/// Typed `item/tool/requestUserInput` server request (`0.179.0`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UserInputRequest {
    pub request_id: RequestId,
    pub thread_id: String,
    pub turn_id: String,
    pub item_id: String,
    pub questions: Vec<UserInputQuestion>,
    pub is_blocking: bool,
    pub auto_resolution_ms: Option<u64>,
}

impl UserInputRequest {
    pub fn request_id(&self) -> &RequestId {
        &self.request_id
    }

    pub fn method(&self) -> &'static str {
        REQUEST_USER_INPUT_METHOD
    }

    pub fn question(&self, id: &str) -> Option<&UserInputQuestion> {
        self.questions.iter().find(|q| q.id == id)
    }
}

/// Caller-supplied answer to a single clarification question.
///
/// Explicitly separates selecting an offered choice from submitting free text so callers cannot
/// accidentally smuggle free text into a choice-only question or silently turn a typo into free text.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum QuestionAnswer {
    /// Select one of the question's offered choices by exact `label`, optionally with a user note.
    Choice { label: String, note: Option<String> },
    /// Provide explicit free-form text (only allowed when `options` is empty/none or `isOther` is true).
    FreeText(String),
}

impl QuestionAnswer {
    pub fn choice(label: impl Into<String>) -> Self {
        Self::Choice {
            label: label.into(),
            note: None,
        }
    }

    pub fn choice_with_note(label: impl Into<String>, note: impl Into<String>) -> Self {
        Self::Choice {
            label: label.into(),
            note: Some(note.into()),
        }
    }

    pub fn free_text(text: impl Into<String>) -> Self {
        Self::FreeText(text.into())
    }
}

/// Distinguishes whether a validated reply entry came from an offered choice or free text.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AnswerKind {
    Choice,
    FreeText,
}

/// Validated answer ready for wire serialization.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResolvedAnswer {
    pub kind: AnswerKind,
    pub wire_answers: Vec<String>,
}

/// Exact-ID JSON-RPC reply to a Codex `item/tool/requestUserInput` request.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UserInputReply {
    pub request_id: RequestId,
    pub method: &'static str,
    pub answers: BTreeMap<String, ResolvedAnswer>,
}

impl UserInputReply {
    /// Encode as a Codex App Server JSON-RPC response frame (no `"jsonrpc"` field).
    pub fn to_wire_json(&self) -> Value {
        let mut answers_map = Map::new();
        for (question_id, resolved) in &self.answers {
            answers_map.insert(
                question_id.clone(),
                json!({
                    "answers": resolved.wire_answers,
                }),
            );
        }
        json!({
            "id": request_id_to_json(&self.request_id),
            "result": {
                "answers": Value::Object(answers_map),
            }
        })
    }

    /// Encode as a single JSON line without trailing newline.
    pub fn to_wire_line(&self) -> Result<String, UserInputError> {
        serde_json::to_string(&self.to_wire_json()).map_err(UserInputError::Json)
    }
}

/// Typed `serverRequest/resolved` notification (`ServerRequestResolvedNotification` in `0.179.0`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ServerRequestResolved {
    pub thread_id: String,
    pub request_id: RequestId,
}

/// Errors produced while parsing `requestUserInput` requests, validating replies, or running a session.
#[derive(Debug)]
pub enum UserInputError {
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
    MissingAnswer {
        question_id: String,
    },
    UnknownQuestionId {
        question_id: String,
    },
    ChoiceNotOffered {
        question_id: String,
    },
    InvalidChoice {
        question_id: String,
        choice: String,
        offered: Vec<String>,
    },
    FreeTextNotAllowed {
        question_id: String,
    },
    EmptyFreeText {
        question_id: String,
    },
    EmptyNote {
        question_id: String,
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

impl fmt::Display for UserInputError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidRequest(msg) => write!(f, "invalid requestUserInput request: {msg}"),
            Self::UnsupportedServerRequest { id, method } => {
                write!(f, "unsupported server request `{method}` (id {id})")
            }
            Self::RequestIdMismatch { expected, actual } => {
                write!(
                    f,
                    "requestUserInput request id mismatch: expected {expected}, got {actual}"
                )
            }
            Self::DuplicateRequestId(id) => {
                write!(f, "duplicate pending requestUserInput request id {id}")
            }
            Self::UnknownRequestId(id) => {
                write!(f, "no pending requestUserInput request with exact id {id}")
            }
            Self::AlreadyResolved(id) => {
                write!(f, "requestUserInput request {id} was already resolved")
            }
            Self::MissingAnswer { question_id } => {
                write!(f, "missing answer for question `{question_id}`")
            }
            Self::UnknownQuestionId { question_id } => {
                write!(f, "answer supplied for unknown question `{question_id}`")
            }
            Self::ChoiceNotOffered { question_id } => {
                write!(
                    f,
                    "question `{question_id}` does not offer choices; submit free text instead"
                )
            }
            Self::InvalidChoice {
                question_id,
                choice,
                offered,
            } => write!(
                f,
                "choice `{choice}` is not offered for question `{question_id}` (offered: {})",
                offered.join(", ")
            ),
            Self::FreeTextNotAllowed { question_id } => {
                write!(
                    f,
                    "question `{question_id}` does not allow free text (isOther is false)"
                )
            }
            Self::EmptyFreeText { question_id } => {
                write!(f, "free text for question `{question_id}` must not be empty")
            }
            Self::EmptyNote { question_id } => {
                write!(
                    f,
                    "choice note for question `{question_id}` must not be empty"
                )
            }
            Self::Io(err) => write!(f, "user input session I/O error: {err}"),
            Self::Json(err) => write!(f, "user input session JSON error: {err}"),
            Self::Timeout { context, timeout } => {
                write!(
                    f,
                    "user input session timed out during `{context}` after {timeout:?}"
                )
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
            Self::Closed => write!(f, "user input session is closed"),
        }
    }
}

impl std::error::Error for UserInputError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Io(err) => Some(err),
            Self::Json(err) => Some(err),
            _ => None,
        }
    }
}

impl From<std::io::Error> for UserInputError {
    fn from(err: std::io::Error) -> Self {
        Self::Io(err)
    }
}

impl From<serde_json::Error> for UserInputError {
    fn from(err: serde_json::Error) -> Self {
        Self::Json(err)
    }
}

/// Parse a raw JSON-RPC line representing a Codex server->client `item/tool/requestUserInput` request.
pub fn parse_server_request_frame(line: &str) -> Result<UserInputRequest, UserInputError> {
    let value: Value = serde_json::from_str(line)?;
    parse_server_request_value(&value)
}

/// Parse a decoded JSON value representing a Codex server->client `item/tool/requestUserInput` request.
pub fn parse_server_request_value(value: &Value) -> Result<UserInputRequest, UserInputError> {
    let obj = value.as_object().ok_or_else(|| {
        UserInputError::InvalidRequest("server request must be a JSON object".into())
    })?;
    let id_val = obj
        .get("id")
        .filter(|v| !v.is_null())
        .ok_or_else(|| {
            UserInputError::InvalidRequest("server request missing non-null `id`".into())
        })?;
    let id = parse_request_id(id_val)?;
    let method = obj
        .get("method")
        .and_then(Value::as_str)
        .ok_or_else(|| {
            UserInputError::InvalidRequest("server request missing string `method`".into())
        })?;
    let params = obj.get("params");
    parse_server_request(id, method, params)
}

/// Parse a server->client request given its already-decoded `(id, method, params)`.
pub fn parse_server_request(
    id: RequestId,
    method: &str,
    params: Option<&Value>,
) -> Result<UserInputRequest, UserInputError> {
    validate_request_id(&id)?;
    match method {
        REQUEST_USER_INPUT_METHOD => {
            let params = require_params_object(method, params)?;
            parse_user_input_params(id, params)
        }
        other => Err(UserInputError::UnsupportedServerRequest {
            id,
            method: other.to_string(),
        }),
    }
}

/// Parse a `serverRequest/resolved` notification, returning `Ok(None)` for unrelated notifications.
pub fn parse_server_request_resolved(
    notification: &Notification,
) -> Result<Option<ServerRequestResolved>, UserInputError> {
    if notification.method != SERVER_REQUEST_RESOLVED_METHOD {
        return Ok(None);
    }
    let params = require_params_object(SERVER_REQUEST_RESOLVED_METHOD, notification.params.as_ref())?;
    let thread_id = require_non_empty_string(params, "threadId")?;
    let id_val = params.get("requestId").ok_or_else(|| {
        UserInputError::InvalidRequest("serverRequest/resolved missing `requestId`".into())
    })?;
    let request_id = parse_request_id(id_val)?;
    Ok(Some(ServerRequestResolved {
        thread_id,
        request_id,
    }))
}

/// Build an exact-ID reply after verifying `expected_id`, question coverage, offered choices,
/// and free-text eligibility.
pub fn build_reply(
    request: &UserInputRequest,
    expected_id: &RequestId,
    answers: &BTreeMap<String, QuestionAnswer>,
) -> Result<UserInputReply, UserInputError> {
    validate_request_id(expected_id)?;
    if request.request_id() != expected_id {
        return Err(UserInputError::RequestIdMismatch {
            expected: expected_id.clone(),
            actual: request.request_id().clone(),
        });
    }

    for question_id in answers.keys() {
        if request.question(question_id).is_none() {
            return Err(UserInputError::UnknownQuestionId {
                question_id: question_id.clone(),
            });
        }
    }

    let mut resolved = BTreeMap::new();
    for question in &request.questions {
        let Some(answer) = answers.get(&question.id) else {
            return Err(UserInputError::MissingAnswer {
                question_id: question.id.clone(),
            });
        };
        let entry = validate_answer(question, answer)?;
        resolved.insert(question.id.clone(), entry);
    }

    Ok(UserInputReply {
        request_id: request.request_id().clone(),
        method: request.method(),
        answers: resolved,
    })
}

fn validate_answer(
    question: &UserInputQuestion,
    answer: &QuestionAnswer,
) -> Result<ResolvedAnswer, UserInputError> {
    match answer {
        QuestionAnswer::Choice { label, note } => {
            if !question.has_offered_choices() {
                return Err(UserInputError::ChoiceNotOffered {
                    question_id: question.id.clone(),
                });
            }
            if !question.has_option_label(label) {
                return Err(UserInputError::InvalidChoice {
                    question_id: question.id.clone(),
                    choice: label.clone(),
                    offered: question
                        .offered_options()
                        .iter()
                        .map(|opt| opt.label.clone())
                        .collect(),
                });
            }
            let mut wire_answers = vec![label.clone()];
            if let Some(note) = note {
                let trimmed = note.trim();
                if trimmed.is_empty() {
                    return Err(UserInputError::EmptyNote {
                        question_id: question.id.clone(),
                    });
                }
                wire_answers.push(format!("{USER_NOTE_PREFIX}{trimmed}"));
            }
            Ok(ResolvedAnswer {
                kind: AnswerKind::Choice,
                wire_answers,
            })
        }
        QuestionAnswer::FreeText(text) => {
            if !question.allows_free_text() {
                return Err(UserInputError::FreeTextNotAllowed {
                    question_id: question.id.clone(),
                });
            }
            let trimmed = text.trim();
            if trimmed.is_empty() {
                return Err(UserInputError::EmptyFreeText {
                    question_id: question.id.clone(),
                });
            }
            Ok(ResolvedAnswer {
                kind: AnswerKind::FreeText,
                wire_answers: vec![format!("{USER_NOTE_PREFIX}{trimmed}")],
            })
        }
    }
}

/// Exact-ID pending `requestUserInput` registry preventing duplicate, stale, or mismatched replies.
#[derive(Debug, Default)]
pub struct PendingUserInputRequests {
    pending: HashMap<RequestId, UserInputRequest>,
    resolved: HashSet<RequestId>,
}

impl PendingUserInputRequests {
    pub fn new() -> Self {
        Self::default()
    }

    /// Record an incoming `requestUserInput` request. Rejects duplicate active or already-resolved IDs.
    pub fn register(&mut self, request: UserInputRequest) -> Result<(), UserInputError> {
        let id = request.request_id().clone();
        validate_request_id(&id)?;
        if self.pending.contains_key(&id) {
            return Err(UserInputError::DuplicateRequestId(id));
        }
        if self.resolved.contains(&id) {
            return Err(UserInputError::AlreadyResolved(id));
        }
        self.pending.insert(id, request);
        Ok(())
    }

    pub fn get(&self, id: &RequestId) -> Option<&UserInputRequest> {
        self.pending.get(id)
    }

    pub fn len(&self) -> usize {
        self.pending.len()
    }

    pub fn is_empty(&self) -> bool {
        self.pending.is_empty()
    }

    /// Validate and build a reply for the exact pending `request_id`, marking it resolved only if
    /// validation succeeds.
    pub fn reply(
        &mut self,
        request_id: &RequestId,
        answers: &BTreeMap<String, QuestionAnswer>,
    ) -> Result<UserInputReply, UserInputError> {
        validate_request_id(request_id)?;
        if self.resolved.contains(request_id) {
            return Err(UserInputError::AlreadyResolved(request_id.clone()));
        }
        let Some(request) = self.pending.get(request_id) else {
            return Err(UserInputError::UnknownRequestId(request_id.clone()));
        };
        let reply = build_reply(request, request_id, answers)?;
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

/// Inbound event yielded by [`UserInputSession::next_event`].
#[derive(Debug, Clone, PartialEq)]
pub enum SessionEvent {
    UserInput(Box<UserInputRequest>),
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

/// Bounded synchronous stdio App Server session that surfaces `item/tool/requestUserInput`
/// server requests for explicit exact-ID replies while failing closed on unsupported server requests.
pub struct UserInputSession {
    child: Child,
    stdin: Option<ChildStdin>,
    stdout: Option<ChildStdout>,
    read_buf: Vec<u8>,
    next_id: i64,
    config: Config,
    initialize_response: InitializeResponse,
    pending: PendingUserInputRequests,
    buffered_events: VecDeque<SessionEvent>,
    closed: bool,
}

impl UserInputSession {
    /// Spawn a disposable local `codex app-server --listen stdio://` child and perform the
    /// `initialize` / `initialized` handshake.
    pub fn connect(mut command: Command, config: Config) -> Result<Self, UserInputError> {
        command
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null());
        let mut child = command.spawn()?;
        let stdin = child.stdin.take().ok_or_else(|| {
            UserInputError::InvalidRequest("child stdin pipe unavailable".into())
        })?;
        let stdout = child.stdout.take().ok_or_else(|| {
            UserInputError::InvalidRequest("child stdout pipe unavailable".into())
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
            pending: PendingUserInputRequests::new(),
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
                return Err(UserInputError::InvalidRequest(err.to_string()));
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

    pub fn pending_requests(&self) -> &PendingUserInputRequests {
        &self.pending
    }

    /// Send a JSON-RPC request and return its matching `result` payload.
    ///
    /// Notifications and `requestUserInput` requests arriving while awaiting the response are
    /// buffered and later returned by [`Self::next_event`]. Unsupported server requests are
    /// rejected fail-closed.
    pub fn request_raw(
        &mut self,
        method: &str,
        params: Option<Value>,
    ) -> Result<Value, UserInputError> {
        if self.closed {
            return Err(UserInputError::Closed);
        }
        let id = self.next_id;
        self.next_id = self
            .next_id
            .checked_add(1)
            .ok_or_else(|| UserInputError::InvalidRequest("request id counter overflow".into()))?;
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
                        return Err(UserInputError::Rpc(error));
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
                return Err(UserInputError::SkippedMessageLimit {
                    context: method.to_string(),
                    limit: self.config.max_skipped_messages,
                });
            }
        }
    }

    /// Send a JSON-RPC notification (no `id`).
    pub fn notify(&mut self, method: &str, params: Option<Value>) -> Result<(), UserInputError> {
        if self.closed {
            return Err(UserInputError::Closed);
        }
        let mut payload = Map::new();
        payload.insert("method".to_string(), Value::String(method.to_string()));
        if let Some(params) = params {
            payload.insert("params".to_string(), params);
        }
        self.write_frame(&Value::Object(payload))
    }

    /// Return the next buffered or newly read [`SessionEvent`] within `timeout`.
    pub fn next_event(&mut self, timeout: Duration) -> Result<SessionEvent, UserInputError> {
        if let Some(event) = self.buffered_events.pop_front() {
            return Ok(event);
        }
        if self.closed {
            return Err(UserInputError::Closed);
        }
        let deadline = Instant::now() + timeout;
        let mut skipped = 0usize;
        loop {
            let line = match self.read_line_until("event", deadline) {
                Ok(line) => line,
                Err(UserInputError::Timeout { context, .. }) => {
                    return Err(UserInputError::Timeout { context, timeout });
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
                        return Err(UserInputError::SkippedMessageLimit {
                            context: "event".to_string(),
                            limit: self.config.max_skipped_messages,
                        });
                    }
                }
            }
        }
    }

    /// Send an exact-ID reply to a pending `item/tool/requestUserInput` request.
    pub fn reply(
        &mut self,
        request_id: &RequestId,
        answers: &BTreeMap<String, QuestionAnswer>,
    ) -> Result<UserInputReply, UserInputError> {
        if self.closed {
            return Err(UserInputError::Closed);
        }
        let reply = self.pending.reply(request_id, answers)?;
        self.write_frame(&reply.to_wire_json())?;
        Ok(reply)
    }

    /// Close stdin and wait for the disposable child to exit within `config.shutdown_timeout`.
    pub fn shutdown(mut self) -> Result<ExitStatus, UserInputError> {
        self.closed = true;
        self.stdin.take();
        self.stdout.take();
        if let Some(status) = wait_with_timeout(&mut self.child, self.config.shutdown_timeout)? {
            return Ok(status);
        }
        terminate_and_reap(&mut self.child, self.config.shutdown_timeout);
        Err(UserInputError::ShutdownTimeout {
            timeout: self.config.shutdown_timeout,
        })
    }

    fn record_notification(&mut self, notification: Notification) -> Result<(), UserInputError> {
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
    ) -> Result<SessionEvent, UserInputError> {
        match parse_server_request(id, &method, params.as_ref()) {
            Ok(request) => {
                self.pending.register(request.clone())?;
                Ok(SessionEvent::UserInput(Box::new(request)))
            }
            Err(UserInputError::UnsupportedServerRequest { id, method }) => {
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

    fn write_frame(&mut self, value: &Value) -> Result<(), UserInputError> {
        let stdin = self.stdin.as_mut().ok_or(UserInputError::Closed)?;
        let mut bytes = serde_json::to_vec(value)?;
        bytes.push(b'\n');
        stdin.write_all(&bytes)?;
        stdin.flush()?;
        Ok(())
    }

    fn read_line_until(
        &mut self,
        context: &str,
        deadline: Instant,
    ) -> Result<String, UserInputError> {
        loop {
            if let Some(newline_pos) = self.read_buf.iter().position(|&b| b == b'\n') {
                if newline_pos > self.config.max_line_bytes {
                    return Err(UserInputError::FrameTooLarge {
                        limit: self.config.max_line_bytes,
                    });
                }
                let mut line_bytes: Vec<u8> = self.read_buf.drain(..=newline_pos).collect();
                line_bytes.pop();
                if line_bytes.last() == Some(&b'\r') {
                    line_bytes.pop();
                }
                return String::from_utf8(line_bytes).map_err(|err| {
                    UserInputError::InvalidRequest(format!("non-UTF-8 frame: {err}"))
                });
            }

            if self.read_buf.len() > self.config.max_line_bytes {
                return Err(UserInputError::FrameTooLarge {
                    limit: self.config.max_line_bytes,
                });
            }

            let stdout = self.stdout.as_mut().ok_or(UserInputError::Closed)?;
            if !poll_readable_until(stdout.as_raw_fd(), deadline)? {
                return Err(UserInputError::Timeout {
                    context: context.to_string(),
                    timeout: self.config.timeout,
                });
            }

            let mut chunk = [0u8; READ_CHUNK_BYTES];
            let n = match stdout.read(&mut chunk) {
                Ok(n) => n,
                Err(err) if err.kind() == std::io::ErrorKind::Interrupted => continue,
                Err(err) => return Err(UserInputError::Io(err)),
            };
            if n == 0 {
                if !self.read_buf.is_empty() {
                    if self.read_buf.len() > self.config.max_line_bytes {
                        return Err(UserInputError::FrameTooLarge {
                            limit: self.config.max_line_bytes,
                        });
                    }
                    let trailing = std::mem::take(&mut self.read_buf);
                    return String::from_utf8(trailing).map_err(|err| {
                        UserInputError::InvalidRequest(format!("non-UTF-8 trailing frame: {err}"))
                    });
                }
                return Err(UserInputError::UnexpectedEof {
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

impl Drop for UserInputSession {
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

fn parse_user_input_params(
    request_id: RequestId,
    params: &Map<String, Value>,
) -> Result<UserInputRequest, UserInputError> {
    let thread_id = require_non_empty_string(params, "threadId")?;
    let turn_id = require_non_empty_string(params, "turnId")?;
    let item_id = require_non_empty_string(params, "itemId")?;
    let is_blocking = match params.get("isBlocking") {
        None | Some(Value::Null) => true,
        Some(Value::Bool(b)) => *b,
        Some(_) => {
            return Err(UserInputError::InvalidRequest(
                "`isBlocking` must be a boolean".into(),
            ));
        }
    };
    let auto_resolution_ms = match params.get("autoResolutionMs") {
        None | Some(Value::Null) => None,
        Some(v) => Some(v.as_u64().ok_or_else(|| {
            UserInputError::InvalidRequest(
                "`autoResolutionMs` must be a non-negative integer".into(),
            )
        })?),
    };

    let raw_questions = params
        .get("questions")
        .and_then(Value::as_array)
        .ok_or_else(|| {
            UserInputError::InvalidRequest("`questions` must be a JSON array".into())
        })?;
    if raw_questions.is_empty() {
        return Err(UserInputError::InvalidRequest(
            "`questions` must not be empty".into(),
        ));
    }

    let mut seen_ids = HashSet::with_capacity(raw_questions.len());
    let mut questions = Vec::with_capacity(raw_questions.len());
    for (idx, raw_q) in raw_questions.iter().enumerate() {
        let question = parse_question(idx, raw_q)?;
        if !seen_ids.insert(question.id.clone()) {
            return Err(UserInputError::InvalidRequest(format!(
                "duplicate question id `{}`",
                question.id
            )));
        }
        questions.push(question);
    }

    Ok(UserInputRequest {
        request_id,
        thread_id,
        turn_id,
        item_id,
        questions,
        is_blocking,
        auto_resolution_ms,
    })
}

fn parse_question(idx: usize, value: &Value) -> Result<UserInputQuestion, UserInputError> {
    let obj = value.as_object().ok_or_else(|| {
        UserInputError::InvalidRequest(format!("question[{idx}] must be a JSON object"))
    })?;
    let id = require_non_empty_string(obj, "id")?;
    let header = require_string(obj, "header")?;
    let question = require_non_empty_string(obj, "question")?;
    let is_other = optional_bool(obj, "isOther", false)?;
    let is_secret = optional_bool(obj, "isSecret", false)?;
    let options = match obj.get("options") {
        None | Some(Value::Null) => None,
        Some(Value::Array(items)) => {
            if items.is_empty() {
                None
            } else {
                let mut seen_labels = HashSet::with_capacity(items.len());
                let mut parsed = Vec::with_capacity(items.len());
                for (opt_idx, item) in items.iter().enumerate() {
                    let opt = parse_option(&id, opt_idx, item)?;
                    if !seen_labels.insert(opt.label.clone()) {
                        return Err(UserInputError::InvalidRequest(format!(
                            "question `{id}` has duplicate option label `{}`",
                            opt.label
                        )));
                    }
                    parsed.push(opt);
                }
                Some(parsed)
            }
        }
        Some(_) => {
            return Err(UserInputError::InvalidRequest(format!(
                "question `{id}` field `options` must be an array or null"
            )));
        }
    };

    Ok(UserInputQuestion {
        id,
        header,
        question,
        is_other,
        is_secret,
        options,
    })
}

fn parse_option(
    question_id: &str,
    idx: usize,
    value: &Value,
) -> Result<UserInputOption, UserInputError> {
    let obj = value.as_object().ok_or_else(|| {
        UserInputError::InvalidRequest(format!(
            "question `{question_id}` option[{idx}] must be a JSON object"
        ))
    })?;
    let label = require_non_empty_string(obj, "label")?;
    let description = require_string(obj, "description")?;
    Ok(UserInputOption { label, description })
}

fn require_params_object<'a>(
    method: &str,
    params: Option<&'a Value>,
) -> Result<&'a Map<String, Value>, UserInputError> {
    params.and_then(Value::as_object).ok_or_else(|| {
        UserInputError::InvalidRequest(format!("`{method}` params must be a JSON object"))
    })
}

fn require_string(map: &Map<String, Value>, field: &str) -> Result<String, UserInputError> {
    map.get(field)
        .and_then(Value::as_str)
        .map(str::to_owned)
        .ok_or_else(|| UserInputError::InvalidRequest(format!("missing string `{field}`")))
}

fn require_non_empty_string(map: &Map<String, Value>, field: &str) -> Result<String, UserInputError> {
    let value = require_string(map, field)?;
    if value.trim().is_empty() {
        return Err(UserInputError::InvalidRequest(format!(
            "`{field}` must not be empty"
        )));
    }
    Ok(value)
}

fn optional_bool(
    map: &Map<String, Value>,
    field: &str,
    default: bool,
) -> Result<bool, UserInputError> {
    match map.get(field) {
        None | Some(Value::Null) => Ok(default),
        Some(Value::Bool(b)) => Ok(*b),
        Some(_) => Err(UserInputError::InvalidRequest(format!(
            "`{field}` must be a boolean"
        ))),
    }
}

fn validate_request_id(id: &RequestId) -> Result<(), UserInputError> {
    match id {
        RequestId::Integer(_) => Ok(()),
        RequestId::String(s) if !s.is_empty() => Ok(()),
        RequestId::String(_) => Err(UserInputError::InvalidRequest(
            "string request id must not be empty".into(),
        )),
    }
}

fn parse_request_id(value: &Value) -> Result<RequestId, UserInputError> {
    match value {
        Value::Number(n) => n
            .as_i64()
            .map(RequestId::Integer)
            .ok_or_else(|| UserInputError::InvalidRequest("numeric `id` must be an i64".into())),
        Value::String(s) if !s.is_empty() => Ok(RequestId::String(s.clone())),
        Value::String(_) => Err(UserInputError::InvalidRequest(
            "string `id` must not be empty".into(),
        )),
        _ => Err(UserInputError::InvalidRequest(
            "`id` must be an integer or non-empty string".into(),
        )),
    }
}

fn request_id_to_json(id: &RequestId) -> Value {
    match id {
        RequestId::Integer(i) => Value::from(*i),
        RequestId::String(s) => Value::String(s.clone()),
    }
}

fn parse_incoming_frame(line: &str) -> Result<IncomingFrame, UserInputError> {
    let value: Value = serde_json::from_str(line)?;
    let mut map = match value {
        Value::Object(map) => map,
        _ => {
            return Err(UserInputError::InvalidRequest(
                "JSON-RPC frame must be a JSON object".into(),
            ));
        }
    };

    let has_id = map.get("id").is_some_and(|v| !v.is_null());
    let has_method = map.contains_key("method");

    if has_method && !has_id {
        let method = match map.remove("method") {
            Some(Value::String(s)) if !s.is_empty() => s,
            _ => {
                return Err(UserInputError::InvalidRequest(
                    "notification `method` must be a non-empty string".into(),
                ));
            }
        };
        let params = map.remove("params");
        return Ok(IncomingFrame::Notification(Notification { method, params }));
    }

    if has_method && has_id {
        let id_val = map
            .remove("id")
            .ok_or_else(|| UserInputError::InvalidRequest("server request missing `id`".into()))?;
        let id = parse_request_id(&id_val)?;
        let method = match map.remove("method") {
            Some(Value::String(s)) if !s.is_empty() => s,
            _ => {
                return Err(UserInputError::InvalidRequest(
                    "server request `method` must be a non-empty string".into(),
                ));
            }
        };
        let params = map.remove("params");
        return Ok(IncomingFrame::ServerRequest { id, method, params });
    }

    if !has_id {
        return Err(UserInputError::InvalidRequest(
            "JSON-RPC frame missing `id` and `method`".into(),
        ));
    }

    let id_val = map
        .remove("id")
        .ok_or_else(|| UserInputError::InvalidRequest("response missing `id`".into()))?;
    let id = parse_request_id(&id_val)?;

    if let Some(error_val) = map.remove("error") {
        let error = parse_rpc_error(error_val)?;
        return Ok(IncomingFrame::Error { id, error });
    }

    if let Some(result) = map.remove("result") {
        return Ok(IncomingFrame::Response { id, result });
    }

    Err(UserInputError::InvalidRequest(
        "JSON-RPC response missing `result` and `error`".into(),
    ))
}

fn parse_rpc_error(value: Value) -> Result<RpcError, UserInputError> {
    let mut map = match value {
        Value::Object(map) => map,
        _ => {
            return Err(UserInputError::InvalidRequest(
                "JSON-RPC `error` must be an object".into(),
            ));
        }
    };
    let code = map
        .remove("code")
        .and_then(|v| v.as_i64())
        .ok_or_else(|| {
            UserInputError::InvalidRequest("JSON-RPC `error.code` must be an integer".into())
        })?;
    let message = map
        .remove("message")
        .and_then(|v| match v {
            Value::String(s) => Some(s),
            _ => None,
        })
        .ok_or_else(|| {
            UserInputError::InvalidRequest("JSON-RPC `error.message` must be a string".into())
        })?;
    let data = map.remove("data");
    Ok(RpcError {
        code,
        message,
        data,
    })
}

fn poll_readable_until(fd: i32, deadline: Instant) -> Result<bool, UserInputError> {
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
            return Err(UserInputError::Io(err));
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
) -> Result<Option<ExitStatus>, UserInputError> {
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
