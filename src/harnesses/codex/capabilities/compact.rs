//! Codex context compaction dispatch capability for an explicitly targeted idle loaded thread
//! via a local App Server daemon socket (`0.179.0`).
//!
//! Pre-flight guard:
//! - Calls read-only `thread/read` (`includeTurns: false`) over [`DaemonClient`] to confirm exact
//!   thread identity and verify that `thread.status.type == "idle"` (loaded and not currently active
//!   or in `systemError`). Never calls `thread/resume` and never auto-starts a daemon.
//! - Rejects `notLoaded`, `active`, and `systemError` threads before invoking `thread/compact/start`.
//!
//! Dispatch vs completion:
//! - Calls `thread/compact/start` with explicit `threadId` (`experimentalApi: false`).
//! - Strictly validates `ThreadCompactStartResponse` as an empty JSON object (`{}`).
//! - Reports `Effect::Submit` (`meta.outcome = "dispatched"`) together with `status = "dispatched"`
//!   and `completed = false`, explicitly distinguishing asynchronous compaction dispatch from
//!   subsequent compaction completion (`item/completed` `contextCompaction` / `thread/compacted`).

use crate::core::{Implementation, Operation, Output, Result, Target, contract::*};
use crate::harnesses::codex::interfaces::daemon::{DaemonClient, Error as DaemonError};
use clap::{Arg, ArgMatches};
use serde_json::{Value, json};
use std::fmt;

pub const SELECTOR: &str = "thread/compact/start";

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
    ("status", Shape::String),
    ("completed", Shape::Boolean),
    ("daemon", DAEMON_SHAPE),
]);

pub fn arguments() -> Vec<Arg> {
    vec![
        option("socket", "PATH").required(true),
        option("thread", "THREAD_ID").required(true),
    ]
}

pub const COMPACT_START: Operation = Operation::new(
    "session.thread.compact.start",
    "Dispatch context compaction on an explicitly targeted idle loaded thread via a local daemon socket (asynchronous; does not wait for compaction completion)",
    "app-server client->server thread/compact/start + thread/read · app-server-protocol/src/protocol/common.rs#ClientRequest::ThreadCompactStart · app-server-protocol/src/protocol/common.rs#ClientRequest::ThreadRead · app-server-transport/src/transport/unix_socket.rs#start_control_socket_acceptor",
    &Implementation {
        id: "daemon",
        interface: "App Server daemon socket",
        custom: false,
        target: Target::Socket(SELECTOR),
        tested: None,
    }.tested_on("0.179.0", "tests/codex_compact.py", "dispatch to an idle loaded thread on an isolated daemon, without completion confirmation"),
)
.bind(Contract {
    path: "app-server session compact",
    args: arguments,
    effect: Effect::Submit,
    response: Response::Json(RESPONSE_SHAPE),
});

pub const OPERATIONS: &[Operation] = &[COMPACT_START];

pub fn handles(selector: &str) -> bool {
    selector == SELECTOR
}

/// Typed `thread/compact/start` request for an idle loaded Codex thread (`ThreadCompactStartParams` in `0.179.0`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CompactStartRequest {
    pub thread_id: String,
}

impl CompactStartRequest {
    pub fn new(thread_id: impl Into<String>) -> Self {
        Self {
            thread_id: thread_id.into(),
        }
    }

    pub fn validate(&self) -> std::result::Result<(), CompactStartError> {
        validate_identifier("thread_id", &self.thread_id)
    }

    pub fn params(&self) -> Value {
        json!({
            "threadId": self.thread_id,
        })
    }
}

/// Outcome of a dispatched `thread/compact/start` on an idle loaded thread.
///
/// `thread/compact/start` returns `{}` once Codex enqueues `Op::Compact`; compaction runs
/// asynchronously afterward, so `completed` is always `false`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CompactStartOutcome {
    pub thread_id: String,
    pub status: &'static str,
    pub completed: bool,
}

/// Errors produced when guarding and executing `thread/compact/start` over [`DaemonClient`].
#[derive(Debug)]
pub enum CompactStartError {
    InvalidIdentifier {
        field: &'static str,
        detail: String,
    },
    ThreadIdMismatch {
        expected: String,
        actual: String,
    },
    ThreadNotLoaded {
        thread_id: String,
    },
    ThreadBusy {
        thread_id: String,
        active_flags: Vec<String>,
    },
    ThreadSystemError {
        thread_id: String,
    },
    InvalidResponse(String),
    Daemon(DaemonError),
}

impl fmt::Display for CompactStartError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidIdentifier { field, detail } => write!(f, "invalid `{field}`: {detail}"),
            Self::ThreadIdMismatch { expected, actual } => write!(
                f,
                "daemon returned mismatched thread ID: expected `{expected}`, got `{actual}`"
            ),
            Self::ThreadNotLoaded { thread_id } => write!(
                f,
                "thread `{thread_id}` is not loaded on the target daemon; refusing to implicitly resume for compaction"
            ),
            Self::ThreadBusy {
                thread_id,
                active_flags,
            } => {
                if active_flags.is_empty() {
                    write!(
                        f,
                        "thread `{thread_id}` already has an active turn; refusing to start compaction while busy"
                    )
                } else {
                    write!(
                        f,
                        "thread `{thread_id}` already has an active turn (flags: {}); refusing to start compaction while busy",
                        active_flags.join(", ")
                    )
                }
            }
            Self::ThreadSystemError { thread_id } => write!(
                f,
                "thread `{thread_id}` is in `systemError` state and cannot start compaction"
            ),
            Self::InvalidResponse(msg) => {
                write!(f, "invalid daemon thread/compact/start response: {msg}")
            }
            Self::Daemon(err) => write!(f, "{err}"),
        }
    }
}

impl std::error::Error for CompactStartError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Daemon(err) => Some(err),
            _ => None,
        }
    }
}

impl From<DaemonError> for CompactStartError {
    fn from(err: DaemonError) -> Self {
        Self::Daemon(err)
    }
}

fn validate_identifier(
    field: &'static str,
    value: &str,
) -> std::result::Result<(), CompactStartError> {
    if value.is_empty() {
        return Err(CompactStartError::InvalidIdentifier {
            field,
            detail: "must not be empty".into(),
        });
    }
    if value != value.trim()
        || value
            .chars()
            .any(|ch| ch.is_whitespace() || ch.is_control())
    {
        return Err(CompactStartError::InvalidIdentifier {
            field,
            detail: "must not contain whitespace or control characters".into(),
        });
    }
    Ok(())
}

pub fn parse_compact_request(matches: &ArgMatches) -> Result<CompactStartRequest> {
    let socket = matches
        .get_one::<String>("socket")
        .ok_or("missing --socket PATH")?;
    if socket.trim().is_empty() || socket.contains('\0') {
        return Err("invalid `--socket`: must be a non-empty path without NUL bytes".into());
    }
    let thread_id = matches
        .get_one::<String>("thread")
        .ok_or("missing --thread THREAD_ID")?;
    let request = CompactStartRequest::new(thread_id.clone());
    request.validate()?;
    Ok(request)
}

pub fn validate_args(selector: &str, matches: &ArgMatches) -> Result<()> {
    if selector != SELECTOR {
        return Err(format!("unsupported daemon compact selector `{selector}`").into());
    }
    let _ = parse_compact_request(matches)?;
    Ok(())
}

/// Guard and dispatch `thread/compact/start` on an idle loaded thread over an explicit [`DaemonClient`].
pub fn start_compact_daemon(
    client: &mut DaemonClient,
    request: &CompactStartRequest,
) -> std::result::Result<CompactStartOutcome, CompactStartError> {
    request.validate()?;

    // Pre-flight read-only guard: verify exact thread identity and idle loaded state.
    let raw_read = client.request_raw(
        "thread/read",
        Some(json!({
            "threadId": request.thread_id,
            "includeTurns": false,
        })),
    )?;
    ensure_thread_idle_and_loaded(&request.thread_id, &raw_read)?;

    // Dispatch thread/compact/start only after idle loaded state is verified.
    let raw_compact = client.request_raw("thread/compact/start", Some(request.params()))?;
    parse_compact_start_response(&request.thread_id, &raw_compact)
}

fn ensure_thread_idle_and_loaded(
    expected_thread_id: &str,
    raw: &Value,
) -> std::result::Result<(), CompactStartError> {
    let obj = raw.as_object().ok_or_else(|| {
        CompactStartError::InvalidResponse("thread/read result must be an object".into())
    })?;
    let thread = obj
        .get("thread")
        .and_then(Value::as_object)
        .ok_or_else(|| {
            CompactStartError::InvalidResponse("thread/read result missing `thread` object".into())
        })?;
    let actual_id = thread
        .get("id")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| {
            CompactStartError::InvalidResponse("thread/read `thread` missing string `id`".into())
        })?;
    if actual_id != expected_thread_id {
        return Err(CompactStartError::ThreadIdMismatch {
            expected: expected_thread_id.to_owned(),
            actual: actual_id.to_owned(),
        });
    }
    let status_obj = thread
        .get("status")
        .and_then(Value::as_object)
        .ok_or_else(|| {
            CompactStartError::InvalidResponse(
                "thread/read `thread` missing `status` object".into(),
            )
        })?;
    let kind = status_obj
        .get("type")
        .and_then(Value::as_str)
        .ok_or_else(|| {
            CompactStartError::InvalidResponse(
                "thread/read `thread.status` missing string `type`".into(),
            )
        })?;
    match kind {
        "idle" => Ok(()),
        "notLoaded" => Err(CompactStartError::ThreadNotLoaded {
            thread_id: expected_thread_id.to_owned(),
        }),
        "active" => {
            let raw_flags = status_obj
                .get("activeFlags")
                .and_then(Value::as_array)
                .ok_or_else(|| {
                    CompactStartError::InvalidResponse(
                        "thread/read active `thread.status` missing `activeFlags` array".into(),
                    )
                })?;
            let mut active_flags = Vec::with_capacity(raw_flags.len());
            for entry in raw_flags {
                let flag = entry.as_str().ok_or_else(|| {
                    CompactStartError::InvalidResponse(
                        "thread/read `activeFlags` entries must be strings".into(),
                    )
                })?;
                active_flags.push(flag.to_owned());
            }
            Err(CompactStartError::ThreadBusy {
                thread_id: expected_thread_id.to_owned(),
                active_flags,
            })
        }
        "systemError" => Err(CompactStartError::ThreadSystemError {
            thread_id: expected_thread_id.to_owned(),
        }),
        other => Err(CompactStartError::InvalidResponse(format!(
            "unrecognized thread/read `thread.status.type` `{other}`"
        ))),
    }
}

fn parse_compact_start_response(
    thread_id: &str,
    raw: &Value,
) -> std::result::Result<CompactStartOutcome, CompactStartError> {
    let obj = raw.as_object().ok_or_else(|| {
        CompactStartError::InvalidResponse("result must be an empty JSON object".into())
    })?;
    if !obj.is_empty() {
        return Err(CompactStartError::InvalidResponse(format!(
            "expected empty object `{{}}`, got keys: {}",
            obj.keys().cloned().collect::<Vec<_>>().join(", ")
        )));
    }
    Ok(CompactStartOutcome {
        thread_id: thread_id.to_owned(),
        status: "dispatched",
        completed: false,
    })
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
        return Err(format!("unsupported daemon compact selector `{selector}`").into());
    }
    let request = parse_compact_request(matches)?;
    let outcome = start_compact_daemon(client, &request)?;
    Ok(Output::Json(json!({
        "thread_id": outcome.thread_id,
        "status": outcome.status,
        "completed": outcome.completed,
        "daemon": daemon_metadata(client),
    })))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(args: &[&str]) -> Result<ArgMatches> {
        Ok(COMPACT_START
            .contract
            .unwrap()
            .parser()
            .try_get_matches_from(
                std::iter::once("app-server session compact").chain(args.iter().copied()),
            )?)
    }

    #[test]
    fn contract_requires_explicit_socket_and_valid_thread() {
        assert!(parse(&[]).is_err());
        assert!(parse(&["--socket", "/tmp/d.sock"]).is_err());
        assert!(parse(&["--thread", "t1"]).is_err());

        let ok = parse(&["--socket", "/tmp/d.sock", "--thread", "thr_1"]).unwrap();
        let req = parse_compact_request(&ok).unwrap();
        assert_eq!(req.thread_id, "thr_1");
        assert_eq!(req.params(), json!({ "threadId": "thr_1" }));
        assert!(validate_args(SELECTOR, &ok).is_ok());

        for bad in [
            ["--socket", "", "--thread", "thr_1"],
            ["--socket", "   ", "--thread", "thr_1"],
            ["--socket", "/tmp/d.sock", "--thread", ""],
            ["--socket", "/tmp/d.sock", "--thread", " thr_1"],
            ["--socket", "/tmp/d.sock", "--thread", "thr_1\n"],
            ["--socket", "/tmp/d.sock", "--thread", "thr 1"],
        ] {
            let m = parse(&bad).unwrap();
            assert!(validate_args(SELECTOR, &m).is_err(), "{bad:?}");
        }
    }

    #[test]
    fn guard_accepts_only_idle_loaded_thread_with_exact_id() {
        let idle = json!({
            "thread": {
                "id": "thr-1",
                "status": { "type": "idle" }
            }
        });
        assert!(ensure_thread_idle_and_loaded("thr-1", &idle).is_ok());

        assert!(matches!(
            ensure_thread_idle_and_loaded("thr-2", &idle),
            Err(CompactStartError::ThreadIdMismatch { .. })
        ));

        let not_loaded = json!({
            "thread": {
                "id": "thr-1",
                "status": { "type": "notLoaded" }
            }
        });
        assert!(matches!(
            ensure_thread_idle_and_loaded("thr-1", &not_loaded),
            Err(CompactStartError::ThreadNotLoaded { .. })
        ));

        let active = json!({
            "thread": {
                "id": "thr-1",
                "status": { "type": "active", "activeFlags": ["waitingOnApproval"] }
            }
        });
        assert!(matches!(
            ensure_thread_idle_and_loaded("thr-1", &active),
            Err(CompactStartError::ThreadBusy { .. })
        ));

        let active_empty_flags = json!({
            "thread": {
                "id": "thr-1",
                "status": { "type": "active", "activeFlags": [] }
            }
        });
        assert!(matches!(
            ensure_thread_idle_and_loaded("thr-1", &active_empty_flags),
            Err(CompactStartError::ThreadBusy { .. })
        ));

        let sys_err = json!({
            "thread": {
                "id": "thr-1",
                "status": { "type": "systemError" }
            }
        });
        assert!(matches!(
            ensure_thread_idle_and_loaded("thr-1", &sys_err),
            Err(CompactStartError::ThreadSystemError { .. })
        ));

        let unknown = json!({
            "thread": {
                "id": "thr-1",
                "status": { "type": "mystery" }
            }
        });
        assert!(matches!(
            ensure_thread_idle_and_loaded("thr-1", &unknown),
            Err(CompactStartError::InvalidResponse(_))
        ));
    }

    #[test]
    fn response_parser_requires_empty_object_and_marks_not_completed() {
        let parsed = parse_compact_start_response("thr-1", &json!({})).unwrap();
        assert_eq!(parsed.thread_id, "thr-1");
        assert_eq!(parsed.status, "dispatched");
        assert!(!parsed.completed);

        for bad in [
            json!(null),
            json!([]),
            json!("ok"),
            json!({ "unexpected": true }),
        ] {
            assert!(
                matches!(
                    parse_compact_start_response("thr-1", &bad),
                    Err(CompactStartError::InvalidResponse(_))
                ),
                "{bad:?}"
            );
        }
    }

    #[test]
    fn response_shape_accepts_expected_and_rejects_malformed() {
        let daemon = json!({
            "socket": "/tmp/daemon.sock",
            "version": "0.179.0",
            "user_agent": "harnctl/0.179.0",
            "codex_home": "/tmp/codex_home",
            "platform_family": "unix",
            "platform_os": "macos",
        });

        let ok = json!({
            "thread_id": "thr-1",
            "status": "dispatched",
            "completed": false,
            "daemon": daemon,
        });
        assert!(RESPONSE_SHAPE.accepts(&ok));

        let bad_completed = json!({
            "thread_id": "thr-1",
            "status": "dispatched",
            "completed": "false",
            "daemon": daemon,
        });
        assert!(!RESPONSE_SHAPE.accepts(&bad_completed));

        let missing_completed = json!({
            "thread_id": "thr-1",
            "status": "dispatched",
            "daemon": daemon,
        });
        assert!(!RESPONSE_SHAPE.accepts(&missing_completed));
    }
}
