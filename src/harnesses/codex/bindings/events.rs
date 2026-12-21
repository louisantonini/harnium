//! Read-only bounded turn event observation via an explicitly targeted local Codex daemon socket (`0.179.0`).
//!
//! Subscription mechanics verified against Codex `rust-v0.179.0` (`app-server/src/request_processors/thread_lifecycle.rs`
//! and `thread_processor.rs`):
//! - Thread-scoped turn/item notifications (`turn/started`, `turn/completed`, `item/started`,
//!   `item/completed`, `item/agentMessage/delta`, `turn/diff/updated`, `turn/plan/updated`, etc.)
//!   are routed only to connections subscribed to that thread.
//! - Codex `0.179.0` has no standalone `thread/subscribe` RPC; a connection joins an already-loaded
//!   thread's subscriber set via `thread/resume` (`excludeTurns: true`, no config overrides).
//! - To prevent implicit mutations (never cold-loading a persisted thread from disk), this module
//!   first calls read-only `thread/read` (`includeTurns: false`), verifies exact `thread.id` match
//!   and that `thread.status.type != "notLoaded"`, and fails closed if the thread is not already
//!   loaded in daemon memory.
//! - Passive transport discipline: the observation connection never sends any JSON-RPC response
//!   to server-initiated requests (such as approvals or user-input prompts) during preflight,
//!   resume, observation, or unsubscribe, leaving them unanswered for other clients.

use crate::core::{Binding, Implementation, Output, Result, Target, contract::*};
use crate::harnesses::codex::bindings::status::ThreadStatus;
use crate::harnesses::codex::interfaces::daemon::{
    DaemonClient, Error as DaemonError, Notification,
};
use clap::{Arg, ArgMatches};
use serde_json::{Value, json};
use std::fmt;
use std::io::Write;
use std::time::{Duration, Instant};

pub const SELECTOR: &str = "turn/events";
pub const STREAM_SELECTOR: &str = "turn/events/stream";

/// Default maximum number of matching events returned in one bounded observation call.
pub const DEFAULT_EVENT_LIMIT: usize = 64;
/// Hard upper bound on `--limit`.
pub const MAX_EVENT_LIMIT: usize = 500;
/// Default wall-clock observation window in milliseconds.
pub const DEFAULT_TIMEOUT_MS: u64 = 5_000;
/// Minimum allowed `--timeout-ms`.
pub const MIN_TIMEOUT_MS: u64 = 10;
/// Maximum allowed `--timeout-ms` for bounded mode.
pub const MAX_TIMEOUT_MS: u64 = 60_000;
/// Maximum allowed `--timeout-ms` when explicitly specified on continuous stream mode (24 hours).
pub const MAX_STREAM_TIMEOUT_MS: u64 = 86_400_000;
/// Socket poll interval for continuous stream mode so stdout disconnects and timeouts are detected promptly.
const STREAM_POLL_SLICE: Duration = Duration::from_millis(250);

const STRING_SHAPE: Shape = Shape::String;
const INTEGER_SHAPE: Shape = Shape::Integer;
const NULLABLE_STRING: Shape = Shape::Nullable(&STRING_SHAPE);
const NULLABLE_INTEGER: Shape = Shape::Nullable(&INTEGER_SHAPE);
const ACTIVE_FLAGS_SHAPE: Shape = Shape::Array(&STRING_SHAPE);

pub(crate) const INITIAL_STATUS_SHAPE: Shape = Shape::Object(&[
    ("thread_status", Shape::String),
    ("active", Shape::Boolean),
    ("active_flags", ACTIVE_FLAGS_SHAPE),
    ("ephemeral", Shape::Boolean),
]);

pub(crate) const SUBSCRIPTION_SHAPE: Shape = Shape::Object(&[
    ("method", Shape::String),
    ("exclude_turns", Shape::Boolean),
    ("unsubscribed", Shape::Boolean),
]);

const EVENT_SHAPE: Shape = Shape::Object(&[
    ("seq", Shape::Integer),
    ("method", Shape::String),
    ("kind", Shape::String),
    ("thread_id", Shape::String),
    ("turn_id", NULLABLE_STRING),
    ("item_id", NULLABLE_STRING),
    ("item_type", NULLABLE_STRING),
    ("status", NULLABLE_STRING),
    ("delta", NULLABLE_STRING),
    ("emitted_at_ms", NULLABLE_INTEGER),
    ("params", Shape::Any),
    ("notification", Shape::Any),
]);

const EVENTS_ARRAY_SHAPE: Shape = Shape::Array(&EVENT_SHAPE);

pub(crate) const DAEMON_SHAPE: Shape = Shape::Object(&[
    ("socket", Shape::String),
    ("version", Shape::String),
    ("user_agent", Shape::String),
    ("codex_home", Shape::String),
    ("platform_family", Shape::String),
    ("platform_os", Shape::String),
]);

pub const RESPONSE_SHAPE: Shape = Shape::Object(&[
    ("thread_id", Shape::String),
    ("turn_filter", NULLABLE_STRING),
    ("until_turn_end", Shape::Boolean),
    ("limit", Shape::Integer),
    ("timeout_ms", Shape::Integer),
    ("initial_status", INITIAL_STATUS_SHAPE),
    ("subscription", SUBSCRIPTION_SHAPE),
    ("events", EVENTS_ARRAY_SHAPE),
    ("observed_count", Shape::Integer),
    ("dropped_other_thread_count", Shape::Integer),
    ("dropped_other_turn_count", Shape::Integer),
    ("dropped_non_thread_count", Shape::Integer),
    ("stop_reason", Shape::String),
    ("truncated", Shape::Boolean),
    ("daemon", DAEMON_SHAPE),
]);

pub(crate) fn base_arguments() -> Vec<Arg> {
    vec![
        super::socket_arg(),
        super::thread_arg(),
        option("turn", "TURN_ID")
            .help("Filter observed events to this turn ID (find via `harnctl codex app-server turn status` or `session turns`)"),
        option("limit", "COUNT")
            .help("Maximum matching events to collect before stopping (1..=500, default 64)"),
        option("timeout-ms", "MS")
            .help("Wall-clock observation timeout in milliseconds (10..=60000, default 5000)"),
        flag("until-turn-end")
            .help("Stop early when a turn/completed notification arrives for the target thread/turn"),
    ]
}

fn arguments() -> Vec<Arg> {
    base_arguments()
}

fn stream_arguments() -> Vec<Arg> {
    vec![
        super::socket_arg(),
        super::thread_arg(),
        option("turn", "TURN_ID")
            .required(true)
            .help("Active turn ID to stream until terminal completion (find via `harnctl codex app-server turn status`)"),
        option("timeout-ms", "MS")
            .help("Optional stream timeout in milliseconds (10..=86400000; unbounded if omitted)"),
    ]
}

pub const TURN_EVENTS: Binding = Binding::new(
    "protocol.turn.events",
    "Observe bounded live turn and item notifications for one already-loaded thread on an explicitly targeted local daemon socket without cold-loading or mutating the thread",
    "app-server thread/read + thread/resume(excludeTurns) + thread/unsubscribe + ServerNotification · app-server-protocol/src/protocol/common.rs#ServerNotification · app-server/src/request_processors/thread_lifecycle.rs#handle_pending_thread_resume_request",
    &Implementation {
        id: "daemon",
        mechanism: crate::core::Mechanism::UnixSocket,
        custom: false,
        target: Target::Socket(SELECTOR),
    },
)
.bind(Contract {
    path: "app-server turn events",
    args: arguments,
    effect: Effect::Observe,
    response: Response::Json(RESPONSE_SHAPE),
});

pub const TURN_EVENTS_STREAM: Binding = Binding::new(
    "protocol.turn.events.stream",
    "Stream live turn and item notifications as NDJSON for one specified active turn on an explicitly targeted local daemon socket until terminal completion without cold-loading or mutating the thread",
    "app-server thread/read + thread/turns/list + thread/resume(excludeTurns) + thread/unsubscribe + ServerNotification · app-server-protocol/src/protocol/common.rs#ServerNotification · app-server/src/request_processors/thread_lifecycle.rs#handle_pending_thread_resume_request",
    &Implementation {
        id: "daemon",
        mechanism: crate::core::Mechanism::UnixSocket,
        custom: false,
        target: Target::Socket(STREAM_SELECTOR),
    },
)
.bind(Contract {
    path: "app-server turn events stream",
    args: stream_arguments,
    effect: Effect::Observe,
    response: Response::Stream(EVENT_SHAPE),
});

const SETTINGS: &str = "thread/settings";

fn settings_args() -> Vec<Arg> {
    vec![super::socket_arg(), super::thread_arg()]
}

const THREAD_SETTINGS_RESPONSE_SHAPE: Shape = Shape::Object(&[
    ("thread_id", Shape::String),
    ("model", Shape::String),
    ("model_provider", Shape::String),
    ("reasoning_effort", NULLABLE_STRING),
    ("approval_policy", Shape::Any),
    ("sandbox", Shape::Any),
    ("cwd", Shape::String),
    ("subscription", SUBSCRIPTION_SHAPE),
    (
        "response",
        Shape::Object(&[
            ("thread", Shape::Object(&[("id", Shape::String)])),
            ("model", Shape::String),
            ("modelProvider", Shape::String),
            ("cwd", Shape::String),
            ("approvalPolicy", Shape::Any),
            ("sandbox", Shape::Any),
        ]),
    ),
]);

const THREAD_SETTINGS: Binding = Binding::new(
    "session.thread.resume",
    "Read settings and thread state returned by a temporary subscription to a loaded thread, without overrides or turn history",
    "app-server thread/read + thread/resume(excludeTurns) + thread/unsubscribe · app-server-protocol/src/protocol/v2/thread.rs#ThreadResumeResponse",
    &Implementation {
        id: "daemon",
        mechanism: crate::core::Mechanism::UnixSocket,
        custom: false,
        target: Target::Socket(SETTINGS),
    },
).bind(Contract {
    path: "app-server thread settings",
    args: settings_args,
    effect: Effect::Observe,
    response: Response::Json(THREAD_SETTINGS_RESPONSE_SHAPE),
});

fn settings_thread(matches: &ArgMatches) -> Result<&str> {
    let id = matches
        .get_one::<String>("thread")
        .ok_or("missing --thread")?;
    Ok(validate_identifier("--thread", id)?)
}

fn parse_thread_resume_settings(id: &str, reply: &Value, unsubscribed: bool) -> Result<Output> {
    let actual = parse_thread_resume_id(reply)?;
    if actual != id {
        return Err(EventsError::ThreadIdMismatch {
            expected: id.to_owned(),
            actual,
        }
        .into());
    }
    let obj = reply
        .as_object()
        .ok_or("thread/resume result must be an object")?;
    for field in ["model", "modelProvider", "cwd"] {
        if !obj.get(field).is_some_and(Value::is_string) {
            return Err(format!("invalid thread/resume {field}").into());
        }
    }
    match obj.get("reasoningEffort") {
        None | Some(Value::Null | Value::String(_)) => {}
        Some(_) => return Err("invalid thread/resume reasoningEffort".into()),
    }
    for field in ["approvalPolicy", "sandbox"] {
        if !obj.get(field).is_some_and(|v| !v.is_null()) {
            return Err("missing thread/resume policy".into());
        }
    }
    let reasoning_effort = obj
        .get("reasoningEffort")
        .cloned()
        .unwrap_or(Value::Null);
    Ok(Output::Json(json!({
        "thread_id": id,
        "model": obj["model"],
        "model_provider": obj["modelProvider"],
        "reasoning_effort": reasoning_effort,
        "cwd": obj["cwd"],
        "approval_policy": obj["approvalPolicy"],
        "sandbox": obj["sandbox"],
        "subscription": subscription_json(unsubscribed),
        "response": reply,
    })))
}

fn settings(client: &mut DaemonClient, id: &str) -> Result<Output> {
    read_loaded_thread_status(client, id)?;
    let reply = client.request_raw(
        "thread/resume",
        Some(json!({"threadId": id, "excludeTurns": true})),
    )?;
    // Release our own subscription even when response validation fails.
    let unsubscribed = best_effort_unsubscribe(client, id);
    parse_thread_resume_settings(id, &reply, unsubscribed)
}

pub const BINDINGS: &[Binding] = &[TURN_EVENTS, TURN_EVENTS_STREAM, THREAD_SETTINGS];

pub fn handles(selector: &str) -> bool {
    selector == SELECTOR || selector == STREAM_SELECTOR || selector == SETTINGS
}

/// Validated bounded observation parameters.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ObserveQuery {
    pub thread_id: String,
    pub turn_id: Option<String>,
    pub limit: usize,
    pub timeout_ms: u64,
    pub until_turn_end: bool,
}

/// Validated continuous stream-until-terminal parameters for one specified active turn.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StreamQuery {
    pub thread_id: String,
    pub turn_id: String,
    pub timeout_ms: Option<u64>,
}

/// Summary of a completed continuous active-turn event stream.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TurnStreamSummary {
    pub thread_id: String,
    pub turn_id: String,
    pub initial_thread_status: ThreadStatus,
    pub initial_ephemeral: bool,
    pub emitted_count: usize,
    pub terminal_status: String,
    pub unsubscribed: bool,
}

/// Reason why bounded event observation terminated.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StopReason {
    TurnCompleted,
    LimitReached,
    Timeout,
    Disconnected,
}

impl StopReason {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::TurnCompleted => "turn_completed",
            Self::LimitReached => "limit_reached",
            Self::Timeout => "timeout",
            Self::Disconnected => "disconnected",
        }
    }
}

/// Single normalized server notification scoped to the target thread.
#[derive(Debug, Clone, PartialEq)]
pub struct ObservedEvent {
    pub seq: usize,
    pub method: String,
    pub kind: &'static str,
    pub thread_id: String,
    pub turn_id: Option<String>,
    pub item_id: Option<String>,
    pub item_type: Option<String>,
    pub status: Option<String>,
    pub delta: Option<String>,
    pub emitted_at_ms: Option<i64>,
    pub params: Value,
    pub notification: Value,
}

impl ObservedEvent {
    fn to_json(&self) -> Value {
        json!({
            "seq": self.seq,
            "method": self.method,
            "kind": self.kind,
            "thread_id": self.thread_id,
            "turn_id": self.turn_id,
            "item_id": self.item_id,
            "item_type": self.item_type,
            "status": self.status,
            "delta": self.delta,
            "emitted_at_ms": self.emitted_at_ms,
            "params": self.params,
            "notification": self.notification,
        })
    }
}

/// Result of bounded live event observation for one loaded thread.
#[derive(Debug, Clone, PartialEq)]
pub struct TurnEventsObservation {
    pub thread_id: String,
    pub turn_filter: Option<String>,
    pub until_turn_end: bool,
    pub limit: usize,
    pub timeout_ms: u64,
    pub initial_thread_status: ThreadStatus,
    pub initial_ephemeral: bool,
    pub unsubscribed: bool,
    pub events: Vec<ObservedEvent>,
    pub dropped_other_thread_count: usize,
    pub dropped_other_turn_count: usize,
    pub dropped_non_thread_count: usize,
    pub stop_reason: StopReason,
    pub truncated: bool,
}

/// Errors produced when observing live daemon events.
#[derive(Debug)]
pub enum EventsError {
    InvalidArgument(String),
    ThreadNotLoaded {
        thread_id: String,
    },
    ThreadIdMismatch {
        expected: String,
        actual: String,
    },
    TurnNotActive {
        thread_id: String,
        turn_id: String,
        detail: String,
    },
    StreamInterrupted {
        thread_id: String,
        turn_id: String,
        detail: String,
    },
    StreamTimeout {
        thread_id: String,
        turn_id: String,
        timeout_ms: u64,
    },
    OutputDisconnected,
    InvalidResponse(String),
    Daemon(DaemonError),
}

impl fmt::Display for EventsError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidArgument(msg) => write!(f, "{msg}"),
            Self::ThreadNotLoaded { thread_id } => write!(
                f,
                "thread `{thread_id}` is not loaded on the daemon; refusing to cold-load via thread/resume"
            ),
            Self::ThreadIdMismatch { expected, actual } => write!(
                f,
                "daemon returned mismatched thread ID: expected `{expected}`, got `{actual}`"
            ),
            Self::TurnNotActive {
                thread_id,
                turn_id,
                detail,
            } => write!(
                f,
                "turn `{turn_id}` on thread `{thread_id}` is not active ({detail})"
            ),
            Self::StreamInterrupted {
                thread_id,
                turn_id,
                detail,
            } => write!(
                f,
                "live stream for turn `{turn_id}` on thread `{thread_id}` ended before terminal completion: {detail}"
            ),
            Self::StreamTimeout {
                thread_id,
                turn_id,
                timeout_ms,
            } => write!(
                f,
                "live stream for turn `{turn_id}` on thread `{thread_id}` timed out after {timeout_ms}ms before terminal completion"
            ),
            Self::OutputDisconnected => write!(
                f,
                "live event stream stdout disconnected before turn terminal completion"
            ),
            Self::InvalidResponse(msg) => write!(f, "invalid daemon event response: {msg}"),
            Self::Daemon(err) => write!(f, "{err}"),
        }
    }
}

impl std::error::Error for EventsError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Daemon(err) => Some(err),
            _ => None,
        }
    }
}

impl From<DaemonError> for EventsError {
    fn from(err: DaemonError) -> Self {
        Self::Daemon(err)
    }
}

pub(crate) fn validate_identifier<'a>(
    flag_name: &str,
    raw: &'a str,
) -> std::result::Result<&'a str, EventsError> {
    if raw.is_empty() {
        return Err(EventsError::InvalidArgument(format!(
            "invalid {flag_name}: value must not be empty"
        )));
    }
    if raw != raw.trim() || raw.chars().any(|ch| ch.is_whitespace() || ch.is_control()) {
        return Err(EventsError::InvalidArgument(format!(
            "invalid {flag_name}: value must not contain whitespace or control characters"
        )));
    }
    Ok(raw)
}

fn parse_timeout_ms_arg(
    matches: &ArgMatches,
    min_ms: u64,
    max_ms: u64,
) -> std::result::Result<Option<u64>, EventsError> {
    let Some(raw) = matches.get_one::<String>("timeout-ms") else {
        return Ok(None);
    };
    let parsed = raw.parse::<u64>().map_err(|_| {
        EventsError::InvalidArgument(format!(
            "invalid --timeout-ms `{raw}`: expected an integer between {min_ms} and {max_ms}"
        ))
    })?;
    if !(min_ms..=max_ms).contains(&parsed) {
        return Err(EventsError::InvalidArgument(format!(
            "invalid --timeout-ms `{parsed}`: expected an integer between {min_ms} and {max_ms}"
        )));
    }
    Ok(Some(parsed))
}

pub fn parse_query(matches: &ArgMatches) -> std::result::Result<ObserveQuery, EventsError> {
    let raw_thread = matches
        .get_one::<String>("thread")
        .ok_or_else(|| EventsError::InvalidArgument("missing --thread THREAD_ID".into()))?;
    let thread_id = validate_identifier("--thread", raw_thread)?.to_owned();

    let turn_id = match matches.get_one::<String>("turn") {
        Some(raw) => Some(validate_identifier("--turn", raw)?.to_owned()),
        None => None,
    };

    let limit = match matches.get_one::<String>("limit") {
        Some(raw) => {
            let parsed = raw.parse::<usize>().map_err(|_| {
                EventsError::InvalidArgument(format!(
                    "invalid --limit `{raw}`: expected an integer between 1 and {MAX_EVENT_LIMIT}"
                ))
            })?;
            if !(1..=MAX_EVENT_LIMIT).contains(&parsed) {
                return Err(EventsError::InvalidArgument(format!(
                    "invalid --limit `{parsed}`: expected an integer between 1 and {MAX_EVENT_LIMIT}"
                )));
            }
            parsed
        }
        None => DEFAULT_EVENT_LIMIT,
    };

    let timeout_ms = parse_timeout_ms_arg(matches, MIN_TIMEOUT_MS, MAX_TIMEOUT_MS)?
        .unwrap_or(DEFAULT_TIMEOUT_MS);

    let until_turn_end = matches.get_flag("until-turn-end");

    Ok(ObserveQuery {
        thread_id,
        turn_id,
        limit,
        timeout_ms,
        until_turn_end,
    })
}

pub fn parse_stream_query(matches: &ArgMatches) -> std::result::Result<StreamQuery, EventsError> {
    let raw_thread = matches
        .get_one::<String>("thread")
        .ok_or_else(|| EventsError::InvalidArgument("missing --thread THREAD_ID".into()))?;
    let thread_id = validate_identifier("--thread", raw_thread)?.to_owned();

    let raw_turn = matches
        .get_one::<String>("turn")
        .ok_or_else(|| EventsError::InvalidArgument("missing --turn TURN_ID".into()))?;
    let turn_id = validate_identifier("--turn", raw_turn)?.to_owned();

    let timeout_ms = parse_timeout_ms_arg(matches, MIN_TIMEOUT_MS, MAX_STREAM_TIMEOUT_MS)?;

    Ok(StreamQuery {
        thread_id,
        turn_id,
        timeout_ms,
    })
}

pub fn validate_args(selector: &str, matches: &ArgMatches) -> Result<()> {
    if selector == SETTINGS {
        settings_thread(matches)?;
        return Ok(());
    }
    if selector == SELECTOR {
        let _ = parse_query(matches)?;
        Ok(())
    } else if selector == STREAM_SELECTOR {
        let _ = parse_stream_query(matches)?;
        Ok(())
    } else {
        Err(format!("unsupported daemon events selector `{selector}`").into())
    }
}

/// Result of bounded live notification observation with a caller-supplied filter/projection.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct FilteredObservation<T> {
    pub initial_thread_status: ThreadStatus,
    pub initial_ephemeral: bool,
    pub unsubscribed: bool,
    pub items: Vec<T>,
    pub dropped_other_thread_count: usize,
    pub dropped_other_turn_count: usize,
    pub dropped_non_thread_count: usize,
    pub dropped_non_matching_count: usize,
    pub stop_reason: StopReason,
    pub truncated: bool,
}

/// Shared bounded live thread notification observation loop.
///
/// Reuses read-only loaded preflight (`thread/read`), passive `thread/resume` (`excludeTurns: true`),
/// thread/turn filtering, `until_turn_end` termination on `turn/completed`, passive abort on
/// server-initiated requests, and best-effort `thread/unsubscribe`.
pub(crate) fn observe_thread_notifications<T, F>(
    client: &mut DaemonClient,
    query: &ObserveQuery,
    mut accept: F,
) -> std::result::Result<FilteredObservation<T>, EventsError>
where
    F: FnMut(usize, &ObservedEvent) -> Option<T>,
{
    let thread_id = validate_identifier("--thread", &query.thread_id)?;
    if let Some(turn_id) = query.turn_id.as_deref() {
        let _ = validate_identifier("--turn", turn_id)?;
    }
    if !(1..=MAX_EVENT_LIMIT).contains(&query.limit) {
        return Err(EventsError::InvalidArgument(format!(
            "invalid --limit `{}`: expected an integer between 1 and {MAX_EVENT_LIMIT}",
            query.limit
        )));
    }
    if !(MIN_TIMEOUT_MS..=MAX_TIMEOUT_MS).contains(&query.timeout_ms) {
        return Err(EventsError::InvalidArgument(format!(
            "invalid --timeout-ms `{}`: expected an integer between {MIN_TIMEOUT_MS} and {MAX_TIMEOUT_MS}",
            query.timeout_ms
        )));
    }

    // 1. Read-only loaded check before subscribing (never cold-load an unloaded thread).
    let (initial_thread_status, initial_ephemeral) = read_loaded_thread_status(client, thread_id)?;

    // Discard any pre-subscription broadcast notifications buffered during initialize/thread/read.
    let _ = client.drain_notifications();

    // 2. Subscribe to the already-loaded thread without history hydration or config overrides.
    let raw_resume = client.request_raw(
        "thread/resume",
        Some(json!({
            "threadId": thread_id,
            "excludeTurns": true,
        })),
    )?;
    let resumed_id = parse_thread_resume_id(&raw_resume)?;
    if resumed_id != thread_id {
        let _ = best_effort_unsubscribe(client, thread_id);
        return Err(EventsError::ThreadIdMismatch {
            expected: thread_id.to_owned(),
            actual: resumed_id,
        });
    }

    // 3. Collect bounded notifications (including any buffered during thread/resume).
    let deadline = Instant::now() + Duration::from_millis(query.timeout_ms);
    let mut items = Vec::new();
    let mut dropped_other_thread_count = 0usize;
    let mut dropped_other_turn_count = 0usize;
    let mut dropped_non_thread_count = 0usize;
    let mut dropped_non_matching_count = 0usize;
    let mut stop_reason = None;

    while items.len() < query.limit {
        let remaining = deadline.saturating_duration_since(Instant::now());
        let notification = match client.read_notification(remaining) {
            Ok(Some(notif)) => notif,
            Ok(None) => {
                stop_reason = Some(StopReason::Timeout);
                break;
            }
            Err(DaemonError::Disconnected { .. }) => {
                stop_reason = Some(StopReason::Disconnected);
                break;
            }
            Err(err @ DaemonError::ServerRequest { .. }) => {
                // Abort immediately without sending any further JSON-RPC frames so pending
                // approval/user-input server requests remain unanswered for other clients.
                return Err(EventsError::Daemon(err));
            }
            Err(err) => {
                let _ = best_effort_unsubscribe(client, thread_id);
                return Err(EventsError::Daemon(err));
            }
        };

        let Some(notif_thread_id) = extract_thread_id(&notification) else {
            dropped_non_thread_count += 1;
            continue;
        };
        if notif_thread_id != thread_id {
            dropped_other_thread_count += 1;
            continue;
        }

        let event = normalize_notification(0, &notification, thread_id);
        if let Some(expected_turn) = query.turn_id.as_deref()
            && event.turn_id.as_deref() != Some(expected_turn)
        {
            dropped_other_turn_count += 1;
            continue;
        }

        let is_turn_completed = event.method == "turn/completed";
        if let Some(mapped) = accept(items.len() + 1, &event) {
            items.push(mapped);
        } else {
            dropped_non_matching_count += 1;
        }
        if query.until_turn_end && is_turn_completed {
            stop_reason = Some(StopReason::TurnCompleted);
            break;
        }
    }

    let stop_reason = stop_reason.unwrap_or(StopReason::LimitReached);

    // 4. Cleanly unsubscribe from the thread (best-effort if still connected).
    let unsubscribed = if stop_reason == StopReason::Disconnected {
        false
    } else {
        best_effort_unsubscribe(client, thread_id)
    };

    let truncated = matches!(stop_reason, StopReason::LimitReached)
        || (query.until_turn_end
            && matches!(stop_reason, StopReason::Timeout | StopReason::Disconnected));

    Ok(FilteredObservation {
        initial_thread_status,
        initial_ephemeral,
        unsubscribed,
        items,
        dropped_other_thread_count,
        dropped_other_turn_count,
        dropped_non_thread_count,
        dropped_non_matching_count,
        stop_reason,
        truncated,
    })
}

/// Observe bounded live notifications for one already-loaded thread on [`DaemonClient`].
///
/// 1. Calls read-only `thread/read` (`includeTurns: false`) to confirm exact thread identity and
///    that the thread is already loaded (`status.type != "notLoaded"`). Fails closed without
///    calling `thread/resume` if the thread is not loaded.
/// 2. Subscribes this connection via `thread/resume` (`excludeTurns: true`, no overrides).
/// 3. Reads notifications up to `query.limit` or `query.timeout_ms` (or `turn/completed` when
///    `query.until_turn_end` is set), strictly filtering to `query.thread_id` (and `query.turn_id`
///    when provided).
/// 4. Best-effort `thread/unsubscribe` before returning.
pub fn observe_turn_events(
    client: &mut DaemonClient,
    query: &ObserveQuery,
) -> std::result::Result<TurnEventsObservation, EventsError> {
    let observed = observe_thread_notifications(client, query, |seq, event| {
        let mut event = event.clone();
        event.seq = seq;
        Some(event)
    })?;

    Ok(TurnEventsObservation {
        thread_id: query.thread_id.clone(),
        turn_filter: query.turn_id.clone(),
        until_turn_end: query.until_turn_end,
        limit: query.limit,
        timeout_ms: query.timeout_ms,
        initial_thread_status: observed.initial_thread_status,
        initial_ephemeral: observed.initial_ephemeral,
        unsubscribed: observed.unsubscribed,
        events: observed.items,
        dropped_other_thread_count: observed.dropped_other_thread_count,
        dropped_other_turn_count: observed.dropped_other_turn_count,
        dropped_non_thread_count: observed.dropped_non_thread_count,
        stop_reason: observed.stop_reason,
        truncated: observed.truncated,
    })
}

pub(crate) fn initial_status_json(status: &ThreadStatus, ephemeral: bool) -> Value {
    json!({
        "thread_status": status.as_str(),
        "active": status.is_active(),
        "active_flags": status.active_flags(),
        "ephemeral": ephemeral,
    })
}

pub(crate) fn subscription_json(unsubscribed: bool) -> Value {
    json!({
        "method": "thread/resume",
        "exclude_turns": true,
        "unsubscribed": unsubscribed,
    })
}

pub(crate) fn daemon_info_json(client: &DaemonClient) -> Value {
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
    if selector == SETTINGS {
        return settings(client, settings_thread(matches)?);
    }
    if selector == SELECTOR {
        let query = parse_query(matches)?;
        let observed = observe_turn_events(client, &query)?;
        let events_json: Vec<Value> = observed.events.iter().map(ObservedEvent::to_json).collect();

        return Ok(Output::Json(json!({
            "thread_id": observed.thread_id,
            "turn_filter": observed.turn_filter,
            "until_turn_end": observed.until_turn_end,
            "limit": observed.limit,
            "timeout_ms": observed.timeout_ms,
            "initial_status": initial_status_json(&observed.initial_thread_status, observed.initial_ephemeral),
            "subscription": subscription_json(observed.unsubscribed),
            "events": events_json,
            "observed_count": observed.events.len(),
            "dropped_other_thread_count": observed.dropped_other_thread_count,
            "dropped_other_turn_count": observed.dropped_other_turn_count,
            "dropped_non_thread_count": observed.dropped_non_thread_count,
            "stop_reason": observed.stop_reason.as_str(),
            "truncated": observed.truncated,
            "daemon": daemon_info_json(client),
        })));
    }
    if selector == STREAM_SELECTOR {
        let query = parse_stream_query(matches)?;
        stream_turn_events_stdout(client, &query)?;
        return Ok(Output::Streamed);
    }
    Err(format!("unsupported daemon events selector `{selector}`").into())
}

fn stream_turn_events_stdout(
    client: &mut DaemonClient,
    query: &StreamQuery,
) -> std::result::Result<TurnStreamSummary, EventsError> {
    stream_turn_events_with_sink(client, query, true, |item| {
        let record = json!({
            "meta": {
                "harness": crate::harnesses::codex::NAME,
                "namespace":"app-server","binding": TURN_EVENTS_STREAM.name,
                "implementation": "daemon",
                "outcome": "observed",
            },
            "result": item,
        });
        let mut out = std::io::stdout().lock();
        if let Err(err) = writeln!(out, "{record}").and_then(|()| out.flush()) {
            return Err(if err.kind() == std::io::ErrorKind::BrokenPipe {
                EventsError::OutputDisconnected
            } else {
                EventsError::StreamInterrupted {
                    thread_id: query.thread_id.clone(),
                    turn_id: query.turn_id.clone(),
                    detail: format!("stdout write failed: {err}"),
                }
            });
        }
        Ok(())
    })
}

/// Stream live notifications for one specified active turn until terminal `turn/completed`.
///
/// Safety guarantees:
/// - Never cold-loads an unloaded thread (`thread/read` preflight fails closed on `notLoaded`).
/// - Requires the thread to be `active` and (for non-ephemeral threads) `thread/turns/list` to
///   confirm the specified `--turn` is currently `inProgress`.
/// - Drains pre-subscription notifications before `thread/resume(excludeTurns: true)` and
///   preserves FIFO arrival order of notifications buffered during attachment and live streaming.
/// - Re-checks post-resume turn status so a turn that terminated before subscription fails closed
///   instead of hanging indefinitely.
/// - Fails closed on mid-stream disconnect, `thread/closed`, thread unload, timeout, invalid
///   terminal payload, or passive server-request abort (never replying to server requests).
pub fn stream_turn_events_with_sink<F>(
    client: &mut DaemonClient,
    query: &StreamQuery,
    check_stdout_disconnect: bool,
    mut emit: F,
) -> std::result::Result<TurnStreamSummary, EventsError>
where
    F: FnMut(Value) -> std::result::Result<(), EventsError>,
{
    let thread_id = validate_identifier("--thread", &query.thread_id)?;
    let turn_id = validate_identifier("--turn", &query.turn_id)?;
    if let Some(ms) = query.timeout_ms
        && !(MIN_TIMEOUT_MS..=MAX_STREAM_TIMEOUT_MS).contains(&ms)
    {
        return Err(EventsError::InvalidArgument(format!(
            "invalid --timeout-ms `{ms}`: expected an integer between {MIN_TIMEOUT_MS} and {MAX_STREAM_TIMEOUT_MS}"
        )));
    }

    // 1. Read-only preflight: thread must be loaded and active.
    let (initial_thread_status, initial_ephemeral) = read_loaded_thread_status(client, thread_id)?;
    if !initial_thread_status.is_active() {
        return Err(EventsError::TurnNotActive {
            thread_id: thread_id.to_owned(),
            turn_id: turn_id.to_owned(),
            detail: format!("thread status is `{}`", initial_thread_status.as_str()),
        });
    }

    // 2. For non-ephemeral threads, confirm the specified turn is currently inProgress.
    if !initial_ephemeral {
        ensure_turn_active(client, thread_id, turn_id)?;
    }

    // 3. Discard pre-subscription notifications and attach via thread/resume(excludeTurns: true).
    let _ = client.drain_notifications();
    let raw_resume = client.request_raw(
        "thread/resume",
        Some(json!({
            "threadId": thread_id,
            "excludeTurns": true,
        })),
    )?;
    let (resumed_id, resumed_status) = parse_thread_resume_status(&raw_resume)?;
    if resumed_id != thread_id {
        let _ = best_effort_unsubscribe(client, thread_id);
        return Err(EventsError::ThreadIdMismatch {
            expected: thread_id.to_owned(),
            actual: resumed_id,
        });
    }

    // 4. Eliminate attach-time completion race: check post-resume status before waiting live.
    let post_resume_turn = if !initial_ephemeral {
        match fetch_latest_turn_summary(client, thread_id) {
            Ok(turn) => Some(turn),
            Err(err @ EventsError::Daemon(DaemonError::ServerRequest { .. })) => return Err(err),
            Err(err) => {
                let _ = best_effort_unsubscribe(client, thread_id);
                return Err(err);
            }
        }
    } else {
        None
    };

    let buffered = client.drain_notifications();
    let has_terminal_buffered = buffered
        .iter()
        .any(|notif| validate_turn_completed_event(notif, thread_id, turn_id).is_ok());

    if !has_terminal_buffered {
        if let Some(latest) = post_resume_turn {
            if let Err(err) = check_turn_still_active(thread_id, turn_id, latest.as_ref()) {
                let _ = best_effort_unsubscribe(client, thread_id);
                return Err(err);
            }
        } else if !resumed_status.is_active() {
            let _ = best_effort_unsubscribe(client, thread_id);
            return Err(EventsError::TurnNotActive {
                thread_id: thread_id.to_owned(),
                turn_id: turn_id.to_owned(),
                detail: format!(
                    "thread became `{}` before stream subscription attached",
                    resumed_status.as_str()
                ),
            });
        }
    }

    // 5. Stream buffered attachment events first in FIFO order, then live notifications.
    let deadline = query
        .timeout_ms
        .map(|ms| Instant::now() + Duration::from_millis(ms));
    let mut buffered_iter = buffered.into_iter();
    let mut emitted_count = 0usize;

    loop {
        let notification = if let Some(next_buffered) = buffered_iter.next() {
            next_buffered
        } else {
            let slice = match deadline {
                Some(dl) => {
                    let Some(remaining) = dl.checked_duration_since(Instant::now()) else {
                        let _ = best_effort_unsubscribe(client, thread_id);
                        return Err(EventsError::StreamTimeout {
                            thread_id: thread_id.to_owned(),
                            turn_id: turn_id.to_owned(),
                            timeout_ms: query.timeout_ms.unwrap_or_default(),
                        });
                    };
                    remaining.min(STREAM_POLL_SLICE)
                }
                None => STREAM_POLL_SLICE,
            };

            match client.read_notification(slice) {
                Ok(Some(notif)) => notif,
                Ok(None) => {
                    if check_stdout_disconnect
                        && crate::core::process::output_disconnected().unwrap_or(false)
                    {
                        let _ = best_effort_unsubscribe(client, thread_id);
                        return Err(EventsError::OutputDisconnected);
                    }
                    if let Some(dl) = deadline
                        && Instant::now() >= dl
                    {
                        let _ = best_effort_unsubscribe(client, thread_id);
                        return Err(EventsError::StreamTimeout {
                            thread_id: thread_id.to_owned(),
                            turn_id: turn_id.to_owned(),
                            timeout_ms: query.timeout_ms.unwrap_or_default(),
                        });
                    }
                    continue;
                }
                Err(err @ DaemonError::ServerRequest { .. }) => {
                    // Passive abort: never reply or send unsubscribe frames.
                    return Err(EventsError::Daemon(err));
                }
                Err(
                    err @ (DaemonError::Disconnected { .. }
                    | DaemonError::WebSocket(_)
                    | DaemonError::Io(_)
                    | DaemonError::Closed),
                ) => {
                    return Err(EventsError::Daemon(err));
                }
                Err(err) => {
                    let _ = best_effort_unsubscribe(client, thread_id);
                    return Err(EventsError::Daemon(err));
                }
            }
        };

        let Some(notif_thread_id) = extract_thread_id(&notification) else {
            continue;
        };
        if notif_thread_id != thread_id {
            continue;
        }

        if notification.method == "thread/closed" {
            return Err(EventsError::StreamInterrupted {
                thread_id: thread_id.to_owned(),
                turn_id: turn_id.to_owned(),
                detail: "daemon closed thread before turn/completed arrived".into(),
            });
        }
        if notification.method == "thread/status/changed"
            && let Some(status_type) = notification
                .params
                .as_ref()
                .and_then(Value::as_object)
                .and_then(|obj| obj.get("status"))
                .and_then(Value::as_object)
                .and_then(|st| st.get("type"))
                .and_then(Value::as_str)
            && status_type == "notLoaded"
        {
            return Err(EventsError::StreamInterrupted {
                thread_id: thread_id.to_owned(),
                turn_id: turn_id.to_owned(),
                detail: "thread became notLoaded before turn/completed arrived".into(),
            });
        }

        let mut event = normalize_notification(0, &notification, thread_id);
        if event.turn_id.as_deref() != Some(turn_id) {
            continue;
        }

        let terminal_status = if event.method == "turn/completed" {
            match validate_turn_completed_event(&notification, thread_id, turn_id) {
                Ok(status) => Some(status),
                Err(err) => {
                    let _ = best_effort_unsubscribe(client, thread_id);
                    return Err(err);
                }
            }
        } else {
            None
        };

        emitted_count += 1;
        event.seq = emitted_count;
        let item = event.to_json();
        if !EVENT_SHAPE.accepts(&item) {
            let _ = best_effort_unsubscribe(client, thread_id);
            return Err(EventsError::InvalidResponse(
                "normalized event did not match stream event schema".into(),
            ));
        }
        if let Err(err) = emit(item) {
            let _ = best_effort_unsubscribe(client, thread_id);
            return Err(err);
        }

        if let Some(terminal_status) = terminal_status {
            let unsubscribed = best_effort_unsubscribe(client, thread_id);
            return Ok(TurnStreamSummary {
                thread_id: thread_id.to_owned(),
                turn_id: turn_id.to_owned(),
                initial_thread_status,
                initial_ephemeral,
                emitted_count,
                terminal_status,
                unsubscribed,
            });
        }
    }
}

fn read_loaded_thread_status(
    client: &mut DaemonClient,
    thread_id: &str,
) -> std::result::Result<(ThreadStatus, bool), EventsError> {
    let raw_read = client.request_raw(
        "thread/read",
        Some(json!({
            "threadId": thread_id,
            "includeTurns": false,
        })),
    )?;
    let (read_id, status, ephemeral) = parse_thread_read_status(&raw_read)?;
    if read_id != thread_id {
        return Err(EventsError::ThreadIdMismatch {
            expected: thread_id.to_owned(),
            actual: read_id,
        });
    }
    if !status.is_loaded() {
        return Err(EventsError::ThreadNotLoaded {
            thread_id: thread_id.to_owned(),
        });
    }
    Ok((status, ephemeral))
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct LatestTurnInfo {
    id: String,
    status: String,
}

fn fetch_latest_turn_summary(
    client: &mut DaemonClient,
    thread_id: &str,
) -> std::result::Result<Option<LatestTurnInfo>, EventsError> {
    let raw_turns = client.request_raw(
        "thread/turns/list",
        Some(json!({
            "threadId": thread_id,
            "limit": 1,
            "sortDirection": "desc",
            "itemsView": "notLoaded",
        })),
    )?;
    parse_latest_turn_summary(&raw_turns)
}

fn parse_latest_turn_summary(
    raw: &Value,
) -> std::result::Result<Option<LatestTurnInfo>, EventsError> {
    let obj = raw.as_object().ok_or_else(|| {
        EventsError::InvalidResponse("thread/turns/list result must be an object".into())
    })?;
    let data = obj.get("data").and_then(Value::as_array).ok_or_else(|| {
        EventsError::InvalidResponse("thread/turns/list result missing `data` array".into())
    })?;
    let Some(first) = data.first() else {
        return Ok(None);
    };
    let turn_obj = first.as_object().ok_or_else(|| {
        EventsError::InvalidResponse("thread/turns/list `data[0]` must be an object".into())
    })?;
    let id = turn_obj
        .get("id")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| {
            EventsError::InvalidResponse(
                "thread/turns/list `data[0]` missing non-empty string `id`".into(),
            )
        })?;
    let status = turn_obj
        .get("status")
        .and_then(Value::as_str)
        .ok_or_else(|| {
            EventsError::InvalidResponse(
                "thread/turns/list `data[0]` missing string `status`".into(),
            )
        })?;
    if !matches!(
        status,
        "inProgress" | "completed" | "interrupted" | "failed"
    ) {
        return Err(EventsError::InvalidResponse(format!(
            "unrecognized thread/turns/list `data[0].status` `{status}`"
        )));
    }
    Ok(Some(LatestTurnInfo {
        id: id.to_owned(),
        status: status.to_owned(),
    }))
}

fn check_turn_still_active(
    thread_id: &str,
    expected_turn_id: &str,
    latest: Option<&LatestTurnInfo>,
) -> std::result::Result<(), EventsError> {
    match latest {
        None => Err(EventsError::TurnNotActive {
            thread_id: thread_id.to_owned(),
            turn_id: expected_turn_id.to_owned(),
            detail: "thread has no turns".into(),
        }),
        Some(turn) if turn.id != expected_turn_id => Err(EventsError::TurnNotActive {
            thread_id: thread_id.to_owned(),
            turn_id: expected_turn_id.to_owned(),
            detail: format!("latest turn is `{}` (`{}`)", turn.id, turn.status),
        }),
        Some(turn) if turn.status != "inProgress" => Err(EventsError::TurnNotActive {
            thread_id: thread_id.to_owned(),
            turn_id: expected_turn_id.to_owned(),
            detail: format!("turn status is `{}`", turn.status),
        }),
        Some(_) => Ok(()),
    }
}

fn ensure_turn_active(
    client: &mut DaemonClient,
    thread_id: &str,
    expected_turn_id: &str,
) -> std::result::Result<(), EventsError> {
    let latest = fetch_latest_turn_summary(client, thread_id)?;
    check_turn_still_active(thread_id, expected_turn_id, latest.as_ref())
}

fn best_effort_unsubscribe(client: &mut DaemonClient, thread_id: &str) -> bool {
    match client.request_raw("thread/unsubscribe", Some(json!({ "threadId": thread_id }))) {
        Ok(value) => {
            value
                .as_object()
                .and_then(|obj| obj.get("status"))
                .and_then(Value::as_str)
                == Some("unsubscribed")
        }
        Err(_) => false,
    }
}

fn parse_thread_read_status(
    value: &Value,
) -> std::result::Result<(String, ThreadStatus, bool), EventsError> {
    let thread = value
        .as_object()
        .and_then(|obj| obj.get("thread"))
        .and_then(Value::as_object)
        .ok_or_else(|| {
            EventsError::InvalidResponse("thread/read missing `thread` object".into())
        })?;
    let id = thread
        .get("id")
        .and_then(Value::as_str)
        .ok_or_else(|| {
            EventsError::InvalidResponse("thread/read missing string `thread.id`".into())
        })?
        .to_owned();
    let ephemeral = thread
        .get("ephemeral")
        .and_then(Value::as_bool)
        .ok_or_else(|| {
            EventsError::InvalidResponse("thread/read missing boolean `thread.ephemeral`".into())
        })?;
    let status_val = thread.get("status").ok_or_else(|| {
        EventsError::InvalidResponse("thread/read missing `thread.status`".into())
    })?;
    let status = parse_thread_status(status_val)?;
    Ok((id, status, ephemeral))
}

fn parse_thread_status(value: &Value) -> std::result::Result<ThreadStatus, EventsError> {
    let obj = value.as_object().ok_or_else(|| {
        EventsError::InvalidResponse("thread/read `thread.status` must be an object".into())
    })?;
    let kind = obj.get("type").and_then(Value::as_str).ok_or_else(|| {
        EventsError::InvalidResponse("thread/read `thread.status` missing string `type`".into())
    })?;
    match kind {
        "notLoaded" => Ok(ThreadStatus::NotLoaded),
        "idle" => Ok(ThreadStatus::Idle),
        "systemError" => Ok(ThreadStatus::SystemError),
        "active" => {
            let raw_flags = obj
                .get("activeFlags")
                .and_then(Value::as_array)
                .ok_or_else(|| {
                    EventsError::InvalidResponse(
                        "thread/read active `thread.status` missing `activeFlags` array".into(),
                    )
                })?;
            let mut active_flags = Vec::with_capacity(raw_flags.len());
            for entry in raw_flags {
                let flag = entry.as_str().ok_or_else(|| {
                    EventsError::InvalidResponse(
                        "thread/read `activeFlags` entries must be strings".into(),
                    )
                })?;
                active_flags.push(flag.to_owned());
            }
            Ok(ThreadStatus::Active { active_flags })
        }
        other => Err(EventsError::InvalidResponse(format!(
            "unrecognized thread/read `thread.status.type` `{other}`"
        ))),
    }
}

fn parse_thread_resume_id(value: &Value) -> std::result::Result<String, EventsError> {
    value
        .as_object()
        .and_then(|obj| obj.get("thread"))
        .and_then(Value::as_object)
        .and_then(|thread| thread.get("id"))
        .and_then(Value::as_str)
        .map(ToOwned::to_owned)
        .ok_or_else(|| {
            EventsError::InvalidResponse("thread/resume missing string `thread.id`".into())
        })
}

fn parse_thread_resume_status(
    value: &Value,
) -> std::result::Result<(String, ThreadStatus), EventsError> {
    let thread = value
        .as_object()
        .and_then(|obj| obj.get("thread"))
        .and_then(Value::as_object)
        .ok_or_else(|| {
            EventsError::InvalidResponse("thread/resume missing `thread` object".into())
        })?;
    let id = thread
        .get("id")
        .and_then(Value::as_str)
        .ok_or_else(|| {
            EventsError::InvalidResponse("thread/resume missing string `thread.id`".into())
        })?
        .to_owned();
    let status_val = thread.get("status").ok_or_else(|| {
        EventsError::InvalidResponse("thread/resume missing `thread.status`".into())
    })?;
    let status = parse_thread_status(status_val)?;
    Ok((id, status))
}

fn validate_turn_completed_event(
    notification: &Notification,
    expected_thread_id: &str,
    expected_turn_id: &str,
) -> std::result::Result<String, EventsError> {
    if notification.method != "turn/completed" {
        return Err(EventsError::InvalidResponse(format!(
            "expected turn/completed, got `{}`",
            notification.method
        )));
    }
    let params = notification
        .params
        .as_ref()
        .and_then(Value::as_object)
        .ok_or_else(|| {
            EventsError::InvalidResponse("turn/completed missing `params` object".into())
        })?;
    let thread_id = params
        .get("threadId")
        .and_then(Value::as_str)
        .ok_or_else(|| {
            EventsError::InvalidResponse("turn/completed missing string `threadId`".into())
        })?;
    if thread_id != expected_thread_id {
        return Err(EventsError::InvalidResponse(format!(
            "turn/completed `threadId` mismatch: expected `{expected_thread_id}`, got `{thread_id}`"
        )));
    }
    if let Some(raw_turn_id) = params.get("turnId") {
        let param_turn_id = raw_turn_id.as_str().ok_or_else(|| {
            EventsError::InvalidResponse("turn/completed `turnId` must be a string".into())
        })?;
        if param_turn_id != expected_turn_id {
            return Err(EventsError::InvalidResponse(format!(
                "turn/completed `turnId` mismatch: expected `{expected_turn_id}`, got `{param_turn_id}`"
            )));
        }
    }
    let turn = params
        .get("turn")
        .and_then(Value::as_object)
        .ok_or_else(|| {
            EventsError::InvalidResponse("turn/completed missing `turn` object".into())
        })?;
    let turn_id = turn.get("id").and_then(Value::as_str).ok_or_else(|| {
        EventsError::InvalidResponse("turn/completed missing string `turn.id`".into())
    })?;
    if turn_id != expected_turn_id {
        return Err(EventsError::InvalidResponse(format!(
            "turn/completed `turn.id` mismatch: expected `{expected_turn_id}`, got `{turn_id}`"
        )));
    }
    let status = turn.get("status").and_then(Value::as_str).ok_or_else(|| {
        EventsError::InvalidResponse("turn/completed missing string `turn.status`".into())
    })?;
    if !matches!(status, "completed" | "interrupted" | "failed") {
        return Err(EventsError::InvalidResponse(format!(
            "turn/completed returned non-terminal or unrecognized `turn.status` `{status}`"
        )));
    }
    Ok(status.to_owned())
}

fn extract_thread_id(notification: &Notification) -> Option<&str> {
    notification
        .params
        .as_ref()
        .and_then(Value::as_object)
        .and_then(|obj| obj.get("threadId"))
        .and_then(Value::as_str)
}

fn classify_event_kind(method: &str) -> &'static str {
    match method {
        "turn/started" => "turn_started",
        "turn/completed" => "turn_completed",
        "turn/diff/updated" => "turn_diff_updated",
        "turn/plan/updated" => "turn_plan_updated",
        "item/started" => "item_started",
        "item/completed" => "item_completed",
        "item/agentMessage/delta" => "agent_message_delta",
        "item/plan/delta" => "plan_delta",
        "item/reasoning/textDelta"
        | "item/reasoning/summaryTextDelta"
        | "item/reasoning/summaryPartAdded" => "reasoning_delta",
        "item/commandExecution/outputDelta" => "command_output_delta",
        "item/fileChange/outputDelta" | "item/fileChange/patchUpdated" => "file_change_delta",
        "thread/status/changed" => "thread_status_changed",
        "thread/tokenUsage/updated" => "token_usage_updated",
        "thread/closed" => "thread_closed",
        "error" => "error",
        _ => "other",
    }
}

fn normalize_notification(
    seq: usize,
    notification: &Notification,
    thread_id: &str,
) -> ObservedEvent {
    let params = notification
        .params
        .clone()
        .unwrap_or_else(|| Value::Object(Default::default()));
    let obj = params.as_object();

    let turn_id = obj
        .and_then(|m| {
            m.get("turnId").and_then(Value::as_str).or_else(|| {
                m.get("turn")
                    .and_then(Value::as_object)
                    .and_then(|t| t.get("id"))
                    .and_then(Value::as_str)
            })
        })
        .map(ToOwned::to_owned);

    let item_obj = obj.and_then(|m| m.get("item")).and_then(Value::as_object);
    let item_id = obj
        .and_then(|m| m.get("itemId").and_then(Value::as_str))
        .or_else(|| item_obj.and_then(|i| i.get("id")).and_then(Value::as_str))
        .map(ToOwned::to_owned);
    let item_type = item_obj
        .and_then(|i| i.get("type"))
        .and_then(Value::as_str)
        .map(ToOwned::to_owned);

    let status = match notification.method.as_str() {
        "turn/started" | "turn/completed" => obj
            .and_then(|m| m.get("turn"))
            .and_then(Value::as_object)
            .and_then(|t| t.get("status"))
            .and_then(Value::as_str)
            .map(ToOwned::to_owned),
        "thread/status/changed" => obj
            .and_then(|m| m.get("status"))
            .and_then(Value::as_object)
            .and_then(|s| s.get("type"))
            .and_then(Value::as_str)
            .map(ToOwned::to_owned),
        _ => None,
    };

    let delta = obj
        .and_then(|m| m.get("delta"))
        .and_then(Value::as_str)
        .map(ToOwned::to_owned);

    ObservedEvent {
        seq,
        method: notification.method.clone(),
        kind: classify_event_kind(&notification.method),
        thread_id: thread_id.to_owned(),
        turn_id,
        item_id,
        item_type,
        status,
        delta,
        emitted_at_ms: notification.emitted_at_ms(),
        params,
        notification: notification.to_json(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn operation_contract_matches_expected_turn_events_shape() {
        assert_eq!(TURN_EVENTS.name, "protocol.turn.events");
        let contract = TURN_EVENTS.contract.unwrap();
        assert_eq!(contract.path, "app-server turn events");
        assert!(matches!(contract.effect, Effect::Observe));
        assert!(handles(SELECTOR));
        assert!(!handles("turn/status"));
    }

    #[test]
    fn argument_parsing_validates_bounds_and_identifiers() {
        let cmd = TURN_EVENTS.contract.unwrap().parser();

        let ok = cmd
            .clone()
            .try_get_matches_from([
                "app-server turn events",
                "--socket",
                "/tmp/d.sock",
                "--thread",
                "thr-1",
                "--turn",
                "turn-9",
                "--limit",
                "25",
                "--timeout-ms",
                "1500",
                "--until-turn-end",
            ])
            .unwrap();
        let query = parse_query(&ok).unwrap();
        assert_eq!(query.thread_id, "thr-1");
        assert_eq!(query.turn_id.as_deref(), Some("turn-9"));
        assert_eq!(query.limit, 25);
        assert_eq!(query.timeout_ms, 1500);
        assert!(query.until_turn_end);

        for bad in [
            vec![
                "app-server turn events",
                "--socket",
                "/tmp/d.sock",
                "--thread",
                "",
            ],
            vec![
                "app-server turn events",
                "--socket",
                "/tmp/d.sock",
                "--thread",
                "thr 1",
            ],
            vec![
                "app-server turn events",
                "--socket",
                "/tmp/d.sock",
                "--thread",
                "thr-1",
                "--turn",
                "",
            ],
            vec![
                "app-server turn events",
                "--socket",
                "/tmp/d.sock",
                "--thread",
                "thr-1",
                "--limit",
                "0",
            ],
            vec![
                "app-server turn events",
                "--socket",
                "/tmp/d.sock",
                "--thread",
                "thr-1",
                "--limit",
                "501",
            ],
            vec![
                "app-server turn events",
                "--socket",
                "/tmp/d.sock",
                "--thread",
                "thr-1",
                "--timeout-ms",
                "5",
            ],
            vec![
                "app-server turn events",
                "--socket",
                "/tmp/d.sock",
                "--thread",
                "thr-1",
                "--timeout-ms",
                "60001",
            ],
        ] {
            let matches = cmd.clone().try_get_matches_from(bad).unwrap();
            assert!(parse_query(&matches).is_err());
        }
    }

    #[test]
    fn normalizes_turn_item_delta_and_status_notifications() {
        let started = Notification {
            method: "turn/started".into(),
            params: Some(json!({
                "threadId": "thr-1",
                "turn": { "id": "turn-1", "status": "inProgress", "items": [], "error": null }
            })),
            extra: Default::default(),
        };
        let ev1 = normalize_notification(1, &started, "thr-1");
        assert_eq!(ev1.kind, "turn_started");
        assert_eq!(ev1.turn_id.as_deref(), Some("turn-1"));
        assert_eq!(ev1.status.as_deref(), Some("inProgress"));

        let delta = Notification {
            method: "item/agentMessage/delta".into(),
            params: Some(json!({
                "threadId": "thr-1",
                "turnId": "turn-1",
                "itemId": "item-1",
                "delta": "hello"
            })),
            extra: Default::default(),
        };
        let ev2 = normalize_notification(2, &delta, "thr-1");
        assert_eq!(ev2.kind, "agent_message_delta");
        assert_eq!(ev2.turn_id.as_deref(), Some("turn-1"));
        assert_eq!(ev2.item_id.as_deref(), Some("item-1"));
        assert_eq!(ev2.delta.as_deref(), Some("hello"));

        let item = Notification {
            method: "item/started".into(),
            params: Some(json!({
                "threadId": "thr-1",
                "turnId": "turn-1",
                "startedAtMs": 123,
                "item": { "id": "item-1", "type": "agentMessage", "text": "" }
            })),
            extra: Default::default(),
        };
        let ev3 = normalize_notification(3, &item, "thr-1");
        assert_eq!(ev3.kind, "item_started");
        assert_eq!(ev3.item_id.as_deref(), Some("item-1"));
        assert_eq!(ev3.item_type.as_deref(), Some("agentMessage"));

        let status = Notification {
            method: "thread/status/changed".into(),
            params: Some(json!({
                "threadId": "thr-1",
                "status": { "type": "active", "activeFlags": [] }
            })),
            extra: Default::default(),
        };
        let ev4 = normalize_notification(4, &status, "thr-1");
        assert_eq!(ev4.kind, "thread_status_changed");
        assert_eq!(ev4.status.as_deref(), Some("active"));
        assert_eq!(ev4.turn_id, None);

        let err_notif = Notification {
            method: "error".into(),
            params: Some(json!({
                "threadId": "thr-1",
                "turnId": "turn-1",
                "willRetry": false,
                "error": { "message": "upstream failure" }
            })),
            extra: Default::default(),
        };
        let ev5 = normalize_notification(5, &err_notif, "thr-1");
        assert_eq!(ev5.kind, "error");
        assert_eq!(ev5.turn_id.as_deref(), Some("turn-1"));
    }

    #[test]
    fn stream_operation_contract_and_argument_validation() {
        assert_eq!(TURN_EVENTS_STREAM.name, "protocol.turn.events.stream");
        let contract = TURN_EVENTS_STREAM.contract.unwrap();
        assert_eq!(contract.path, "app-server turn events stream");
        assert!(matches!(contract.effect, Effect::Observe));
        assert!(matches!(contract.response, Response::Stream(_)));
        assert!(handles(STREAM_SELECTOR));

        let cmd = contract.parser();
        assert!(
            cmd.clone()
                .try_get_matches_from([
                    "app-server turn events stream",
                    "--socket",
                    "/tmp/d.sock",
                    "--thread",
                    "thr-1"
                ])
                .is_err()
        );

        let ok = cmd
            .clone()
            .try_get_matches_from([
                "app-server turn events stream",
                "--socket",
                "/tmp/d.sock",
                "--thread",
                "thr-1",
                "--turn",
                "turn-9",
            ])
            .unwrap();
        let query = parse_stream_query(&ok).unwrap();
        assert_eq!(query.thread_id, "thr-1");
        assert_eq!(query.turn_id, "turn-9");
        assert_eq!(query.timeout_ms, None);

        let ok_timed = cmd
            .clone()
            .try_get_matches_from([
                "app-server turn events stream",
                "--socket",
                "/tmp/d.sock",
                "--thread",
                "thr-1",
                "--turn",
                "turn-9",
                "--timeout-ms",
                "120000",
            ])
            .unwrap();
        assert_eq!(
            parse_stream_query(&ok_timed).unwrap().timeout_ms,
            Some(120_000)
        );

        for bad in [
            vec![
                "app-server turn events stream",
                "--socket",
                "/tmp/d.sock",
                "--thread",
                "thr-1",
                "--turn",
                "",
            ],
            vec![
                "app-server turn events stream",
                "--socket",
                "/tmp/d.sock",
                "--thread",
                "thr-1",
                "--turn",
                "turn 9",
            ],
            vec![
                "app-server turn events stream",
                "--socket",
                "/tmp/d.sock",
                "--thread",
                "thr-1",
                "--turn",
                "turn-9",
                "--timeout-ms",
                "5",
            ],
            vec![
                "app-server turn events stream",
                "--socket",
                "/tmp/d.sock",
                "--thread",
                "thr-1",
                "--turn",
                "turn-9",
                "--timeout-ms",
                "not-a-number",
            ],
        ] {
            let matches = cmd.clone().try_get_matches_from(bad).unwrap();
            assert!(parse_stream_query(&matches).is_err());
        }
    }

    #[test]
    fn validates_terminal_turn_completed_notifications_strictly() {
        for status in ["completed", "interrupted", "failed"] {
            let notif = Notification {
                method: "turn/completed".into(),
                params: Some(json!({
                    "threadId": "thr-1",
                    "turn": { "id": "turn-1", "status": status }
                })),
                extra: Default::default(),
            };
            assert_eq!(
                validate_turn_completed_event(&notif, "thr-1", "turn-1").unwrap(),
                status
            );
        }

        for bad_params in [
            json!({ "threadId": "thr-1", "turn": { "id": "turn-1", "status": "inProgress" } }),
            json!({ "threadId": "thr-1", "turn": { "id": "turn-2", "status": "completed" } }),
            json!({ "threadId": "thr-2", "turn": { "id": "turn-1", "status": "completed" } }),
            json!({ "threadId": "thr-1", "turnId": "turn-2", "turn": { "id": "turn-1", "status": "completed" } }),
            json!({ "threadId": "thr-1", "turn": { "id": "turn-1" } }),
            json!({ "threadId": "thr-1" }),
        ] {
            let notif = Notification {
                method: "turn/completed".into(),
                params: Some(bad_params),
                extra: Default::default(),
            };
            assert!(validate_turn_completed_event(&notif, "thr-1", "turn-1").is_err());
        }
    }
}
