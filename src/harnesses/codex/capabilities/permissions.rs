//! Guarded daemon-socket one-time turn-scoped reply for Codex `item/permissions/requestApproval` (`0.179.0`).
//!
//! Safety invariants:
//! - Requires explicit `--socket PATH`, explicit `--thread THREAD_ID`, explicit opt-in `--attach`,
//!   and exact `--request-id`, `--turn`, and `--item` identity (plus optional `--payload-sha256`).
//! - Pre-checks `thread/read` (`includeTurns: false`) to verify exact thread identity and
//!   `status.type == "active"` with `activeFlags` containing `"waitingOnApproval"`.
//! - Calls minimal `thread/resume` (`{"threadId": ...}` only — no policy overrides or persistence)
//!   with server-request buffering enabled so unselected requests are never implicitly rejected or
//!   answered, and always calls `thread/unsubscribe` before returning.
//! - Replies ONLY to exact `item/permissions/requestApproval` requests with `scope: "turn"`:
//!   - `--decision grant`: grants only the exact validated permissions requested for this turn.
//!   - `--decision decline`: grants empty `{}` permissions for this turn.
//!   - Rejects persistent (`session`) or blanket grants.
//! - Reports `Effect::Submit` (`meta.outcome = "dispatched"`) with honest `resolved: bool`.

use super::pending::{
    self, best_effort_unsubscribe, daemon_metadata, request_id_to_json, sha256_hex,
};
use crate::core::{Implementation, Operation, Output, Result, Target, contract::*};
use crate::harnesses::codex::interfaces::app_server::RequestId as AppRequestId;
use crate::harnesses::codex::interfaces::daemon::{DaemonClient, Error as DaemonError};
use clap::{Arg, ArgMatches};
use serde_json::{Map, Value, json};
use std::fmt;

pub const METHOD: &str = "item/permissions/requestApproval";
pub const SELECTOR: &str = "approval/permissions";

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
    ("turn_id", Shape::String),
    ("item_id", Shape::String),
    ("request_id", Shape::Any),
    ("decision", Shape::String),
    ("scope", Shape::String),
    ("granted_permissions", Shape::Any),
    ("payload_sha256", Shape::String),
    ("resolved", Shape::Boolean),
    ("daemon", DAEMON_SHAPE),
]);

pub const PERMISSIONS: Operation = Operation::new(
    "protocol.approval.permissions",
    "Submit a guarded one-time turn-scoped grant or decline reply for an exact pending item/permissions/requestApproval server request on an already-loaded waitingOnApproval thread (requires --attach, exact request/turn/item identity, and rejects persistent or blanket grants).",
    "server->client item/permissions/requestApproval + thread/read + thread/resume + thread/unsubscribe · app-server-protocol/src/protocol/common.rs#ServerRequest::PermissionsRequestApproval · app-server-transport/src/transport/unix_socket.rs#start_control_socket_acceptor",
    &Implementation {
        id: "daemon",
        interface: "App Server daemon socket",
        custom: false,
        target: Target::Socket(SELECTOR),
        tested: None,
    }
    .tested_on(
        "0.179.0",
        "tests/codex_permissions_daemon.py",
        "owned temporary isolated local daemon socket with fake local Responses",
    ),
)
.bind(Contract {
    path: "app-server approval permissions",
    args: reply_args,
    effect: Effect::Submit,
    response: Response::Json(RESPONSE_SHAPE),
});

pub const OPERATIONS: &[Operation] = &[PERMISSIONS];

pub fn handles(selector: &str) -> bool {
    selector == SELECTOR
}

pub fn reply_args() -> Vec<Arg> {
    vec![
        option("socket", "PATH").required(true),
        option("thread", "THREAD_ID").required(true),
        flag("attach"),
        option("request-id", "ID").required(true),
        option("turn", "TURN_ID").required(true),
        option("item", "ITEM_ID").required(true),
        option("decision", "grant|decline").required(true),
        option("payload-sha256", "SHA256"),
    ]
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TurnPermissionDecision {
    Grant,
    Decline,
}

impl TurnPermissionDecision {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Grant => "grant",
            Self::Decline => "decline",
        }
    }
}

#[derive(Debug)]
pub enum PermissionsError {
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
    IdentityMismatch {
        request_id: AppRequestId,
        field: &'static str,
        expected: String,
        actual: String,
    },
    PayloadMismatch {
        request_id: AppRequestId,
        expected: String,
        actual: String,
    },
    EmptyGrant {
        request_id: AppRequestId,
    },
    InvalidRequest(String),
    InvalidResponse(String),
    Daemon(DaemonError),
}

impl fmt::Display for PermissionsError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::AttachRequired => write!(
                f,
                "explicit `--attach` flag is required to subscribe to a loaded thread for permission approvals"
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
                "no pending permissions approval request with exact id {request_id} on thread `{thread_id}`"
            ),
            Self::IdentityMismatch {
                request_id,
                field,
                expected,
                actual,
            } => write!(
                f,
                "pending permissions request id {request_id} `{field}` mismatch (expected `{expected}`, got `{actual}`); refusing to answer"
            ),
            Self::PayloadMismatch {
                request_id,
                expected,
                actual,
            } => write!(
                f,
                "pending permissions request id {request_id} payload digest mismatch (expected `{expected}`, got `{actual}`); refusing to answer"
            ),
            Self::EmptyGrant { request_id } => write!(
                f,
                "pending permissions request id {request_id} has no concrete permissions to grant"
            ),
            Self::InvalidRequest(msg) => write!(f, "invalid permissions approval request: {msg}"),
            Self::InvalidResponse(msg) => write!(f, "invalid daemon response: {msg}"),
            Self::Daemon(err) => write!(f, "{err}"),
        }
    }
}

impl std::error::Error for PermissionsError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Daemon(err) => Some(err),
            _ => None,
        }
    }
}

impl From<DaemonError> for PermissionsError {
    fn from(err: DaemonError) -> Self {
        Self::Daemon(err)
    }
}

#[derive(Debug, Clone)]
pub struct ReplyCommand {
    pub thread_id: String,
    pub request_id: AppRequestId,
    pub turn_id: String,
    pub item_id: String,
    pub decision: TurnPermissionDecision,
    pub payload_sha256: Option<String>,
}

fn validate_identifier(
    field: &'static str,
    value: &str,
) -> std::result::Result<(), PermissionsError> {
    if value.is_empty() {
        return Err(PermissionsError::InvalidIdentifier {
            field,
            detail: "must not be empty".into(),
        });
    }
    if value != value.trim()
        || value
            .chars()
            .any(|ch| ch.is_whitespace() || ch.is_control())
    {
        return Err(PermissionsError::InvalidIdentifier {
            field,
            detail: "must not contain whitespace or control characters".into(),
        });
    }
    Ok(())
}

fn parse_request_id_arg(raw: &str) -> std::result::Result<AppRequestId, PermissionsError> {
    validate_identifier("request-id", raw)?;
    pending::parse_id(raw).ok_or_else(|| PermissionsError::InvalidIdentifier {
        field: "request-id",
        detail: "invalid quoted JSON string".into(),
    })
}

fn parse_payload_sha256_arg(raw: &str) -> std::result::Result<String, PermissionsError> {
    if raw.len() != 64 || !raw.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f')) {
        return Err(PermissionsError::InvalidPayloadDigest(
            "must be 64 lowercase hexadecimal characters".into(),
        ));
    }
    Ok(raw.to_owned())
}

fn parse_decision_arg(raw: &str) -> std::result::Result<TurnPermissionDecision, PermissionsError> {
    match raw {
        "grant" => Ok(TurnPermissionDecision::Grant),
        "decline" => Ok(TurnPermissionDecision::Decline),
        other => Err(PermissionsError::InvalidDecision(format!(
            "unsupported decision `{other}` (only one-time turn-scoped `grant` or `decline` are permitted)"
        ))),
    }
}

pub fn parse_reply_command(matches: &ArgMatches) -> Result<ReplyCommand> {
    if !matches.get_flag("attach") {
        return Err(PermissionsError::AttachRequired.into());
    }
    let thread_id = matches
        .get_one::<String>("thread")
        .ok_or("missing --thread THREAD_ID")?;
    validate_identifier("thread", thread_id)?;
    let raw_id = matches
        .get_one::<String>("request-id")
        .ok_or("missing --request-id ID")?;
    let request_id = parse_request_id_arg(raw_id)?;
    let turn_id = matches
        .get_one::<String>("turn")
        .ok_or("missing --turn TURN_ID")?;
    validate_identifier("turn", turn_id)?;
    let item_id = matches
        .get_one::<String>("item")
        .ok_or("missing --item ITEM_ID")?;
    validate_identifier("item", item_id)?;
    let raw_decision = matches
        .get_one::<String>("decision")
        .ok_or("missing --decision grant|decline")?;
    let decision = parse_decision_arg(raw_decision)?;
    let payload_sha256 = matches
        .get_one::<String>("payload-sha256")
        .map(|s| parse_payload_sha256_arg(s))
        .transpose()?;
    Ok(ReplyCommand {
        thread_id: thread_id.clone(),
        request_id,
        turn_id: turn_id.clone(),
        item_id: item_id.clone(),
        decision,
        payload_sha256,
    })
}

pub fn validate_args(selector: &str, matches: &ArgMatches) -> Result<()> {
    if selector != SELECTOR {
        return Err(format!("unsupported permissions approval selector `{selector}`").into());
    }
    let _ = parse_reply_command(matches)?;
    Ok(())
}

#[derive(Debug, Clone)]
struct PendingPermissionsRequest {
    request_id: AppRequestId,
    thread_id: String,
    turn_id: String,
    item_id: String,
    permissions: Value,
    digest: String,
}

fn require_non_empty_string<'a>(
    obj: &'a Map<String, Value>,
    field: &str,
) -> std::result::Result<&'a str, PermissionsError> {
    obj.get(field)
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| {
            PermissionsError::InvalidRequest(format!("missing non-empty string `{field}`"))
        })
}

fn validate_string_array_opt(
    obj: &Map<String, Value>,
    field: &str,
) -> std::result::Result<bool, PermissionsError> {
    match obj.get(field) {
        None | Some(Value::Null) => Ok(false),
        Some(Value::Array(items)) => {
            for item in items {
                let s = item.as_str().ok_or_else(|| {
                    PermissionsError::InvalidRequest(format!(
                        "`fileSystem.{field}` entries must be strings"
                    ))
                })?;
                if s.is_empty() {
                    return Err(PermissionsError::InvalidRequest(format!(
                        "`fileSystem.{field}` must not contain empty paths"
                    )));
                }
            }
            Ok(!items.is_empty())
        }
        Some(_) => Err(PermissionsError::InvalidRequest(format!(
            "`fileSystem.{field}` must be an array of strings or null"
        ))),
    }
}

fn validate_and_build_granted_profile(
    request_id: &AppRequestId,
    requested: &Value,
) -> std::result::Result<Value, PermissionsError> {
    let obj = requested.as_object().ok_or_else(|| {
        PermissionsError::InvalidRequest("`permissions` must be an object".into())
    })?;
    for key in obj.keys() {
        if key != "network" && key != "fileSystem" {
            return Err(PermissionsError::InvalidRequest(format!(
                "unsupported permission profile category `{key}`"
            )));
        }
    }

    let mut granted = Map::new();

    if let Some(net) = obj.get("network")
        && !net.is_null()
    {
        let net_obj = net.as_object().ok_or_else(|| {
            PermissionsError::InvalidRequest("`permissions.network` must be an object".into())
        })?;
        for key in net_obj.keys() {
            if key != "enabled" {
                return Err(PermissionsError::InvalidRequest(format!(
                    "unsupported `permissions.network` field `{key}`"
                )));
            }
        }
        match net_obj.get("enabled") {
            None | Some(Value::Null) | Some(Value::Bool(false)) => {}
            Some(Value::Bool(true)) => {
                granted.insert("network".into(), json!({ "enabled": true }));
            }
            Some(_) => {
                return Err(PermissionsError::InvalidRequest(
                    "`permissions.network.enabled` must be a boolean or null".into(),
                ));
            }
        }
    }

    if let Some(fs) = obj.get("fileSystem")
        && !fs.is_null()
    {
        let fs_obj = fs.as_object().ok_or_else(|| {
            PermissionsError::InvalidRequest("`permissions.fileSystem` must be an object".into())
        })?;
        for key in fs_obj.keys() {
            if !matches!(
                key.as_str(),
                "read" | "write" | "globScanMaxDepth" | "entries"
            ) {
                return Err(PermissionsError::InvalidRequest(format!(
                    "unsupported `permissions.fileSystem` field `{key}`"
                )));
            }
        }
        let has_read = validate_string_array_opt(fs_obj, "read")?;
        let has_write = validate_string_array_opt(fs_obj, "write")?;
        if let Some(depth) = fs_obj.get("globScanMaxDepth")
            && !depth.is_null()
            && depth.as_u64().is_none()
        {
            return Err(PermissionsError::InvalidRequest(
                "`permissions.fileSystem.globScanMaxDepth` must be an unsigned integer".into(),
            ));
        }
        let has_entries = match fs_obj.get("entries") {
            None | Some(Value::Null) => false,
            Some(Value::Array(entries)) => {
                for entry in entries {
                    let entry_obj = entry.as_object().ok_or_else(|| {
                        PermissionsError::InvalidRequest(
                            "`permissions.fileSystem.entries` items must be objects".into(),
                        )
                    })?;
                    if !entry_obj.contains_key("path") || !entry_obj.contains_key("access") {
                        return Err(PermissionsError::InvalidRequest(
                            "`permissions.fileSystem.entries` items require `path` and `access`"
                                .into(),
                        ));
                    }
                }
                !entries.is_empty()
            }
            Some(_) => {
                return Err(PermissionsError::InvalidRequest(
                    "`permissions.fileSystem.entries` must be an array or null".into(),
                ));
            }
        };
        if has_read || has_write || has_entries {
            granted.insert("fileSystem".into(), fs.clone());
        }
    }

    if granted.is_empty() {
        return Err(PermissionsError::EmptyGrant {
            request_id: request_id.clone(),
        });
    }
    Ok(Value::Object(granted))
}

fn parse_permissions_request(
    id: AppRequestId,
    method: &str,
    params: Option<&Value>,
) -> std::result::Result<Option<PendingPermissionsRequest>, PermissionsError> {
    if method != METHOD {
        return Ok(None);
    }
    let params_val = params.ok_or_else(|| {
        PermissionsError::InvalidRequest("missing params on permissions approval request".into())
    })?;
    let obj = params_val.as_object().ok_or_else(|| {
        PermissionsError::InvalidRequest("permissions approval params must be an object".into())
    })?;
    let thread_id = require_non_empty_string(obj, "threadId")?.to_owned();
    let turn_id = require_non_empty_string(obj, "turnId")?.to_owned();
    let item_id = require_non_empty_string(obj, "itemId")?.to_owned();
    if obj.get("startedAtMs").and_then(Value::as_i64).is_none() {
        return Err(PermissionsError::InvalidRequest(
            "missing integer `startedAtMs`".into(),
        ));
    }
    let _ = require_non_empty_string(obj, "cwd")?;
    let permissions = obj
        .get("permissions")
        .filter(|v| v.is_object())
        .cloned()
        .ok_or_else(|| PermissionsError::InvalidRequest("missing object `permissions`".into()))?;
    let payload = json!({ "method": method, "params": params });
    let digest = sha256_hex(payload.to_string().as_bytes());
    Ok(Some(PendingPermissionsRequest {
        request_id: id,
        thread_id,
        turn_id,
        item_id,
        permissions,
        digest,
    }))
}

fn ensure_loaded_waiting_on_approval(
    expected_thread_id: &str,
    raw: &Value,
) -> std::result::Result<(), PermissionsError> {
    let obj = raw.as_object().ok_or_else(|| {
        PermissionsError::InvalidResponse("thread/read result must be an object".into())
    })?;
    let thread = obj
        .get("thread")
        .and_then(Value::as_object)
        .ok_or_else(|| {
            PermissionsError::InvalidResponse("thread/read result missing `thread` object".into())
        })?;
    let actual_id = thread
        .get("id")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| {
            PermissionsError::InvalidResponse("thread/read `thread` missing string `id`".into())
        })?;
    if actual_id != expected_thread_id {
        return Err(PermissionsError::ThreadIdMismatch {
            expected: expected_thread_id.to_owned(),
            actual: actual_id.to_owned(),
        });
    }
    let status_obj = thread
        .get("status")
        .and_then(Value::as_object)
        .ok_or_else(|| {
            PermissionsError::InvalidResponse("thread/read `thread` missing `status` object".into())
        })?;
    let kind = status_obj
        .get("type")
        .and_then(Value::as_str)
        .ok_or_else(|| {
            PermissionsError::InvalidResponse(
                "thread/read `thread.status` missing string `type`".into(),
            )
        })?;
    match kind {
        "active" => {
            let flags = status_obj
                .get("activeFlags")
                .and_then(Value::as_array)
                .ok_or_else(|| {
                    PermissionsError::InvalidResponse(
                        "thread/read active `thread.status` missing `activeFlags` array".into(),
                    )
                })?;
            let waiting = flags
                .iter()
                .filter_map(Value::as_str)
                .any(|flag| flag == "waitingOnApproval");
            if !waiting {
                return Err(PermissionsError::ThreadNotWaiting {
                    thread_id: expected_thread_id.to_owned(),
                    detail: "active thread does not have `waitingOnApproval` flag".into(),
                });
            }
            Ok(())
        }
        other => Err(PermissionsError::ThreadNotWaiting {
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
) -> std::result::Result<Vec<PendingPermissionsRequest>, PermissionsError> {
    let raw_read = client.request_raw(
        "thread/read",
        Some(json!({
            "threadId": thread_id,
            "includeTurns": false,
        })),
    )?;
    ensure_loaded_waiting_on_approval(thread_id, &raw_read)?;

    pending::replay(
        client,
        thread_id,
        |id, method, params| match parse_permissions_request(id, method, params)? {
            Some(req) if req.thread_id == thread_id => Ok(Some(req)),
            _ => Ok(None),
        },
    )
}

#[derive(Debug, Clone, PartialEq)]
pub struct ReplyOutcome {
    pub thread_id: String,
    pub turn_id: String,
    pub item_id: String,
    pub request_id: AppRequestId,
    pub decision: &'static str,
    pub scope: &'static str,
    pub granted_permissions: Value,
    pub payload_sha256: String,
    pub resolved: bool,
}

pub fn reply_exact(
    client: &mut DaemonClient,
    cmd: &ReplyCommand,
) -> std::result::Result<ReplyOutcome, PermissionsError> {
    let pending = attach_and_collect_pending(client, &cmd.thread_id)?;
    let result = (|| -> std::result::Result<ReplyOutcome, PermissionsError> {
        let target = pending
            .iter()
            .find(|p| p.request_id == cmd.request_id && p.thread_id == cmd.thread_id)
            .ok_or_else(|| PermissionsError::RequestNotFound {
                thread_id: cmd.thread_id.clone(),
                request_id: cmd.request_id.clone(),
            })?;

        if target.turn_id != cmd.turn_id {
            return Err(PermissionsError::IdentityMismatch {
                request_id: cmd.request_id.clone(),
                field: "turnId",
                expected: cmd.turn_id.clone(),
                actual: target.turn_id.clone(),
            });
        }
        if target.item_id != cmd.item_id {
            return Err(PermissionsError::IdentityMismatch {
                request_id: cmd.request_id.clone(),
                field: "itemId",
                expected: cmd.item_id.clone(),
                actual: target.item_id.clone(),
            });
        }
        if let Some(expected_sha) = &cmd.payload_sha256
            && &target.digest != expected_sha
        {
            return Err(PermissionsError::PayloadMismatch {
                request_id: cmd.request_id.clone(),
                expected: expected_sha.clone(),
                actual: target.digest.clone(),
            });
        }

        let granted_permissions = match cmd.decision {
            TurnPermissionDecision::Grant => {
                validate_and_build_granted_profile(&cmd.request_id, &target.permissions)?
            }
            TurnPermissionDecision::Decline => json!({}),
        };

        let wire_result = json!({
            "permissions": granted_permissions,
            "scope": "turn",
        });

        let resolved = pending::respond(client, &cmd.thread_id, &cmd.request_id, wire_result)?;
        Ok(ReplyOutcome {
            thread_id: target.thread_id.clone(),
            turn_id: target.turn_id.clone(),
            item_id: target.item_id.clone(),
            request_id: target.request_id.clone(),
            decision: cmd.decision.as_str(),
            scope: "turn",
            granted_permissions,
            payload_sha256: target.digest.clone(),
            resolved,
        })
    })();

    best_effort_unsubscribe(client, &cmd.thread_id);
    result
}

pub fn execute(client: &mut DaemonClient, selector: &str, matches: &ArgMatches) -> Result<Output> {
    if selector != SELECTOR {
        return Err(format!("unsupported permissions approval selector `{selector}`").into());
    }
    let cmd = parse_reply_command(matches)?;
    let outcome = reply_exact(client, &cmd)?;
    Ok(Output::Json(json!({
        "thread_id": outcome.thread_id,
        "turn_id": outcome.turn_id,
        "item_id": outcome.item_id,
        "request_id": request_id_to_json(&outcome.request_id),
        "decision": outcome.decision,
        "scope": outcome.scope,
        "granted_permissions": outcome.granted_permissions,
        "payload_sha256": outcome.payload_sha256,
        "resolved": outcome.resolved,
        "daemon": daemon_metadata(client),
    })))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse_args(args: &[&str]) -> Result<ArgMatches> {
        Ok(PERMISSIONS
            .contract
            .unwrap()
            .parser()
            .try_get_matches_from(
                std::iter::once("app-server approval permissions").chain(args.iter().copied()),
            )?)
    }

    #[test]
    fn operation_contract_binds_daemon_socket_for_permissions() {
        assert_eq!(PERMISSIONS.name, "protocol.approval.permissions");
        assert!(PERMISSIONS.implemented());
        assert_eq!(
            PERMISSIONS.contract.unwrap().path,
            "app-server approval permissions"
        );
        assert!(PERMISSIONS.implemented());
        assert_eq!(PERMISSIONS.implementation.unwrap().id, "daemon");
        assert!(matches!(
            PERMISSIONS.implementation.unwrap().target,
            Target::Socket(SELECTOR)
        ));
    }

    #[test]
    fn validation_requires_attach_exact_identity_and_turn_scoped_decision() {
        let no_attach = parse_args(&[
            "--socket",
            "/tmp/d.sock",
            "--thread",
            "t1",
            "--request-id",
            "7",
            "--turn",
            "turn_1",
            "--item",
            "call_1",
            "--decision",
            "grant",
        ])
        .unwrap();
        assert!(validate_args(SELECTOR, &no_attach).is_err());

        for bad_decision in [
            "session",
            "acceptForSession",
            "accept",
            "allow",
            "persist",
            "",
        ] {
            let m = parse_args(&[
                "--socket",
                "/tmp/d.sock",
                "--thread",
                "t1",
                "--attach",
                "--request-id",
                "7",
                "--turn",
                "turn_1",
                "--item",
                "call_1",
                "--decision",
                bad_decision,
            ])
            .unwrap();
            assert!(validate_args(SELECTOR, &m).is_err(), "{bad_decision}");
        }

        let bad_sha = parse_args(&[
            "--socket",
            "/tmp/d.sock",
            "--thread",
            "t1",
            "--attach",
            "--request-id",
            "7",
            "--turn",
            "turn_1",
            "--item",
            "call_1",
            "--decision",
            "grant",
            "--payload-sha256",
            "not-a-sha",
        ])
        .unwrap();
        assert!(validate_args(SELECTOR, &bad_sha).is_err());

        for good in ["grant", "decline"] {
            let m = parse_args(&[
                "--socket",
                "/tmp/d.sock",
                "--thread",
                "t1",
                "--attach",
                "--request-id",
                r#""7""#,
                "--turn",
                "turn_1",
                "--item",
                "call_1",
                "--decision",
                good,
                "--payload-sha256",
                &"a".repeat(64),
            ])
            .unwrap();
            let parsed = parse_reply_command(&m).unwrap();
            assert_eq!(parsed.request_id, AppRequestId::String("7".into()));
            assert_eq!(parsed.decision.as_str(), good);
        }
    }

    #[test]
    fn granted_profile_builds_exact_subset_and_rejects_unknown_or_empty() {
        let id = AppRequestId::Integer(1);
        let req = json!({
            "network": null,
            "fileSystem": { "read": null, "write": ["/tmp/proj"] }
        });
        let granted = validate_and_build_granted_profile(&id, &req).unwrap();
        assert_eq!(
            granted,
            json!({
                "fileSystem": { "read": null, "write": ["/tmp/proj"] }
            })
        );

        let empty = json!({ "network": null, "fileSystem": null });
        assert!(matches!(
            validate_and_build_granted_profile(&id, &empty),
            Err(PermissionsError::EmptyGrant { .. })
        ));

        let unknown = json!({ "macos": { "calendar": true } });
        assert!(matches!(
            validate_and_build_granted_profile(&id, &unknown),
            Err(PermissionsError::InvalidRequest(_))
        ));
    }
}
