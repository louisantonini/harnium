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
//!   `thread.forkedFromId == source`, `ephemeral`, `turns`, `status.type`, `model`, `modelProvider`)
//!   and reports `Effect::Edit` (`meta.outcome = "confirmed"`).

use super::events::{DAEMON_SHAPE, daemon_info_json};
use crate::core::{Binding, Implementation, Output, Result, Target, contract::*};
use crate::harnesses::codex::interfaces::daemon::{DaemonClient, Error as DaemonError};
use clap::{Arg, ArgMatches};
use serde_json::{Map, Value, json};
use std::fmt;
use std::path::{Path, PathBuf};

pub const SELECTOR: &str = "thread/fork";

const STRING_SHAPE: Shape = Shape::String;
const NULLABLE_STRING: Shape = Shape::Nullable(&STRING_SHAPE);
const NULLABLE_BOOL: Shape = Shape::Nullable(&Shape::Boolean);

pub const RESPONSE_SHAPE: Shape = Shape::Object(&[
    ("thread_id", Shape::String),
    ("forked_from_id", Shape::String),
    ("parent_thread_id", NULLABLE_STRING),
    ("can_accept_direct_input", NULLABLE_BOOL),
    ("ephemeral", Shape::Boolean),
    ("exclude_turns", Shape::Boolean),
    ("turn_count", Shape::Integer),
    ("turns", Shape::Array(&Shape::Any)),
    ("project", Shape::String),
    ("path", NULLABLE_STRING),
    ("model", Shape::String),
    ("model_provider", Shape::String),
    ("thread_status", Shape::String),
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
    if socket.trim().is_empty() || socket.contains('\0') {
        return Err("invalid `--socket`: must be a non-empty path without NUL bytes".into());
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
    let actual_id = thread
        .get("id")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| {
            SessionForkError::InvalidResponse("thread/read `thread` missing string `id`".into())
        })?;
    if actual_id != request.thread_id {
        return Err(SessionForkError::ThreadIdMismatch {
            expected: request.thread_id.clone(),
            actual: actual_id.to_owned(),
        });
    }
    let cwd = thread
        .get("cwd")
        .and_then(Value::as_str)
        .ok_or_else(|| {
            SessionForkError::InvalidResponse("thread/read `thread` missing string `cwd`".into())
        })?;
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

fn parse_fork_response(
    request: &SessionForkRequest,
    raw: &Value,
) -> std::result::Result<SessionForkOutcome, SessionForkError> {
    let obj = raw
        .as_object()
        .ok_or_else(|| SessionForkError::InvalidResponse("result must be a JSON object".into()))?;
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
    let turns = thread
        .get("turns")
        .and_then(Value::as_array)
        .ok_or_else(|| SessionForkError::InvalidResponse("thread missing `turns` array".into()))?
        .clone();
    let exclude_turns = request.effective_exclude_turns();
    if exclude_turns && !turns.is_empty() {
        return Err(SessionForkError::InvalidResponse(
            "thread/fork returned turns despite `excludeTurns: true`".into(),
        ));
    }
    let project = non_empty_str(thread, "cwd", "thread")?.to_owned();
    let path = nullable_string(thread, "path", "thread")?;
    let status_obj = thread
        .get("status")
        .and_then(Value::as_object)
        .ok_or_else(|| SessionForkError::InvalidResponse("thread missing `status` object".into()))?;
    let thread_status = non_empty_str(status_obj, "type", "thread.status")?.to_owned();

    let model = non_empty_str(obj, "model", "response")?.to_owned();
    let model_provider = non_empty_str(obj, "modelProvider", "response")?.to_owned();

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
    Ok(Output::Json(json!({
        "thread_id": outcome.thread_id,
        "forked_from_id": outcome.forked_from_id,
        "parent_thread_id": outcome.parent_thread_id,
        "can_accept_direct_input": outcome.can_accept_direct_input,
        "ephemeral": outcome.ephemeral,
        "exclude_turns": outcome.exclude_turns,
        "turn_count": outcome.turns.len(),
        "turns": outcome.turns,
        "project": outcome.project,
        "path": outcome.path,
        "model": outcome.model,
        "model_provider": outcome.model_provider,
        "thread_status": outcome.thread_status,
        "daemon": daemon_info_json(client),
    })))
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

    fn sample_fork_response(source_id: &str, fork_id: &str, proj: &str, ephemeral: bool, turns: Value) -> Value {
        json!({
            "thread": {
                "id": fork_id,
                "forkedFromId": source_id,
                "parentThreadId": null,
                "canAcceptDirectInput": true,
                "ephemeral": ephemeral,
                "cwd": proj,
                "path": if ephemeral { Value::Null } else { json!(format!("/tmp/rollout-{fork_id}.jsonl")) },
                "status": { "type": "idle" },
                "turns": turns,
            },
            "model": "gpt-5.4",
            "modelProvider": "local_mock",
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
            "thread_id": FORK_ID,
            "forked_from_id": SRC_ID,
            "parent_thread_id": null,
            "can_accept_direct_input": true,
            "ephemeral": false,
            "exclude_turns": false,
            "turn_count": 1,
            "turns": [{"id": "turn-1"}],
            "project": "/tmp/proj",
            "path": "/tmp/rollout.jsonl",
            "model": "gpt-5.4",
            "model_provider": "local_mock",
            "thread_status": "idle",
            "daemon": daemon,
        });
        assert!(RESPONSE_SHAPE.accepts(&ok));

        let mut bad = ok.clone();
        bad["can_accept_direct_input"] = json!("true");
        assert!(!RESPONSE_SHAPE.accepts(&bad));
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
                "thread/read" => json!({
                    "thread": {
                        "id": SRC_ID,
                        "ephemeral": false,
                        "cwd": proj_clone,
                        "status": { "type": status_type },
                    }
                }),
                "thread/fork" => sample_fork_response(
                    SRC_ID,
                    FORK_ID,
                    &proj_clone,
                    false,
                    json!([{"id": "turn-1", "status": "completed"}]),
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
    }
}
