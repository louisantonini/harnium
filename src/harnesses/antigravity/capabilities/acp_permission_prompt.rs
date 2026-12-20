//! Public typed one-time permission interaction for caller-owned Antigravity ACP prompts.
//!
//! # Security and verification boundary
//!
//! - No automatic grants: every server-initiated `session/request_permission` request is emitted
//!   as a flushed NDJSON `permission_request` event on stdout, and only AFTER emission does this
//!   command wait on stdin for one explicit JSON decision bound to the exact `request_id`,
//!   `session_id`, and `tool_call_id` within `--timeout-ms`.
//! - Premature stdin data buffered before `permission_request` is emitted is rejected fail-closed.
//! - Persistent permission options (`allow_always`, `reject_always`), mismatched IDs, second
//!   permission requests, non-permission client requests, EOF, malformed frames, and timeouts all
//!   refuse the server request with JSON-RPC `-32601` and abort fail-closed.
//! - Live verification covers a one-time denial on an owned ACP prompt.

use super::super::{
    acp_permission_client::{
        ExplicitPermissionDecision, HandledPermission, PermissionClientError,
        PermissionPromptOutcome, prompt_with_one_shot_permission_interaction,
    },
    acp_runtime::AcpSessionRuntime,
    interfaces::acp::{Config, agy_acp_command},
};
use super::{
    acp_permission::{
        PermissionDecision, PermissionOutcome, PermissionRequest, RequestId as PermissionRequestId,
    },
    acp_session::{SessionNewRequest, SessionResumeRequest, WorkspaceFilter},
    acp_turn::{PromptRequest, TurnError, TurnOutcome},
};
use crate::core::{
    Implementation, Operation, Output, Result, Target,
    contract::{Contract, Effect, Response, Shape, option},
};
use clap::{Arg, ArgMatches};
use serde_json::{Value, json};
use std::{
    collections::HashSet,
    io::{self, Write},
    os::fd::{AsRawFd, RawFd},
    path::{Path, PathBuf},
    process::Command,
    time::{Duration, Instant},
};

/// Truthful verification boundary for this public permission interaction capability.
#[allow(dead_code)]
pub const VERIFICATION_SCOPE: &str = "synthetic ACP stdio mock fixtures only (no live Antigravity CLI process, no account/user session access, no automatic grants, no TUI synchrony guarantee)";

/// Maximum allowed explicit permission decision timeout (10 minutes).
pub const MAX_PERMISSION_TIMEOUT_MS: u64 = 600_000;

/// Maximum accepted byte length of one stdin permission decision line.
pub const MAX_DECISION_LINE_BYTES: usize = 64 * 1024;

const BASE_TURN_TIMEOUT: Duration = Duration::from_secs(120);
const STREAM_SHAPE: Shape = Shape::Object(&[("event", Shape::String), ("session_id", Shape::String)]);

const fn acp_stdio_unverified(handler: fn(&ArgMatches) -> Result<Output>) -> Implementation {
    Implementation {
        id: "acp",
        interface: "ACP stdio",
        custom: false,
        target: Target::Library(handler),
        tested: None,
    }
}

pub const INVENTORY: &[Operation] = &[Operation::new(
    "acp.permission.prompt",
    "Submit a caller-owned ACP prompt with one-time explicit stdin permission interaction",
    "agy acp · session/prompt · session/request_permission",
    &[acp_stdio_unverified(run_cli).tested_on("1.5.31","tests/antigravity_control.py","Authenticated ACP force_ask and one-time denial on an owned prompt")],
)
.bind(Contract {
    path: "acp permission prompt",
    args: permission_prompt_args,
    effect: Effect::Intercept,
    response: Response::Stream(STREAM_SHAPE),
})];

fn permission_prompt_args() -> Vec<Arg> {
    vec![
        option("project", "DIR").required(true),
        option("session", "ID"),
        option("text", "TEXT").required(true),
        option("timeout-ms", "MILLISECONDS").required(true),
    ]
}

fn required_arg<'a>(matches: &'a ArgMatches, key: &str) -> Result<&'a str> {
    matches
        .get_one::<String>(key)
        .map(String::as_str)
        .filter(|v| !v.trim().is_empty())
        .ok_or_else(|| format!("missing --{key}").into())
}

pub fn parse_timeout_ms(raw: &str) -> Result<Duration> {
    let ms: u64 = raw
        .trim()
        .parse()
        .map_err(|_| format!("invalid --timeout-ms `{raw}`: expected positive integer"))?;
    if ms == 0 || ms > MAX_PERMISSION_TIMEOUT_MS {
        return Err(format!(
            "--timeout-ms must be between 1 and {MAX_PERMISSION_TIMEOUT_MS}, got {ms}"
        )
        .into());
    }
    Ok(Duration::from_millis(ms))
}

/// Parse one explicit caller-supplied stdin JSON decision line into a strictly bound
/// [`ExplicitPermissionDecision`].
///
/// Required fields:
/// - `request_id`: integer or non-empty string (exact JSON type preserved)
/// - `session_id`: non-empty string
/// - `tool_call_id`: non-empty string
/// - `decision`: one of `"allow_once"`, `"reject_once"`, `"select_once_option"`, `"cancel"`
///
/// Optional/conditional fields:
/// - `option_id`: required non-empty string for `"select_once_option"`, forbidden otherwise.
///
/// Unknown fields and persistent choices (`allow_always`, `reject_always`) fail closed.
pub fn parse_stdin_decision(
    line: &str,
) -> std::result::Result<ExplicitPermissionDecision, PermissionClientError> {
    let trimmed = line.trim();
    if trimmed.is_empty() {
        return Err(PermissionClientError::DecisionInput(
            "empty permission decision line".into(),
        ));
    }
    let value: Value = serde_json::from_str(trimmed).map_err(|err| {
        PermissionClientError::DecisionInput(format!("invalid JSON in permission decision: {err}"))
    })?;
    let obj = value.as_object().ok_or_else(|| {
        PermissionClientError::DecisionInput("permission decision must be a JSON object".into())
    })?;

    for key in obj.keys() {
        if !matches!(
            key.as_str(),
            "request_id" | "session_id" | "tool_call_id" | "decision" | "option_id"
        ) {
            return Err(PermissionClientError::DecisionInput(format!(
                "unexpected field `{key}` in permission decision"
            )));
        }
    }

    let request_id_val = obj.get("request_id").ok_or_else(|| {
        PermissionClientError::DecisionInput("missing required `request_id`".into())
    })?;
    let request_id = PermissionRequestId::from_json(request_id_val)?;

    let session_id = required_json_str(obj, "session_id")?;
    let tool_call_id = required_json_str(obj, "tool_call_id")?;
    let decision_str = required_json_str(obj, "decision")?;

    let decision = match decision_str {
        "allow_once" => {
            reject_unexpected_option_id(obj, decision_str)?;
            PermissionDecision::AllowOnce
        }
        "reject_once" => {
            reject_unexpected_option_id(obj, decision_str)?;
            PermissionDecision::DenyOnce
        }
        "cancel" => {
            reject_unexpected_option_id(obj, decision_str)?;
            PermissionDecision::Cancel
        }
        "select_once_option" => {
            let option_id = required_json_str(obj, "option_id")?;
            PermissionDecision::SelectOnceOption {
                option_id: option_id.to_owned(),
            }
        }
        "allow_always" | "reject_always" => {
            return Err(PermissionClientError::DecisionInput(format!(
                "persistent decision `{decision_str}` is forbidden; only once-only or cancel decisions are allowed"
            )));
        }
        other => {
            return Err(PermissionClientError::DecisionInput(format!(
                "unsupported decision `{other}`; expected `allow_once`, `reject_once`, `select_once_option`, or `cancel`"
            )));
        }
    };

    ExplicitPermissionDecision::new(request_id, session_id, decision)?
        .with_tool_call_id(tool_call_id)
        .map_err(PermissionClientError::Permission)
}

fn required_json_str<'a>(
    obj: &'a serde_json::Map<String, Value>,
    key: &str,
) -> std::result::Result<&'a str, PermissionClientError> {
    obj.get(key)
        .and_then(Value::as_str)
        .filter(|s| !s.trim().is_empty())
        .ok_or_else(|| {
            PermissionClientError::DecisionInput(format!(
                "missing or empty string field `{key}`"
            ))
        })
}

fn reject_unexpected_option_id(
    obj: &serde_json::Map<String, Value>,
    decision: &str,
) -> std::result::Result<(), PermissionClientError> {
    if obj.get("option_id").is_some_and(|v| !v.is_null()) {
        return Err(PermissionClientError::DecisionInput(format!(
            "`option_id` is only permitted with `decision: \"select_once_option\"`, not `{decision}`"
        )));
    }
    Ok(())
}

/// Format an emitted `permission_request` NDJSON event for stdout.
pub fn format_permission_request_event(request: &PermissionRequest, timeout_ms: u64) -> Value {
    let options = request
        .options
        .iter()
        .map(|opt| {
            json!({
                "option_id": opt.option_id,
                "name": opt.name,
                "kind": opt.kind.as_str(),
                "selectable_once": opt.is_selectable_once(),
            })
        })
        .collect::<Vec<_>>();
    json!({
        "event": "permission_request",
        "session_id": request.session_id,
        "request_id": request.request_id.to_json(),
        "tool_call_id": request.tool_call.tool_call_id,
        "tool_call": {
            "tool_call_id": request.tool_call.tool_call_id,
            "title": request.tool_call.title,
            "kind": request.tool_call.kind,
            "status": request.tool_call.status,
            "raw_input": request.tool_call.raw_input,
        },
        "options": options,
        "timeout_ms": timeout_ms,
    })
}

/// Format a `permission_decided` NDJSON event confirming the single handled permission decision.
pub fn format_permission_decided_event(handled: &HandledPermission) -> Value {
    let (outcome, option_id, option_kind) = match &handled.response.outcome {
        PermissionOutcome::Selected { option_id, kind } => (
            "selected",
            Value::String(option_id.clone()),
            Value::String(kind.as_str().to_owned()),
        ),
        PermissionOutcome::Cancelled => ("cancelled", Value::Null, Value::Null),
    };
    json!({
        "event": "permission_decided",
        "session_id": handled.response.session_id,
        "request_id": handled.response.request_id.to_json(),
        "tool_call_id": handled.response.tool_call_id,
        "outcome": outcome,
        "option_id": option_id,
        "option_kind": option_kind,
    })
}

/// Format the terminal `turn_completed` NDJSON event.
pub fn format_turn_completed_event(
    session_id: &str,
    outcome: &PermissionPromptOutcome,
) -> std::result::Result<Value, PermissionClientError> {
    let stop_reason = match &outcome.turn.outcome {
        Some(TurnOutcome::Completed(v)) => v.stop_reason.as_str(),
        Some(TurnOutcome::Cancelled { .. }) => "cancelled",
        _ => {
            return Err(PermissionClientError::Turn(TurnError::MalformedFrame(
                "ACP turn has no successful terminal result".into(),
            )));
        }
    };
    Ok(json!({
        "event": "turn_completed",
        "session_id": session_id,
        "stop_reason": stop_reason,
        "text": outcome.turn.live.agent_text,
        "permission_handled": outcome.handled_permission.is_some(),
    }))
}

fn emit_stream_event(out: &mut dyn Write, event: &Value) -> std::result::Result<(), PermissionClientError> {
    if !STREAM_SHAPE.accepts(event) {
        return Err(PermissionClientError::DecisionInput(
            "internal stream event violated declared output shape".into(),
        ));
    }
    let line = serde_json::to_string(event).map_err(|err| {
        PermissionClientError::DecisionInput(format!("failed to serialize stream event: {err}"))
    })?;
    writeln!(out, "{line}").map_err(|err| {
        PermissionClientError::DecisionInput(format!("failed to write stream event: {err}"))
    })?;
    out.flush().map_err(|err| {
        PermissionClientError::DecisionInput(format!("failed to flush stream event: {err}"))
    })?;
    Ok(())
}

/// Check whether `fd` already has unread bytes queued before the permission request is emitted.
pub(crate) fn has_premature_buffered_input(fd: RawFd) -> bool {
    let mut available: libc::c_int = 0;
    // SAFETY: `FIONREAD` writes an integer byte count into `available` for a valid descriptor.
    let rc = unsafe { libc::ioctl(fd, libc::FIONREAD, &mut available) };
    rc == 0 && available > 0
}

/// Read one newline-delimited decision line from `fd` within `timeout`, never blocking past the
/// deadline and never reading past the first newline.
pub(crate) fn read_decision_line_with_timeout(
    fd: RawFd,
    timeout: Duration,
) -> std::result::Result<String, PermissionClientError> {
    let deadline = Instant::now() + timeout;
    let mut buf = Vec::with_capacity(256);

    loop {
        let now = Instant::now();
        if now >= deadline {
            return Err(PermissionClientError::DecisionTimeout { timeout });
        }
        let remaining = deadline.saturating_duration_since(now);
        let wait_ms = remaining
            .as_millis()
            .clamp(1, i32::MAX as u128) as libc::c_int;

        let mut pfd = libc::pollfd {
            fd,
            events: libc::POLLIN,
            revents: 0,
        };
        // SAFETY: `pfd` points to one valid `pollfd` struct.
        let rc = unsafe { libc::poll(&mut pfd, 1, wait_ms) };
        if rc < 0 {
            let err = io::Error::last_os_error();
            if err.kind() == io::ErrorKind::Interrupted {
                continue;
            }
            return Err(PermissionClientError::DecisionInput(format!(
                "failed to poll stdin for permission decision: {err}"
            )));
        }
        if rc == 0 {
            return Err(PermissionClientError::DecisionTimeout { timeout });
        }
        if (pfd.revents & (libc::POLLERR | libc::POLLNVAL)) != 0 {
            return Err(PermissionClientError::DecisionInput(
                "stdin descriptor error while waiting for permission decision".into(),
            ));
        }

        let mut byte = [0u8; 1];
        // SAFETY: `byte` is a valid 1-byte buffer and `poll` indicated readability or hangup.
        let n = unsafe { libc::read(fd, byte.as_mut_ptr().cast(), 1) };
        if n < 0 {
            let err = io::Error::last_os_error();
            if err.kind() == io::ErrorKind::Interrupted {
                continue;
            }
            return Err(PermissionClientError::DecisionInput(format!(
                "failed to read stdin permission decision: {err}"
            )));
        }
        if n == 0 {
            if buf.is_empty() {
                return Err(PermissionClientError::DecisionInput(
                    "stdin reached EOF before permission decision was received".into(),
                ));
            }
            break;
        }
        if byte[0] == b'\n' {
            break;
        }
        if buf.len() >= MAX_DECISION_LINE_BYTES {
            return Err(PermissionClientError::DecisionInput(format!(
                "permission decision line exceeded {MAX_DECISION_LINE_BYTES} bytes"
            )));
        }
        buf.push(byte[0]);
    }

    String::from_utf8(buf).map_err(|err| {
        PermissionClientError::DecisionInput(format!("permission decision is not valid UTF-8: {err}"))
    })
}

/// Execute a caller-owned ACP `session/prompt` with one-time explicit stdin permission
/// interaction using [`prompt_with_one_shot_permission_interaction`].
pub fn run_interactive_permission_prompt_with_fd(
    runtime: &mut AcpSessionRuntime,
    prompt: &PromptRequest,
    permission_timeout: Duration,
    turn_timeout: Duration,
    stdin_fd: RawFd,
    stdout: &mut dyn Write,
) -> std::result::Result<PermissionPromptOutcome, PermissionClientError> {
    let timeout_ms = permission_timeout.as_millis().min(u64::MAX as u128) as u64;
    let rpc_timeout = turn_timeout.saturating_add(permission_timeout);

    let outcome = prompt_with_one_shot_permission_interaction(
        runtime.client_mut(),
        prompt,
        rpc_timeout,
        |request| {
            if has_premature_buffered_input(stdin_fd) {
                return Err(PermissionClientError::PrematureDecisionInput);
            }
            let event = format_permission_request_event(request, timeout_ms);
            emit_stream_event(stdout, &event)?;
            let line = read_decision_line_with_timeout(stdin_fd, permission_timeout)?;
            parse_stdin_decision(&line)
        },
    )?;

    if let Some(handled) = &outcome.handled_permission {
        let decided_event = format_permission_decided_event(handled);
        emit_stream_event(stdout, &decided_event)?;
    }

    let completed_event = format_turn_completed_event(&prompt.session_id, &outcome)?;
    emit_stream_event(stdout, &completed_event)?;

    Ok(outcome)
}

// AGY substitutes its process cwd for sessions whose stored workspace is missing.
struct NeutralDir(PathBuf);
impl NeutralDir {
    fn create() -> Result<Self> {
        use std::os::unix::fs::DirBuilderExt;
        let stamp = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)?
            .as_nanos();
        let dir =
            std::env::temp_dir().join(format!("harnctl-acp-perm-{}-{stamp}", std::process::id()));
        std::fs::DirBuilder::new().mode(0o700).create(&dir)?;
        Ok(Self(dir))
    }
}
impl Drop for NeutralDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir(&self.0);
    }
}

fn build_workspace_command(project: &str) -> Result<(WorkspaceFilter, Command, NeutralDir)> {
    let path = Path::new(project).canonicalize()?;
    if !path.is_dir() {
        return Err("project is not a directory".into());
    }
    let mut command = agy_acp_command("agy");
    let dir = NeutralDir::create()?;
    command.current_dir(&dir.0);
    Ok((
        WorkspaceFilter::exact(path.to_str().ok_or("non-UTF8 project")?)?,
        command,
        dir,
    ))
}

fn require_session_in_workspace(
    runtime: &mut AcpSessionRuntime,
    workspace: &WorkspaceFilter,
    session_id: &str,
) -> Result<()> {
    let mut seen = HashSet::new();
    let mut cursor = None;
    for _ in 0..32 {
        let page = runtime.session_list_for_workspace(workspace, cursor)?;
        if page.sessions.iter().any(|s| s.session_id == session_id) {
            return Ok(());
        }
        match page.next_cursor {
            None => return Err("session not found in requested project".into()),
            Some(next) if seen.insert(next.clone()) => cursor = Some(next),
            _ => return Err("repeated ACP session cursor".into()),
        }
    }
    Err("session search exceeded page limit".into())
}

fn run_cli(matches: &ArgMatches) -> Result<Output> {
    let project = required_arg(matches, "project")?;
    let text = required_arg(matches, "text")?;
    let permission_timeout = parse_timeout_ms(required_arg(matches, "timeout-ms")?)?;
    let (workspace, cmd, _neutral_dir) = build_workspace_command(project)?;

    let config = Config {
        timeout: BASE_TURN_TIMEOUT.saturating_add(permission_timeout),
        ..Config::default()
    };
    let mut runtime = AcpSessionRuntime::connect(cmd, config)?;

    let session_id = if matches.contains_id("session") {
        let id = required_arg(matches, "session")?;
        require_session_in_workspace(&mut runtime, &workspace, id)?;
        runtime.session_resume(&SessionResumeRequest::new(id, workspace.path()))?;
        id.to_owned()
    } else {
        runtime
            .session_new(&SessionNewRequest::new(workspace.path()))?
            .session_id
    };

    let prompt = PromptRequest::text(&session_id, text)?;
    let stdin = io::stdin();
    let mut stdout = io::stdout().lock();
    run_interactive_permission_prompt_with_fd(
        &mut runtime,
        &prompt,
        permission_timeout,
        BASE_TURN_TIMEOUT,
        stdin.as_raw_fd(),
        &mut stdout,
    )?;

    Ok(Output::Streamed)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_explicit_once_decisions_and_rejects_persistent_or_unknown_fields() {
        let allow = parse_stdin_decision(
            r#"{"request_id":42,"session_id":"sess-1","tool_call_id":"tc-1","decision":"allow_once"}"#,
        )
        .expect("allow_once parses");
        assert_eq!(allow.request_id(), &PermissionRequestId::Integer(42));
        assert_eq!(allow.session_id(), "sess-1");
        assert_eq!(allow.tool_call_id(), Some("tc-1"));
        assert_eq!(allow.decision(), &PermissionDecision::AllowOnce);

        let select = parse_stdin_decision(
            r#"{"request_id":"req-7","session_id":"sess-1","tool_call_id":"tc-2","decision":"select_once_option","option_id":"opt-a"}"#,
        )
        .expect("select_once_option parses");
        assert_eq!(
            select.request_id(),
            &PermissionRequestId::String("req-7".into())
        );
        assert_eq!(
            select.decision(),
            &PermissionDecision::SelectOnceOption {
                option_id: "opt-a".into()
            }
        );

        assert!(matches!(
            parse_stdin_decision(
                r#"{"request_id":1,"session_id":"s","tool_call_id":"t","decision":"allow_always"}"#
            ),
            Err(PermissionClientError::DecisionInput(_))
        ));
        assert!(matches!(
            parse_stdin_decision(
                r#"{"request_id":1,"session_id":"s","tool_call_id":"t","decision":"reject_always"}"#
            ),
            Err(PermissionClientError::DecisionInput(_))
        ));
        assert!(matches!(
            parse_stdin_decision(
                r#"{"request_id":1,"session_id":"s","tool_call_id":"t","decision":"allow_once","auto_grant":true}"#
            ),
            Err(PermissionClientError::DecisionInput(_))
        ));
        assert!(matches!(
            parse_stdin_decision(
                r#"{"request_id":1,"session_id":"s","decision":"allow_once"}"#
            ),
            Err(PermissionClientError::DecisionInput(_))
        ));
        assert!(matches!(
            parse_stdin_decision(
                r#"{"request_id":1,"session_id":"s","tool_call_id":"t","decision":"allow_once","option_id":"opt-1"}"#
            ),
            Err(PermissionClientError::DecisionInput(_))
        ));
    }

    #[test]
    fn timeout_ms_validation_rejects_zero_negative_and_oversized() {
        assert_eq!(parse_timeout_ms("250").unwrap(), Duration::from_millis(250));
        assert!(parse_timeout_ms("0").is_err());
        assert!(parse_timeout_ms("-5").is_err());
        assert!(parse_timeout_ms("600001").is_err());
        assert!(parse_timeout_ms("abc").is_err());
    }
}
