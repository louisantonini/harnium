//! Codex turn start binding for an idle loaded thread via an explicitly targeted local daemon socket (`0.179.0`).
//!
//! Pre-flight guard:
//! - Calls read-only `thread/read` (`includeTurns: false`) over [`DaemonClient`] to confirm exact
//!   thread identity and verify that `thread.status.type == "idle"` (loaded and not currently active
//!   or in `systemError`). Never calls `thread/resume` and never auto-starts a daemon.
//! - Rejects `active` threads before calling `turn/start` because Codex `0.179.0` `turn/start`
//!   internally calls `start_or_steer_turn`, which would silently steer an in-flight turn instead of
//!   starting a new one.
//!
//! Dispatch:
//! - Calls `turn/start` with explicit `threadId`, non-empty text `input`, and optional
//!   `clientUserMessageId` (no `experimentalApi` required, no permission/sandbox overrides).
//! - Strictly validates `TurnStartResponse` (`turn.id` non-empty, `turn.status == "inProgress"`).
//! - Reports `Effect::Submit` (`meta.outcome = "dispatched"`), distinguishing turn start dispatch
//!   from turn completion.

use crate::core::{Binding, Implementation, Output, Result, Target, contract::*};
use crate::harnesses::codex::interfaces::daemon::{DaemonClient, Error as DaemonError};
use clap::{Arg, ArgMatches};
use serde_json::{Map, Value, json};
use std::fmt;

pub const SELECTOR: &str = "turn/start";

const STRING_SHAPE: Shape = Shape::String;
const NULLABLE_STRING: Shape = Shape::Nullable(&STRING_SHAPE);
const DAEMON_SHAPE: Shape = Shape::Object(&[
    ("socket", Shape::String),
    ("version", Shape::String),
    ("user_agent", Shape::String),
    ("codex_home", Shape::String),
    ("platform_family", Shape::String),
    ("platform_os", Shape::String),
]);

const TURN_SHAPE: Shape = Shape::Object(&[("id", Shape::String), ("status", Shape::String)]);

pub const RESPONSE_SHAPE: Shape = Shape::Object(&[
    ("thread_id", Shape::String),
    ("turn_id", Shape::String),
    ("root_turn_id", NULLABLE_STRING),
    ("status", Shape::String),
    ("response", Shape::Object(&[("turn", TURN_SHAPE)])),
    ("daemon", DAEMON_SHAPE),
]);

pub fn arguments() -> Vec<Arg> {
    vec![
        super::socket_arg(),
        super::thread_arg(),
        option("client-message-id", "ID")
            .help("Optional caller-supplied clientUserMessageId for correlation"),
        Arg::new("skill")
            .long("skill")
            .num_args(2)
            .value_names(["NAME", "PATH"])
            .action(clap::ArgAction::Append)
            .help("Request a skill by name and absolute SKILL.md path (repeatable)"),
        positional("INPUT")
            .help("Non-empty prompt text to start the new turn"),
    ]
}

pub const TURN_START: Binding = Binding::new(
    "protocol.turn.start",
    "Start a new conversational turn on an idle loaded thread via an explicitly targeted local daemon socket",
    "client->server turn/start + thread/read · app-server-protocol/src/protocol/common.rs#ClientRequest::TurnStart · app-server-protocol/src/protocol/common.rs#ClientRequest::ThreadRead · app-server-transport/src/transport/unix_socket.rs#start_control_socket_acceptor",
    &Implementation {
        id: "daemon",
        mechanism: crate::core::Mechanism::UnixSocket,
        custom: false,
        target: Target::Socket(SELECTOR),
    },
)
.bind(Contract {
    path: "app-server turn start",
    args: arguments,
    effect: Effect::Submit,
    response: Response::Json(RESPONSE_SHAPE),
});

pub const BINDINGS: &[Binding] = &[
    TURN_START,
    TURN_START.input(
        "protocol.turn.start.skill",
        "skill",
        "Request a discovered skill by name and absolute path. Acceptance alone does not prove delivery. Earlier bodies can remain in thread history.",
        "client->server turn/start · app-server-protocol/src/protocol/v2/turn.rs#UserInput::Skill",
    ),
];

pub fn handles(selector: &str) -> bool {
    selector == SELECTOR
}

/// Explicit `UserInput::Skill` attachment for `turn/start`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SkillInput {
    pub name: String,
    pub path: String,
}

/// Typed `turn/start` request for an idle loaded Codex thread (`TurnStartParams` in `0.179.0`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TurnStartRequest {
    pub thread_id: String,
    pub input: String,
    pub client_user_message_id: Option<String>,
    pub skills: Vec<SkillInput>,
}

impl TurnStartRequest {
    pub fn text(thread_id: impl Into<String>, input: impl Into<String>) -> Self {
        Self {
            thread_id: thread_id.into(),
            input: input.into(),
            client_user_message_id: None,
            skills: Vec::new(),
        }
    }

    pub fn with_client_user_message_id(mut self, id: impl Into<String>) -> Self {
        self.client_user_message_id = Some(id.into());
        self
    }

    pub fn with_skill(mut self, name: impl Into<String>, path: impl Into<String>) -> Self {
        self.skills.push(SkillInput {
            name: name.into(),
            path: path.into(),
        });
        self
    }

    pub fn validate(&self) -> std::result::Result<(), TurnStartError> {
        validate_identifier("thread_id", &self.thread_id)?;
        if self.input.trim().is_empty() {
            return Err(TurnStartError::InvalidInput(
                "turn start text input must not be empty".into(),
            ));
        }
        if self.input.contains('\0') {
            return Err(TurnStartError::InvalidInput(
                "turn start text input must not contain NUL bytes".into(),
            ));
        }
        for skill in &self.skills {
            if skill.name.trim().is_empty() {
                return Err(TurnStartError::InvalidInput(
                    "turn start skill name must not be empty".into(),
                ));
            }
            if skill.name.contains('\0') {
                return Err(TurnStartError::InvalidInput(
                    "turn start skill name must not contain NUL bytes".into(),
                ));
            }
            if skill.path.trim().is_empty() {
                return Err(TurnStartError::InvalidInput(
                    "turn start skill path must not be empty".into(),
                ));
            }
            if skill.path.contains('\0') {
                return Err(TurnStartError::InvalidInput(
                    "turn start skill path must not contain NUL bytes".into(),
                ));
            }
            if !std::path::Path::new(&skill.path).is_absolute() {
                return Err(TurnStartError::InvalidInput(
                    "turn start skill path must be absolute".into(),
                ));
            }
        }
        if let Some(id) = &self.client_user_message_id {
            validate_identifier("client_user_message_id", id)?;
        }
        Ok(())
    }

    pub fn params(&self) -> Value {
        let mut map = Map::new();
        map.insert(
            "threadId".to_string(),
            Value::String(self.thread_id.clone()),
        );
        let mut input_items = vec![json!({
            "type": "text",
            "text": self.input,
            "text_elements": [],
        })];
        for skill in &self.skills {
            input_items.push(json!({
                "type": "skill",
                "name": skill.name,
                "path": skill.path,
            }));
        }
        map.insert("input".to_string(), Value::Array(input_items));
        if let Some(client_id) = &self.client_user_message_id {
            map.insert(
                "clientUserMessageId".to_string(),
                Value::String(client_id.clone()),
            );
        }
        Value::Object(map)
    }
}

/// Outcome of a dispatched `turn/start` on an idle loaded thread.
#[derive(Debug, Clone, PartialEq)]
pub struct TurnStartOutcome {
    pub thread_id: String,
    pub turn_id: String,
    pub root_turn_id: Option<String>,
    pub status: String,
    pub response: Value,
}

/// Errors produced when guarding and executing `turn/start` over [`DaemonClient`].
#[derive(Debug)]
pub enum TurnStartError {
    InvalidIdentifier {
        field: &'static str,
        detail: String,
    },
    InvalidInput(String),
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
    UnexpectedTurnStatus {
        turn_id: String,
        status: String,
    },
    InvalidResponse(String),
    Daemon(DaemonError),
}

impl fmt::Display for TurnStartError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidIdentifier { field, detail } => write!(f, "invalid `{field}`: {detail}"),
            Self::InvalidInput(msg) => write!(f, "invalid turn start input: {msg}"),
            Self::ThreadIdMismatch { expected, actual } => write!(
                f,
                "daemon returned mismatched thread ID: expected `{expected}`, got `{actual}`"
            ),
            Self::ThreadNotLoaded { thread_id } => write!(
                f,
                "thread `{thread_id}` is not loaded on the target daemon; refusing to implicitly resume"
            ),
            Self::ThreadBusy {
                thread_id,
                active_flags,
            } => {
                if active_flags.is_empty() {
                    write!(
                        f,
                        "thread `{thread_id}` already has an active turn; refusing to steer via `turn start`"
                    )
                } else {
                    write!(
                        f,
                        "thread `{thread_id}` already has an active turn (flags: {}); refusing to steer via `turn start`",
                        active_flags.join(", ")
                    )
                }
            }
            Self::ThreadSystemError { thread_id } => write!(
                f,
                "thread `{thread_id}` is in `systemError` state and cannot start a new turn"
            ),
            Self::UnexpectedTurnStatus { turn_id, status } => write!(
                f,
                "turn/start returned unexpected status `{status}` for turn `{turn_id}` (expected `inProgress`)"
            ),
            Self::InvalidResponse(msg) => write!(f, "invalid daemon turn/start response: {msg}"),
            Self::Daemon(err) => write!(f, "{err}"),
        }
    }
}

impl std::error::Error for TurnStartError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Daemon(err) => Some(err),
            _ => None,
        }
    }
}

impl From<DaemonError> for TurnStartError {
    fn from(err: DaemonError) -> Self {
        Self::Daemon(err)
    }
}

fn validate_identifier(
    field: &'static str,
    value: &str,
) -> std::result::Result<(), TurnStartError> {
    if value.is_empty() {
        return Err(TurnStartError::InvalidIdentifier {
            field,
            detail: "must not be empty".into(),
        });
    }
    if value != value.trim()
        || value
            .chars()
            .any(|ch| ch.is_whitespace() || ch.is_control())
    {
        return Err(TurnStartError::InvalidIdentifier {
            field,
            detail: "must not contain whitespace or control characters".into(),
        });
    }
    Ok(())
}

pub fn parse_start_request(matches: &ArgMatches) -> Result<TurnStartRequest> {
    let thread_id = matches
        .get_one::<String>("thread")
        .ok_or("missing --thread THREAD_ID")?;
    let input = matches
        .get_one::<String>("INPUT")
        .ok_or("missing turn start INPUT")?;
    let mut request = TurnStartRequest::text(thread_id.clone(), input.clone());
    if let Some(client_id) = matches.get_one::<String>("client-message-id") {
        request = request.with_client_user_message_id(client_id.clone());
    }
    for mut pair in matches
        .get_occurrences::<String>("skill")
        .into_iter()
        .flatten()
    {
        let name = pair.next().ok_or("missing skill name")?;
        let path = pair.next().ok_or("missing skill path")?;
        request = request.with_skill(name, path);
    }
    request.validate()?;
    Ok(request)
}

pub fn validate_args(selector: &str, matches: &ArgMatches) -> Result<()> {
    if selector != SELECTOR {
        return Err(format!("unsupported daemon turn start selector `{selector}`").into());
    }
    let _ = parse_start_request(matches)?;
    Ok(())
}

/// Guard and dispatch `turn/start` on an idle loaded thread over an explicit [`DaemonClient`].
pub fn start_turn_daemon(
    client: &mut DaemonClient,
    request: &TurnStartRequest,
) -> std::result::Result<TurnStartOutcome, TurnStartError> {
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

    // Dispatch turn/start only after idle loaded state is verified.
    let raw_start = client.request_raw("turn/start", Some(request.params()))?;
    parse_turn_start_response(&request.thread_id, &raw_start)
}

fn ensure_thread_idle_and_loaded(
    expected_thread_id: &str,
    raw: &Value,
) -> std::result::Result<(), TurnStartError> {
    let obj = raw.as_object().ok_or_else(|| {
        TurnStartError::InvalidResponse("thread/read result must be an object".into())
    })?;
    let thread = obj
        .get("thread")
        .and_then(Value::as_object)
        .ok_or_else(|| {
            TurnStartError::InvalidResponse("thread/read result missing `thread` object".into())
        })?;
    let actual_id = thread
        .get("id")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| {
            TurnStartError::InvalidResponse("thread/read `thread` missing string `id`".into())
        })?;
    if actual_id != expected_thread_id {
        return Err(TurnStartError::ThreadIdMismatch {
            expected: expected_thread_id.to_owned(),
            actual: actual_id.to_owned(),
        });
    }
    let status_obj = thread
        .get("status")
        .and_then(Value::as_object)
        .ok_or_else(|| {
            TurnStartError::InvalidResponse("thread/read `thread` missing `status` object".into())
        })?;
    let kind = status_obj
        .get("type")
        .and_then(Value::as_str)
        .ok_or_else(|| {
            TurnStartError::InvalidResponse(
                "thread/read `thread.status` missing string `type`".into(),
            )
        })?;
    match kind {
        "idle" => Ok(()),
        "notLoaded" => Err(TurnStartError::ThreadNotLoaded {
            thread_id: expected_thread_id.to_owned(),
        }),
        "active" => {
            let raw_flags = status_obj
                .get("activeFlags")
                .and_then(Value::as_array)
                .ok_or_else(|| {
                    TurnStartError::InvalidResponse(
                        "thread/read active `thread.status` missing `activeFlags` array".into(),
                    )
                })?;
            let mut active_flags = Vec::with_capacity(raw_flags.len());
            for entry in raw_flags {
                let flag = entry.as_str().ok_or_else(|| {
                    TurnStartError::InvalidResponse(
                        "thread/read `activeFlags` entries must be strings".into(),
                    )
                })?;
                active_flags.push(flag.to_owned());
            }
            Err(TurnStartError::ThreadBusy {
                thread_id: expected_thread_id.to_owned(),
                active_flags,
            })
        }
        "systemError" => Err(TurnStartError::ThreadSystemError {
            thread_id: expected_thread_id.to_owned(),
        }),
        other => Err(TurnStartError::InvalidResponse(format!(
            "unrecognized thread/read `thread.status.type` `{other}`"
        ))),
    }
}

fn parse_turn_start_response(
    thread_id: &str,
    raw: &Value,
) -> std::result::Result<TurnStartOutcome, TurnStartError> {
    let obj = raw.as_object().ok_or_else(|| {
        TurnStartError::InvalidResponse("turn/start result must be an object".into())
    })?;
    let turn = obj.get("turn").and_then(Value::as_object).ok_or_else(|| {
        TurnStartError::InvalidResponse("turn/start result missing `turn` object".into())
    })?;
    let turn_id = turn.get("id").and_then(Value::as_str).ok_or_else(|| {
        TurnStartError::InvalidResponse("turn/start `turn` missing string `id`".into())
    })?;
    validate_identifier("turn.id", turn_id)
        .map_err(|err| TurnStartError::InvalidResponse(err.to_string()))?;

    let status = turn.get("status").and_then(Value::as_str).ok_or_else(|| {
        TurnStartError::InvalidResponse("turn/start `turn` missing string `status`".into())
    })?;
    match status {
        "inProgress" => {}
        "completed" | "interrupted" | "failed" => {
            return Err(TurnStartError::UnexpectedTurnStatus {
                turn_id: turn_id.to_owned(),
                status: status.to_owned(),
            });
        }
        other => {
            return Err(TurnStartError::InvalidResponse(format!(
                "unrecognized turn/start `turn.status` `{other}`"
            )));
        }
    }

    let root_turn_id = match turn.get("rootTurnId") {
        None | Some(Value::Null) => None,
        Some(Value::String(s)) => {
            validate_identifier("turn.rootTurnId", s)
                .map_err(|err| TurnStartError::InvalidResponse(err.to_string()))?;
            Some(s.clone())
        }
        Some(_) => {
            return Err(TurnStartError::InvalidResponse(
                "turn/start `turn.rootTurnId` must be a string or null".into(),
            ));
        }
    };

    Ok(TurnStartOutcome {
        thread_id: thread_id.to_owned(),
        turn_id: turn_id.to_owned(),
        root_turn_id,
        status: status.to_owned(),
        response: raw.clone(),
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
        return Err(format!("unsupported daemon turn start selector `{selector}`").into());
    }
    let request = parse_start_request(matches)?;
    let outcome = start_turn_daemon(client, &request)?;
    Ok(Output::Json(json!({
        "thread_id": outcome.thread_id,
        "turn_id": outcome.turn_id,
        "root_turn_id": outcome.root_turn_id,
        "status": outcome.status,
        "response": outcome.response,
        "daemon": daemon_metadata(client),
    })))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(args: &[&str]) -> Result<ArgMatches> {
        Ok(TURN_START.contract.unwrap().parser().try_get_matches_from(
            std::iter::once("app-server turn start").chain(args.iter().copied()),
        )?)
    }

    #[test]
    fn contract_requires_explicit_socket_thread_and_non_empty_input() {
        assert!(parse(&[]).is_err());
        assert!(parse(&["--socket", "/tmp/d.sock"]).is_err());
        assert!(parse(&["--socket", "/tmp/d.sock", "--thread", "t1"]).is_err());
        assert!(parse(&["--thread", "t1", "hello"]).is_err());

        let ok = parse(&[
            "--socket",
            "/tmp/d.sock",
            "--thread",
            "t1",
            "--client-message-id",
            "msg_1",
            "hello codex",
        ])
        .unwrap();
        let req = parse_start_request(&ok).unwrap();
        assert_eq!(req.thread_id, "t1");
        assert_eq!(req.input, "hello codex");
        assert_eq!(req.client_user_message_id.as_deref(), Some("msg_1"));
        assert!(validate_args(SELECTOR, &ok).is_ok());
        assert_eq!(
            req.params(),
            json!({
                "threadId": "t1",
                "input": [{
                    "type": "text",
                    "text": "hello codex",
                    "text_elements": [],
                }],
                "clientUserMessageId": "msg_1",
            })
        );

        for bad in [
            ["--socket", "/tmp/d.sock", "--thread", "", "hi"],
            ["--socket", "/tmp/d.sock", "--thread", " t1", "hi"],
            ["--socket", "/tmp/d.sock", "--thread", "t1\n", "hi"],
            ["--socket", "/tmp/d.sock", "--thread", "t1", "   "],
            ["--socket", "/tmp/d.sock", "--thread", "t1", "a\0b"],
        ] {
            let m = parse(&bad).unwrap();
            assert!(validate_args(SELECTOR, &m).is_err(), "{bad:?}");
        }

        let bad_client_id = parse(&[
            "--socket",
            "/tmp/d.sock",
            "--thread",
            "t1",
            "--client-message-id",
            "bad id",
            "hi",
        ])
        .unwrap();
        assert!(validate_args(SELECTOR, &bad_client_id).is_err());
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
            Err(TurnStartError::ThreadIdMismatch { .. })
        ));

        let not_loaded = json!({
            "thread": {
                "id": "thr-1",
                "status": { "type": "notLoaded" }
            }
        });
        assert!(matches!(
            ensure_thread_idle_and_loaded("thr-1", &not_loaded),
            Err(TurnStartError::ThreadNotLoaded { .. })
        ));

        let active = json!({
            "thread": {
                "id": "thr-1",
                "status": { "type": "active", "activeFlags": ["waitingOnApproval"] }
            }
        });
        assert!(matches!(
            ensure_thread_idle_and_loaded("thr-1", &active),
            Err(TurnStartError::ThreadBusy { .. })
        ));

        let sys_err = json!({
            "thread": {
                "id": "thr-1",
                "status": { "type": "systemError" }
            }
        });
        assert!(matches!(
            ensure_thread_idle_and_loaded("thr-1", &sys_err),
            Err(TurnStartError::ThreadSystemError { .. })
        ));

        let unknown = json!({
            "thread": {
                "id": "thr-1",
                "status": { "type": "mystery" }
            }
        });
        assert!(matches!(
            ensure_thread_idle_and_loaded("thr-1", &unknown),
            Err(TurnStartError::InvalidResponse(_))
        ));
    }

    #[test]
    fn response_parser_requires_in_progress_and_valid_ids() {
        let ok = json!({
            "turn": {
                "id": "turn-1",
                "clientTurnId": "client-1",
                "rootTurnId": "turn-1",
                "status": "inProgress",
                "items": [],
                "itemsView": "notLoaded",
                "error": null,
                "startedAt": 1700000000,
                "completedAt": null,
                "durationMs": null
            }
        });
        let parsed = parse_turn_start_response("thr-1", &ok).unwrap();
        assert_eq!(parsed.thread_id, "thr-1");
        assert_eq!(parsed.turn_id, "turn-1");
        assert_eq!(parsed.root_turn_id.as_deref(), Some("turn-1"));
        assert_eq!(parsed.status, "inProgress");
        assert_eq!(parsed.response, ok);

        // Absent optional fields remain absent in `response.turn` (never synthesized).
        let ok_minimal = json!({
            "turn": {
                "id": "turn-2",
                "items": [],
                "status": "inProgress"
            }
        });
        let parsed_minimal = parse_turn_start_response("thr-1", &ok_minimal).unwrap();
        assert_eq!(parsed_minimal.root_turn_id, None);
        assert_eq!(parsed_minimal.response, ok_minimal);
        assert!(parsed_minimal.response["turn"].get("rootTurnId").is_none());
        assert!(parsed_minimal.response["turn"].get("itemsView").is_none());
        assert!(parsed_minimal.response["turn"].get("clientTurnId").is_none());
        assert!(parsed_minimal.response["turn"].get("startedAt").is_none());

        let ok_null_root = json!({
            "turn": {
                "id": "turn-2b",
                "rootTurnId": null,
                "status": "inProgress"
            }
        });
        let parsed2 = parse_turn_start_response("thr-1", &ok_null_root).unwrap();
        assert_eq!(parsed2.root_turn_id, None);
        assert_eq!(parsed2.response, ok_null_root);
        assert_eq!(
            parsed2.response["turn"].get("rootTurnId"),
            Some(&Value::Null)
        );

        let completed = json!({
            "turn": {
                "id": "turn-3",
                "status": "completed"
            }
        });
        assert!(matches!(
            parse_turn_start_response("thr-1", &completed),
            Err(TurnStartError::UnexpectedTurnStatus { .. })
        ));

        let empty_id = json!({
            "turn": {
                "id": "",
                "status": "inProgress"
            }
        });
        assert!(matches!(
            parse_turn_start_response("thr-1", &empty_id),
            Err(TurnStartError::InvalidResponse(_))
        ));

        let bad_root = json!({
            "turn": {
                "id": "turn-4",
                "rootTurnId": "",
                "status": "inProgress"
            }
        });
        assert!(matches!(
            parse_turn_start_response("thr-1", &bad_root),
            Err(TurnStartError::InvalidResponse(_))
        ));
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
            "turn_id": "turn-1",
            "root_turn_id": "turn-1",
            "status": "inProgress",
            "response": {
                "turn": {
                    "id": "turn-1",
                    "rootTurnId": "turn-1",
                    "status": "inProgress",
                    "items": [],
                    "itemsView": "notLoaded"
                }
            },
            "daemon": daemon,
        });
        assert!(RESPONSE_SHAPE.accepts(&ok));

        let ok_null_root = json!({
            "thread_id": "thr-1",
            "turn_id": "turn-1",
            "root_turn_id": null,
            "status": "inProgress",
            "response": {
                "turn": {
                    "id": "turn-1",
                    "status": "inProgress"
                }
            },
            "daemon": daemon,
        });
        assert!(RESPONSE_SHAPE.accepts(&ok_null_root));

        let bad = json!({
            "thread_id": "thr-1",
            "turn_id": "turn-1",
            "root_turn_id": 123,
            "status": "inProgress",
            "response": {
                "turn": {
                    "id": "turn-1",
                    "status": "inProgress"
                }
            },
            "daemon": daemon,
        });
        assert!(!RESPONSE_SHAPE.accepts(&bad));

        let missing_response = json!({
            "thread_id": "thr-1",
            "turn_id": "turn-1",
            "root_turn_id": "turn-1",
            "status": "inProgress",
            "daemon": daemon,
        });
        assert!(!RESPONSE_SHAPE.accepts(&missing_response));
    }

    #[test]
    fn turn_start_request_with_skill_serializes_and_validates() {
        let req = TurnStartRequest::text("thr-1", "hello")
            .with_skill("my-skill", "/tmp/project/.codex/skills/my-skill/SKILL.md");
        assert!(req.validate().is_ok());
        let params = req.params();
        assert_eq!(
            params["input"],
            json!([
                {
                    "type": "text",
                    "text": "hello",
                    "text_elements": [],
                },
                {
                    "type": "skill",
                    "name": "my-skill",
                    "path": "/tmp/project/.codex/skills/my-skill/SKILL.md",
                }
            ])
        );

        let rel =
            TurnStartRequest::text("thr-1", "hello").with_skill("my-skill", "relative/SKILL.md");
        assert!(rel.validate().is_err());

        let empty_name =
            TurnStartRequest::text("thr-1", "hello").with_skill("  ", "/tmp/project/SKILL.md");
        assert!(empty_name.validate().is_err());
    }

    #[test]
    fn skill_arguments_are_complete_pairs() {
        let cmd = clap::Command::new("start").args(arguments());
        let base = [
            "start",
            "--socket",
            "/tmp/s.sock",
            "--thread",
            "thr-1",
            "hello",
        ];
        assert!(
            cmd.clone()
                .try_get_matches_from(base.into_iter().chain(["--skill", "name"]))
                .is_err()
        );
        let args = cmd
            .try_get_matches_from(base.into_iter().chain([
                "--skill",
                "one",
                "/tmp/one/SKILL.md",
                "--skill",
                "two",
                "/tmp/two/SKILL.md",
            ]))
            .unwrap();
        let parsed = parse_start_request(&args).unwrap();
        assert_eq!(parsed.skills.len(), 2);
        assert_eq!(parsed.skills[0].name, "one");
        assert_eq!(parsed.skills[1].path, "/tmp/two/SKILL.md");
    }
}
