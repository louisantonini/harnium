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
    interfaces::acp::Config,
};
use super::{
    acp::{optional_session_arg, project_args, prompt_text_arg, turn_option_args},
    acp_permission::{
        PermissionDecision, PermissionOutcome, PermissionRequest, RequestId as PermissionRequestId,
    },
    acp_session::{SessionConfigOption, SessionNewRequest, SessionResumeRequest, WorkspaceFilter},
    acp_turn::{ContentBlock, PromptRequest, SessionUpdate, TurnError, TurnOutcome, TurnSummary},
};
use crate::core::{
    Binding, Output, Result, Target,
    contract::{Contract, Effect, Response, Shape, option},
};
use clap::Arg;
use crate::core::Inputs;
use serde_json::{Map, Value, json};
use std::{
    collections::HashSet,
    io::{self, Write},
    os::fd::{AsRawFd, RawFd},
    time::{Duration, Instant},
};

/// Maximum allowed explicit permission decision timeout (10 minutes).
pub const MAX_PERMISSION_TIMEOUT_MS: u64 = 600_000;

/// Maximum accepted byte length of one stdin permission decision line.
pub const MAX_DECISION_LINE_BYTES: usize = 64 * 1024;

/// Maximum inbound notifications buffered during one interactive prompt turn.
pub const PROMPT_MAX_NOTIFICATIONS: usize = 4096;

const BASE_TURN_TIMEOUT: Duration = Duration::from_secs(120);
const STREAM_SHAPE: Shape =
    Shape::Object(&[("event", Shape::String), ("session_id", Shape::String)]);


pub const BINDINGS: &[Binding] = &[Binding::new(
    "permission.prompt",
    "Submit a caller-owned ACP prompt with one-time explicit stdin permission interaction",
    &Target::WithStreams(run),
)
.bind(Contract {
    path: "acp permission prompt",
    args: permission_prompt_args,
    effect: Effect::Intercept,
    response: Response::Stream(STREAM_SHAPE),
})];

fn permission_prompt_args() -> Vec<Arg> {
    let mut args = project_args();
    args.extend([
        optional_session_arg(),
        prompt_text_arg(),
        option("timeout-ms", "MILLISECONDS")
            .required(true)
            .help("Positive integer milliseconds (1 to 600000) to wait on stdin for one once-only JSON decision after emitting `permission_request` (fails closed on timeout or persistent choices)"),
    ]);
    args.extend(turn_option_args());
    args
}

fn required_arg<'a>(matches: &'a Inputs, key: &str) -> Result<&'a str> {
    matches
        .text(key)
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
            PermissionClientError::DecisionInput(format!("missing or empty string field `{key}`"))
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

/// Format a native ACP `toolCall` / `tool_call` / `tool_call_update` payload without dropping
/// optional fields or nested metadata.
pub(super) fn format_tool_call_payload(raw: &Value, tool_call_id: &str) -> Value {
    let obj = raw.as_object();
    let get = |key: &str| obj.and_then(|m| m.get(key)).cloned().unwrap_or(Value::Null);
    let mut map = Map::new();
    map.insert("tool_call_id".into(), Value::String(tool_call_id.to_owned()));
    map.insert("session_update".into(), get("sessionUpdate"));
    map.insert("name".into(), get("name"));
    map.insert("title".into(), get("title"));
    map.insert("kind".into(), get("kind"));
    map.insert("status".into(), get("status"));
    map.insert("args".into(), get("args"));
    map.insert("raw_input".into(), get("rawInput"));
    map.insert("raw_output".into(), get("rawOutput"));
    map.insert("locations".into(), get("locations"));
    map.insert("content".into(), get("content"));
    map.insert("meta".into(), get("_meta"));
    if let Some(m) = obj {
        let mut extra = Map::new();
        for (k, v) in m {
            if !matches!(
                k.as_str(),
                "toolCallId"
                    | "sessionUpdate"
                    | "name"
                    | "title"
                    | "kind"
                    | "status"
                    | "args"
                    | "rawInput"
                    | "rawOutput"
                    | "locations"
                    | "content"
                    | "_meta"
            ) {
                extra.insert(k.clone(), v.clone());
            }
        }
        if !extra.is_empty() {
            map.insert("extra".into(), Value::Object(extra));
        }
    }
    Value::Object(map)
}

/// Format a sanitized ACP `tool_call` / `tool_call_update` summary for `turn_completed`,
/// stripping protected tool payloads and sensitive nested fields while recording explicit omissions.
fn format_sanitized_tool_call_summary(raw: &Value, tool_call_id: &str) -> Value {
    let (safe, redacted_fields) = super::acp::redact::redact_tool_fields(raw);
    let get = |key: &str| safe.get(key).cloned().unwrap_or(Value::Null);
    let mut map = Map::new();
    map.insert("tool_call_id".into(), Value::String(tool_call_id.to_owned()));
    map.insert("session_update".into(), get("sessionUpdate"));
    map.insert("name".into(), get("name"));
    map.insert("kind".into(), get("kind"));
    map.insert("status".into(), get("status"));
    map.insert("meta".into(), get("_meta"));
    let mut extra = Map::new();
    for (k, v) in &safe {
        if !matches!(
            k.as_str(),
            "toolCallId" | "sessionUpdate" | "name" | "kind" | "status" | "_meta"
        ) {
            extra.insert(k.clone(), v.clone());
        }
    }
    if !extra.is_empty() {
        map.insert("extra".into(), Value::Object(extra));
    }
    map.insert("redacted".into(), Value::Bool(!redacted_fields.is_empty()));
    map.insert("redacted_fields".into(), json!(redacted_fields));
    Value::Object(map)
}

fn format_usage_update_payload(u: &super::acp_turn::UsageUpdate) -> Map<String, Value> {
    let (safe, _) = super::acp::redact::sanitize_json(&u.raw);
    let mut map = Map::new();
    map.insert("used".into(), u.used.map(Value::from).unwrap_or(Value::Null));
    map.insert("size".into(), u.size.map(Value::from).unwrap_or(Value::Null));
    map.insert(
        "cost".into(),
        u.cost
            .as_ref()
            .map(|c| json!({"amount": c.amount, "currency": c.currency}))
            .unwrap_or(Value::Null),
    );
    map.insert(
        "meta".into(),
        safe.get("_meta").cloned().unwrap_or(Value::Null),
    );
    map
}

fn content_block_type(block: &ContentBlock) -> &str {
    match block {
        ContentBlock::Text { .. } => "text",
        ContentBlock::Image { .. } => "image",
        ContentBlock::ResourceLink { .. } => "resource_link",
        ContentBlock::Resource { .. } => "resource",
        ContentBlock::Other { block_type, .. } => block_type.as_str(),
    }
}

/// Format all observable `session/update` notifications and terminal `PromptResponse` metadata
/// for a completed ACP turn, preserving chronological order and excluding raw hidden reasoning.
pub(super) fn format_turn_summary_fields(
    session_id: &str,
    turn: &TurnSummary,
    settings: Option<&Value>,
) -> std::result::Result<Map<String, Value>, TurnError> {
    let (stop_reason, response) = match &turn.outcome {
        Some(TurnOutcome::Completed(v)) => (v.stop_reason.as_str(), Some(v)),
        Some(TurnOutcome::Cancelled { response, .. }) => ("cancelled", response.as_ref()),
        _ => {
            return Err(TurnError::MalformedFrame(
                "ACP turn has no successful terminal result".into(),
            ));
        }
    };

    let mut updates = Vec::with_capacity(turn.live.updates.len());
    let mut tool_calls = Vec::new();
    let mut usage_updates = Vec::new();
    let mut thought_chunks_omitted: usize = 0;
    let mut thought_bytes_omitted: usize = 0;

    for (idx, update) in turn.live.updates.iter().enumerate() {
        match update {
            SessionUpdate::AgentMessageChunk(block) => {
                updates.push(json!({
                    "index": idx,
                    "session_update": "agent_message_chunk",
                    "content": super::acp::redact::sanitize_json(&block.to_json()).0,
                }));
            }
            SessionUpdate::UserMessageChunk(block) => {
                updates.push(json!({
                    "index": idx,
                    "session_update": "user_message_chunk",
                    "content": super::acp::redact::sanitize_json(&block.to_json()).0,
                }));
            }
            SessionUpdate::AgentThoughtChunk(block) => {
                let bytes = block.as_text().map_or(0, str::len);
                thought_chunks_omitted += 1;
                thought_bytes_omitted = thought_bytes_omitted.saturating_add(bytes);
                updates.push(json!({
                    "index": idx,
                    "session_update": "agent_thought_chunk",
                    "redacted": true,
                    "reason": "hidden_reasoning",
                    "content_type": content_block_type(block),
                    "text_bytes": bytes,
                }));
            }
            SessionUpdate::CurrentModeUpdate { current_mode_id } => {
                updates.push(json!({
                    "index": idx,
                    "session_update": "current_mode_update",
                    "current_mode_id": current_mode_id,
                }));
            }
            SessionUpdate::UsageUpdate(u) => {
                let mut entry = format_usage_update_payload(u);
                entry.insert("index".into(), json!(idx));
                entry.insert(
                    "session_update".into(),
                    Value::String("usage_update".into()),
                );
                let val = Value::Object(entry);
                updates.push(val.clone());
                usage_updates.push(val);
            }
            SessionUpdate::ToolCall {
                tool_call_id, raw, ..
            }
            | SessionUpdate::ToolCallUpdate {
                tool_call_id, raw, ..
            } => {
                let mut val = format_sanitized_tool_call_summary(raw, tool_call_id);
                if let Some(obj) = val.as_object_mut() {
                    obj.insert("index".into(), json!(idx));
                }
                updates.push(val.clone());
                tool_calls.push(val);
            }
            SessionUpdate::Other { kind, raw } => {
                let (safe, redacted_fields) = super::acp::redact::sanitize_update(raw, kind);
                let mut entry = json!({
                    "index": idx,
                    "session_update": kind,
                    "payload": safe,
                });
                if !redacted_fields.is_empty() {
                    entry["redacted"] = json!(true);
                    entry["redacted_fields"] = json!(redacted_fields);
                }
                updates.push(entry);
            }
        }
    }

    let usage = response
        .and_then(|r| r.usage.as_ref())
        .map(|u| super::acp::redact::sanitize_json(&u.raw).0)
        .unwrap_or(Value::Null);
    let meta = response
        .and_then(|r| r.meta.as_ref())
        .map(|m| super::acp::redact::sanitize_json(&Value::Object(m.clone())).0)
        .unwrap_or(Value::Null);

    let mut out = Map::new();
    out.insert("event".into(), Value::String("turn_completed".into()));
    out.insert("session_id".into(), Value::String(session_id.to_owned()));
    out.insert("stop_reason".into(), Value::String(stop_reason.to_owned()));
    out.insert("text".into(), Value::String(turn.live.agent_text.clone()));
    out.insert(
        "settings".into(),
        settings.cloned().unwrap_or_else(|| json!({})),
    );
    out.insert("usage".into(), usage);
    out.insert("meta".into(), meta);
    out.insert("updates".into(), Value::Array(updates));
    out.insert("tool_calls".into(), Value::Array(tool_calls));
    out.insert("usage_updates".into(), Value::Array(usage_updates));
    out.insert(
        "omitted".into(),
        json!({
            "agent_thought_chunk": {
                "omitted": thought_chunks_omitted > 0,
                "count": thought_chunks_omitted,
                "bytes": thought_bytes_omitted,
                "reason": "hidden_reasoning",
            }
        }),
    );
    Ok(out)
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
                "meta": opt.meta.as_ref().map(|m| Value::Object(m.clone())).unwrap_or(Value::Null),
            })
        })
        .collect::<Vec<_>>();
    json!({
        "event": "permission_request",
        "session_id": request.session_id,
        "request_id": request.request_id.to_json(),
        "tool_call_id": request.tool_call.tool_call_id,
        "tool_call": format_tool_call_payload(&request.tool_call.raw, &request.tool_call.tool_call_id),
        "options": options,
        "timeout_ms": timeout_ms,
        "meta": request.meta.as_ref().map(|m| Value::Object(m.clone())).unwrap_or(Value::Null),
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
        "meta": handled.response.meta.as_ref().map(|m| Value::Object(m.clone())).unwrap_or(Value::Null),
    })
}

/// Format the terminal `turn_completed` NDJSON event.
pub fn format_turn_completed_event(
    session_id: &str,
    outcome: &PermissionPromptOutcome,
    settings: Option<&Value>,
) -> std::result::Result<Value, PermissionClientError> {
    let mut fields = format_turn_summary_fields(session_id, &outcome.turn, settings)?;
    fields.insert(
        "permission_handled".into(),
        Value::Bool(outcome.handled_permission.is_some()),
    );
    Ok(Value::Object(fields))
}

fn emit_stream_event(
    out: &mut dyn Write,
    event: &Value,
) -> std::result::Result<(), PermissionClientError> {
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
        let wait_ms = remaining.as_millis().clamp(1, i32::MAX as u128) as libc::c_int;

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
        PermissionClientError::DecisionInput(format!(
            "permission decision is not valid UTF-8: {err}"
        ))
    })
}

fn exchange_decision(
    input: RawFd,
    output: &mut dyn Write,
    timeout: Duration,
    request: &PermissionRequest,
) -> std::result::Result<ExplicitPermissionDecision, PermissionClientError> {
    if has_premature_buffered_input(input) {
        return Err(PermissionClientError::PrematureDecisionInput);
    }
    let timeout_ms = timeout.as_millis().min(u64::MAX as u128) as u64;
    emit_stream_event(output, &format_permission_request_event(request, timeout_ms))?;
    parse_stdin_decision(&read_decision_line_with_timeout(input, timeout)?)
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
    settings: Option<&Value>,
) -> std::result::Result<PermissionPromptOutcome, PermissionClientError> {
    let rpc_timeout = turn_timeout.saturating_add(permission_timeout);

    let outcome = prompt_with_one_shot_permission_interaction(
        runtime.client_mut(),
        prompt,
        rpc_timeout,
        |request| exchange_decision(stdin_fd, stdout, permission_timeout, request),
    )?;

    if outcome
        .result
        .get("sessionId")
        .is_some_and(|v| v != &prompt.session_id)
    {
        return Err(PermissionClientError::Turn(TurnError::MalformedFrame(
            "session/prompt result sessionId mismatch".into(),
        )));
    }

    if let Some(handled) = &outcome.handled_permission {
        let decided_event = format_permission_decided_event(handled);
        emit_stream_event(stdout, &decided_event)?;
    }

    let completed_event = format_turn_completed_event(&prompt.session_id, &outcome, settings)?;
    emit_stream_event(stdout, &completed_event)?;

    Ok(outcome)
}

fn configure_session_options(
    runtime: &mut AcpSessionRuntime,
    id: &str,
    mut options: Vec<SessionConfigOption>,
    matches: &Inputs,
) -> Result<Value> {
    let mut applied = json!({});
    // Model changes can replace both the allowed levels and the default effort.
    for (input, key) in [
        ("model", "model"),
        ("effort", "thought_level"),
        ("mode", "mode"),
    ] {
        let Some(raw) = matches.text(input).map(String::as_str) else {
            continue;
        };
        if raw.trim().is_empty() {
            return Err(format!("missing --{input}").into());
        }
        let mut matching = options.iter().filter(|o| o.id == key);
        let option = matching
            .next()
            .ok_or_else(|| format!("ACP did not advertise {key}"))?;
        if matching.next().is_some()
            || !option
                .options
                .as_ref()
                .and_then(|v| v.as_array())
                .is_some_and(|choices| choices.iter().any(|entry| entry["value"] == raw))
        {
            return Err(format!("unavailable or ambiguous ACP --{input} value").into());
        }
        let reply = runtime.client_mut().request(
            "session/set_config_option",
            Some(json!({"sessionId": id, "configId": key, "value": raw})),
        )?;
        options = reply["configOptions"]
            .as_array()
            .ok_or("missing ACP config readback")?
            .iter()
            .map(SessionConfigOption::from_json)
            .collect::<std::result::Result<_, _>>()?;
        applied[key] = json!(raw);
        for (k, v) in applied.as_object().unwrap() {
            let mut matching = options.iter().filter(|o| &o.id == k);
            if matching.next().and_then(|o| o.current_value.as_ref()) != Some(v)
                || matching.next().is_some()
            {
                return Err(format!("ACP did not confirm {k}").into());
            }
        }
    }
    Ok(applied)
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

fn run(matches: &Inputs, streams: &mut crate::core::Streams<'_>) -> Result<Output> {
    let project = required_arg(matches, "project")?;
    let text = required_arg(matches, "text")?;
    let permission_timeout = parse_timeout_ms(required_arg(matches, "timeout-ms")?)?;
    let (workspace, cmd) = super::acp::workspace_command(project)?;

    let config = Config {
        timeout: BASE_TURN_TIMEOUT.saturating_add(permission_timeout),
        max_notifications: PROMPT_MAX_NOTIFICATIONS,
        ..Config::default()
    };
    let mut runtime = AcpSessionRuntime::connect(cmd, config)?;

    let (session_id, config_options) = if matches.contains("session") {
        let id = required_arg(matches, "session")?;
        require_session_in_workspace(&mut runtime, &workspace, id)?;
        let resumed = runtime.session_resume(&SessionResumeRequest::new(id, workspace.path()))?;
        (id.to_owned(), resumed.config_options)
    } else {
        let created = runtime.session_new(&SessionNewRequest::new(workspace.path()))?;
        (created.session_id, created.config_options)
    };

    let settings = configure_session_options(
        &mut runtime,
        &session_id,
        config_options.unwrap_or_default(),
        matches,
    )?;

    runtime.client_mut().drain_notifications();
    let _ = runtime.client_mut().take_dropped_notifications();

    let prompt = PromptRequest::text(&session_id, text)?;

    run_interactive_permission_prompt_with_fd(
        &mut runtime,
        &prompt,
        permission_timeout,
        BASE_TURN_TIMEOUT,
        streams.input.ok_or("missing input")?.as_raw_fd(),
        streams.output,
        Some(&settings),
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
            parse_stdin_decision(r#"{"request_id":1,"session_id":"s","decision":"allow_once"}"#),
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

    #[test]
    fn exchanges_permission_over_caller_socket() {
        use std::{io::{BufRead, BufReader}, os::unix::net::UnixStream};
        let request = PermissionRequest::from_jsonrpc_request(&json!({
            "jsonrpc":"2.0", "id":42, "method":"session/request_permission",
            "params":{"sessionId":"sess-1", "toolCall":{"toolCallId":"tc-1","title":"test"},
                      "options":[{"optionId":"yes","name":"Allow","kind":"allow_once"}]}
        })).unwrap();
        let (mut client, mut peer) = UnixStream::pair().unwrap();
        let timeout = Duration::from_secs(3);
        peer.set_read_timeout(Some(timeout)).unwrap();
        let responder = std::thread::spawn(move || {
            let mut line = String::new();
            BufReader::new(&peer).read_line(&mut line).unwrap();
            let frame: Value = serde_json::from_str(&line).unwrap();
            let reply = json!({"request_id":frame["request_id"], "session_id":frame["session_id"],
                               "tool_call_id":frame["tool_call_id"], "decision":"allow_once"});
            writeln!(peer, "{reply}").unwrap();
        });
        let result = exchange_decision(client.as_raw_fd(), &mut client, timeout, &request).unwrap();
        responder.join().unwrap();
        assert_eq!(result.decision(), &PermissionDecision::AllowOnce);
    }

    #[test]
    fn formats_permission_request_with_full_tool_call_options_meta_and_redacts_thoughts() {
        use super::super::acp_turn::{RequestId as TurnRequestId, TurnAggregator};

        let req = PermissionRequest::from_jsonrpc_request(&json!({
            "jsonrpc": "2.0",
            "id": "req-9",
            "method": "session/request_permission",
            "params": {
                "sessionId": "sess-9",
                "toolCall": {
                    "sessionUpdate": "tool_call",
                    "toolCallId": "tc-9",
                    "name": "write_file",
                    "title": "Edit f.txt",
                    "kind": "edit",
                    "status": "pending",
                    "args": {"Path": "/tmp/f.txt"},
                    "rawInput": {"Path": "/tmp/f.txt"},
                    "rawOutput": {"ok": false},
                    "locations": [{"path": "/tmp/f.txt", "line": 4}],
                    "content": [{"type": "diff", "path": "/tmp/f.txt", "newText": "hi"}],
                    "_meta": {"autoReview": {"approved": false}}
                },
                "options": [
                    {"optionId": "allow", "name": "Allow", "kind": "allow_once", "_meta": {"scope": "once"}},
                    {"optionId": "deny", "name": "Deny", "kind": "reject_once"}
                ],
                "_meta": {"antigravity": {"autoReview": {"trigger": "hook"}}}
            }
        }))
        .unwrap();

        let event = format_permission_request_event(&req, 5000);
        assert_eq!(event["meta"]["antigravity"]["autoReview"]["trigger"], "hook");
        assert_eq!(event["tool_call"]["name"], "write_file");
        assert_eq!(event["tool_call"]["locations"][0]["line"], 4);
        assert_eq!(event["tool_call"]["content"][0]["type"], "diff");
        assert_eq!(event["tool_call"]["raw_output"]["ok"], false);
        assert_eq!(event["tool_call"]["meta"]["autoReview"]["approved"], false);
        assert_eq!(event["options"][0]["meta"]["scope"], "once");
        assert!(event["options"][1]["meta"].is_null());

        let mut agg = TurnAggregator::for_prompt("sess-9", TurnRequestId::Integer(1)).unwrap();
        agg.ingest_frame(&json!({
            "jsonrpc": "2.0",
            "method": "session/update",
            "params": {
                "sessionId": "sess-9",
                "update": {"sessionUpdate": "agent_thought_chunk", "content": {"type": "text", "text": "HIDDEN_SECRET_THOUGHT"}}
            }
        }))
        .unwrap();
        agg.ingest_frame(&json!({
            "jsonrpc": "2.0",
            "method": "session/update",
            "params": {
                "sessionId": "sess-9",
                "update": {"sessionUpdate": "usage_update", "used": 10, "size": 100, "cost": {"amount": 0.01, "currency": "USD"}, "_meta": {"antigravity": {"turnUsage": {"totalTokens": 10}}}}
            }
        }))
        .unwrap();
        agg.ingest_frame(&json!({
            "jsonrpc": "2.0",
            "method": "session/update",
            "params": {
                "sessionId": "sess-9",
                "update": {"sessionUpdate": "tool_call", "toolCallId": "tc-9", "name": "write_file", "status": "completed", "locations": [{"path": "/tmp/f.txt"}]}
            }
        }))
        .unwrap();
        agg.ingest_frame(&json!({
            "jsonrpc": "2.0",
            "method": "session/update",
            "params": {
                "sessionId": "sess-9",
                "update": {"sessionUpdate": "agent_message_chunk", "content": {"type": "text", "text": "done"}}
            }
        }))
        .unwrap();
        agg.ingest_frame(&json!({
            "jsonrpc": "2.0",
            "id": 1,
            "result": {"stopReason": "end_turn", "usage": {"inputTokens": 4, "outputTokens": 6, "totalTokens": 10}, "_meta": {"trace": "t1"}}
        }))
        .unwrap();

        let summary = agg.into_summary();
        let outcome = PermissionPromptOutcome {
            result: json!({"stopReason": "end_turn"}),
            turn: summary,
            handled_permission: None,
        };
        let completed = format_turn_completed_event(
            "sess-9",
            &outcome,
            Some(&json!({"model": "gemini-4-hydrogen"})),
        )
        .unwrap();
        let serialized = completed.to_string();
        assert!(!serialized.contains("HIDDEN_SECRET_THOUGHT"));
        assert!(!serialized.contains("/tmp/f.txt"));
        assert_eq!(completed["settings"]["model"], "gemini-4-hydrogen");
        assert_eq!(completed["usage"]["totalTokens"], 10);
        assert_eq!(completed["meta"]["trace"], "t1");
        assert_eq!(completed["omitted"]["agent_thought_chunk"]["omitted"], true);
        assert_eq!(completed["omitted"]["agent_thought_chunk"]["count"], 1);
        assert_eq!(completed["omitted"]["agent_thought_chunk"]["bytes"], 21);
        assert_eq!(completed["updates"][0]["redacted"], true);
        assert_eq!(completed["updates"][0]["reason"], "hidden_reasoning");
        assert_eq!(completed["updates"][1]["session_update"], "usage_update");
        assert_eq!(completed["updates"][1]["cost"]["currency"], "USD");
        assert_eq!(completed["updates"][2]["session_update"], "tool_call");
        assert_eq!(completed["updates"][2]["redacted"], true);
        assert_eq!(completed["updates"][2]["redacted_fields"], json!(["locations"]));
        assert!(completed["updates"][2].get("locations").is_none());
        assert_eq!(completed["updates"][3]["content"]["text"], "done");
        assert_eq!(completed["tool_calls"].as_array().unwrap().len(), 1);
        assert_eq!(completed["tool_calls"][0]["redacted"], true);
        assert_eq!(completed["tool_calls"][0]["redacted_fields"], json!(["locations"]));
        assert_eq!(completed["usage_updates"].as_array().unwrap().len(), 1);
    }

    #[test]
    fn turn_summary_sanitizes_tool_call_and_update_nested_secrets_while_keeping_safe_data() {
        use super::super::acp_turn::{RequestId as TurnRequestId, TurnAggregator};

        let mut agg = TurnAggregator::for_prompt("sess-tc", TurnRequestId::Integer(1)).unwrap();
        agg.ingest_frame(&json!({
            "jsonrpc": "2.0",
            "method": "session/update",
            "params": {
                "sessionId": "sess-tc",
                "update": {
                    "sessionUpdate": "tool_call",
                    "toolCallId": "tc-1",
                    "name": "read_file",
                    "kind": "read",
                    "status": "in_progress",
                    "title": "SENSITIVE_TITLE",
                    "args": {"Path": "/secret/file.txt"},
                    "rawInput": {"Path": "/secret/file.txt"},
                    "locations": [{"path": "/secret/file.txt"}],
                    "_meta": {
                        "trace": "keep-trace",
                        "nested": {
                            "keep": 42,
                            "apiKey": "SECRET_API_KEY",
                            "thoughtSignature": "SECRET_THOUGHT_SIG"
                        }
                    },
                    "custom": {
                        "safeTag": "ok-tag",
                        "nested": {
                            "secret": "SECRET_CUSTOM",
                            "rawOutput": "SECRET_NESTED_OUT",
                            "safeCount": 3
                        }
                    }
                }
            }
        }))
        .unwrap();
        agg.ingest_frame(&json!({
            "jsonrpc": "2.0",
            "method": "session/update",
            "params": {
                "sessionId": "sess-tc",
                "update": {
                    "sessionUpdate": "tool_call_update",
                    "toolCallId": "tc-1",
                    "name": "read_file",
                    "kind": "read",
                    "status": "completed",
                    "rawOutput": {"body": "SECRET_TOOL_BODY"},
                    "content": [{"type": "text", "text": "SECRET_TOOL_CONTENT"}],
                    "_meta": {
                        "step": "done",
                        "systemPrompt": "SECRET_SYS_PROMPT"
                    }
                }
            }
        }))
        .unwrap();
        agg.ingest_frame(&json!({
            "jsonrpc": "2.0",
            "method": "session/update",
            "params": {
                "sessionId": "sess-tc",
                "update": {
                    "sessionUpdate": "tool_call_update",
                    "toolCallId": "tc-clean",
                    "name": "list_dir",
                    "kind": "read",
                    "status": "completed",
                    "_meta": {"safeMeta": "unchanged"},
                    "safeFlag": true
                }
            }
        }))
        .unwrap();
        agg.ingest_frame(&json!({
            "jsonrpc": "2.0",
            "id": 1,
            "result": {"stopReason": "end_turn"}
        }))
        .unwrap();

        let outcome = PermissionPromptOutcome {
            result: json!({"stopReason": "end_turn"}),
            turn: agg.into_summary(),
            handled_permission: None,
        };
        let completed = format_turn_completed_event("sess-tc", &outcome, None).unwrap();
        let serialized = completed.to_string();
        for forbidden in [
            "SENSITIVE_TITLE",
            "/secret/file.txt",
            "SECRET_API_KEY",
            "SECRET_THOUGHT_SIG",
            "SECRET_CUSTOM",
            "SECRET_NESTED_OUT",
            "SECRET_TOOL_BODY",
            "SECRET_TOOL_CONTENT",
            "SECRET_SYS_PROMPT",
        ] {
            assert!(!serialized.contains(forbidden), "leaked {forbidden}: {serialized}");
        }

        let calls = completed["tool_calls"].as_array().unwrap();
        assert_eq!(calls.len(), 3);

        assert_eq!(calls[0]["session_update"], "tool_call");
        assert_eq!(calls[0]["tool_call_id"], "tc-1");
        assert_eq!(calls[0]["name"], "read_file");
        assert_eq!(calls[0]["kind"], "read");
        assert_eq!(calls[0]["status"], "in_progress");
        assert_eq!(calls[0]["meta"], json!({"trace": "keep-trace", "nested": {"keep": 42}}));
        assert_eq!(calls[0]["extra"], json!({"custom": {"safeTag": "ok-tag", "nested": {"safeCount": 3}}}));
        assert_eq!(calls[0]["redacted"], true);
        assert_eq!(
            calls[0]["redacted_fields"],
            json!([
                "_meta.nested.apiKey",
                "_meta.nested.thoughtSignature",
                "args",
                "custom.nested.rawOutput",
                "custom.nested.secret",
                "locations",
                "rawInput",
                "title"
            ])
        );

        assert_eq!(calls[1]["session_update"], "tool_call_update");
        assert_eq!(calls[1]["status"], "completed");
        assert_eq!(calls[1]["meta"], json!({"step": "done"}));
        assert_eq!(calls[1]["redacted"], true);
        assert_eq!(
            calls[1]["redacted_fields"],
            json!(["_meta.systemPrompt", "content", "rawOutput"])
        );

        assert_eq!(calls[2]["session_update"], "tool_call_update");
        assert_eq!(calls[2]["tool_call_id"], "tc-clean");
        assert_eq!(calls[2]["meta"], json!({"safeMeta": "unchanged"}));
        assert_eq!(calls[2]["extra"], json!({"safeFlag": true}));
        assert_eq!(calls[2]["redacted"], false);
        assert_eq!(calls[2]["redacted_fields"], json!([]));

        assert_eq!(completed["updates"], completed["tool_calls"]);
    }
}
