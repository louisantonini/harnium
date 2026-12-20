//! Read-only active turn status inspection via an explicitly targeted local Codex daemon socket (`0.179.0`).
//!
//! Uses only read-only App Server RPCs over [`DaemonClient`]:
//! - `thread/read` (`includeTurns: false`) to verify exact thread identity, loaded/ephemeral state,
//!   live `ThreadStatus` (`notLoaded`, `idle`, `active`, `systemError`), and `activeFlags`
//!   (`waitingOnApproval`, `waitingOnUserInput`).
//! - `thread/turns/list` (`limit: 1, sortDirection: "desc", itemsView: "notLoaded"`) for loaded,
//!   non-ephemeral threads to inspect the latest turn and identify any active `inProgress` turn.
//!
//! Never calls `thread/resume`, never auto-starts a daemon, and performs no mutations.

use crate::core::{Binding, Implementation, Output, Result, Target, contract::*};
use crate::harnesses::codex::interfaces::daemon::{DaemonClient, Error as DaemonError};
use clap::{Arg, ArgMatches};
use serde_json::{Value, json};
use std::fmt;

pub const SELECTOR: &str = "turn/status";

const STRING_SHAPE: Shape = Shape::String;
const ACTIVE_FLAGS_SHAPE: Shape = Shape::Array(&STRING_SHAPE);
const TURN_SUMMARY_SHAPE: Shape =
    Shape::Object(&[("id", Shape::String), ("status", Shape::String)]);
const NULLABLE_TURN_SUMMARY: Shape = Shape::Nullable(&TURN_SUMMARY_SHAPE);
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
    ("loaded", Shape::Boolean),
    ("ephemeral", Shape::Boolean),
    ("can_accept_direct_input", Shape::Nullable(&Shape::Boolean)),
    ("parent_thread_id", Shape::Nullable(&Shape::String)),
    ("attached_to_thread_id", Shape::Nullable(&Shape::String)),
    ("thread_status", Shape::String),
    ("active", Shape::Boolean),
    ("active_flags", ACTIVE_FLAGS_SHAPE),
    ("active_turn", NULLABLE_TURN_SUMMARY),
    ("latest_turn", NULLABLE_TURN_SUMMARY),
    ("daemon", DAEMON_SHAPE),
]);

fn arguments() -> Vec<Arg> {
    vec![
        option("socket", "PATH").required(true),
        option("thread", "THREAD_ID").required(true),
    ]
}

pub const TURN_STATUS: Binding = Binding::new(
    "protocol.turn.status",
    "Read live thread and turn status, direct input eligibility, subagent parent and attachment owner from a daemon socket without resuming the thread",
    "app-server client->server thread/read + thread/turns/list · app-server-protocol/src/protocol/common.rs#ClientRequest::ThreadRead · app-server-protocol/src/protocol/common.rs#ClientRequest::ThreadTurnsList · app-server-transport/src/transport/unix_socket.rs#start_control_socket_acceptor",
    &Implementation {
        id: "daemon",
        mechanism: crate::core::Mechanism::UnixSocket,
        custom: false,
        target: Target::Socket(SELECTOR),
    },
)
.derived()
.bind(Contract::read("app-server turn status", arguments, RESPONSE_SHAPE));

pub const BINDINGS: &[Binding] = &[TURN_STATUS];

pub fn handles(selector: &str) -> bool {
    selector == SELECTOR
}

/// Typed `ThreadStatus` returned by Codex App Server `0.179.0` `thread/read`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ThreadStatus {
    NotLoaded,
    Idle,
    SystemError,
    Active { active_flags: Vec<String> },
}

impl ThreadStatus {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::NotLoaded => "notLoaded",
            Self::Idle => "idle",
            Self::SystemError => "systemError",
            Self::Active { .. } => "active",
        }
    }

    pub fn is_loaded(&self) -> bool {
        !matches!(self, Self::NotLoaded)
    }

    pub fn is_active(&self) -> bool {
        matches!(self, Self::Active { .. })
    }

    pub fn active_flags(&self) -> &[String] {
        match self {
            Self::Active { active_flags } => active_flags,
            _ => &[],
        }
    }

    fn from_json(value: &Value) -> std::result::Result<Self, StatusError> {
        let obj = value.as_object().ok_or_else(|| {
            StatusError::InvalidResponse("thread/read `thread.status` must be an object".into())
        })?;
        let kind = obj.get("type").and_then(Value::as_str).ok_or_else(|| {
            StatusError::InvalidResponse("thread/read `thread.status` missing string `type`".into())
        })?;
        match kind {
            "notLoaded" => Ok(Self::NotLoaded),
            "idle" => Ok(Self::Idle),
            "systemError" => Ok(Self::SystemError),
            "active" => {
                let raw_flags = obj
                    .get("activeFlags")
                    .and_then(Value::as_array)
                    .ok_or_else(|| {
                        StatusError::InvalidResponse(
                            "thread/read active `thread.status` missing `activeFlags` array".into(),
                        )
                    })?;
                let mut active_flags = Vec::with_capacity(raw_flags.len());
                for entry in raw_flags {
                    let flag = entry.as_str().ok_or_else(|| {
                        StatusError::InvalidResponse(
                            "thread/read `activeFlags` entries must be strings".into(),
                        )
                    })?;
                    active_flags.push(flag.to_owned());
                }
                Ok(Self::Active { active_flags })
            }
            other => Err(StatusError::InvalidResponse(format!(
                "unrecognized thread/read `thread.status.type` `{other}`"
            ))),
        }
    }
}

/// Typed `TurnStatus` returned by Codex App Server `0.179.0` `thread/turns/list`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TurnStatus {
    Completed,
    Interrupted,
    Failed,
    InProgress,
}

impl TurnStatus {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Completed => "completed",
            Self::Interrupted => "interrupted",
            Self::Failed => "failed",
            Self::InProgress => "inProgress",
        }
    }

    fn from_str(raw: &str) -> std::result::Result<Self, StatusError> {
        match raw {
            "completed" => Ok(Self::Completed),
            "interrupted" => Ok(Self::Interrupted),
            "failed" => Ok(Self::Failed),
            "inProgress" => Ok(Self::InProgress),
            other => Err(StatusError::InvalidResponse(format!(
                "unrecognized turn status `{other}`"
            ))),
        }
    }
}

/// Minimal read-only turn identity and status summary.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TurnSummary {
    pub id: String,
    pub status: TurnStatus,
}

impl TurnSummary {
    fn to_json(&self) -> Value {
        json!({
            "id": self.id,
            "status": self.status.as_str(),
        })
    }
}

/// Read-only status snapshot for a single thread on a live daemon socket.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ThreadTurnStatus {
    pub thread_id: String,
    pub can_accept_direct_input: Option<bool>,
    pub parent_thread_id: Option<String>,
    pub attached_to_thread_id: Option<String>,
    pub ephemeral: bool,
    pub thread_status: ThreadStatus,
    pub latest_turn: Option<TurnSummary>,
}

/// Errors produced when inspecting live thread/turn status over [`DaemonClient`].
#[derive(Debug)]
pub enum StatusError {
    InvalidThreadId(String),
    ThreadIdMismatch { expected: String, actual: String },
    InvalidResponse(String),
    Daemon(DaemonError),
}

impl fmt::Display for StatusError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidThreadId(msg) => write!(f, "invalid --thread: {msg}"),
            Self::ThreadIdMismatch { expected, actual } => write!(
                f,
                "daemon returned mismatched thread ID: expected `{expected}`, got `{actual}`"
            ),
            Self::InvalidResponse(msg) => write!(f, "invalid daemon status response: {msg}"),
            Self::Daemon(err) => write!(f, "{err}"),
        }
    }
}

impl std::error::Error for StatusError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Daemon(err) => Some(err),
            _ => None,
        }
    }
}

impl From<DaemonError> for StatusError {
    fn from(err: DaemonError) -> Self {
        Self::Daemon(err)
    }
}

pub fn validate_thread_id(thread_id: &str) -> std::result::Result<&str, StatusError> {
    if thread_id.is_empty() {
        return Err(StatusError::InvalidThreadId(
            "thread ID must not be empty".into(),
        ));
    }
    if thread_id != thread_id.trim()
        || thread_id
            .chars()
            .any(|ch| ch.is_whitespace() || ch.is_control())
    {
        return Err(StatusError::InvalidThreadId(
            "thread ID must not contain whitespace or control characters".into(),
        ));
    }
    Ok(thread_id)
}

pub fn parse_thread_id(matches: &ArgMatches) -> Result<&str> {
    let raw = matches
        .get_one::<String>("thread")
        .ok_or("missing --thread THREAD_ID")?;
    Ok(validate_thread_id(raw)?)
}

pub fn validate_args(selector: &str, matches: &ArgMatches) -> Result<()> {
    if selector != SELECTOR {
        return Err(format!("unsupported daemon status selector `{selector}`").into());
    }
    let _ = parse_thread_id(matches)?;
    Ok(())
}

/// Inspect read-only thread and active turn status over an explicit live [`DaemonClient`].
///
/// Calls `thread/read` (`includeTurns: false`) first. For loaded, non-ephemeral threads, calls
/// `thread/turns/list` (`limit: 1, sortDirection: "desc", itemsView: "notLoaded"`) to inspect
/// the latest turn and identify any `inProgress` active turn. Never calls `thread/resume`.
pub fn inspect_turn_status(
    client: &mut DaemonClient,
    thread_id: &str,
) -> std::result::Result<ThreadTurnStatus, StatusError> {
    let thread_id = validate_thread_id(thread_id)?;

    let raw_read = client.request_raw(
        "thread/read",
        Some(json!({
            "threadId": thread_id,
            "includeTurns": false,
        })),
    )?;
    let mut snapshot = parse_thread_read(thread_id, &raw_read)?;
    if snapshot.thread_status.is_loaded() && !snapshot.ephemeral {
        snapshot.latest_turn = match client.request_raw(
            "thread/turns/list",
            Some(json!({
                "threadId": thread_id,
                "limit": 1,
                "sortDirection": "desc",
                "itemsView": "notLoaded",
            })),
        ) {
            Ok(raw_turns) => parse_latest_turn(&raw_turns)?,
            Err(DaemonError::Rpc(rpc_err))
                if !snapshot.thread_status.is_active()
                    && is_unmaterialized_turns_error(&rpc_err.message) =>
            {
                None
            }
            Err(err) => return Err(StatusError::Daemon(err)),
        };
    }
    Ok(snapshot)
}

fn is_unmaterialized_turns_error(message: &str) -> bool {
    let lower = message.to_ascii_lowercase();
    lower.contains("is not materialized yet") || lower.contains("no rollout found")
}

fn parse_thread_read(
    expected_thread_id: &str,
    raw: &Value,
) -> std::result::Result<ThreadTurnStatus, StatusError> {
    let obj = raw.as_object().ok_or_else(|| {
        StatusError::InvalidResponse("thread/read result must be an object".into())
    })?;
    let thread = obj
        .get("thread")
        .and_then(Value::as_object)
        .ok_or_else(|| {
            StatusError::InvalidResponse("thread/read result missing `thread` object".into())
        })?;
    let actual_id = thread.get("id").and_then(Value::as_str).ok_or_else(|| {
        StatusError::InvalidResponse("thread/read `thread` missing string `id`".into())
    })?;
    if actual_id != expected_thread_id {
        return Err(StatusError::ThreadIdMismatch {
            expected: expected_thread_id.to_owned(),
            actual: actual_id.to_owned(),
        });
    }
    let ephemeral = thread
        .get("ephemeral")
        .and_then(Value::as_bool)
        .ok_or_else(|| {
            StatusError::InvalidResponse("thread/read `thread` missing boolean `ephemeral`".into())
        })?;
    let status_val = thread.get("status").ok_or_else(|| {
        StatusError::InvalidResponse("thread/read `thread` missing `status`".into())
    })?;
    let thread_status = ThreadStatus::from_json(status_val)?;
    let can_accept_direct_input = match thread.get("canAcceptDirectInput") {
        None | Some(Value::Null) => None,
        Some(Value::Bool(value)) => Some(*value),
        _ => {
            return Err(StatusError::InvalidResponse(
                "thread/read expected boolean or null for canAcceptDirectInput".into(),
            ));
        }
    };
    let optional_id = |key: &str| match thread.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(id)) if validate_thread_id(id).is_ok() => Ok(Some(id.clone())),
        _ => Err(StatusError::InvalidResponse(format!(
            "thread/read expected thread ID or null for {key}"
        ))),
    };
    Ok(ThreadTurnStatus {
        thread_id: actual_id.to_owned(),
        ephemeral,
        thread_status,
        can_accept_direct_input,
        parent_thread_id: optional_id("parentThreadId")?,
        attached_to_thread_id: optional_id("attachedToThreadId")?,
        latest_turn: None,
    })
}

fn parse_latest_turn(raw: &Value) -> std::result::Result<Option<TurnSummary>, StatusError> {
    let obj = raw.as_object().ok_or_else(|| {
        StatusError::InvalidResponse("thread/turns/list result must be an object".into())
    })?;
    let data = obj.get("data").and_then(Value::as_array).ok_or_else(|| {
        StatusError::InvalidResponse("thread/turns/list result missing `data` array".into())
    })?;
    let Some(first) = data.first() else {
        return Ok(None);
    };
    let turn_obj = first.as_object().ok_or_else(|| {
        StatusError::InvalidResponse("thread/turns/list `data[0]` must be an object".into())
    })?;
    let id = turn_obj
        .get("id")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| {
            StatusError::InvalidResponse(
                "thread/turns/list `data[0]` missing non-empty string `id`".into(),
            )
        })?;
    let status_raw = turn_obj
        .get("status")
        .and_then(Value::as_str)
        .ok_or_else(|| {
            StatusError::InvalidResponse(
                "thread/turns/list `data[0]` missing string `status`".into(),
            )
        })?;
    let status = TurnStatus::from_str(status_raw)?;
    Ok(Some(TurnSummary {
        id: id.to_owned(),
        status,
    }))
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
    if selector != SELECTOR {
        return Err(format!("unsupported daemon status selector `{selector}`").into());
    }
    let thread_id = parse_thread_id(matches)?;
    let status = inspect_turn_status(client, thread_id)?;
    let active_turn = status
        .latest_turn
        .as_ref()
        .filter(|turn| status.thread_status.is_active() && turn.status == TurnStatus::InProgress);
    let payload = json!({
        "thread_id": status.thread_id,
        "loaded": status.thread_status.is_loaded(),
        "can_accept_direct_input": status.can_accept_direct_input,
        "parent_thread_id": status.parent_thread_id,
        "attached_to_thread_id": status.attached_to_thread_id,
        "ephemeral": status.ephemeral,
        "thread_status": status.thread_status.as_str(),
        "active": status.thread_status.is_active(),
        "active_flags": status.thread_status.active_flags(),
        "active_turn": active_turn.map(TurnSummary::to_json),
        "latest_turn": status.latest_turn.as_ref().map(TurnSummary::to_json),
        "daemon": daemon_metadata(client),
    });
    Ok(Output::Json(payload))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(args: &[&str]) -> Result<ArgMatches> {
        Ok(TURN_STATUS
            .contract
            .unwrap()
            .parser()
            .try_get_matches_from(
                std::iter::once("app-server turn status").chain(args.iter().copied()),
            )?)
    }

    #[test]
    fn contract_requires_explicit_socket_and_valid_thread_id() {
        assert!(parse(&[]).is_err());
        assert!(parse(&["--socket", "/tmp/d.sock"]).is_err());
        assert!(parse(&["--thread", "thr-1"]).is_err());

        let ok = parse(&["--socket", "/tmp/d.sock", "--thread", "thr-1"]).unwrap();
        assert_eq!(parse_thread_id(&ok).unwrap(), "thr-1");
        assert!(validate_args(SELECTOR, &ok).is_ok());

        for bad in ["", " ", "thr 1", " thr-1", "thr-1\n", "thr-1\0"] {
            let m = parse(&["--socket", "/tmp/d.sock", "--thread", bad]).unwrap();
            assert!(validate_args(SELECTOR, &m).is_err(), "{bad:?}");
        }
    }

    #[test]
    fn rejects_invalid_thread_metadata() {
        for (field, invalid) in [
            ("canAcceptDirectInput", json!("false")),
            ("parentThreadId", json!("bad id")),
            ("attachedToThreadId", json!(false)),
        ] {
            let raw = json!({"thread": {
                "id": "thr-1", "ephemeral": false, "status": {"type":"idle"},
                (field): invalid,
            }});
            assert!(matches!(
                parse_thread_read("thr-1", &raw),
                Err(StatusError::InvalidResponse(_))
            ));
        }
    }

    #[test]
    fn parse_thread_read_handles_all_status_variants_and_rejects_mismatch() {
        let active = json!({
            "thread": {
                "id": "thr-1",
                "ephemeral": false,
                "status": {
                    "type": "active",
                    "activeFlags": ["waitingOnApproval"]
                }
            }
        });
        let snapshot = parse_thread_read("thr-1", &active).unwrap();
        assert!(!snapshot.ephemeral);
        assert_eq!(snapshot.can_accept_direct_input, None);
        let status = snapshot.thread_status;
        assert_eq!(
            status,
            ThreadStatus::Active {
                active_flags: vec!["waitingOnApproval".into()]
            }
        );
        assert!(status.is_loaded());
        assert!(status.is_active());

        let not_loaded = json!({
            "thread": {
                "id": "thr-1",
                "ephemeral": false,
                "status": { "type": "notLoaded" }
            }
        });
        let status = parse_thread_read("thr-1", &not_loaded)
            .unwrap()
            .thread_status;
        assert_eq!(status, ThreadStatus::NotLoaded);
        assert!(!status.is_loaded());
        assert!(!status.is_active());

        let mismatch = parse_thread_read("thr-2", &active);
        assert!(matches!(
            mismatch,
            Err(StatusError::ThreadIdMismatch { .. })
        ));

        let bad_status = json!({
            "thread": {
                "id": "thr-1",
                "ephemeral": false,
                "status": { "type": "unknownState" }
            }
        });
        assert!(matches!(
            parse_thread_read("thr-1", &bad_status),
            Err(StatusError::InvalidResponse(_))
        ));
    }

    #[test]
    fn parse_latest_turn_handles_empty_in_progress_completed_and_malformed() {
        assert_eq!(parse_latest_turn(&json!({ "data": [] })).unwrap(), None);

        let active = parse_latest_turn(&json!({
            "data": [{ "id": "turn-1", "status": "inProgress", "items": [], "itemsView": "notLoaded" }]
        }))
        .unwrap()
        .unwrap();
        assert_eq!(active.id, "turn-1");
        assert_eq!(active.status, TurnStatus::InProgress);

        let completed = parse_latest_turn(&json!({
            "data": [{ "id": "turn-1", "status": "completed", "items": [], "itemsView": "notLoaded" }]
        }))
        .unwrap()
        .unwrap();
        assert_eq!(completed.status, TurnStatus::Completed);

        assert!(
            parse_latest_turn(&json!({
                "data": [{ "id": "", "status": "inProgress" }]
            }))
            .is_err()
        );
        assert!(
            parse_latest_turn(&json!({
                "data": [{ "id": "turn-1", "status": "bogus" }]
            }))
            .is_err()
        );
    }

    #[test]
    fn response_shape_accepts_active_and_idle_and_rejects_malformed() {
        let daemon = json!({
            "socket": "/tmp/daemon.sock",
            "version": "0.179.0",
            "user_agent": "harnctl/0.179.0",
            "codex_home": "/tmp/codex_home",
            "platform_family": "unix",
            "platform_os": "macos",
        });

        let active = json!({
            "thread_id": "thr-1",
            "can_accept_direct_input": null,
            "parent_thread_id": null,
            "attached_to_thread_id": null,
            "loaded": true,
            "ephemeral": false,
            "thread_status": "active",
            "active": true,
            "active_flags": ["waitingOnApproval"],
            "active_turn": { "id": "turn-1", "status": "inProgress" },
            "latest_turn": { "id": "turn-1", "status": "inProgress" },
            "daemon": daemon,
        });
        assert!(RESPONSE_SHAPE.accepts(&active));

        let idle = json!({
            "thread_id": "thr-1",
            "can_accept_direct_input": null,
            "parent_thread_id": null,
            "attached_to_thread_id": null,
            "loaded": false,
            "ephemeral": false,
            "thread_status": "notLoaded",
            "active": false,
            "active_flags": [],
            "active_turn": null,
            "latest_turn": null,
            "daemon": daemon,
        });
        assert!(RESPONSE_SHAPE.accepts(&idle));

        let malformed = json!({
            "thread_id": "thr-1",
            "can_accept_direct_input": null,
            "parent_thread_id": null,
            "attached_to_thread_id": null,
            "loaded": "yes",
            "ephemeral": false,
            "thread_status": "idle",
            "active": false,
            "active_flags": [],
            "active_turn": null,
            "latest_turn": null,
            "daemon": daemon,
        });
        assert!(!RESPONSE_SHAPE.accepts(&malformed));
    }
}
