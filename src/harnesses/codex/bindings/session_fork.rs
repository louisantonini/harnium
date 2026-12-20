//! `thread/fork` binding for an explicitly targeted persisted source thread (including subagents)
//! via a local Codex App Server daemon socket (`0.179.0`).
//!
//! Pre-flight guard:
//! - Calls read-only `thread/read` (`includeTurns: false`) over [`DaemonClient`] to confirm exact
//!   source `thread.id`, verify optional `--project` membership without leaking mismatched paths,
//!   and reject ephemeral source threads (which have no rollout to fork from).
//! - Allows `active`, `idle`, and `notLoaded` source threads so running or unloaded subagents can
//!   be forked into independent root threads without first resuming their parent.
//!
//! Execution:
//! - Calls `thread/fork` with explicit `threadId`, `ephemeral`, optional `excludeTurns` (always
//!   enabled when `ephemeral` is true as required by Codex `0.179.0`), and optional `model`.
//! - Strictly validates the returned `ThreadForkResponse` (`thread.id != source`,
//!   `thread.forkedFromId == source`, `ephemeral`, `cwd`, `turns`, `status.type`, `model`,
//!   `modelProvider`) and preserves the complete native `ThreadForkResponse` (including full
//!   `thread` metadata, turns, items, and unknown safe fields) alongside receipt fields.
//! - Sensitive-data protection removes raw hidden reasoning (`reasoning.content` when non-empty,
//!   `encryptedContent`/`encrypted_content`), credential fields/URL userinfo, internal prompt
//!   dumps, and internal snapshots, disclosing every omission explicitly in `exclusions` with
//!   safe positional metadata.
//! - Reports `Effect::Edit` (`meta.outcome = "confirmed"`).

use super::events::{DAEMON_SHAPE, daemon_info_json};
use crate::core::{Binding, Implementation, Output, Result, Target, contract::*};
use crate::harnesses::codex::interfaces::daemon::{DaemonClient, Error as DaemonError};
use clap::{Arg, ArgMatches};
use serde_json::{Map, Value, json};
use std::fmt;
use std::path::{Path, PathBuf};

pub const SELECTOR: &str = "thread/fork";

const STRING_SHAPE: Shape = Shape::String;
const INTEGER_SHAPE: Shape = Shape::Integer;
const NULLABLE_STRING: Shape = Shape::Nullable(&STRING_SHAPE);
const NULLABLE_INTEGER: Shape = Shape::Nullable(&INTEGER_SHAPE);
const NULLABLE_BOOL: Shape = Shape::Nullable(&Shape::Boolean);

const RESERVED_RECEIPT_KEYS: [&str; 13] = [
    "thread_id",
    "forked_from_id",
    "parent_thread_id",
    "can_accept_direct_input",
    "ephemeral",
    "exclude_turns",
    "turn_count",
    "project",
    "path",
    "model_provider",
    "thread_status",
    "exclusions",
    "daemon",
];

const EXCLUSION_SHAPE: Shape = Shape::Object(&[
    ("location", Shape::String),
    ("field", Shape::String),
    ("reason", Shape::String),
    ("turn_index", NULLABLE_INTEGER),
    ("turn_id", NULLABLE_STRING),
    ("item_index", NULLABLE_INTEGER),
    ("item_id", NULLABLE_STRING),
    ("item_type", NULLABLE_STRING),
    ("omitted_count", Shape::Integer),
]);

const THREAD_STATUS_SHAPE: Shape = Shape::Object(&[("type", Shape::String)]);

const TURN_ITEM_SHAPE: Shape =
    Shape::Object(&[("id", Shape::String), ("type", Shape::String)]);

const TURN_SHAPE: Shape = Shape::Object(&[
    ("id", Shape::String),
    ("status", Shape::String),
    ("items", Shape::Array(&TURN_ITEM_SHAPE)),
]);

const THREAD_SHAPE: Shape = Shape::Object(&[
    ("id", Shape::String),
    ("forkedFromId", Shape::String),
    ("parentThreadId", NULLABLE_STRING),
    ("canAcceptDirectInput", NULLABLE_BOOL),
    ("ephemeral", Shape::Boolean),
    ("cwd", Shape::String),
    ("path", NULLABLE_STRING),
    ("status", THREAD_STATUS_SHAPE),
    ("turns", Shape::Array(&TURN_SHAPE)),
]);

pub const RESPONSE_SHAPE: Shape = Shape::Object(&[
    ("thread", THREAD_SHAPE),
    ("cwd", Shape::String),
    ("model", Shape::String),
    ("modelProvider", Shape::String),
    ("thread_id", Shape::String),
    ("forked_from_id", Shape::String),
    ("parent_thread_id", NULLABLE_STRING),
    ("can_accept_direct_input", NULLABLE_BOOL),
    ("ephemeral", Shape::Boolean),
    ("exclude_turns", Shape::Boolean),
    ("turn_count", Shape::Integer),
    ("project", Shape::String),
    ("path", NULLABLE_STRING),
    ("model_provider", Shape::String),
    ("thread_status", Shape::String),
    ("exclusions", Shape::Array(&EXCLUSION_SHAPE)),
    ("daemon", DAEMON_SHAPE),
]);

pub fn arguments() -> Vec<Arg> {
    vec![
        option("socket", "PATH").required(true),
        option("thread", "THREAD_ID").required(true),
        option("project", "DIR"),
        option("model", "MODEL"),
        flag("ephemeral"),
        flag("exclude-turns"),
    ]
}

pub const SESSION_FORK: Binding = Binding::new(
    "session.thread.fork",
    "Fork an explicitly targeted persisted thread (including subagents) into a new independent root thread via a local daemon socket",
    "app-server client->server thread/fork + thread/read · app-server-protocol/src/protocol/common.rs#ClientRequest::ThreadFork · app-server-protocol/src/protocol/common.rs#ClientRequest::ThreadRead · app-server-transport/src/transport/unix_socket.rs#start_control_socket_acceptor",
    &Implementation {
        id: "daemon",
        mechanism: crate::core::Mechanism::UnixSocket,
        custom: false,
        target: Target::Socket(SELECTOR),
    },
)
.bind(Contract {
    path: "app-server session fork",
    args: arguments,
    effect: Effect::Edit,
    response: Response::Json(RESPONSE_SHAPE),
});

pub const BINDINGS: &[Binding] = &[SESSION_FORK];

pub fn handles(selector: &str) -> bool {
    selector == SELECTOR
}

/// Typed `thread/fork` request for an explicit source thread (`ThreadForkParams` in `0.179.0`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SessionForkRequest {
    pub thread_id: String,
    pub project: Option<PathBuf>,
    pub model: Option<String>,
    pub ephemeral: bool,
    pub exclude_turns: bool,
}

impl SessionForkRequest {
    pub fn effective_exclude_turns(&self) -> bool {
        // Codex 0.179.0 paginated thread/fork requires excludeTurns: true when ephemeral: true.
        self.exclude_turns || self.ephemeral
    }

    pub fn validate(&self) -> std::result::Result<(), SessionForkError> {
        if !valid_thread_id(&self.thread_id) {
            return Err(SessionForkError::InvalidInput(
                "expected exact lowercase UUID for --thread".into(),
            ));
        }
        if let Some(model) = &self.model {
            validate_model(model)?;
        }
        Ok(())
    }

    pub fn params(&self) -> Value {
        let mut map = Map::new();
        map.insert("threadId".into(), Value::String(self.thread_id.clone()));
        map.insert("ephemeral".into(), Value::Bool(self.ephemeral));
        if self.effective_exclude_turns() {
            map.insert("excludeTurns".into(), Value::Bool(true));
        }
        if let Some(model) = &self.model {
            map.insert("model".into(), Value::String(model.clone()));
        }
        Value::Object(map)
    }
}

/// Explicit sensitive-data exclusion record with safe positional metadata.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SensitiveExclusion {
    pub location: String,
    pub field: String,
    pub reason: String,
    pub turn_index: Option<usize>,
    pub turn_id: Option<String>,
    pub item_index: Option<usize>,
    pub item_id: Option<String>,
    pub item_type: Option<String>,
    pub omitted_count: usize,
}

impl SensitiveExclusion {
    fn to_json(&self) -> Value {
        json!({
            "location": self.location,
            "field": self.field,
            "reason": self.reason,
            "turn_index": self.turn_index,
            "turn_id": self.turn_id,
            "item_index": self.item_index,
            "item_id": self.item_id,
            "item_type": self.item_type,
            "omitted_count": self.omitted_count,
        })
    }
}

/// Confirmed outcome of forking an explicit source thread via `thread/fork`.
#[derive(Debug, Clone, PartialEq)]
pub struct SessionForkOutcome {
    pub thread_id: String,
    pub forked_from_id: String,
    pub parent_thread_id: Option<String>,
    pub can_accept_direct_input: Option<bool>,
    pub ephemeral: bool,
    pub exclude_turns: bool,
    pub turns: Vec<Value>,
    pub project: String,
    pub path: Option<String>,
    pub model: String,
    pub model_provider: String,
    pub thread_status: String,
    pub native_response: Map<String, Value>,
    pub exclusions: Vec<SensitiveExclusion>,
}

impl SessionForkOutcome {
    pub fn to_output_json(&self, daemon: Value) -> Value {
        let mut out = self.native_response.clone();
        out.insert("thread_id".into(), Value::String(self.thread_id.clone()));
        out.insert(
            "forked_from_id".into(),
            Value::String(self.forked_from_id.clone()),
        );
        out.insert(
            "parent_thread_id".into(),
            match &self.parent_thread_id {
                Some(id) => Value::String(id.clone()),
                None => Value::Null,
            },
        );
        out.insert(
            "can_accept_direct_input".into(),
            match self.can_accept_direct_input {
                Some(v) => Value::Bool(v),
                None => Value::Null,
            },
        );
        out.insert("ephemeral".into(), Value::Bool(self.ephemeral));
        out.insert("exclude_turns".into(), Value::Bool(self.exclude_turns));
        out.insert("turn_count".into(), json!(self.turns.len()));
        out.insert("project".into(), Value::String(self.project.clone()));
        out.insert(
            "path".into(),
            match &self.path {
                Some(p) => Value::String(p.clone()),
                None => Value::Null,
            },
        );
        out.insert("model".into(), Value::String(self.model.clone()));
        out.insert(
            "model_provider".into(),
            Value::String(self.model_provider.clone()),
        );
        out.insert(
            "thread_status".into(),
            Value::String(self.thread_status.clone()),
        );
        out.insert(
            "exclusions".into(),
            Value::Array(self.exclusions.iter().map(SensitiveExclusion::to_json).collect()),
        );
        out.insert("daemon".into(), daemon);
        Value::Object(out)
    }
}

#[derive(Debug)]
pub enum SessionForkError {
    InvalidInput(String),
    ThreadIdMismatch { expected: String, actual: String },
    ProjectMismatch { thread_id: String },
    EphemeralSource { thread_id: String },
    InvalidResponse(String),
    Daemon(DaemonError),
}

impl fmt::Display for SessionForkError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidInput(msg) => f.write_str(msg),
            Self::ThreadIdMismatch { expected, actual } => write!(
                f,
                "daemon returned mismatched thread ID: expected `{expected}`, got `{actual}`"
            ),
            Self::ProjectMismatch { thread_id } => write!(
                f,
                "source thread `{thread_id}` does not belong to the requested project"
            ),
            Self::EphemeralSource { thread_id } => write!(
                f,
                "cannot fork ephemeral thread `{thread_id}`: source thread has no persisted rollout"
            ),
            Self::InvalidResponse(msg) => write!(f, "invalid daemon thread/fork response: {msg}"),
            Self::Daemon(err) => write!(f, "{err}"),
        }
    }
}

impl std::error::Error for SessionForkError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Daemon(err) => Some(err),
            _ => None,
        }
    }
}

impl From<DaemonError> for SessionForkError {
    fn from(err: DaemonError) -> Self {
        Self::Daemon(err)
    }
}

fn valid_thread_id(id: &str) -> bool {
    let bytes = id.as_bytes();
    bytes.len() == 36
        && bytes.iter().enumerate().all(|(idx, &b)| {
            if matches!(idx, 8 | 13 | 18 | 23) {
                b == b'-'
            } else {
                b.is_ascii_digit() || matches!(b, b'a'..=b'f')
            }
        })
}

fn validate_model(value: &str) -> std::result::Result<(), SessionForkError> {
    if value.is_empty()
        || value.starts_with('-')
        || value.chars().any(|c| c.is_control() || c.is_whitespace())
    {
        return Err(SessionForkError::InvalidInput("invalid --model".into()));
    }
    Ok(())
}

fn parse_project_dir(raw: &str) -> Result<PathBuf> {
    if raw.trim().is_empty() || raw.chars().any(char::is_control) {
        return Err("expected valid --project directory".into());
    }
    let canonical = Path::new(raw)
        .canonicalize()
        .map_err(|_| format!("--project directory `{raw}` does not exist or cannot be resolved"))?;
    if !canonical.is_dir() {
        return Err("expected --project to be a directory".into());
    }
    if canonical.to_str().is_none() {
        return Err("expected UTF-8 --project path".into());
    }
    Ok(canonical)
}

fn same_project(expected_canonical: &Path, recorded_cwd: &str) -> bool {
    if recorded_cwd.is_empty() {
        return false;
    }
    let recorded = Path::new(recorded_cwd);
    if !recorded.is_absolute() {
        return false;
    }
    let resolved = recorded
        .canonicalize()
        .unwrap_or_else(|_| recorded.to_path_buf());
    resolved == expected_canonical
}

pub fn parse_request(matches: &ArgMatches) -> Result<SessionForkRequest> {
    let socket = matches
        .get_one::<String>("socket")
        .ok_or("missing --socket PATH")?;
    if socket.trim().is_empty() || socket.chars().any(char::is_control) {
        return Err(
            "invalid `--socket`: must be a non-empty path without control characters".into(),
        );
    }
    let thread_id = matches
        .get_one::<String>("thread")
        .ok_or("missing --thread THREAD_ID")?;
    let project = matches
        .get_one::<String>("project")
        .map(|raw| parse_project_dir(raw))
        .transpose()?;
    let model = matches.get_one::<String>("model").cloned();
    let request = SessionForkRequest {
        thread_id: thread_id.clone(),
        project,
        model,
        ephemeral: matches.get_flag("ephemeral"),
        exclude_turns: matches.get_flag("exclude-turns"),
    };
    request.validate()?;
    Ok(request)
}

pub fn validate_args(selector: &str, matches: &ArgMatches) -> Result<()> {
    if selector != SELECTOR {
        return Err(format!("unsupported daemon session fork selector `{selector}`").into());
    }
    let _ = parse_request(matches)?;
    Ok(())
}

fn validate_thread_status(
    thread: &Map<String, Value>,
    ctx: &str,
) -> std::result::Result<String, SessionForkError> {
    let status_obj = thread
        .get("status")
        .and_then(Value::as_object)
        .ok_or_else(|| SessionForkError::InvalidResponse(format!("{ctx} missing `status` object")))?;
    let status_type = non_empty_str(status_obj, "type", &format!("{ctx}.status"))?.to_owned();
    if status_type == "active" {
        let flags = status_obj
            .get("activeFlags")
            .and_then(Value::as_array)
            .ok_or_else(|| {
                SessionForkError::InvalidResponse(format!(
                    "{ctx}.status `active` missing `activeFlags` array"
                ))
            })?;
        if flags.iter().any(|entry| !entry.is_string()) {
            return Err(SessionForkError::InvalidResponse(format!(
                "{ctx}.status `activeFlags` entries must be strings"
            )));
        }
    }
    Ok(status_type)
}

fn validate_turns(turns: &[Value]) -> std::result::Result<(), SessionForkError> {
    for (t_idx, turn) in turns.iter().enumerate() {
        let turn_obj = turn.as_object().ok_or_else(|| {
            SessionForkError::InvalidResponse(format!("thread.turns[{t_idx}] must be an object"))
        })?;
        let turn_ctx = format!("thread.turns[{t_idx}]");
        let _ = non_empty_str(turn_obj, "id", &turn_ctx)?;
        let _ = non_empty_str(turn_obj, "status", &turn_ctx)?;
        let items = turn_obj
            .get("items")
            .and_then(Value::as_array)
            .ok_or_else(|| {
                SessionForkError::InvalidResponse(format!("{turn_ctx} missing `items` array"))
            })?;
        for (i_idx, item) in items.iter().enumerate() {
            let item_obj = item.as_object().ok_or_else(|| {
                SessionForkError::InvalidResponse(format!("{turn_ctx}.items[{i_idx}] must be an object"))
            })?;
            let item_ctx = format!("{turn_ctx}.items[{i_idx}]");
            let _ = non_empty_str(item_obj, "id", &item_ctx)?;
            let _ = non_empty_str(item_obj, "type", &item_ctx)?;
        }
    }
    Ok(())
}

fn verify_source_thread(
    request: &SessionForkRequest,
    raw_read: &Value,
) -> std::result::Result<(), SessionForkError> {
    let obj = raw_read.as_object().ok_or_else(|| {
        SessionForkError::InvalidResponse("thread/read result must be an object".into())
    })?;
    let thread = obj
        .get("thread")
        .and_then(Value::as_object)
        .ok_or_else(|| {
            SessionForkError::InvalidResponse("thread/read result missing `thread` object".into())
        })?;
    let actual_id = non_empty_str(thread, "id", "thread/read `thread`")?;
    if actual_id != request.thread_id {
        return Err(SessionForkError::ThreadIdMismatch {
            expected: request.thread_id.clone(),
            actual: actual_id.to_owned(),
        });
    }
    let cwd = non_empty_str(thread, "cwd", "thread/read `thread`")?;
    if let Some(expected_project) = &request.project
        && !same_project(expected_project, cwd)
    {
        return Err(SessionForkError::ProjectMismatch {
            thread_id: request.thread_id.clone(),
        });
    }
    let ephemeral = thread
        .get("ephemeral")
        .and_then(Value::as_bool)
        .ok_or_else(|| {
            SessionForkError::InvalidResponse(
                "thread/read `thread` missing boolean `ephemeral`".into(),
            )
        })?;
    if ephemeral {
        return Err(SessionForkError::EphemeralSource {
            thread_id: request.thread_id.clone(),
        });
    }
    let _ = validate_thread_status(thread, "thread/read `thread`")?;
    Ok(())
}

fn non_empty_str<'a>(
    obj: &'a Map<String, Value>,
    key: &str,
    ctx: &str,
) -> std::result::Result<&'a str, SessionForkError> {
    obj.get(key)
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| SessionForkError::InvalidResponse(format!("{ctx} missing `{key}`")))
}

fn nullable_string(
    obj: &Map<String, Value>,
    key: &str,
    ctx: &str,
) -> std::result::Result<Option<String>, SessionForkError> {
    match obj.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(s)) if !s.is_empty() => Ok(Some(s.clone())),
        Some(_) => Err(SessionForkError::InvalidResponse(format!(
            "{ctx} `{key}` must be a non-empty string or null"
        ))),
    }
}

#[derive(Clone, Copy, Default)]
struct ItemContext<'a> {
    turn_index: Option<usize>,
    turn_id: Option<&'a str>,
    item_index: Option<usize>,
    item_id: Option<&'a str>,
    item_type: Option<&'a str>,
    at_item_root: bool,
}

fn sensitive_key_reason(key: &str) -> Option<&'static str> {
    match key {
        "encryptedContent"
        | "encrypted_content"
        | "hiddenReasoning"
        | "hidden_reasoning"
        | "rawReasoning"
        | "raw_reasoning" => Some("hidden_reasoning"),
        "accessToken"
        | "access_token"
        | "refreshToken"
        | "refresh_token"
        | "idToken"
        | "id_token"
        | "apiKey"
        | "api_key"
        | "authToken"
        | "auth_token"
        | "bearerToken"
        | "bearer_token"
        | "oauthToken"
        | "oauth_token"
        | "sessionToken"
        | "session_token"
        | "credentials"
        | "clientSecret"
        | "client_secret"
        | "privateKey"
        | "private_key"
        | "secretKey"
        | "secret_key"
        | "password"
        | "authorization"
        | "authHeader"
        | "auth_header"
        | "authHeaders"
        | "auth_headers" => Some("credentials"),
        "baseInstructions"
        | "base_instructions"
        | "developerInstructions"
        | "developer_instructions"
        | "systemPrompt"
        | "system_prompt"
        | "developerPrompt"
        | "developer_prompt" => Some("internal_prompt"),
        "envSnapshot"
        | "env_snapshot"
        | "environmentVariables"
        | "environment_variables"
        | "configSnapshot"
        | "config_snapshot"
        | "rawRequest"
        | "raw_request"
        | "debugDump"
        | "debug_dump" => Some("internal_snapshot"),
        _ => None,
    }
}

fn is_non_empty_sensitive_value(value: &Value) -> bool {
    match value {
        Value::Null => false,
        Value::String(s) => !s.is_empty(),
        Value::Array(a) => !a.is_empty(),
        Value::Object(m) => !m.is_empty(),
        Value::Bool(_) | Value::Number(_) => true,
    }
}

fn omitted_entry_count(value: &Value) -> usize {
    match value {
        Value::Array(a) => a.len(),
        Value::Object(m) => m.len(),
        _ => 1,
    }
}

fn push_exclusion(
    exclusions: &mut Vec<SensitiveExclusion>,
    path: &str,
    field: &str,
    reason: &str,
    ctx: ItemContext<'_>,
    omitted_count: usize,
) {
    let location = if path.is_empty() {
        field.to_owned()
    } else {
        format!("{path}.{field}")
    };
    exclusions.push(SensitiveExclusion {
        location,
        field: field.to_owned(),
        reason: reason.to_owned(),
        turn_index: ctx.turn_index,
        turn_id: ctx.turn_id.map(ToOwned::to_owned),
        item_index: ctx.item_index,
        item_id: ctx.item_id.map(ToOwned::to_owned),
        item_type: ctx.item_type.map(ToOwned::to_owned),
        omitted_count,
    });
}

fn redact_url_userinfo(raw: &str) -> Option<String> {
    let scheme_idx = raw.find("://")?;
    let after_scheme = scheme_idx + 3;
    let rest = &raw[after_scheme..];
    let authority_end = rest.find(['/', '?', '#']).unwrap_or(rest.len());
    let authority = &rest[..authority_end];
    let at_idx = authority.rfind('@')?;
    if at_idx == 0 {
        return None;
    }
    Some(format!(
        "{}<redacted>@{}",
        &raw[..after_scheme],
        &rest[at_idx + 1..]
    ))
}

fn sanitize_object(
    obj: &mut Map<String, Value>,
    path: &str,
    ctx: ItemContext<'_>,
    exclusions: &mut Vec<SensitiveExclusion>,
) {
    if ctx.at_item_root
        && ctx.item_type == Some("reasoning")
        && let Some(val) = obj.get("content").filter(|v| is_non_empty_sensitive_value(v))
    {
        let count = omitted_entry_count(val);
        obj.remove("content");
        push_exclusion(exclusions, path, "content", "hidden_reasoning", ctx, count);
    }

    let sensitive_keys: Vec<(String, &'static str, usize)> = obj
        .iter()
        .filter_map(|(k, v)| {
            let reason = sensitive_key_reason(k)?;
            is_non_empty_sensitive_value(v).then(|| (k.clone(), reason, omitted_entry_count(v)))
        })
        .collect();
    for (key, reason, count) in sensitive_keys {
        obj.remove(&key);
        push_exclusion(exclusions, path, &key, reason, ctx, count);
    }

    if path == "thread.gitInfo"
        && let Some(Value::String(url)) = obj.get_mut("originUrl")
        && let Some(redacted) = redact_url_userinfo(url)
    {
        *url = redacted;
        push_exclusion(exclusions, path, "originUrl", "credentials", ctx, 1);
    }

    let child_ctx = ItemContext {
        at_item_root: false,
        ..ctx
    };
    let keys: Vec<String> = obj.keys().cloned().collect();
    for key in keys {
        let child_path = if path.is_empty() {
            key.clone()
        } else {
            format!("{path}.{key}")
        };
        if path == "thread" && key == "turns" {
            if let Some(Value::Array(turns)) = obj.get_mut(&key) {
                for (t_idx, turn_val) in turns.iter_mut().enumerate() {
                    let turn_id = turn_val
                        .as_object()
                        .and_then(|m| m.get("id"))
                        .and_then(Value::as_str)
                        .map(ToOwned::to_owned);
                    let turn_path = format!("{child_path}[{t_idx}]");
                    if let Some(turn_obj) = turn_val.as_object_mut() {
                        sanitize_object(
                            turn_obj,
                            &turn_path,
                            ItemContext {
                                turn_index: Some(t_idx),
                                turn_id: turn_id.as_deref(),
                                ..ItemContext::default()
                            },
                            exclusions,
                        );
                    }
                }
            }
            continue;
        }
        if ctx.turn_index.is_some() && ctx.item_index.is_none() && key == "items" {
            if let Some(Value::Array(items)) = obj.get_mut(&key) {
                for (i_idx, item_val) in items.iter_mut().enumerate() {
                    let (item_id, item_type) = match item_val.as_object() {
                        Some(m) => (
                            m.get("id").and_then(Value::as_str).map(ToOwned::to_owned),
                            m.get("type").and_then(Value::as_str).map(ToOwned::to_owned),
                        ),
                        None => (None, None),
                    };
                    let item_path = format!("{child_path}[{i_idx}]");
                    if let Some(item_obj) = item_val.as_object_mut() {
                        sanitize_object(
                            item_obj,
                            &item_path,
                            ItemContext {
                                turn_index: ctx.turn_index,
                                turn_id: ctx.turn_id,
                                item_index: Some(i_idx),
                                item_id: item_id.as_deref(),
                                item_type: item_type.as_deref(),
                                at_item_root: true,
                            },
                            exclusions,
                        );
                    }
                }
            }
            continue;
        }
        if let Some(val) = obj.get_mut(&key) {
            sanitize_value(val, &child_path, child_ctx, exclusions);
        }
    }
}

fn sanitize_value(
    value: &mut Value,
    path: &str,
    ctx: ItemContext<'_>,
    exclusions: &mut Vec<SensitiveExclusion>,
) {
    match value {
        Value::Object(map) => sanitize_object(map, path, ctx, exclusions),
        Value::Array(items) => {
            for (idx, item) in items.iter_mut().enumerate() {
                let elem_path = format!("{path}[{idx}]");
                sanitize_value(item, &elem_path, ctx, exclusions);
            }
        }
        _ => {}
    }
}

fn parse_fork_response(
    request: &SessionForkRequest,
    raw: &Value,
) -> std::result::Result<SessionForkOutcome, SessionForkError> {
    let obj = raw
        .as_object()
        .ok_or_else(|| SessionForkError::InvalidResponse("result must be a JSON object".into()))?;
    for reserved in RESERVED_RECEIPT_KEYS {
        if obj.contains_key(reserved) {
            return Err(SessionForkError::InvalidResponse(format!(
                "thread/fork response contains reserved key `{reserved}`"
            )));
        }
    }
    let thread = obj
        .get("thread")
        .and_then(Value::as_object)
        .ok_or_else(|| SessionForkError::InvalidResponse("missing `thread` object".into()))?;

    let thread_id = non_empty_str(thread, "id", "thread")?.to_owned();
    if thread_id == request.thread_id {
        return Err(SessionForkError::InvalidResponse(
            "thread/fork returned source thread ID instead of a new thread ID".into(),
        ));
    }
    let forked_from_id = non_empty_str(thread, "forkedFromId", "thread")?.to_owned();
    if forked_from_id != request.thread_id {
        return Err(SessionForkError::InvalidResponse(format!(
            "thread/fork returned mismatched `forkedFromId` `{forked_from_id}` (expected `{}`)",
            request.thread_id
        )));
    }
    let parent_thread_id = nullable_string(thread, "parentThreadId", "thread")?;
    let can_accept_direct_input = match thread.get("canAcceptDirectInput") {
        None | Some(Value::Null) => None,
        Some(Value::Bool(b)) => Some(*b),
        Some(_) => {
            return Err(SessionForkError::InvalidResponse(
                "thread `canAcceptDirectInput` must be boolean or null".into(),
            ));
        }
    };
    let ephemeral = thread
        .get("ephemeral")
        .and_then(Value::as_bool)
        .ok_or_else(|| SessionForkError::InvalidResponse("thread missing boolean `ephemeral`".into()))?;
    if ephemeral != request.ephemeral {
        return Err(SessionForkError::InvalidResponse(format!(
            "thread/fork returned `ephemeral={ephemeral}` (expected `{}`)",
            request.ephemeral
        )));
    }
    let raw_turns = thread
        .get("turns")
        .and_then(Value::as_array)
        .ok_or_else(|| SessionForkError::InvalidResponse("thread missing `turns` array".into()))?;
    let exclude_turns = request.effective_exclude_turns();
    if exclude_turns && !raw_turns.is_empty() {
        return Err(SessionForkError::InvalidResponse(
            "thread/fork returned turns despite `excludeTurns: true`".into(),
        ));
    }
    validate_turns(raw_turns)?;

    let project = non_empty_str(thread, "cwd", "thread")?.to_owned();
    let top_cwd = non_empty_str(obj, "cwd", "response")?;
    if let Some(expected_project) = &request.project
        && (!same_project(expected_project, &project) || !same_project(expected_project, top_cwd))
    {
        return Err(SessionForkError::ProjectMismatch {
            thread_id: request.thread_id.clone(),
        });
    }
    let path = nullable_string(thread, "path", "thread")?;
    let thread_status = validate_thread_status(thread, "thread")?;

    let model = non_empty_str(obj, "model", "response")?.to_owned();
    let model_provider = non_empty_str(obj, "modelProvider", "response")?.to_owned();

    let mut native_response = obj.clone();
    let mut exclusions = Vec::new();
    sanitize_object(
        &mut native_response,
        "",
        ItemContext::default(),
        &mut exclusions,
    );

    let turns = native_response
        .get("thread")
        .and_then(Value::as_object)
        .and_then(|t| t.get("turns"))
        .and_then(Value::as_array)
        .cloned()
        .ok_or_else(|| SessionForkError::InvalidResponse("sanitized thread missing `turns`".into()))?;

    Ok(SessionForkOutcome {
        thread_id,
        forked_from_id,
        parent_thread_id,
        can_accept_direct_input,
        ephemeral,
        exclude_turns,
        turns,
        project,
        path,
        model,
        model_provider,
        thread_status,
        native_response,
        exclusions,
    })
}

/// Guard and execute `thread/fork` over an explicit [`DaemonClient`].
pub fn fork_session_daemon(
    client: &mut DaemonClient,
    request: &SessionForkRequest,
) -> std::result::Result<SessionForkOutcome, SessionForkError> {
    request.validate()?;
    let raw_read = client.request_raw(
        "thread/read",
        Some(json!({
            "threadId": request.thread_id,
            "includeTurns": false,
        })),
    )?;
    verify_source_thread(request, &raw_read)?;
    let raw_fork = client.request_raw(SELECTOR, Some(request.params()))?;
    parse_fork_response(request, &raw_fork)
}

pub fn execute(client: &mut DaemonClient, selector: &str, matches: &ArgMatches) -> Result<Output> {
    if selector != SELECTOR {
        return Err(format!("unsupported daemon session fork selector `{selector}`").into());
    }
    let request = parse_request(matches)?;
    let outcome = fork_session_daemon(client, &request)?;
    Ok(Output::Json(outcome.to_output_json(daemon_info_json(client))))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::harnesses::codex::interfaces::daemon::Config as DaemonConfig;
    use std::fs;
    use std::os::unix::net::UnixListener;
    use std::sync::atomic::{AtomicU64, Ordering};
    use std::thread;
    use std::time::{Duration, SystemTime, UNIX_EPOCH};
    use tungstenite::Message;

    const SRC_ID: &str = "019a0000-0000-7000-8000-000000000001";
    const FORK_ID: &str = "019a0000-0000-7000-8000-000000000002";

    struct TempDir(PathBuf);

    impl TempDir {
        fn new(prefix: &str) -> Self {
            static COUNTER: AtomicU64 = AtomicU64::new(0);
            let n = COUNTER.fetch_add(1, Ordering::Relaxed);
            let nanos = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos();
            use std::os::unix::fs::DirBuilderExt;
            let dir = PathBuf::from("/tmp").join(format!(
                "harnctl-{prefix}-{}-{n}-{nanos}",
                std::process::id()
            ));
            fs::DirBuilder::new().mode(0o700).create(&dir).unwrap();
            Self(dir.canonicalize().unwrap())
        }

        fn path(&self) -> &Path {
            &self.0
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    fn parse(args: &[&str]) -> Result<ArgMatches> {
        Ok(SESSION_FORK
            .contract
            .unwrap()
            .parser()
            .try_get_matches_from(
                std::iter::once("app-server session fork").chain(args.iter().copied()),
            )?)
    }

    fn sample_fork_response(
        source_id: &str,
        fork_id: &str,
        proj: &str,
        ephemeral: bool,
        turns: Value,
    ) -> Value {
        json!({
            "thread": {
                "id": fork_id,
                "forkedFromId": source_id,
                "parentThreadId": null,
                "attachedToThreadId": null,
                "sessionId": fork_id,
                "canAcceptDirectInput": true,
                "ephemeral": ephemeral,
                "cwd": proj,
                "path": if ephemeral { Value::Null } else { json!(format!("/tmp/rollout-{fork_id}.jsonl")) },
                "status": { "type": "idle" },
                "preview": "hello",
                "createdAt": 1797804520,
                "updatedAt": 1797804521,
                "recencyAt": 1797804521,
                "cliVersion": "0.179.0",
                "originator": "codex_exec",
                "source": "vscode",
                "threadSource": null,
                "model": "gpt-5.4",
                "modelProvider": "local_mock",
                "reasoningEffort": "medium",
                "agentNickname": null,
                "agentRole": null,
                "gitInfo": {
                    "branch": "main",
                    "originUrl": "https://github.com/example/repo.git",
                    "sha": "deadbeef"
                },
                "historyMode": "paginated",
                "name": null,
                "projectId": null,
                "turns": turns,
            },
            "cwd": proj,
            "model": "gpt-5.4",
            "modelProvider": "local_mock",
            "approvalPolicy": "never",
            "approvalsReviewer": "user",
            "sandbox": { "type": "readOnly", "networkAccess": false },
            "reasoningEffort": "medium",
            "serviceTier": null,
            "disabledPluginIds": [],
            "instructionSources": ["/tmp/AGENTS.md"],
            "runtimeWorkspaceRoots": [proj],
            "multiAgentMode": "explicitRequestOnly",
            "activePermissionProfile": { "id": ":read-only", "extends": null },
        })
    }

    fn sample_turn(turn_id: &str, prompt: &str, reply: &str) -> Value {
        json!({
            "id": turn_id,
            "clientTurnId": null,
            "rootTurnId": turn_id,
            "status": "completed",
            "error": null,
            "itemsView": "full",
            "startedAt": 1797804520,
            "completedAt": 1797804521,
            "durationMs": 12,
            "items": [
                {
                    "id": format!("{turn_id}-u"),
                    "type": "userMessage",
                    "content": [{"type": "text", "text": prompt, "text_elements": []}],
                },
                {
                    "id": format!("{turn_id}-a"),
                    "type": "agentMessage",
                    "text": reply,
                    "phase": null,
                },
            ],
        })
    }

    fn spawn_mock_daemon<F>(sock_path: &Path, handler: F) -> thread::JoinHandle<Vec<(String, Value)>>
    where
        F: FnMut(&str, &Value) -> Value + Send + 'static,
    {
        let listener = UnixListener::bind(sock_path).unwrap();
        let mut handler = handler;
        thread::spawn(move || {
            let (stream, _) = listener.accept().unwrap();
            let mut ws = tungstenite::accept(stream).unwrap();
            let mut seen = Vec::new();
            while let Ok(msg) = ws.read() {
                let Message::Text(text) = msg else {
                    if msg.is_close() {
                        break;
                    }
                    continue;
                };
                let req: Value = serde_json::from_str(&text).unwrap();
                let method = req["method"].as_str().unwrap().to_owned();
                if method == "initialized" {
                    continue;
                }
                let id = req["id"].clone();
                let params = req.get("params").cloned().unwrap_or(Value::Null);
                let reply = if method == "initialize" {
                    json!({
                        "id": id,
                        "result": {
                            "userAgent": "codex_app_server_daemon/0.179.0",
                            "codexHome": "/tmp/mock-codex-home",
                            "platformFamily": "unix",
                            "platformOs": "macos",
                        }
                    })
                } else {
                    seen.push((method.clone(), params.clone()));
                    json!({
                        "id": id,
                        "result": handler(&method, &params),
                    })
                };
                ws.send(Message::Text(reply.to_string().into())).unwrap();
            }
            seen
        })
    }

    #[test]
    fn contract_validates_explicit_inputs_and_ephemeral_exclude_turns() {
        assert!(parse(&[]).is_err());
        assert!(parse(&["--socket", "/tmp/d.sock"]).is_err());
        assert!(parse(&["--thread", SRC_ID]).is_err());

        let ok = parse(&["--socket", "/tmp/d.sock", "--thread", SRC_ID]).unwrap();
        let req = parse_request(&ok).unwrap();
        assert_eq!(req.thread_id, SRC_ID);
        assert!(!req.ephemeral);
        assert!(!req.exclude_turns);
        assert!(!req.effective_exclude_turns());
        assert_eq!(
            req.params(),
            json!({ "threadId": SRC_ID, "ephemeral": false })
        );

        let ephem = parse(&[
            "--socket",
            "/tmp/d.sock",
            "--thread",
            SRC_ID,
            "--model",
            "gpt-5.4",
            "--ephemeral",
        ])
        .unwrap();
        let ereq = parse_request(&ephem).unwrap();
        assert!(ereq.ephemeral);
        assert!(ereq.effective_exclude_turns());
        assert_eq!(
            ereq.params(),
            json!({
                "threadId": SRC_ID,
                "ephemeral": true,
                "excludeTurns": true,
                "model": "gpt-5.4",
            })
        );

        for bad in [
            vec!["--socket", "", "--thread", SRC_ID],
            vec!["--socket", "/tmp/d.sock", "--thread", "not-a-uuid"],
            vec!["--socket", "/tmp/d.sock", "--thread", &SRC_ID.to_uppercase()],
            vec!["--socket", "/tmp/d.sock", "--thread", SRC_ID, "--model=-bad"],
            vec!["--socket", "/tmp/d.sock", "--thread", SRC_ID, "--model", "a b"],
            vec![
                "--socket",
                "/tmp/d.sock",
                "--thread",
                SRC_ID,
                "--project",
                "/nonexistent/harnctl-fork-proj",
            ],
        ] {
            let m = parse(&bad).unwrap();
            assert!(validate_args(SELECTOR, &m).is_err(), "{bad:?}");
        }
    }

    fn sample_daemon_info() -> Value {
        json!({
            "socket": "/tmp/daemon.sock",
            "version": "0.179.0",
            "user_agent": "harnctl/0.179.0",
            "codex_home": "/tmp/codex_home",
            "platform_family": "unix",
            "platform_os": "macos",
        })
    }

    #[test]
    fn response_shape_accepts_expected_and_rejects_malformed() {
        let raw = sample_fork_response(
            SRC_ID,
            FORK_ID,
            "/tmp/proj",
            false,
            json!([sample_turn("turn-1", "hi", "hello")]),
        );
        let req = SessionForkRequest {
            thread_id: SRC_ID.into(),
            project: None,
            model: None,
            ephemeral: false,
            exclude_turns: false,
        };
        let outcome = parse_fork_response(&req, &raw).unwrap();
        let ok = outcome.to_output_json(sample_daemon_info());
        assert!(RESPONSE_SHAPE.accepts(&ok));

        let mut bad = ok.clone();
        bad["can_accept_direct_input"] = json!("true");
        assert!(!RESPONSE_SHAPE.accepts(&bad));

        let mut bad_turn = ok.clone();
        bad_turn["thread"]["turns"] = json!([{"id": "turn-1"}]);
        assert!(!RESPONSE_SHAPE.accepts(&bad_turn));
    }

    #[test]
    fn preserves_complete_native_response_repeated_items_and_unknown_fields() {
        let mut raw = sample_fork_response(
            SRC_ID,
            FORK_ID,
            "/tmp/proj",
            false,
            json!([
                sample_turn("turn-1", "repeat prompt", "repeat reply"),
                sample_turn("turn-2", "repeat prompt", "repeat reply"),
            ]),
        );
        raw["futureTopField"] = json!({"nested": [1, 2, 1]});
        raw["thread"]["futureThreadField"] = json!("preserved-thread-meta");
        raw["thread"]["turns"][0]["items"].as_array_mut().unwrap().push(json!({
            "id": "rs-empty",
            "type": "reasoning",
            "summary": ["safe summary"],
            "content": [],
            "futureItemField": "kept",
        }));

        let req = SessionForkRequest {
            thread_id: SRC_ID.into(),
            project: None,
            model: None,
            ephemeral: false,
            exclude_turns: false,
        };
        let outcome = parse_fork_response(&req, &raw).unwrap();
        assert!(outcome.exclusions.is_empty());

        let out = outcome.to_output_json(sample_daemon_info());
        assert!(RESPONSE_SHAPE.accepts(&out));
        assert_eq!(out["exclusions"], json!([]));
        assert_eq!(out["turn_count"], 2);
        assert_eq!(out["thread"]["preview"], "hello");
        assert_eq!(out["thread"]["cliVersion"], "0.179.0");
        assert_eq!(out["thread"]["approvalPolicy"], Value::Null);
        assert_eq!(out["approvalPolicy"], "never");
        assert_eq!(out["approvalsReviewer"], "user");
        assert_eq!(out["sandbox"], json!({"type": "readOnly", "networkAccess": false}));
        assert_eq!(out["futureTopField"], json!({"nested": [1, 2, 1]}));
        assert_eq!(out["thread"]["futureThreadField"], "preserved-thread-meta");

        // Stripping documented harnctl receipt keys reconstructs the exact native ThreadForkResponse.
        let mut reconstructed = out.as_object().unwrap().clone();
        for key in RESERVED_RECEIPT_KEYS {
            reconstructed.remove(key);
        }
        assert_eq!(Value::Object(reconstructed), raw);
    }

    #[test]
    fn redacts_sensitive_fields_and_records_explicit_positional_exclusions() {
        let mut raw = sample_fork_response(
            SRC_ID,
            FORK_ID,
            "/tmp/proj",
            false,
            json!([
                {
                    "id": "turn-1",
                    "status": "completed",
                    "items": [
                        {
                            "id": "item-u1",
                            "type": "userMessage",
                            "content": [{"type": "text", "text": "visible user prompt"}],
                        },
                        {
                            "id": "item-r1",
                            "type": "reasoning",
                            "summary": ["visible reasoning summary"],
                            "content": ["HIDDEN_REASONING_ALPHA", "HIDDEN_REASONING_BETA"],
                            "encryptedContent": "ENCRYPTED_BLOB_SECRET",
                        },
                    ],
                },
            ]),
        );
        raw["thread"]["gitInfo"]["originUrl"] =
            json!("https://alice:TOP_SECRET_PAT@github.com/org/repo.git");
        raw["thread"]["extra"] = json!({
            "accessToken": "tok-secret-123",
            "developerInstructions": "SECRET_SYSTEM_PROMPT",
            "safeNote": "keep-me",
        });
        raw["envSnapshot"] = json!({"AWS_SECRET": "xyz"});

        let req = SessionForkRequest {
            thread_id: SRC_ID.into(),
            project: None,
            model: None,
            ephemeral: false,
            exclude_turns: false,
        };
        let outcome = parse_fork_response(&req, &raw).unwrap();
        let out = outcome.to_output_json(sample_daemon_info());
        assert!(RESPONSE_SHAPE.accepts(&out));

        let serialized = out.to_string();
        for secret in [
            "HIDDEN_REASONING_ALPHA",
            "HIDDEN_REASONING_BETA",
            "ENCRYPTED_BLOB_SECRET",
            "TOP_SECRET_PAT",
            "tok-secret-123",
            "SECRET_SYSTEM_PROMPT",
            "AWS_SECRET",
        ] {
            assert!(!serialized.contains(secret), "leaked {secret}: {serialized}");
        }

        // Safe fields and user message content remain intact.
        assert_eq!(
            out["thread"]["turns"][0]["items"][0]["content"][0]["text"],
            "visible user prompt"
        );
        assert_eq!(
            out["thread"]["turns"][0]["items"][1]["summary"],
            json!(["visible reasoning summary"])
        );
        assert!(out["thread"]["turns"][0]["items"][1].get("content").is_none());
        assert!(out["thread"]["turns"][0]["items"][1].get("encryptedContent").is_none());
        assert_eq!(
            out["thread"]["gitInfo"]["originUrl"],
            "https://<redacted>@github.com/org/repo.git"
        );
        assert_eq!(out["thread"]["extra"], json!({"safeNote": "keep-me"}));

        let exclusions = out["exclusions"].as_array().unwrap();
        assert_eq!(exclusions.len(), 6, "{exclusions:?}");
        assert!(exclusions.iter().any(|e| {
            e["location"] == "thread.turns[0].items[1].content"
                && e["field"] == "content"
                && e["reason"] == "hidden_reasoning"
                && e["turn_index"] == 0
                && e["turn_id"] == "turn-1"
                && e["item_index"] == 1
                && e["item_id"] == "item-r1"
                && e["item_type"] == "reasoning"
                && e["omitted_count"] == 2
        }));
        assert!(exclusions.iter().any(|e| {
            e["location"] == "thread.gitInfo.originUrl" && e["reason"] == "credentials"
        }));
        assert!(exclusions.iter().any(|e| {
            e["location"] == "thread.extra.developerInstructions"
                && e["reason"] == "internal_prompt"
        }));
        assert!(exclusions.iter().any(|e| {
            e["location"] == "envSnapshot" && e["reason"] == "internal_snapshot"
        }));
    }

    #[test]
    fn rejects_malformed_and_mismatched_fork_responses() {
        let req = SessionForkRequest {
            thread_id: SRC_ID.into(),
            project: None,
            model: None,
            ephemeral: false,
            exclude_turns: false,
        };
        let valid = sample_fork_response(
            SRC_ID,
            FORK_ID,
            "/tmp/proj",
            false,
            json!([sample_turn("turn-1", "hi", "hello")]),
        );

        let mut same_id = valid.clone();
        same_id["thread"]["id"] = json!(SRC_ID);
        assert!(matches!(
            parse_fork_response(&req, &same_id),
            Err(SessionForkError::InvalidResponse(_))
        ));

        let mut wrong_forked_from = valid.clone();
        wrong_forked_from["thread"]["forkedFromId"] = json!(FORK_ID);
        assert!(matches!(
            parse_fork_response(&req, &wrong_forked_from),
            Err(SessionForkError::InvalidResponse(_))
        ));

        let mut bad_turn = valid.clone();
        bad_turn["thread"]["turns"] = json!([{"id": "turn-1", "status": "completed"}]);
        assert!(matches!(
            parse_fork_response(&req, &bad_turn),
            Err(SessionForkError::InvalidResponse(_))
        ));

        let mut bad_item = valid.clone();
        bad_item["thread"]["turns"][0]["items"] = json!([{"id": "x"}]);
        assert!(matches!(
            parse_fork_response(&req, &bad_item),
            Err(SessionForkError::InvalidResponse(_))
        ));

        let mut reserved_collision = valid.clone();
        reserved_collision["daemon"] = json!({"spoofed": true});
        assert!(matches!(
            parse_fork_response(&req, &reserved_collision),
            Err(SessionForkError::InvalidResponse(_))
        ));

        let mut active_missing_flags = valid.clone();
        active_missing_flags["thread"]["status"] = json!({"type": "active"});
        assert!(matches!(
            parse_fork_response(&req, &active_missing_flags),
            Err(SessionForkError::InvalidResponse(_))
        ));

        let mut excl_req = req.clone();
        excl_req.exclude_turns = true;
        assert!(matches!(
            parse_fork_response(&excl_req, &valid),
            Err(SessionForkError::InvalidResponse(_))
        ));
    }

    #[test]
    fn mock_daemon_forks_active_or_unloaded_child_and_enforces_preflight_guards() {
        let dir = TempDir::new("forkmock");
        let proj_a = dir.path().join("proj-a");
        let proj_b = dir.path().join("proj-b");
        fs::create_dir(&proj_a).unwrap();
        fs::create_dir(&proj_b).unwrap();

        // 1. Active or notLoaded child forks cleanly into an independent root thread.
        for status_type in ["active", "notLoaded"] {
            let sock = dir.path().join(format!("d-{status_type}.sock"));
            let proj_str = proj_a.to_str().unwrap().to_owned();
            let proj_clone = proj_str.clone();
            let handle = spawn_mock_daemon(&sock, move |method, _| match method {
                "thread/read" => {
                    let status = if status_type == "active" {
                        json!({ "type": "active", "activeFlags": [] })
                    } else {
                        json!({ "type": status_type })
                    };
                    json!({
                        "thread": {
                            "id": SRC_ID,
                            "ephemeral": false,
                            "cwd": proj_clone,
                            "status": status,
                        }
                    })
                }
                "thread/fork" => sample_fork_response(
                    SRC_ID,
                    FORK_ID,
                    &proj_clone,
                    false,
                    json!([sample_turn("turn-1", "p1", "r1")]),
                ),
                other => panic!("unexpected rpc {other}"),
            });

            let mut cfg = DaemonConfig::default();
            cfg.expected_revision = Some("0.179.0".into());
            cfg.timeout = Duration::from_secs(2);
            let mut client = DaemonClient::connect(sock.to_str().unwrap(), cfg).unwrap();
            let req = SessionForkRequest {
                thread_id: SRC_ID.into(),
                project: Some(proj_a.clone()),
                model: None,
                ephemeral: false,
                exclude_turns: false,
            };
            let outcome = fork_session_daemon(&mut client, &req).unwrap();
            let out = outcome.to_output_json(daemon_info_json(&client));
            client.close();
            let calls = handle.join().unwrap();
            assert_eq!(calls.len(), 2);
            assert_eq!(calls[0].0, "thread/read");
            assert_eq!(calls[1].0, "thread/fork");
            assert_eq!(outcome.thread_id, FORK_ID);
            assert_eq!(outcome.forked_from_id, SRC_ID);
            assert_eq!(outcome.parent_thread_id, None);
            assert_eq!(outcome.can_accept_direct_input, Some(true));
            assert_eq!(outcome.turns.len(), 1);
            assert!(RESPONSE_SHAPE.accepts(&out));
        }

        // 2. Cross-project source is rejected before thread/fork without leaking proj_b path.
        let sock_cross = dir.path().join("d-cross.sock");
        let proj_b_str = proj_b.to_str().unwrap().to_owned();
        let handle = spawn_mock_daemon(&sock_cross, move |method, _| match method {
            "thread/read" => json!({
                "thread": {
                    "id": SRC_ID,
                    "ephemeral": false,
                    "cwd": proj_b_str,
                    "status": { "type": "idle" },
                }
            }),
            other => panic!("thread/fork must not run on mismatch: {other}"),
        });
        let mut cfg = DaemonConfig::default();
        cfg.expected_revision = Some("0.179.0".into());
        let mut client = DaemonClient::connect(sock_cross.to_str().unwrap(), cfg).unwrap();
        let err = fork_session_daemon(
            &mut client,
            &SessionForkRequest {
                thread_id: SRC_ID.into(),
                project: Some(proj_a.clone()),
                model: None,
                ephemeral: false,
                exclude_turns: false,
            },
        )
        .unwrap_err();
        client.close();
        let calls = handle.join().unwrap();
        assert_eq!(calls.len(), 1);
        assert!(matches!(err, SessionForkError::ProjectMismatch { .. }));
        assert!(!err.to_string().contains(proj_b.to_str().unwrap()));

        // 3. Ephemeral source is rejected before thread/fork.
        let sock_ephem = dir.path().join("d-ephem.sock");
        let proj_a_str = proj_a.to_str().unwrap().to_owned();
        let handle = spawn_mock_daemon(&sock_ephem, move |method, _| match method {
            "thread/read" => json!({
                "thread": {
                    "id": SRC_ID,
                    "ephemeral": true,
                    "cwd": proj_a_str,
                    "status": { "type": "idle" },
                }
            }),
            other => panic!("thread/fork must not run on ephemeral source: {other}"),
        });
        let mut cfg = DaemonConfig::default();
        cfg.expected_revision = Some("0.179.0".into());
        let mut client = DaemonClient::connect(sock_ephem.to_str().unwrap(), cfg).unwrap();
        let err = fork_session_daemon(
            &mut client,
            &SessionForkRequest {
                thread_id: SRC_ID.into(),
                project: None,
                model: None,
                ephemeral: false,
                exclude_turns: false,
            },
        )
        .unwrap_err();
        client.close();
        let calls = handle.join().unwrap();
        assert_eq!(calls.len(), 1);
        assert!(matches!(err, SessionForkError::EphemeralSource { .. }));

        // 4. Post-fork cwd mismatch fails closed without leaking mismatched path.
        let sock_post_cross = dir.path().join("d-post-cross.sock");
        let proj_a_str = proj_a.to_str().unwrap().to_owned();
        let proj_b_str = proj_b.to_str().unwrap().to_owned();
        let handle = spawn_mock_daemon(&sock_post_cross, move |method, _| match method {
            "thread/read" => json!({
                "thread": {
                    "id": SRC_ID,
                    "ephemeral": false,
                    "cwd": proj_a_str,
                    "status": { "type": "idle" },
                }
            }),
            "thread/fork" => sample_fork_response(
                SRC_ID,
                FORK_ID,
                &proj_b_str,
                false,
                json!([sample_turn("turn-1", "p1", "r1")]),
            ),
            other => panic!("unexpected rpc {other}"),
        });
        let mut cfg = DaemonConfig::default();
        cfg.expected_revision = Some("0.179.0".into());
        let mut client = DaemonClient::connect(sock_post_cross.to_str().unwrap(), cfg).unwrap();
        let err = fork_session_daemon(
            &mut client,
            &SessionForkRequest {
                thread_id: SRC_ID.into(),
                project: Some(proj_a.clone()),
                model: None,
                ephemeral: false,
                exclude_turns: false,
            },
        )
        .unwrap_err();
        client.close();
        let calls = handle.join().unwrap();
        assert_eq!(calls.len(), 2);
        assert!(matches!(err, SessionForkError::ProjectMismatch { .. }));
        assert!(!err.to_string().contains(proj_b.to_str().unwrap()));
    }
}
