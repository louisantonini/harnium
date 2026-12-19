//! Guarded daemon-socket observe and exact-ID reply for Codex `item/tool/requestUserInput` (`0.179.0`).
//!
//! Safety invariants:
//! - Requires an explicit `--socket PATH`, explicit `--thread THREAD_ID`, and explicit opt-in
//!   `--attach` flag before subscribing to the live thread.
//! - Pre-checks `thread/read` (`includeTurns: false`) to verify exact thread identity and that
//!   `thread.status.type == "active"` with `activeFlags` containing `"waitingOnUserInput"`.
//!   Refuses `notLoaded`, `idle`, `systemError`, or non-waiting threads before calling `thread/resume`.
//! - Calls minimal `thread/resume` (`{"threadId": ...}` only — no policy overrides or persistence
//!   flags) with opt-in server-request buffering enabled so unselected requests are never implicitly
//!   rejected or answered, and always calls `thread/unsubscribe` before returning.
//! - Never negotiates `requiredHumanApproval` or `userVerification` capabilities.
//! - Guards exact-ID replies against ID reuse by verifying the replayed request's canonical
//!   `payload_sha256` digest matches `--payload-sha256` before sending the JSON-RPC response.
//! - Reports `Effect::Submit` (`meta.outcome = "dispatched"`) on reply, with an explicit
//!   `resolved: bool` field reflecting whether matching `serverRequest/resolved` was observed.

use super::rpc::{
    QuestionAnswer, UserInputError, UserInputQuestion, UserInputRequest, build_reply,
    parse_server_request, parse_server_request_resolved,
};
use crate::core::{Output, Result, contract::*};
use crate::harnesses::codex::interfaces::app_server::{
    Notification as AppNotification, RequestId as AppRequestId,
};
use crate::harnesses::codex::interfaces::daemon::{
    DaemonClient, Error as DaemonError, IncomingEvent, RequestId as DaemonRequestId,
};
use clap::{Arg, ArgMatches};
use serde_json::{Value, json};
use std::collections::{BTreeMap, HashSet};
use std::fmt;
use std::time::{Duration, Instant};

pub const PENDING_SELECTOR: &str = "user_input/pending";
pub const REPLY_SELECTOR: &str = "user_input/reply";

const REPLAY_FIRST_TIMEOUT: Duration = Duration::from_millis(1200);
const REPLAY_QUIET_TIMEOUT: Duration = Duration::from_millis(150);
const RESOLVED_WAIT_TIMEOUT: Duration = Duration::from_millis(1500);
const MAX_REPLAY_EVENTS: usize = 128;

const OPTION_SHAPE: Shape =
    Shape::Object(&[("label", Shape::String), ("description", Shape::String)]);
const OPTIONS_ARRAY_SHAPE: Shape = Shape::Array(&OPTION_SHAPE);
const NULLABLE_OPTIONS_SHAPE: Shape = Shape::Nullable(&OPTIONS_ARRAY_SHAPE);
const QUESTION_SHAPE: Shape = Shape::Object(&[
    ("id", Shape::String),
    ("header", Shape::String),
    ("question", Shape::String),
    ("is_other", Shape::Boolean),
    ("is_secret", Shape::Boolean),
    ("options", NULLABLE_OPTIONS_SHAPE),
]);
const QUESTIONS_ARRAY_SHAPE: Shape = Shape::Array(&QUESTION_SHAPE);
const NULLABLE_U64_SHAPE: Shape = Shape::Nullable(&Shape::Integer);
const REQUEST_ENTRY_SHAPE: Shape = Shape::Object(&[
    ("request_id", Shape::Any),
    ("thread_id", Shape::String),
    ("turn_id", Shape::String),
    ("item_id", Shape::String),
    ("is_blocking", Shape::Boolean),
    ("auto_resolution_ms", NULLABLE_U64_SHAPE),
    ("payload_sha256", Shape::String),
    ("questions", QUESTIONS_ARRAY_SHAPE),
]);
const REQUESTS_ARRAY_SHAPE: Shape = Shape::Array(&REQUEST_ENTRY_SHAPE);
const DAEMON_SHAPE: Shape = Shape::Object(&[
    ("socket", Shape::String),
    ("version", Shape::String),
    ("user_agent", Shape::String),
    ("codex_home", Shape::String),
    ("platform_family", Shape::String),
    ("platform_os", Shape::String),
]);

pub const PENDING_RESPONSE_SHAPE: Shape = Shape::Object(&[
    ("thread_id", Shape::String),
    ("requests", REQUESTS_ARRAY_SHAPE),
    ("daemon", DAEMON_SHAPE),
]);

pub const REPLY_RESPONSE_SHAPE: Shape = Shape::Object(&[
    ("thread_id", Shape::String),
    ("turn_id", Shape::String),
    ("item_id", Shape::String),
    ("request_id", Shape::Any),
    ("payload_sha256", Shape::String),
    ("resolved", Shape::Boolean),
    ("daemon", DAEMON_SHAPE),
]);

pub fn handles(selector: &str) -> bool {
    matches!(selector, PENDING_SELECTOR | REPLY_SELECTOR)
}

pub fn pending_args() -> Vec<Arg> {
    vec![
        option("socket", "PATH").required(true),
        option("thread", "THREAD_ID").required(true),
        flag("attach"),
    ]
}

pub fn reply_args() -> Vec<Arg> {
    vec![
        option("socket", "PATH").required(true),
        option("thread", "THREAD_ID").required(true),
        flag("attach"),
        option("request-id", "ID").required(true),
        option("payload-sha256", "SHA256").required(true),
        option("answers-json", "JSON").required(true),
    ]
}

#[derive(Debug)]
pub enum DaemonUserInputError {
    AttachRequired,
    InvalidIdentifier {
        field: &'static str,
        detail: String,
    },
    InvalidPayloadDigest(String),
    InvalidAnswersJson(String),
    ThreadIdMismatch {
        expected: String,
        actual: String,
    },
    ThreadNotWaiting {
        thread_id: String,
        detail: String,
    },
    RequestNotFound {
        thread_id: String,
        request_id: AppRequestId,
    },
    PayloadMismatch {
        request_id: AppRequestId,
        expected: String,
        actual: String,
    },
    UserInput(UserInputError),
    InvalidResponse(String),
    Daemon(DaemonError),
}

impl fmt::Display for DaemonUserInputError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::AttachRequired => write!(
                f,
                "explicit `--attach` flag is required to subscribe to a loaded thread for pending requestUserInput"
            ),
            Self::InvalidIdentifier { field, detail } => write!(f, "invalid `{field}`: {detail}"),
            Self::InvalidPayloadDigest(msg) => write!(f, "invalid --payload-sha256: {msg}"),
            Self::InvalidAnswersJson(msg) => write!(f, "invalid --answers-json: {msg}"),
            Self::ThreadIdMismatch { expected, actual } => write!(
                f,
                "daemon returned mismatched thread ID: expected `{expected}`, got `{actual}`"
            ),
            Self::ThreadNotWaiting { thread_id, detail } => write!(
                f,
                "thread `{thread_id}` is not an already-loaded thread waiting on user input: {detail}"
            ),
            Self::RequestNotFound {
                thread_id,
                request_id,
            } => write!(
                f,
                "no pending requestUserInput with exact id {request_id} on thread `{thread_id}`"
            ),
            Self::PayloadMismatch {
                request_id,
                expected,
                actual,
            } => write!(
                f,
                "pending requestUserInput id {request_id} payload digest mismatch (expected `{expected}`, got `{actual}`); refusing to reply"
            ),
            Self::UserInput(err) => write!(f, "{err}"),
            Self::InvalidResponse(msg) => write!(f, "invalid daemon response: {msg}"),
            Self::Daemon(err) => write!(f, "{err}"),
        }
    }
}

impl std::error::Error for DaemonUserInputError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::UserInput(err) => Some(err),
            Self::Daemon(err) => Some(err),
            _ => None,
        }
    }
}

impl From<DaemonError> for DaemonUserInputError {
    fn from(err: DaemonError) -> Self {
        Self::Daemon(err)
    }
}

impl From<UserInputError> for DaemonUserInputError {
    fn from(err: UserInputError) -> Self {
        Self::UserInput(err)
    }
}

#[derive(Debug, Clone)]
pub struct PendingQuery {
    pub thread_id: String,
}

#[derive(Debug, Clone)]
pub struct ReplyCommand {
    pub thread_id: String,
    pub request_id: AppRequestId,
    pub payload_sha256: String,
    pub answers: BTreeMap<String, QuestionAnswer>,
}

fn validate_identifier(
    field: &'static str,
    value: &str,
) -> std::result::Result<(), DaemonUserInputError> {
    if value.is_empty() {
        return Err(DaemonUserInputError::InvalidIdentifier {
            field,
            detail: "must not be empty".into(),
        });
    }
    if value != value.trim()
        || value
            .chars()
            .any(|ch| ch.is_whitespace() || ch.is_control())
    {
        return Err(DaemonUserInputError::InvalidIdentifier {
            field,
            detail: "must not contain whitespace or control characters".into(),
        });
    }
    Ok(())
}

fn require_attach(matches: &ArgMatches) -> std::result::Result<(), DaemonUserInputError> {
    if !matches.get_flag("attach") {
        return Err(DaemonUserInputError::AttachRequired);
    }
    Ok(())
}

fn parse_request_id_arg(raw: &str) -> std::result::Result<AppRequestId, DaemonUserInputError> {
    validate_identifier("request-id", raw)?;
    if let Ok(n) = raw.parse::<i64>() {
        Ok(AppRequestId::Integer(n))
    } else {
        Ok(AppRequestId::String(raw.to_owned()))
    }
}

fn parse_payload_sha256_arg(raw: &str) -> std::result::Result<String, DaemonUserInputError> {
    if raw.len() != 64 || !raw.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f')) {
        return Err(DaemonUserInputError::InvalidPayloadDigest(
            "must be 64 lowercase hexadecimal characters".into(),
        ));
    }
    Ok(raw.to_owned())
}

pub fn parse_answers_json(
    raw: &str,
) -> std::result::Result<BTreeMap<String, QuestionAnswer>, DaemonUserInputError> {
    let val: Value = serde_json::from_str(raw)
        .map_err(|err| DaemonUserInputError::InvalidAnswersJson(err.to_string()))?;
    let obj = val.as_object().ok_or_else(|| {
        DaemonUserInputError::InvalidAnswersJson("answers must be a JSON object".into())
    })?;
    if obj.is_empty() {
        return Err(DaemonUserInputError::InvalidAnswersJson(
            "answers object must not be empty".into(),
        ));
    }
    let mut out = BTreeMap::new();
    for (question_id, entry) in obj {
        validate_identifier("question_id", question_id)?;
        let entry_obj = entry.as_object().ok_or_else(|| {
            DaemonUserInputError::InvalidAnswersJson(format!(
                "answer for `{question_id}` must be an object with `choice` or `free_text`"
            ))
        })?;
        for key in entry_obj.keys() {
            if !matches!(key.as_str(), "choice" | "note" | "free_text") {
                return Err(DaemonUserInputError::InvalidAnswersJson(format!(
                    "unknown field `{key}` in answer for `{question_id}`"
                )));
            }
        }
        let has_choice = entry_obj.contains_key("choice");
        let has_free_text = entry_obj.contains_key("free_text");
        match (has_choice, has_free_text) {
            (true, false) => {
                let label = entry_obj
                    .get("choice")
                    .and_then(Value::as_str)
                    .ok_or_else(|| {
                        DaemonUserInputError::InvalidAnswersJson(format!(
                            "`choice` for `{question_id}` must be a string"
                        ))
                    })?;
                let note = match entry_obj.get("note") {
                    None | Some(Value::Null) => None,
                    Some(Value::String(s)) => Some(s.clone()),
                    Some(_) => {
                        return Err(DaemonUserInputError::InvalidAnswersJson(format!(
                            "`note` for `{question_id}` must be a string"
                        )));
                    }
                };
                out.insert(
                    question_id.clone(),
                    QuestionAnswer::Choice {
                        label: label.to_owned(),
                        note,
                    },
                );
            }
            (false, true) => {
                if entry_obj.contains_key("note") {
                    return Err(DaemonUserInputError::InvalidAnswersJson(format!(
                        "`note` cannot be combined with `free_text` for `{question_id}`"
                    )));
                }
                let text = entry_obj
                    .get("free_text")
                    .and_then(Value::as_str)
                    .ok_or_else(|| {
                        DaemonUserInputError::InvalidAnswersJson(format!(
                            "`free_text` for `{question_id}` must be a string"
                        ))
                    })?;
                out.insert(question_id.clone(), QuestionAnswer::free_text(text));
            }
            _ => {
                return Err(DaemonUserInputError::InvalidAnswersJson(format!(
                    "answer for `{question_id}` must specify exactly one of `choice` or `free_text`"
                )));
            }
        }
    }
    Ok(out)
}

pub fn parse_pending_query(matches: &ArgMatches) -> Result<PendingQuery> {
    require_attach(matches)?;
    let thread_id = matches
        .get_one::<String>("thread")
        .ok_or("missing --thread THREAD_ID")?;
    validate_identifier("thread", thread_id)?;
    Ok(PendingQuery {
        thread_id: thread_id.clone(),
    })
}

pub fn parse_reply_command(matches: &ArgMatches) -> Result<ReplyCommand> {
    require_attach(matches)?;
    let thread_id = matches
        .get_one::<String>("thread")
        .ok_or("missing --thread THREAD_ID")?;
    validate_identifier("thread", thread_id)?;
    let raw_id = matches
        .get_one::<String>("request-id")
        .ok_or("missing --request-id ID")?;
    let request_id = parse_request_id_arg(raw_id)?;
    let raw_sha = matches
        .get_one::<String>("payload-sha256")
        .ok_or("missing --payload-sha256 SHA256")?;
    let payload_sha256 = parse_payload_sha256_arg(raw_sha)?;
    let raw_answers = matches
        .get_one::<String>("answers-json")
        .ok_or("missing --answers-json JSON")?;
    let answers = parse_answers_json(raw_answers)?;
    Ok(ReplyCommand {
        thread_id: thread_id.clone(),
        request_id,
        payload_sha256,
        answers,
    })
}

pub fn validate_args(selector: &str, matches: &ArgMatches) -> Result<()> {
    match selector {
        PENDING_SELECTOR => {
            let _ = parse_pending_query(matches)?;
            Ok(())
        }
        REPLY_SELECTOR => {
            let _ = parse_reply_command(matches)?;
            Ok(())
        }
        other => Err(format!("unsupported daemon user-input selector `{other}`").into()),
    }
}

/// Canonical SHA-256 hex digest of a `UserInputRequest` payload (guards against request ID reuse).
pub fn payload_sha256(req: &UserInputRequest) -> String {
    let canonical = json!({
        "thread_id": req.thread_id,
        "turn_id": req.turn_id,
        "item_id": req.item_id,
        "is_blocking": req.is_blocking,
        "auto_resolution_ms": req.auto_resolution_ms,
        "questions": req.questions.iter().map(question_to_json).collect::<Vec<_>>(),
    });
    let bytes = serde_json::to_vec(&canonical).expect("canonical JSON serialization");
    sha256_hex(&bytes)
}

fn question_to_json(q: &UserInputQuestion) -> Value {
    json!({
        "id": q.id,
        "header": q.header,
        "question": q.question,
        "is_other": q.is_other,
        "is_secret": q.is_secret,
        "options": q.options.as_ref().map(|opts| {
            opts.iter()
                .map(|opt| json!({ "label": opt.label, "description": opt.description }))
                .collect::<Vec<_>>()
        }),
    })
}

fn request_id_to_json(id: &AppRequestId) -> Value {
    match id {
        AppRequestId::Integer(n) => Value::from(*n),
        AppRequestId::String(s) => Value::String(s.clone()),
    }
}

fn daemon_to_app_request_id(id: DaemonRequestId) -> AppRequestId {
    match id {
        DaemonRequestId::Integer(n) => AppRequestId::Integer(n),
        DaemonRequestId::String(s) => AppRequestId::String(s),
    }
}

fn app_to_daemon_request_id(id: &AppRequestId) -> DaemonRequestId {
    match id {
        AppRequestId::Integer(n) => DaemonRequestId::Integer(*n),
        AppRequestId::String(s) => DaemonRequestId::String(s.clone()),
    }
}

fn ensure_loaded_waiting_on_user_input(
    expected_thread_id: &str,
    raw: &Value,
) -> std::result::Result<(), DaemonUserInputError> {
    let obj = raw.as_object().ok_or_else(|| {
        DaemonUserInputError::InvalidResponse("thread/read result must be an object".into())
    })?;
    let thread = obj
        .get("thread")
        .and_then(Value::as_object)
        .ok_or_else(|| {
            DaemonUserInputError::InvalidResponse(
                "thread/read result missing `thread` object".into(),
            )
        })?;
    let actual_id = thread
        .get("id")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| {
            DaemonUserInputError::InvalidResponse("thread/read `thread` missing string `id`".into())
        })?;
    if actual_id != expected_thread_id {
        return Err(DaemonUserInputError::ThreadIdMismatch {
            expected: expected_thread_id.to_owned(),
            actual: actual_id.to_owned(),
        });
    }
    let status_obj = thread
        .get("status")
        .and_then(Value::as_object)
        .ok_or_else(|| {
            DaemonUserInputError::InvalidResponse(
                "thread/read `thread` missing `status` object".into(),
            )
        })?;
    let kind = status_obj
        .get("type")
        .and_then(Value::as_str)
        .ok_or_else(|| {
            DaemonUserInputError::InvalidResponse(
                "thread/read `thread.status` missing string `type`".into(),
            )
        })?;
    match kind {
        "active" => {
            let flags = status_obj
                .get("activeFlags")
                .and_then(Value::as_array)
                .ok_or_else(|| {
                    DaemonUserInputError::InvalidResponse(
                        "thread/read active `thread.status` missing `activeFlags` array".into(),
                    )
                })?;
            let waiting = flags
                .iter()
                .filter_map(Value::as_str)
                .any(|flag| flag == "waitingOnUserInput");
            if !waiting {
                return Err(DaemonUserInputError::ThreadNotWaiting {
                    thread_id: expected_thread_id.to_owned(),
                    detail: "active thread does not have `waitingOnUserInput` flag".into(),
                });
            }
            Ok(())
        }
        other => Err(DaemonUserInputError::ThreadNotWaiting {
            thread_id: expected_thread_id.to_owned(),
            detail: format!(
                "thread status is `{other}` (expected loaded `active` with `waitingOnUserInput`)"
            ),
        }),
    }
}

fn attach_and_collect_pending(
    client: &mut DaemonClient,
    thread_id: &str,
) -> std::result::Result<Vec<UserInputRequest>, DaemonUserInputError> {
    // 1. Pre-flight guard: must be already loaded AND actively waitingOnUserInput.
    let raw_read = client.request_raw(
        "thread/read",
        Some(json!({
            "threadId": thread_id,
            "includeTurns": false,
        })),
    )?;
    ensure_loaded_waiting_on_user_input(thread_id, &raw_read)?;

    // 2. Opt in to buffering server requests so unselected requests are NEVER implicitly rejected.
    client.set_buffer_server_requests(true);

    // 3. Minimal thread/resume: threadId ONLY (no policy overrides, no persistence flags).
    let raw_resume = client.request_raw("thread/resume", Some(json!({ "threadId": thread_id })))?;
    let resumed_id = raw_resume
        .as_object()
        .and_then(|o| o.get("thread"))
        .and_then(Value::as_object)
        .and_then(|t| t.get("id"))
        .and_then(Value::as_str)
        .ok_or_else(|| {
            DaemonUserInputError::InvalidResponse("thread/resume result missing `thread.id`".into())
        })?;
    if resumed_id != thread_id {
        return Err(DaemonUserInputError::ThreadIdMismatch {
            expected: thread_id.to_owned(),
            actual: resumed_id.to_owned(),
        });
    }

    // 4. Collect replayed item/tool/requestUserInput requests for this thread without rejecting others.
    let mut collected: Vec<UserInputRequest> = Vec::new();
    let mut resolved_ids: HashSet<AppRequestId> = HashSet::new();
    let mut events_seen = 0usize;
    let mut seen_ids = HashSet::new();
    let deadline = Instant::now() + REPLAY_FIRST_TIMEOUT + REPLAY_QUIET_TIMEOUT;

    while events_seen < MAX_REPLAY_EVENTS {
        let wait = if collected.is_empty() {
            REPLAY_FIRST_TIMEOUT
        } else {
            REPLAY_QUIET_TIMEOUT
        };
        let remaining = deadline
            .checked_duration_since(Instant::now())
            .ok_or_else(|| {
                DaemonUserInputError::InvalidResponse("pending request replay timed out".into())
            })?;
        let Some(event) = client.read_incoming(wait.min(remaining))? else {
            break;
        };
        events_seen += 1;
        match event {
            IncomingEvent::ServerRequest(req) => {
                if !seen_ids.insert(req.id.clone()) {
                    return Err(DaemonUserInputError::InvalidResponse(
                        "duplicate daemon request ID during replay".into(),
                    ));
                }
                let app_id = daemon_to_app_request_id(req.id);
                match parse_server_request(app_id, &req.method, req.params.as_ref()) {
                    Ok(parsed) if parsed.thread_id == thread_id => {
                        collected.push(parsed);
                    }
                    Ok(_) => {
                        // Different thread: leave untouched (no implicit rejection).
                    }
                    Err(UserInputError::UnsupportedServerRequest { .. }) => {
                        // Non-requestUserInput (e.g. approval/elicitation): leave untouched.
                    }
                    Err(err) => return Err(err.into()),
                }
            }
            IncomingEvent::Notification(notif) => {
                let converted = AppNotification {
                    method: notif.method,
                    params: notif.params,
                };
                if let Some(done) = parse_server_request_resolved(&converted)?
                    && done.thread_id == thread_id
                {
                    resolved_ids.insert(done.request_id);
                }
            }
        }
    }

    if events_seen == MAX_REPLAY_EVENTS {
        return Err(DaemonUserInputError::InvalidResponse(
            "incomplete pending request replay".into(),
        ));
    }
    collected.retain(|req| !resolved_ids.contains(&req.request_id));
    Ok(collected)
}

fn best_effort_unsubscribe(client: &mut DaemonClient, thread_id: &str) {
    let _ = client.request_raw("thread/unsubscribe", Some(json!({ "threadId": thread_id })));
}

pub fn observe_pending(
    client: &mut DaemonClient,
    query: &PendingQuery,
) -> std::result::Result<Vec<UserInputRequest>, DaemonUserInputError> {
    let result = attach_and_collect_pending(client, &query.thread_id);
    if result.is_ok() {
        best_effort_unsubscribe(client, &query.thread_id);
    }
    result
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReplyOutcome {
    pub thread_id: String,
    pub turn_id: String,
    pub item_id: String,
    pub request_id: AppRequestId,
    pub payload_sha256: String,
    pub resolved: bool,
}

pub fn reply_exact(
    client: &mut DaemonClient,
    cmd: &ReplyCommand,
) -> std::result::Result<ReplyOutcome, DaemonUserInputError> {
    let pending = attach_and_collect_pending(client, &cmd.thread_id)?;
    let result = (|| -> std::result::Result<ReplyOutcome, DaemonUserInputError> {
        let target = pending
            .iter()
            .find(|req| req.request_id == cmd.request_id && req.thread_id == cmd.thread_id)
            .ok_or_else(|| DaemonUserInputError::RequestNotFound {
                thread_id: cmd.thread_id.clone(),
                request_id: cmd.request_id.clone(),
            })?;

        let actual_sha = payload_sha256(target);
        if actual_sha != cmd.payload_sha256 {
            return Err(DaemonUserInputError::PayloadMismatch {
                request_id: cmd.request_id.clone(),
                expected: cmd.payload_sha256.clone(),
                actual: actual_sha,
            });
        }

        let reply = build_reply(target, &cmd.request_id, &cmd.answers)?;
        let wire = reply.to_wire_json();
        let result_obj = wire.get("result").cloned().ok_or_else(|| {
            DaemonUserInputError::InvalidResponse("missing encoded reply result".into())
        })?;
        let daemon_id = app_to_daemon_request_id(&cmd.request_id);
        client.respond_server_request(&daemon_id, result_obj)?;

        // Wait briefly for matching serverRequest/resolved notification; report honestly.
        let mut resolved = false;
        let deadline = Instant::now() + RESOLVED_WAIT_TIMEOUT;
        while let Some(remaining) = deadline.checked_duration_since(Instant::now()) {
            let Some(event) = client.read_incoming(remaining)? else {
                break;
            };
            if let IncomingEvent::Notification(notif) = event {
                let converted = AppNotification {
                    method: notif.method,
                    params: notif.params,
                };
                if let Some(done) = parse_server_request_resolved(&converted)?
                    && done.thread_id == cmd.thread_id
                    && done.request_id == cmd.request_id
                {
                    resolved = true;
                    break;
                }
            }
        }

        Ok(ReplyOutcome {
            thread_id: target.thread_id.clone(),
            turn_id: target.turn_id.clone(),
            item_id: target.item_id.clone(),
            request_id: target.request_id.clone(),
            payload_sha256: actual_sha,
            resolved,
        })
    })();

    best_effort_unsubscribe(client, &cmd.thread_id);
    result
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
    match selector {
        PENDING_SELECTOR => {
            let query = parse_pending_query(matches)?;
            let requests = observe_pending(client, &query)?;
            let encoded: Vec<Value> = requests
                .iter()
                .map(|req| {
                    json!({
                        "request_id": request_id_to_json(&req.request_id),
                        "thread_id": req.thread_id,
                        "turn_id": req.turn_id,
                        "item_id": req.item_id,
                        "is_blocking": req.is_blocking,
                        "auto_resolution_ms": req.auto_resolution_ms,
                        "payload_sha256": payload_sha256(req),
                        "questions": req.questions.iter().map(question_to_json).collect::<Vec<_>>(),
                    })
                })
                .collect();
            Ok(Output::Json(json!({
                "thread_id": query.thread_id,
                "requests": encoded,
                "daemon": daemon_metadata(client),
            })))
        }
        REPLY_SELECTOR => {
            let cmd = parse_reply_command(matches)?;
            let outcome = reply_exact(client, &cmd)?;
            Ok(Output::Json(json!({
                "thread_id": outcome.thread_id,
                "turn_id": outcome.turn_id,
                "item_id": outcome.item_id,
                "request_id": request_id_to_json(&outcome.request_id),
                "payload_sha256": outcome.payload_sha256,
                "resolved": outcome.resolved,
                "daemon": daemon_metadata(client),
            })))
        }
        other => Err(format!("unsupported daemon user-input selector `{other}`").into()),
    }
}

/// Minimal FIPS 180-4 SHA-256 (zero external dependencies) for canonical payload digests.
fn sha256_hex(data: &[u8]) -> String {
    const K: [u32; 64] = [
        0x428a2f98, 0x71374491, 0xb5c0fbcf, 0xe9b5dba5, 0x3956c25b, 0x59f111f1, 0x923f82a4,
        0xab1c5ed5, 0xd807aa98, 0x12835b01, 0x243185be, 0x550c7dc3, 0x72be5d74, 0x80deb1fe,
        0x9bdc06a7, 0xc19bf174, 0xe49b69c1, 0xefbe4786, 0x0fc19dc6, 0x240ca1cc, 0x2de92c6f,
        0x4a7484aa, 0x5cb0a9dc, 0x76f988da, 0x983e5152, 0xa831c66d, 0xb00327c8, 0xbf597fc7,
        0xc6e00bf3, 0xd5a79147, 0x06ca6351, 0x14292967, 0x27b70a85, 0x2e1b2138, 0x4d2c6dfc,
        0x53380d13, 0x650a7354, 0x766a0abb, 0x81c2c92e, 0x92722c85, 0xa2bfe8a1, 0xa81a664b,
        0xc24b8b70, 0xc76c51a3, 0xd192e819, 0xd6990624, 0xf40e3585, 0x106aa070, 0x19a4c116,
        0x1e376c08, 0x2748774c, 0x34b0bcb5, 0x391c0cb3, 0x4ed8aa4a, 0x5b9cca4f, 0x682e6ff3,
        0x748f82ee, 0x78a5636f, 0x84c87814, 0x8cc70208, 0x90befffa, 0xa4506ceb, 0xbef9a3f7,
        0xc67178f2,
    ];
    let mut h: [u32; 8] = [
        0x6a09e667, 0xbb67ae85, 0x3c6ef372, 0xa54ff53a, 0x510e527f, 0x9b05688c, 0x1f83d9ab,
        0x5be0cd19,
    ];
    let bit_len = (data.len() as u64).wrapping_mul(8);
    let mut padded = Vec::with_capacity((data.len() + 9 + 63) & !63);
    padded.extend_from_slice(data);
    padded.push(0x80);
    while padded.len() % 64 != 56 {
        padded.push(0);
    }
    padded.extend_from_slice(&bit_len.to_be_bytes());

    for chunk in padded.as_chunks::<64>().0 {
        let mut w = [0u32; 64];
        for i in 0..16 {
            w[i] = u32::from_be_bytes([
                chunk[4 * i],
                chunk[4 * i + 1],
                chunk[4 * i + 2],
                chunk[4 * i + 3],
            ]);
        }
        for i in 16..64 {
            let s0 = w[i - 15].rotate_right(7) ^ w[i - 15].rotate_right(18) ^ (w[i - 15] >> 3);
            let s1 = w[i - 2].rotate_right(17) ^ w[i - 2].rotate_right(19) ^ (w[i - 2] >> 10);
            w[i] = w[i - 16]
                .wrapping_add(s0)
                .wrapping_add(w[i - 7])
                .wrapping_add(s1);
        }
        let [mut a, mut b, mut c, mut d, mut e, mut f, mut g, mut hh] = h;
        for i in 0..64 {
            let s1 = e.rotate_right(6) ^ e.rotate_right(11) ^ e.rotate_right(25);
            let ch = (e & f) ^ ((!e) & g);
            let temp1 = hh
                .wrapping_add(s1)
                .wrapping_add(ch)
                .wrapping_add(K[i])
                .wrapping_add(w[i]);
            let s0 = a.rotate_right(2) ^ a.rotate_right(13) ^ a.rotate_right(22);
            let maj = (a & b) ^ (a & c) ^ (b & c);
            let temp2 = s0.wrapping_add(maj);

            hh = g;
            g = f;
            f = e;
            e = d.wrapping_add(temp1);
            d = c;
            c = b;
            b = a;
            a = temp1.wrapping_add(temp2);
        }
        h[0] = h[0].wrapping_add(a);
        h[1] = h[1].wrapping_add(b);
        h[2] = h[2].wrapping_add(c);
        h[3] = h[3].wrapping_add(d);
        h[4] = h[4].wrapping_add(e);
        h[5] = h[5].wrapping_add(f);
        h[6] = h[6].wrapping_add(g);
        h[7] = h[7].wrapping_add(hh);
    }

    let mut out = String::with_capacity(64);
    for word in h {
        use std::fmt::Write;
        let _ = write!(&mut out, "{word:08x}");
    }
    out
}

#[cfg(test)]
mod tests {
    use super::super::{PENDING, REPLY};
    use super::*;

    fn parse_pending(args: &[&str]) -> Result<ArgMatches> {
        Ok(PENDING.contract.unwrap().parser().try_get_matches_from(
            std::iter::once("user-input pending").chain(args.iter().copied()),
        )?)
    }

    fn parse_reply(args: &[&str]) -> Result<ArgMatches> {
        Ok(REPLY.contract.unwrap().parser().try_get_matches_from(
            std::iter::once("user-input reply").chain(args.iter().copied()),
        )?)
    }

    #[test]
    fn sha256_matches_standard_vector() {
        assert_eq!(
            sha256_hex(b"abc"),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
    }

    #[test]
    fn pending_and_reply_require_explicit_attach_and_valid_inputs() {
        let without_attach = parse_pending(&["--socket", "/tmp/d.sock", "--thread", "t1"]).unwrap();
        assert!(validate_args(PENDING_SELECTOR, &without_attach).is_err());

        let with_attach =
            parse_pending(&["--socket", "/tmp/d.sock", "--thread", "t1", "--attach"]).unwrap();
        assert!(validate_args(PENDING_SELECTOR, &with_attach).is_ok());

        let digest = "a".repeat(64);
        let reply_no_attach = parse_reply(&[
            "--socket",
            "/tmp/d.sock",
            "--thread",
            "t1",
            "--request-id",
            "7",
            "--payload-sha256",
            &digest,
            "--answers-json",
            r#"{"q1":{"choice":"Yes"}}"#,
        ])
        .unwrap();
        assert!(validate_args(REPLY_SELECTOR, &reply_no_attach).is_err());

        let reply_ok = parse_reply(&[
            "--socket",
            "/tmp/d.sock",
            "--thread",
            "t1",
            "--attach",
            "--request-id",
            "7",
            "--payload-sha256",
            &digest,
            "--answers-json",
            r#"{"q1":{"choice":"Yes","note":"ok"},"q2":{"free_text":"custom"}}"#,
        ])
        .unwrap();
        let cmd = parse_reply_command(&reply_ok).unwrap();
        assert_eq!(cmd.request_id, AppRequestId::Integer(7));
        assert_eq!(cmd.answers.len(), 2);

        let bad_digest = parse_reply(&[
            "--socket",
            "/tmp/d.sock",
            "--thread",
            "t1",
            "--attach",
            "--request-id",
            "7",
            "--payload-sha256",
            "not-a-sha",
            "--answers-json",
            r#"{"q1":{"choice":"Yes"}}"#,
        ])
        .unwrap();
        assert!(validate_args(REPLY_SELECTOR, &bad_digest).is_err());
    }

    #[test]
    fn waiting_guard_requires_loaded_active_waiting_on_user_input() {
        let ok = json!({
            "thread": {
                "id": "thr-1",
                "status": { "type": "active", "activeFlags": ["waitingOnUserInput"] }
            }
        });
        assert!(ensure_loaded_waiting_on_user_input("thr-1", &ok).is_ok());
        assert!(matches!(
            ensure_loaded_waiting_on_user_input("thr-2", &ok),
            Err(DaemonUserInputError::ThreadIdMismatch { .. })
        ));

        for bad in [
            json!({"thread": {"id": "thr-1", "status": {"type": "notLoaded"}}}),
            json!({"thread": {"id": "thr-1", "status": {"type": "idle"}}}),
            json!({"thread": {"id": "thr-1", "status": {"type": "systemError"}}}),
            json!({"thread": {"id": "thr-1", "status": {"type": "active", "activeFlags": []}}}),
            json!({"thread": {"id": "thr-1", "status": {"type": "active", "activeFlags": ["waitingOnApproval"]}}}),
        ] {
            assert!(
                matches!(
                    ensure_loaded_waiting_on_user_input("thr-1", &bad),
                    Err(DaemonUserInputError::ThreadNotWaiting { .. })
                ),
                "{bad}"
            );
        }
    }
}
