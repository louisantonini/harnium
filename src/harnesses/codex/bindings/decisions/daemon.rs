//! Guarded daemon-socket observe and once-only exact-ID reply for ordinary Codex approvals (`0.179.0`).
//!
//! Covers ONLY ordinary `item/commandExecution/requestApproval` (`kind != humanCommand`) and
//! `item/fileChange/requestApproval` requests on an already-loaded active thread with
//! `waitingOnApproval` in `activeFlags`.
//!
//! Safety invariants:
//! - Requires explicit `--socket PATH`, explicit `--thread THREAD_ID`, and explicit opt-in
//!   `--attach` flag before subscribing to the live thread.
//! - Pre-checks `thread/read` (`includeTurns: false`) to verify exact thread identity and
//!   `status.type == "active"` with `activeFlags` containing `"waitingOnApproval"`.
//! - Calls minimal `thread/resume` (`{"threadId": ...}` ONLY — no policy overrides or persistence)
//!   with opt-in server-request buffering enabled so unselected requests are never implicitly
//!   rejected or answered, and always calls `thread/unsubscribe` before returning.
//! - Excludes `CommandExecutionApprovalKind::HumanCommand`, `UserVerification`, permissions
//!   requests, and any ambiguous or unknown server requests.
//! - Restricts replies to once-only `OneTimeDecision::Allow` (`"accept"`) or
//!   `OneTimeDecision::Deny` (`"decline"`) via [`super::rpc::build_reply`], verifying exact
//!   `request_id`, exact approval kind, and canonical `payload_sha256` digest before replying.
//! - Reports `Effect::Submit` (`meta.outcome = "dispatched"`) with honest `resolved: bool`.

use super::super::pending::{
    self, best_effort_unsubscribe, daemon_metadata, request_id_to_json, sha256_hex,
};
use super::rpc::{
    ApprovalRequest, CommandExecutionApprovalKind, DecisionError, OneTimeDecision, build_reply,
    parse_server_request,
};
use crate::core::{Output, Result, contract::*};

use crate::harnesses::codex::interfaces::app_server::RequestId as AppRequestId;
use crate::harnesses::codex::interfaces::daemon::{DaemonClient, Error as DaemonError};
use clap::Arg;
use crate::core::Inputs;
use serde_json::{Value, json};

use std::fmt;

pub const PENDING_SELECTOR: &str = "approval/pending";
pub const COMMAND_SELECTOR: &str = "approval/command";
pub const FILE_CHANGE_SELECTOR: &str = "approval/file_change";

const NULLABLE_STRING: Shape = Shape::Nullable(&Shape::String);
const REQUEST_ENTRY_SHAPE: Shape = Shape::Object(&[
    ("request_id", Shape::Any),
    ("kind", Shape::String),
    ("method", Shape::String),
    ("thread_id", Shape::String),
    ("turn_id", Shape::String),
    ("item_id", Shape::String),
    ("started_at_ms", Shape::Integer),
    ("reason", NULLABLE_STRING),
    ("command", NULLABLE_STRING),
    ("cwd", NULLABLE_STRING),
    ("grant_root", NULLABLE_STRING),
    ("payload_sha256", Shape::String),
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

pub const DECIDE_RESPONSE_SHAPE: Shape = Shape::Object(&[
    ("thread_id", Shape::String),
    ("turn_id", Shape::String),
    ("item_id", Shape::String),
    ("kind", Shape::String),
    ("request_id", Shape::Any),
    ("decision", Shape::String),
    ("payload_sha256", Shape::String),
    ("resolved", Shape::Boolean),
    ("daemon", DAEMON_SHAPE),
]);

pub fn handles(selector: &str) -> bool {
    matches!(
        selector,
        PENDING_SELECTOR | COMMAND_SELECTOR | FILE_CHANGE_SELECTOR
    )
}

pub fn pending_args() -> Vec<Arg> {
    vec![
        super::super::socket_arg(),
        super::super::thread_arg(),
        super::super::attach_arg(),
    ]
}

pub fn decide_args() -> Vec<Arg> {
    vec![
        super::super::socket_arg(),
        super::super::thread_arg(),
        super::super::attach_arg(),
        pending::request_id_arg(),
        pending::payload_sha256_arg(true),
        option("decision", "accept|decline")
            .required(true)
            .help("Once-only decision (`accept` or `decline`; excludes persistent grants)"),
    ]
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ExpectedApprovalKind {
    CommandExecution,
    FileChange,
}

impl ExpectedApprovalKind {
    fn as_str(self) -> &'static str {
        match self {
            Self::CommandExecution => "command_execution",
            Self::FileChange => "file_change",
        }
    }

    fn matches(self, req: &ApprovalRequest) -> bool {
        match (self, req) {
            (Self::CommandExecution, ApprovalRequest::CommandExecution(cmd)) => {
                cmd.kind != CommandExecutionApprovalKind::HumanCommand
            }
            (Self::FileChange, ApprovalRequest::FileChange(_)) => true,
            _ => false,
        }
    }
}

#[derive(Debug)]
pub enum DaemonApprovalError {
    AttachRequired,
    InvalidIdentifier {
        field: &'static str,
        detail: String,
    },
    InvalidPayloadDigest(String),
    InvalidDecision(String),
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
    KindMismatch {
        request_id: AppRequestId,
        expected: &'static str,
        actual: &'static str,
    },
    PayloadMismatch {
        request_id: AppRequestId,
        expected: String,
        actual: String,
    },
    Decision(DecisionError),
    InvalidResponse(String),
    Daemon(DaemonError),
}

impl fmt::Display for DaemonApprovalError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::AttachRequired => write!(
                f,
                "explicit `--attach` flag is required to subscribe to a loaded thread for pending approvals"
            ),
            Self::InvalidIdentifier { field, detail } => write!(f, "invalid `{field}`: {detail}"),
            Self::InvalidPayloadDigest(msg) => write!(f, "invalid --payload-sha256: {msg}"),
            Self::InvalidDecision(msg) => write!(f, "invalid --decision: {msg}"),
            Self::ThreadIdMismatch { expected, actual } => write!(
                f,
                "daemon returned mismatched thread ID: expected `{expected}`, got `{actual}`"
            ),
            Self::ThreadNotWaiting { thread_id, detail } => write!(
                f,
                "thread `{thread_id}` is not an already-loaded thread waiting on approval: {detail}"
            ),
            Self::RequestNotFound {
                thread_id,
                request_id,
            } => write!(
                f,
                "no pending ordinary approval request with exact id {request_id} on thread `{thread_id}`"
            ),
            Self::KindMismatch {
                request_id,
                expected,
                actual,
            } => write!(
                f,
                "pending approval id {request_id} has kind `{actual}` (expected `{expected}`); refusing to answer"
            ),
            Self::PayloadMismatch {
                request_id,
                expected,
                actual,
            } => write!(
                f,
                "pending approval id {request_id} payload digest mismatch (expected `{expected}`, got `{actual}`); refusing to answer"
            ),
            Self::Decision(err) => write!(f, "{err}"),
            Self::InvalidResponse(msg) => write!(f, "invalid daemon response: {msg}"),
            Self::Daemon(err) => write!(f, "{err}"),
        }
    }
}

impl std::error::Error for DaemonApprovalError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Decision(err) => Some(err),
            Self::Daemon(err) => Some(err),
            _ => None,
        }
    }
}

impl From<DaemonError> for DaemonApprovalError {
    fn from(err: DaemonError) -> Self {
        Self::Daemon(err)
    }
}

impl From<DecisionError> for DaemonApprovalError {
    fn from(err: DecisionError) -> Self {
        Self::Decision(err)
    }
}

#[derive(Debug, Clone)]
pub struct PendingQuery {
    pub thread_id: String,
}

#[derive(Debug, Clone)]
pub struct DecideCommand {
    pub thread_id: String,
    pub expected_kind: ExpectedApprovalKind,
    pub request_id: AppRequestId,
    pub payload_sha256: String,
    pub decision: OneTimeDecision,
}

fn validate_identifier(
    field: &'static str,
    value: &str,
) -> std::result::Result<(), DaemonApprovalError> {
    if value.is_empty() {
        return Err(DaemonApprovalError::InvalidIdentifier {
            field,
            detail: "must not be empty".into(),
        });
    }
    if value != value.trim()
        || value
            .chars()
            .any(|ch| ch.is_whitespace() || ch.is_control())
    {
        return Err(DaemonApprovalError::InvalidIdentifier {
            field,
            detail: "must not contain whitespace or control characters".into(),
        });
    }
    Ok(())
}

fn require_attach(matches: &Inputs) -> std::result::Result<(), DaemonApprovalError> {
    if !matches.enabled("attach") {
        return Err(DaemonApprovalError::AttachRequired);
    }
    Ok(())
}

fn parse_request_id_arg(raw: &str) -> std::result::Result<AppRequestId, DaemonApprovalError> {
    validate_identifier("request-id", raw)?;
    pending::parse_id(raw).ok_or_else(|| DaemonApprovalError::InvalidIdentifier {
        field: "request-id",
        detail: "invalid quoted JSON string".into(),
    })
}

fn parse_payload_sha256_arg(raw: &str) -> std::result::Result<String, DaemonApprovalError> {
    if raw.len() != 64 || !raw.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f')) {
        return Err(DaemonApprovalError::InvalidPayloadDigest(
            "must be 64 lowercase hexadecimal characters".into(),
        ));
    }
    Ok(raw.to_owned())
}

fn parse_once_only_decision(
    raw: &str,
) -> std::result::Result<OneTimeDecision, DaemonApprovalError> {
    match raw {
        "accept" => Ok(OneTimeDecision::Allow),
        "decline" => Ok(OneTimeDecision::Deny),
        other => Err(DaemonApprovalError::InvalidDecision(format!(
            "unsupported decision `{other}` (only once-only `accept` or `decline` are permitted)"
        ))),
    }
}

pub fn parse_pending_query(matches: &Inputs) -> Result<PendingQuery> {
    require_attach(matches)?;
    let thread_id = matches
        .text("thread")
        .ok_or("missing --thread THREAD_ID")?;
    validate_identifier("thread", thread_id)?;
    Ok(PendingQuery {
        thread_id: thread_id.clone(),
    })
}

pub fn parse_decide_command(
    expected_kind: ExpectedApprovalKind,
    matches: &Inputs,
) -> Result<DecideCommand> {
    require_attach(matches)?;
    let thread_id = matches
        .text("thread")
        .ok_or("missing --thread THREAD_ID")?;
    validate_identifier("thread", thread_id)?;
    let raw_id = matches
        .text("request-id")
        .ok_or("missing --request-id ID")?;
    let request_id = parse_request_id_arg(raw_id)?;
    let raw_sha = matches
        .text("payload-sha256")
        .ok_or("missing --payload-sha256 SHA256")?;
    let payload_sha256 = parse_payload_sha256_arg(raw_sha)?;
    let raw_decision = matches
        .text("decision")
        .ok_or("missing --decision accept|decline")?;
    let decision = parse_once_only_decision(raw_decision)?;
    Ok(DecideCommand {
        thread_id: thread_id.clone(),
        expected_kind,
        request_id,
        payload_sha256,
        decision,
    })
}

pub fn validate_args(selector: &str, matches: &Inputs) -> Result<()> {
    match selector {
        PENDING_SELECTOR => {
            let _ = parse_pending_query(matches)?;
            Ok(())
        }
        COMMAND_SELECTOR => {
            let _ = parse_decide_command(ExpectedApprovalKind::CommandExecution, matches)?;
            Ok(())
        }
        FILE_CHANGE_SELECTOR => {
            let _ = parse_decide_command(ExpectedApprovalKind::FileChange, matches)?;
            Ok(())
        }
        other => Err(format!("unsupported daemon approval selector `{other}`").into()),
    }
}

fn is_ordinary_approval(req: &ApprovalRequest) -> bool {
    match req {
        ApprovalRequest::CommandExecution(cmd) => {
            cmd.kind != CommandExecutionApprovalKind::HumanCommand
        }
        ApprovalRequest::FileChange(_) => true,
    }
}

// Include every provider field (including extensions and offered decisions) in the guard.
struct PendingApproval {
    request: ApprovalRequest,
    digest: String,
}

fn ensure_loaded_waiting_on_approval(
    expected_thread_id: &str,
    raw: &Value,
) -> std::result::Result<(), DaemonApprovalError> {
    let obj = raw.as_object().ok_or_else(|| {
        DaemonApprovalError::InvalidResponse("thread/read result must be an object".into())
    })?;
    let thread = obj
        .get("thread")
        .and_then(Value::as_object)
        .ok_or_else(|| {
            DaemonApprovalError::InvalidResponse(
                "thread/read result missing `thread` object".into(),
            )
        })?;
    let actual_id = thread
        .get("id")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| {
            DaemonApprovalError::InvalidResponse("thread/read `thread` missing string `id`".into())
        })?;
    if actual_id != expected_thread_id {
        return Err(DaemonApprovalError::ThreadIdMismatch {
            expected: expected_thread_id.to_owned(),
            actual: actual_id.to_owned(),
        });
    }
    let status_obj = thread
        .get("status")
        .and_then(Value::as_object)
        .ok_or_else(|| {
            DaemonApprovalError::InvalidResponse(
                "thread/read `thread` missing `status` object".into(),
            )
        })?;
    let kind = status_obj
        .get("type")
        .and_then(Value::as_str)
        .ok_or_else(|| {
            DaemonApprovalError::InvalidResponse(
                "thread/read `thread.status` missing string `type`".into(),
            )
        })?;
    match kind {
        "active" => {
            let flags = status_obj
                .get("activeFlags")
                .and_then(Value::as_array)
                .ok_or_else(|| {
                    DaemonApprovalError::InvalidResponse(
                        "thread/read active `thread.status` missing `activeFlags` array".into(),
                    )
                })?;
            let waiting = flags
                .iter()
                .filter_map(Value::as_str)
                .any(|flag| flag == "waitingOnApproval");
            if !waiting {
                return Err(DaemonApprovalError::ThreadNotWaiting {
                    thread_id: expected_thread_id.to_owned(),
                    detail: "active thread does not have `waitingOnApproval` flag".into(),
                });
            }
            Ok(())
        }
        other => Err(DaemonApprovalError::ThreadNotWaiting {
            thread_id: expected_thread_id.to_owned(),
            detail: format!(
                "thread status is `{other}` (expected loaded `active` with `waitingOnApproval`)"
            ),
        }),
    }
}

fn attach_and_collect_pending(
    client: &mut DaemonClient,
    thread_id: &str,
) -> std::result::Result<Vec<PendingApproval>, DaemonApprovalError> {
    let raw_read = client.request_raw(
        "thread/read",
        Some(json!({
            "threadId": thread_id,
            "includeTurns": false,
        })),
    )?;
    ensure_loaded_waiting_on_approval(thread_id, &raw_read)?;

    // Opt in to buffering so unselected/non-ordinary requests are NEVER implicitly rejected.
    pending::replay(
        client,
        thread_id,
        |id, method, params| match parse_server_request(id, method, params) {
            Ok(req) if req.thread_id() == thread_id && is_ordinary_approval(&req) => {
                let payload = json!({"method":method, "params":params});
                Ok(Some(PendingApproval {
                    request: req,
                    digest: sha256_hex(payload.to_string().as_bytes()),
                }))
            }
            Ok(_) | Err(DecisionError::UnsupportedServerRequest { .. }) => Ok(None),
            Err(err) => Err(err.into()),
        },
    )
}

fn observe_pending(
    client: &mut DaemonClient,
    query: &PendingQuery,
) -> std::result::Result<Vec<PendingApproval>, DaemonApprovalError> {
    let result = attach_and_collect_pending(client, &query.thread_id);
    if result.is_ok() {
        best_effort_unsubscribe(client, &query.thread_id);
    }
    result
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DecideOutcome {
    pub thread_id: String,
    pub turn_id: String,
    pub item_id: String,
    pub kind: &'static str,
    pub request_id: AppRequestId,
    pub decision: &'static str,
    pub payload_sha256: String,
    pub resolved: bool,
}

pub fn decide_exact(
    client: &mut DaemonClient,
    cmd: &DecideCommand,
) -> std::result::Result<DecideOutcome, DaemonApprovalError> {
    let pending = attach_and_collect_pending(client, &cmd.thread_id)?;
    let result = (|| -> std::result::Result<DecideOutcome, DaemonApprovalError> {
        let PendingApproval {
            request: target,
            digest,
        } = pending
            .iter()
            .find(|p| {
                p.request.request_id() == &cmd.request_id && p.request.thread_id() == cmd.thread_id
            })
            .ok_or_else(|| DaemonApprovalError::RequestNotFound {
                thread_id: cmd.thread_id.clone(),
                request_id: cmd.request_id.clone(),
            })?;

        if !cmd.expected_kind.matches(target) {
            return Err(DaemonApprovalError::KindMismatch {
                request_id: cmd.request_id.clone(),
                expected: cmd.expected_kind.as_str(),
                actual: target.kind_label(),
            });
        }

        let actual_sha = digest.clone();
        if actual_sha != cmd.payload_sha256 {
            return Err(DaemonApprovalError::PayloadMismatch {
                request_id: cmd.request_id.clone(),
                expected: cmd.payload_sha256.clone(),
                actual: actual_sha,
            });
        }

        let reply = build_reply(target, &cmd.request_id, cmd.decision)?;
        let wire = reply.to_wire_json();
        let result_obj = wire.get("result").cloned().ok_or_else(|| {
            DaemonApprovalError::InvalidResponse("missing encoded reply result".into())
        })?;
        let resolved = pending::respond(client, &cmd.thread_id, &cmd.request_id, result_obj)?;
        Ok(DecideOutcome {
            thread_id: target.thread_id().to_owned(),
            turn_id: target.turn_id().to_owned(),
            item_id: target.item_id().to_owned(),
            kind: target.kind_label(),
            request_id: target.request_id().clone(),
            decision: cmd.decision.wire_value(),
            payload_sha256: actual_sha,
            resolved,
        })
    })();

    best_effort_unsubscribe(client, &cmd.thread_id);
    result
}

fn approval_to_json(
    PendingApproval {
        request: req,
        digest,
    }: &PendingApproval,
) -> Value {
    match req {
        ApprovalRequest::CommandExecution(cmd) => json!({
            "request_id": request_id_to_json(&cmd.request_id),
            "kind": req.kind_label(),
            "method": req.method(),
            "thread_id": cmd.thread_id,
            "turn_id": cmd.turn_id,
            "item_id": cmd.item_id,
            "started_at_ms": cmd.started_at_ms,
            "reason": cmd.reason,
            "command": cmd.command,
            "execution_kind":cmd.kind.as_str(),
            "network_approval_context":cmd.network_approval_context,
            "environment_id":cmd.environment_id,
            "accept_allowed":cmd.supports_decision(OneTimeDecision::Allow),
            "cwd": cmd.cwd,
            "grant_root": Value::Null,
            "payload_sha256": digest,
        }),
        ApprovalRequest::FileChange(fc) => json!({
            "request_id": request_id_to_json(&fc.request_id),
            "kind": req.kind_label(),
            "method": req.method(),
            "thread_id": fc.thread_id,
            "turn_id": fc.turn_id,
            "item_id": fc.item_id,
            "started_at_ms": fc.started_at_ms,
            "reason": fc.reason,
            "command": Value::Null,
            "cwd": Value::Null,
            "grant_root": fc.grant_root,
            "payload_sha256": digest,
        }),
    }
}

pub fn execute(client: &mut DaemonClient, selector: &str, matches: &Inputs) -> Result<Output> {
    match selector {
        PENDING_SELECTOR => {
            let query = parse_pending_query(matches)?;
            let requests = observe_pending(client, &query)?;
            let encoded: Vec<Value> = requests.iter().map(approval_to_json).collect();
            Ok(Output::Json(json!({
                "thread_id": query.thread_id,
                "requests": encoded,
                "daemon": daemon_metadata(client),
            })))
        }
        COMMAND_SELECTOR => {
            let cmd = parse_decide_command(ExpectedApprovalKind::CommandExecution, matches)?;
            let outcome = decide_exact(client, &cmd)?;
            Ok(Output::Json(json!({
                "thread_id": outcome.thread_id,
                "turn_id": outcome.turn_id,
                "item_id": outcome.item_id,
                "kind": outcome.kind,
                "request_id": request_id_to_json(&outcome.request_id),
                "decision": outcome.decision,
                "payload_sha256": outcome.payload_sha256,
                "resolved": outcome.resolved,
                "daemon": daemon_metadata(client),
            })))
        }
        FILE_CHANGE_SELECTOR => {
            let cmd = parse_decide_command(ExpectedApprovalKind::FileChange, matches)?;
            let outcome = decide_exact(client, &cmd)?;
            Ok(Output::Json(json!({
                "thread_id": outcome.thread_id,
                "turn_id": outcome.turn_id,
                "item_id": outcome.item_id,
                "kind": outcome.kind,
                "request_id": request_id_to_json(&outcome.request_id),
                "decision": outcome.decision,
                "payload_sha256": outcome.payload_sha256,
                "resolved": outcome.resolved,
                "daemon": daemon_metadata(client),
            })))
        }
        other => Err(format!("unsupported daemon approval selector `{other}`").into()),
    }
}

#[cfg(test)]
mod tests {
    use super::super::{COMMAND, FILE_CHANGE, PENDING};
    use super::*;

    fn parse_pending(args: &[&str]) -> Result<Inputs> {
        Ok(PENDING.contract.unwrap().parser().try_get_matches_from(
            std::iter::once("app-server approval pending").chain(args.iter().copied()),
        ).map(crate::core::Inputs::from)?)
    }

    fn parse_command(args: &[&str]) -> Result<Inputs> {
        Ok(COMMAND.contract.unwrap().parser().try_get_matches_from(
            std::iter::once("app-server approval command").chain(args.iter().copied()),
        ).map(crate::core::Inputs::from)?)
    }

    fn parse_file_change(args: &[&str]) -> Result<Inputs> {
        Ok(FILE_CHANGE
            .contract
            .unwrap()
            .parser()
            .try_get_matches_from(
                std::iter::once("app-server approval file-change").chain(args.iter().copied()),
            ).map(crate::core::Inputs::from)?)
    }

    #[test]
    fn contracts_require_attach_digest_and_once_only_decisions() {
        let no_attach = parse_pending(&["--socket", "/tmp/d.sock", "--thread", "t1"]).unwrap();
        assert!(validate_args(PENDING_SELECTOR, &no_attach).is_err());

        let ok_pending =
            parse_pending(&["--socket", "/tmp/d.sock", "--thread", "t1", "--attach"]).unwrap();
        assert!(validate_args(PENDING_SELECTOR, &ok_pending).is_ok());

        let digest = "b".repeat(64);
        for bad_decision in ["acceptForSession", "cancel", "allow", ""] {
            let m = parse_command(&[
                "--socket",
                "/tmp/d.sock",
                "--thread",
                "t1",
                "--attach",
                "--request-id",
                "5",
                "--payload-sha256",
                &digest,
                "--decision",
                bad_decision,
            ])
            .unwrap();
            assert!(
                validate_args(COMMAND_SELECTOR, &m).is_err(),
                "{bad_decision}"
            );
        }

        for good in ["accept", "decline"] {
            let m = parse_file_change(&[
                "--socket",
                "/tmp/d.sock",
                "--thread",
                "t1",
                "--attach",
                "--request-id",
                "5",
                "--payload-sha256",
                &digest,
                "--decision",
                good,
            ])
            .unwrap();
            assert!(validate_args(FILE_CHANGE_SELECTOR, &m).is_ok(), "{good}");
        }
    }

    #[test]
    fn waiting_guard_requires_loaded_active_waiting_on_approval() {
        let ok = json!({
            "thread": {
                "id": "thr-1",
                "status": { "type": "active", "activeFlags": ["waitingOnApproval"] }
            }
        });
        assert!(ensure_loaded_waiting_on_approval("thr-1", &ok).is_ok());
        assert!(matches!(
            ensure_loaded_waiting_on_approval("thr-2", &ok),
            Err(DaemonApprovalError::ThreadIdMismatch { .. })
        ));

        for bad in [
            json!({"thread": {"id": "thr-1", "status": {"type": "notLoaded"}}}),
            json!({"thread": {"id": "thr-1", "status": {"type": "idle"}}}),
            json!({"thread": {"id": "thr-1", "status": {"type": "active", "activeFlags": ["waitingOnUserInput"]}}}),
        ] {
            assert!(
                matches!(
                    ensure_loaded_waiting_on_approval("thr-1", &bad),
                    Err(DaemonApprovalError::ThreadNotWaiting { .. })
                ),
                "{bad}"
            );
        }
    }
}
