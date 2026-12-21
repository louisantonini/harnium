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

use super::super::pending::{
    self, best_effort_unsubscribe, daemon_metadata, request_id_to_json, sha256_hex,
};
use super::rpc::{
    QuestionAnswer, UserInputError, UserInputQuestion, UserInputRequest, build_reply,
    parse_server_request,
};
use crate::core::{Output, Result, contract::*};
use crate::harnesses::codex::interfaces::app_server::RequestId as AppRequestId;
use crate::harnesses::codex::interfaces::daemon::{DaemonClient, Error as DaemonError};
use clap::{Arg, ArgMatches};
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::fmt;

pub const PENDING_SELECTOR: &str = "user_input/pending";
pub const REPLY_SELECTOR: &str = "user_input/reply";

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
        super::super::socket_arg(),
        super::super::thread_arg(),
        super::super::attach_arg(),
    ]
}

pub fn reply_args() -> Vec<Arg> {
    vec![
        super::super::socket_arg(),
        super::super::thread_arg(),
        super::super::attach_arg(),
        pending::request_id_arg(),
        pending::payload_sha256_arg(true),
        option("answers-json", "JSON")
            .required(true)
            .help("JSON object mapping question_id to `{\"choice\":\"...\",\"note\":\"...\"}` or `{\"free_text\":\"...\"}`"),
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
    pending::parse_id(raw).ok_or_else(|| DaemonUserInputError::InvalidIdentifier {
        field: "request-id",
        detail: "invalid quoted JSON string".into(),
    })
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
    pending::replay(
        client,
        thread_id,
        |id, method, params| match parse_server_request(id, method, params) {
            Ok(req) if req.thread_id == thread_id => Ok(Some(req)),
            Ok(_) | Err(UserInputError::UnsupportedServerRequest { .. }) => Ok(None),
            Err(err) => Err(err.into()),
        },
    )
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
        let resolved = pending::respond(client, &cmd.thread_id, &cmd.request_id, result_obj)?;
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

#[cfg(test)]
mod tests {
    use super::super::{PENDING, REPLY};
    use super::*;

    fn parse_pending(args: &[&str]) -> Result<ArgMatches> {
        Ok(PENDING.contract.unwrap().parser().try_get_matches_from(
            std::iter::once("app-server user-input pending").chain(args.iter().copied()),
        )?)
    }

    fn parse_reply(args: &[&str]) -> Result<ArgMatches> {
        Ok(REPLY.contract.unwrap().parser().try_get_matches_from(
            std::iter::once("app-server user-input reply").chain(args.iter().copied()),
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
