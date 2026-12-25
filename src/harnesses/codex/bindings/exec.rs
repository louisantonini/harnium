use super::temp_hooks::{
    build_cli_hook_flags, build_cli_trust_state_flag, on_argument, parse_temp_hooks,
    resolve_session_flags_trust, toml_basic_string, trust_hooks_argument,
};
use crate::core::contract::*;
use crate::core::{Binding, Output, Result, Target};
use clap::Arg;
use serde_json::{Value, json};
use std::fmt;
use std::os::unix::process::ExitStatusExt;
use std::path::Path;
use std::process::ExitStatus;

const SANDBOX_MODES: [&str; 3] = ["read-only", "workspace-write", "danger-full-access"];
const MAX_STDERR_BYTES: usize = 8192;

const USAGE_SHAPE: Shape = Shape::Object(&[
    ("input_tokens", Shape::Integer),
    ("cached_input_tokens", Shape::Integer),
    ("cache_write_input_tokens", Shape::Nullable(&Shape::Integer)),
    ("output_tokens", Shape::Integer),
    ("reasoning_output_tokens", Shape::Integer),
]);

const MESSAGE_SHAPE: Shape = Shape::Object(&[
    ("id", Shape::String),
    ("text", Shape::String),
    ("phase", Shape::Nullable(&Shape::String)),
]);

const PARSE_ERROR_SHAPE: Shape = Shape::Object(&[
    ("line", Shape::Integer),
    ("message", Shape::String),
]);

const ERROR_SHAPE: Shape = Shape::Object(&[
    ("kind", Shape::String),
    ("message", Shape::String),
    ("native_error", Shape::Any),
    ("stream_error", Shape::Any),
    ("stderr", Shape::Nullable(&Shape::String)),
    ("stderr_truncated", Shape::Boolean),
    ("parse_error", Shape::Nullable(&PARSE_ERROR_SHAPE)),
]);

pub const RESULT_SHAPE: Shape = Shape::Object(&[
    ("thread_id", Shape::Nullable(&Shape::String)),
    ("status", Shape::String),
    ("exit_code", Shape::Nullable(&Shape::Integer)),
    ("signal", Shape::Nullable(&Shape::Integer)),
    ("text", Shape::Nullable(&Shape::String)),
    ("message_id", Shape::Nullable(&Shape::String)),
    ("phase", Shape::Nullable(&Shape::String)),
    ("messages", Shape::Array(&MESSAGE_SHAPE)),
    ("usage", Shape::Nullable(&USAGE_SHAPE)),
    ("error", Shape::Nullable(&ERROR_SHAPE)),
    ("events", Shape::Array(&Shape::Any)),
]);

/// Machine-readable failure payload returned when `codex exec` fails after spawning.
#[derive(Debug)]
pub struct ExecFailure {
    pub message: String,
    pub result: Value,
}

impl fmt::Display for ExecFailure {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for ExecFailure {}

fn arguments() -> Vec<Arg> {
    vec![
        option("model", "MODEL")
            .help("Select the model for this non-interactive run via `--model`"),
        option("sandbox", "MODE")
            .value_parser(SANDBOX_MODES)
            .help("Select the shell command sandbox policy (`read-only`, `workspace-write`, `danger-full-access`)"),
        option("cd", "DIR")
            .help("Working directory for `codex exec` via `--cd`"),
        option("output-schema", "FILE")
            .help("Constrain the final `codex exec` response to a JSON Schema file via `--output-schema`"),
        option("instructions", "TEXT")
            .conflicts_with("instructions-file")
            .help("Set base instructions unless model_instructions_file is configured. Use --instructions-file to override that file."),
        option("instructions-file", "FILE")
            .conflicts_with("instructions")
            .help(
                "Replace base system instructions from a file via `-c model_instructions_file=...`",
            ),
        flag("ignore-user-config").help("Skip user configuration"),
        flag("no-subagents").conflicts_with("resume").help("Disable subagent tools"),
        flag("no-read-memories").conflicts_with("resume").help("Disable memory reads"),
        option("effort", "LEVEL").help("Select reasoning effort"),
        option("web-search", "MODE").value_parser(["disabled", "cached", "indexed", "live"]).help("Choose web search mode"),
        option("disable", "FEATURE").action(clap::ArgAction::Append).help("Disable a feature for this invocation (repeatable)"),
        flag("ephemeral")
            .help("Run `codex exec` without persisting session files to disk via `--ephemeral`"),
        option("resume", "SESSION_ID")
            .help("Resume an existing session by explicit UUID"),
        flag("skip-git-repo-check")
            .help("Allow running `codex exec` outside a Git repository via `--skip-git-repo-check`"),
        flag("strict-config")
            .help("Reject unknown configuration fields via `codex exec --strict-config`"),
        on_argument(),
        trust_hooks_argument(),
        positional("PROMPT")
            .help("Prompt text passed to `codex exec` (use - to read from stdin)"),
    ]
}

pub const EXEC: Binding = Binding::new(
    "launch.exec",
    "Run a non-interactive Codex prompt via native exec JSON and return a structured assistant result",
    &Target::WithStreams(run),
)
.bind(Contract {
    path: "cli exec",
    args: arguments,
    effect: Effect::Submit,
    response: Response::Json(RESULT_SHAPE),
});

pub const CONTROLS: &[Binding] = &[
    EXEC.input("launch.exec.ignore_user_config", "ignore-user-config", "Skip user configuration"),
    EXEC.input("launch.exec.subagents", "no-subagents", "Disable subagent tools"),
    EXEC.input("launch.exec.read_memories", "no-read-memories", "Disable memory reads"),
    EXEC.input("launch.exec.effort", "effort", "Select reasoning effort"),
    EXEC.input("launch.exec.web_search", "web-search", "Choose web search mode"),
    EXEC.input("launch.exec.feature_disable", "disable", "Disable a feature for this invocation (repeatable)"),
    EXEC.input(
        "launch.exec.model",
        "model",
        "Select the model",
    ),
    EXEC.input(
        "launch.exec.sandbox",
        "sandbox",
        "Select the sandbox policy",
    ),
    EXEC.input(
        "launch.exec.cd",
        "cd",
        "Set the working directory",
    ),
    EXEC.input(
        "exec.control.resume",
        "resume",
        "Resume a saved session by explicit UUID via `codex exec resume <SESSION_ID>`",
    ),
    EXEC.input(
        "launch.exec.instructions", "instructions",
        "Set base system instructions for non-interactive exec. A configured model_instructions_file takes precedence over --instructions. Use --instructions-file to override it.",
    ),
    EXEC.input(
        "launch.exec.instructions-file", "instructions-file",
        "Set model_instructions_file for non-interactive exec",
    ),
    EXEC.input(
        "launch.exec.output_schema",
        "output-schema",
        "Constrain the final `codex exec` response to a JSON Schema file via `--output-schema` (unsupported with `review`)",
    ),
    EXEC.input(
        "launch.exec.ephemeral",
        "ephemeral",
        "Run `codex exec` without persisting session files to disk via `--ephemeral`",
    ),
    EXEC.input(
        "launch.exec.skip_git_repo_check",
        "skip-git-repo-check",
        "Allow running `codex exec` outside a Git repository via `--skip-git-repo-check`",
    ),
    EXEC.input(
        "launch.exec.strict_config",
        "strict-config",
        "Reject unknown configuration fields via `codex exec --strict-config`",
    ),
    EXEC.input(
        "launch.exec.on",
        "on",
        "Attach a temporary SessionStart or UserPromptSubmit command hook for this invocation only via sessionFlags (repeatable)",
    ),
    EXEC.input(
        "launch.exec.trust_hooks",
        "trust-hooks",
        "Resolve real currentHash via disposable dry app-server and supply session-only hooks.state for requested --on hooks",
    ),
];

#[cfg(test)]
fn annotate(receipt: &mut Value, matches: &crate::core::Inputs) -> Result<()> {
    receipt["controls"] = json!(EXEC.controls(CONTROLS.iter(), matches));
    Ok(())
}

#[cfg(test)]
fn parse(args: &[String]) -> Result<crate::core::Inputs> {
    Ok(EXEC
        .contract
        .unwrap()
        .parser()
        .try_get_matches_from(std::iter::once("cli exec").chain(args.iter().map(String::as_str))).map(crate::core::Inputs::from)?)
}

fn validate_prompt(prompt: &str) -> Result<()> {
    if prompt.trim().is_empty() {
        return Err("prompt must not be empty".into());
    }
    if prompt.contains('\0') {
        return Err("prompt must not contain NUL bytes".into());
    }
    Ok(())
}

fn validate_dir(raw: &str) -> Result<()> {
    if raw.trim().is_empty() || raw.chars().any(|c| c.is_control()) {
        return Err("invalid --cd".into());
    }
    if !Path::new(raw).is_dir() {
        return Err(format!("invalid --cd: '{raw}' is not an existing directory").into());
    }
    Ok(())
}

fn validate_output_schema(raw: &str) -> Result<()> {
    if raw.trim().is_empty() || raw.chars().any(|c| c.is_control()) {
        return Err("invalid --output-schema".into());
    }
    let path = Path::new(raw);
    if !path.is_file() {
        return Err(format!("invalid --output-schema: '{raw}' is not an existing file").into());
    }
    let content =
        std::fs::read_to_string(path).map_err(|e| format!("invalid --output-schema: {e}"))?;
    let parsed: Value =
        serde_json::from_str(&content).map_err(|e| format!("invalid --output-schema JSON: {e}"))?;
    if !parsed.is_object() {
        return Err("invalid --output-schema: expected a JSON object".into());
    }
    Ok(())
}

fn validate_instructions(text: &str) -> Result<()> {
    if text.trim().is_empty() {
        return Err("invalid --instructions: must not be empty".into());
    }
    if text.contains('\0') {
        return Err("invalid --instructions: must not contain NUL bytes".into());
    }
    Ok(())
}

fn validate_instructions_file(raw: &str) -> Result<String> {
    if raw.trim().is_empty() || raw.chars().any(char::is_control) {
        return Err("invalid --instructions-file".into());
    }
    let path = Path::new(raw);
    if !path.is_file() {
        return Err(format!("invalid --instructions-file: '{raw}' is not an existing file").into());
    }
    let content =
        std::fs::read_to_string(path).map_err(|e| format!("invalid --instructions-file: {e}"))?;
    if content.trim().is_empty() {
        return Err(format!("invalid --instructions-file: '{raw}' is empty").into());
    }
    if content.contains('\0') {
        return Err(format!("invalid --instructions-file: '{raw}' contains NUL bytes").into());
    }
    let canonical = path
        .canonicalize()
        .map_err(|e| format!("invalid --instructions-file: {e}"))?;
    let resolved = canonical
        .to_str()
        .ok_or("invalid --instructions-file: path is not valid UTF-8")?;
    Ok(resolved.to_owned())
}

fn build_exec_args_with_target(matches: &crate::core::Inputs) -> Result<(Vec<String>, Option<String>)> {
    let prompt = matches
        .text("PROMPT")
        .ok_or("missing PROMPT")?;
    validate_prompt(prompt)?;

    let resume = matches.text("resume").cloned();
    if resume.as_deref().is_some_and(|id| !super::is_uuid(id)) {
        return Err("expected session UUID for --resume".into());
    }
    let temp_hooks = parse_temp_hooks(matches)?;

    let mut native_args = vec!["exec".to_owned(), "--json".to_owned()];

    let mut dry_cwd: Option<&str> = None;
    let mut extra_cli_flags: Vec<String> = Vec::new();

    if let Some(model) = matches.text("model") {
        super::validate_model(model)?;
        native_args.extend(super::model_args(model).into_iter().map(str::to_owned));
    }
    if let Some(sandbox) = matches.text("sandbox") {
        native_args.extend(["--sandbox".to_owned(), sandbox.to_owned()]);
    }
    if let Some(dir) = matches.text("cd") {
        validate_dir(dir)?;
        dry_cwd = Some(dir.as_str());
        native_args.extend(["--cd".to_owned(), dir.to_owned()]);
    }
    if let Some(schema) = matches.text("output-schema") {
        validate_output_schema(schema)?;
        native_args.extend(["--output-schema".to_owned(), schema.to_owned()]);
    }
    if let Some(instructions) = matches.text("instructions") {
        validate_instructions(instructions)?;
        let val = format!("instructions={}", toml_basic_string(instructions));
        native_args.extend(["-c".to_owned(), val.clone()]);
        extra_cli_flags.extend(["-c".to_owned(), val]);
    }
    if let Some(path) = matches.text("instructions-file") {
        let resolved = validate_instructions_file(path)?;
        let val = format!("model_instructions_file={}", toml_basic_string(&resolved));
        native_args.extend(["-c".to_owned(), val.clone()]);
        extra_cli_flags.extend(["-c".to_owned(), val]);
    }
    for key in ["ignore-user-config", "no-subagents", "no-read-memories"] {
        if matches.enabled(key) {
            native_args.push(format!("--{key}"));
        }
    }
    for key in ["effort", "web-search", "disable"] {
        for value in matches.many(key).into_iter().flatten() {
            if value.trim().is_empty() {
                return Err(format!("empty --{key}").into());
            }
            native_args.extend([format!("--{key}"), value.clone()]);
        }
    }
    if matches.enabled("ephemeral") {
        native_args.push("--ephemeral".to_owned());
    }
    if matches.enabled("skip-git-repo-check") {
        native_args.push("--skip-git-repo-check".to_owned());
    }
    if matches.enabled("strict-config") {
        native_args.push("--strict-config".to_owned());
        extra_cli_flags.push("--strict-config".to_owned());
    }

    if !temp_hooks.hooks.is_empty() {
        let hook_flags = build_cli_hook_flags(&temp_hooks.hooks);
        native_args.extend(hook_flags.iter().cloned());
        if temp_hooks.trust_hooks {
            let cwd = match dry_cwd {
                Some(dir) => Path::new(dir).canonicalize()?,
                None => std::env::current_dir()?.canonicalize()?,
            };
            let resolved = resolve_session_flags_trust(
                &cwd,
                None,
                &hook_flags,
                &extra_cli_flags,
                &temp_hooks.hooks,
            )?;
            native_args.extend(build_cli_trust_state_flag(&resolved));
        }
    }

    if let Some(ref session_id) = resume {
        native_args.extend(["resume".to_owned(), session_id.clone()]);
    }

    // Separate native flags from the positional prompt so prompts matching
    // subcommand names (`resume`, `fork`, `review`) or starting with `-` are
    // never parsed as Codex subcommands or options.
    native_args.push("--".to_owned());
    native_args.push(prompt.to_owned());
    Ok((native_args, resume))
}

#[cfg(test)]
fn build_command_with_target(args: &[String]) -> Result<(std::process::Command, Option<String>)> {
    let (native_args, resume) = build_exec_args_with_target(&parse(args)?)?;
    let mut cmd = std::process::Command::new(super::super::NAME);
    cmd.args(&native_args);
    cmd.stdin(std::process::Stdio::null());
    cmd.stdout(std::process::Stdio::piped());
    cmd.stderr(std::process::Stdio::piped());
    Ok((cmd, resume))
}

#[cfg(test)]
fn build_command(args: &[String]) -> Result<std::process::Command> {
    Ok(build_command_with_target(args)?.0)
}

fn parse_i64_field(obj: &serde_json::Map<String, Value>, key: &str) -> Result<i64> {
    match obj.get(key) {
        Some(value) => value
            .as_i64()
            .ok_or_else(|| format!("codex exec usage.{key} must be an integer").into()),
        None => Err(format!("codex exec usage missing {key}").into()),
    }
}

fn parse_optional_i64_field(obj: &serde_json::Map<String, Value>, key: &str) -> Result<Value> {
    match obj.get(key) {
        None | Some(Value::Null) => Ok(Value::Null),
        Some(value) => value
            .as_i64()
            .map(Value::from)
            .ok_or_else(|| format!("codex exec usage.{key} must be an integer or null").into()),
    }
}

fn parse_usage(value: &Value) -> Result<Value> {
    let obj = value
        .as_object()
        .ok_or("codex exec turn.completed usage must be an object")?;
    Ok(json!({
        "input_tokens": parse_i64_field(obj, "input_tokens")?,
        "cached_input_tokens": parse_i64_field(obj, "cached_input_tokens")?,
        "cache_write_input_tokens": parse_optional_i64_field(obj, "cache_write_input_tokens")?,
        "output_tokens": parse_i64_field(obj, "output_tokens")?,
        "reasoning_output_tokens": parse_i64_field(obj, "reasoning_output_tokens")?,
    }))
}

fn sanitize_stderr(stderr: &str) -> (Option<String>, bool) {
    let trimmed = stderr.trim();
    if trimmed.is_empty() {
        return (None, false);
    }
    let sanitized = redact_sensitive_tokens(trimmed);
    if sanitized.len() <= MAX_STDERR_BYTES {
        return (Some(sanitized), false);
    }
    let mut end = MAX_STDERR_BYTES;
    while !sanitized.is_char_boundary(end) {
        end -= 1;
    }
    (Some(sanitized[..end].to_owned()), true)
}

fn redact_sensitive_tokens(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let mut rest = input;
    while let Some(idx) = rest.find("Bearer ") {
        out.push_str(&rest[..idx + "Bearer ".len()]);
        let after = &rest[idx + "Bearer ".len()..];
        let tok_end = after
            .find(|c: char| c.is_whitespace() || matches!(c, '"' | '\'' | ',' | ';' | ')' | ']'))
            .unwrap_or(after.len());
        if tok_end > 0 {
            out.push_str("<redacted>");
        }
        rest = &after[tok_end..];
    }
    out.push_str(rest);
    out
}

fn build_error_value(
    kind: &str,
    message: &str,
    native_error: Value,
    stream_error: Value,
    stderr: &str,
    parse_error: Option<(usize, &str)>,
) -> Value {
    let (bounded_stderr, stderr_truncated) = sanitize_stderr(stderr);
    let parse_error_val = match parse_error {
        Some((line, msg)) => json!({ "line": line, "message": msg }),
        None => Value::Null,
    };
    json!({
        "kind": kind,
        "message": message,
        "native_error": native_error,
        "stream_error": stream_error,
        "stderr": bounded_stderr,
        "stderr_truncated": stderr_truncated,
        "parse_error": parse_error_val,
    })
}

fn parse_event_line(
    line: &str,
    line_no: usize,
    thread_id: &mut Option<String>,
    messages: &mut Vec<Value>,
    usage: &mut Option<Value>,
    turn_completed: &mut bool,
    turn_failed: &mut Option<(String, Value)>,
    stream_error: &mut Option<(String, Value)>,
) -> Result<Value> {
    let event: Value = serde_json::from_str(line)
        .map_err(|e| format!("codex exec emitted invalid JSONL on line {line_no}: {e}"))?;
    let obj = event
        .as_object()
        .ok_or_else(|| format!("codex exec emitted non-object JSONL on line {line_no}"))?;
    let kind = obj
        .get("type")
        .and_then(Value::as_str)
        .ok_or_else(|| format!("codex exec JSONL event missing string 'type' on line {line_no}"))?;

    match kind {
        "thread.started" => {
            let id = obj
                .get("thread_id")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
                .ok_or("codex exec thread.started missing non-empty thread_id")?;
            *thread_id = Some(id.to_owned());
        }
        "item.completed" => {
            let item = obj
                .get("item")
                .and_then(Value::as_object)
                .ok_or("codex exec item.completed missing item object")?;
            if item.get("type").and_then(Value::as_str) == Some("agent_message") {
                let id = item
                    .get("id")
                    .and_then(Value::as_str)
                    .filter(|s| !s.is_empty())
                    .ok_or("codex exec agent_message missing non-empty id")?;
                let text = item
                    .get("text")
                    .and_then(Value::as_str)
                    .ok_or("codex exec agent_message missing text")?;
                let phase = match item.get("phase") {
                    None | Some(Value::Null) => Value::Null,
                    Some(Value::String(s)) => Value::String(s.clone()),
                    Some(_) => {
                        return Err("codex exec agent_message phase must be a string".into());
                    }
                };
                messages.push(json!({
                    "id": id,
                    "text": text,
                    "phase": phase,
                }));
            }
        }
        "turn.completed" => {
            *turn_completed = true;
            *usage = Some(parse_usage(
                obj.get("usage")
                    .ok_or("codex exec turn.completed missing usage")?,
            )?);
        }
        "turn.failed" => {
            let native_err = obj.get("error").cloned().unwrap_or(Value::Null);
            let message = native_err
                .get("message")
                .and_then(Value::as_str)
                .unwrap_or("turn failed")
                .to_owned();
            *turn_failed = Some((message, native_err));
        }
        "error" => {
            let message = obj
                .get("message")
                .and_then(Value::as_str)
                .unwrap_or("codex exec stream error")
                .to_owned();
            *stream_error = Some((message, event.clone()));
        }
        _ => {}
    }

    Ok(event)
}

fn build_result_json(
    thread_id: Option<&str>,
    status_str: &str,
    exit_status: ExitStatus,
    messages: &[Value],
    usage: Option<&Value>,
    error: Value,
    events: &[Value],
) -> Value {
    let (text, message_id, phase) = match messages.last() {
        Some(last) => (
            last["text"].clone(),
            last["id"].clone(),
            last["phase"].clone(),
        ),
        None => (Value::Null, Value::Null, Value::Null),
    };
    json!({
        "thread_id": thread_id,
        "status": status_str,
        "exit_code": exit_status.code(),
        "signal": exit_status.signal(),
        "text": text,
        "message_id": message_id,
        "phase": phase,
        "messages": messages,
        "usage": usage,
        "error": error,
        "events": events,
    })
}

fn parse_exec_output(
    stdout: &str,
    stderr: &str,
    status: ExitStatus,
) -> std::result::Result<Value, ExecFailure> {
    let mut thread_id: Option<String> = None;
    let mut messages: Vec<Value> = Vec::new();
    let mut usage: Option<Value> = None;
    let mut events: Vec<Value> = Vec::new();
    let mut turn_completed = false;
    let mut turn_failed: Option<(String, Value)> = None;
    let mut stream_error: Option<(String, Value)> = None;
    let mut parse_error: Option<(usize, String)> = None;

    for (index, raw_line) in stdout.lines().enumerate() {
        let line = raw_line.trim();
        if line.is_empty() {
            continue;
        }
        match parse_event_line(
            line,
            index + 1,
            &mut thread_id,
            &mut messages,
            &mut usage,
            &mut turn_completed,
            &mut turn_failed,
            &mut stream_error,
        ) {
            Ok(event) => events.push(event),
            Err(err) => {
                parse_error = Some((index + 1, err.to_string()));
                break;
            }
        }
    }

    let failure = if let Some((line_no, ref err_msg)) = parse_error {
        Some((
            "invalid_jsonl",
            err_msg.clone(),
            turn_failed
                .as_ref()
                .map_or(Value::Null, |(_, v)| v.clone()),
            stream_error
                .as_ref()
                .map_or(Value::Null, |(_, v)| v.clone()),
            Some((line_no, err_msg.as_str())),
        ))
    } else if let Some((ref message, ref native_err)) = turn_failed {
        Some((
            "turn_failed",
            format!("codex exec turn failed: {message}"),
            native_err.clone(),
            stream_error
                .as_ref()
                .map_or(Value::Null, |(_, v)| v.clone()),
            None,
        ))
    } else if !status.success() {
        let msg = if let Some((ref message, _)) = stream_error {
            format!("codex exec failed ({status}): {message}")
        } else {
            let (bounded, _) = sanitize_stderr(stderr);
            match bounded {
                Some(detail) => format!("codex exec failed ({status}): {detail}"),
                None => format!("codex exec failed ({status})"),
            }
        };
        Some((
            "process_exit",
            msg,
            Value::Null,
            stream_error
                .as_ref()
                .map_or(Value::Null, |(_, v)| v.clone()),
            None,
        ))
    } else if let Some((ref message, ref event_val)) = stream_error
        && !turn_completed
    {
        Some((
            "stream_error",
            format!("codex exec error: {message}"),
            Value::Null,
            event_val.clone(),
            None,
        ))
    } else if !turn_completed {
        Some((
            "incomplete_stream",
            "codex exec stream ended without turn.completed".to_owned(),
            Value::Null,
            stream_error
                .as_ref()
                .map_or(Value::Null, |(_, v)| v.clone()),
            None,
        ))
    } else if thread_id.is_none() {
        Some((
            "incomplete_stream",
            "codex exec stream missing thread.started".to_owned(),
            Value::Null,
            stream_error
                .as_ref()
                .map_or(Value::Null, |(_, v)| v.clone()),
            None,
        ))
    } else {
        None
    };

    if let Some((kind, message, native_error, stream_err_val, parse_err)) = failure {
        let error_val = build_error_value(
            kind,
            &message,
            native_error,
            stream_err_val,
            stderr,
            parse_err,
        );
        let result = build_result_json(
            thread_id.as_deref(),
            "failed",
            status,
            &messages,
            usage.as_ref(),
            error_val,
            &events,
        );
        return Err(ExecFailure { message, result });
    }

    Ok(build_result_json(
        thread_id.as_deref(),
        "completed",
        status,
        &messages,
        usage.as_ref(),
        Value::Null,
        &events,
    ))
}

fn validate_resumed_thread_id(result: &Value, expected: &str) -> Result<()> {
    let actual = result["thread_id"]
        .as_str()
        .ok_or("codex exec resume missing thread_id")?;
    if !actual.eq_ignore_ascii_case(expected) {
        return Err(format!(
            "codex exec resume returned thread_id '{actual}' instead of requested '{expected}'"
        )
        .into());
    }
    Ok(())
}

fn run(
    matches: &crate::core::Inputs,
    streams: &mut crate::core::Streams<'_>,
) -> Result<Output> {
    use crate::core::supervisor::{SupervisorOptions, drive_supervised_with};
    let (native_args, resume_id) = build_exec_args_with_target(matches)?;
    let input = if matches.text("PROMPT").is_some_and(|p| p == "-") {
        let fd = streams.input.ok_or("missing stdin")?.try_clone_to_owned()?;
        let text = std::io::read_to_string(std::fs::File::from(fd))?;
        validate_prompt(&text)?;
        Some(text)
    } else {
        None
    };
    let supervisor = streams.supervisor.ok_or("missing supervisor")?;
    let mut stdout_buf = Vec::new();
    let (status, stderr) = drive_supervised_with(
        supervisor,
        &super::super::EXEC_SUPERVISOR,
        &native_args,
        SupervisorOptions {
            stdin: input.as_deref().map(str::as_bytes),
            ..Default::default()
        },
        |chunk| {
            stdout_buf.extend_from_slice(chunk);
            Ok(())
        },
    )?;
    let stdout = match String::from_utf8(stdout_buf) {
        Ok(s) => s,
        Err(e) => {
            let valid = std::str::from_utf8(&e.as_bytes()[..e.utf8_error().valid_up_to()])
                .unwrap_or("");
            let prefix = match valid.rsplit_once('\n') {
                Some((head, _)) => head,
                None => "",
            };
            let mut partial = parse_exec_output(prefix, &stderr, status)
                .err()
                .map(|f| f.result)
                .unwrap_or_else(|| {
                    build_result_json(None, "failed", status, &[], None, Value::Null, &[])
                });
            let msg = format!(
                "codex exec emitted invalid UTF-8 on stdout: {}",
                e.utf8_error()
            );
            partial["status"] = json!("failed");
            partial["error"] =
                build_error_value("invalid_utf8", &msg, Value::Null, Value::Null, &stderr, None);
            return Err(Box::new(ExecFailure {
                message: msg,
                result: partial,
            }));
        }
    };
    let mut result = parse_exec_output(&stdout, &stderr, status)?;
    if let Some(expected) = resume_id.as_deref()
        && let Err(err) = validate_resumed_thread_id(&result, expected)
    {
        let msg = err.to_string();
        result["status"] = json!("failed");
        result["error"] = build_error_value(
            "thread_mismatch",
            &msg,
            Value::Null,
            Value::Null,
            &stderr,
            None,
        );
        return Err(Box::new(ExecFailure {
            message: msg,
            result,
        }));
    }
    Ok(Output::Json(result))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::process::ExitStatusExt;

    fn ok_status() -> ExitStatus {
        ExitStatus::from_raw(0)
    }

    fn fail_status(code: i32) -> ExitStatus {
        ExitStatus::from_raw(code << 8)
    }

    fn s(items: &[&str]) -> Vec<String> {
        items.iter().map(|v| (*v).to_owned()).collect()
    }

    fn annotate(receipt: &mut Value, args: &[String]) -> Result<()> {
        super::annotate(receipt, &parse(args)?)
    }

    #[test]
    fn builds_native_exec_json_command_with_typed_flags() {
        let dir = std::env::temp_dir();
        let schema = dir.join(format!("harnctl-exec-schema-{}.json", std::process::id()));
        std::fs::write(&schema, r#"{"type":"object"}"#).unwrap();

        let cmd = build_command(&s(&[
            "--model",
            "gpt-5.4",
            "--sandbox",
            "read-only",
            "--cd",
            dir.to_str().unwrap(),
            "--output-schema",
            schema.to_str().unwrap(),
            "--ephemeral",
            "--skip-git-repo-check",
            "--strict-config",
            "summarize the repo",
        ]))
        .unwrap();
        let _ = std::fs::remove_file(&schema);

        assert_eq!(cmd.get_program().to_str().unwrap(), "codex");
        let args: Vec<_> = cmd.get_args().map(|a| a.to_str().unwrap()).collect();
        assert_eq!(
            args,
            vec![
                "exec",
                "--json",
                "--model",
                "gpt-5.4",
                "--sandbox",
                "read-only",
                "--cd",
                dir.to_str().unwrap(),
                "--output-schema",
                schema.to_str().unwrap(),
                "--ephemeral",
                "--skip-git-repo-check",
                "--strict-config",
                "--",
                "summarize the repo",
            ]
        );
    }

    #[test]
    fn separates_prompt_that_matches_subcommand_or_flag() {
        let cmd = build_command(&s(&["resume"])).unwrap();
        let args: Vec<_> = cmd.get_args().map(|a| a.to_str().unwrap()).collect();
        assert_eq!(args, vec!["exec", "--json", "--", "resume"]);

        let cmd = build_command(&s(&["--", "--version"])).unwrap();
        let args: Vec<_> = cmd.get_args().map(|a| a.to_str().unwrap()).collect();
        assert_eq!(args, vec!["exec", "--json", "--", "--version"]);
    }

    #[test]
    fn forwards_stdin_sentinel_and_exec_controls() {
        let args = ["--ignore-user-config", "--no-subagents", "--no-read-memories",
            "--effort", "low", "--web-search", "disabled", "--disable", "hooks",
            "--disable", "plugins", "-"];
        let cmd = build_command(&s(&args)).unwrap();
        let actual: Vec<_> = cmd.get_args().map(|a| a.to_str().unwrap()).collect();
        assert_eq!(actual[2..], [&args[..args.len()-1], &["--", "-"]].concat());
    }

    #[test]
    fn rejects_invalid_inputs_before_spawn() {
        for bad in [
            vec![],
            s(&[""]),
            s(&["   \n\t  "]),
            s(&["--web-search", "bad", "-"]),
            s(&["--model", "", "hi"]),
            s(&["--model", "-bad", "hi"]),
            s(&["--model", "gpt 5", "hi"]),
            s(&["--sandbox", "invalid-mode", "hi"]),
            s(&["--cd", "/nonexistent/harnctl-dir-does-not-exist", "hi"]),
            s(&[
                "--output-schema",
                "/nonexistent/harnctl-schema-does-not-exist.json",
                "hi",
            ]),
            s(&["--unknown-flag", "hi"]),
        ] {
            assert!(build_command(&bad).is_err(), "{bad:?}");
        }

        let dir = std::env::temp_dir();
        let bad_schema = dir.join(format!("harnctl-bad-schema-{}.json", std::process::id()));
        std::fs::write(&bad_schema, "not json").unwrap();
        assert!(
            build_command(&s(&["--output-schema", bad_schema.to_str().unwrap(), "hi"])).is_err()
        );
        std::fs::write(&bad_schema, "[]").unwrap();
        assert!(
            build_command(&s(&["--output-schema", bad_schema.to_str().unwrap(), "hi"])).is_err()
        );
        let _ = std::fs::remove_file(&bad_schema);
    }

    #[test]
    fn parses_successful_jsonl_stream_into_structured_result() {
        let stdout = [
            r#"{"type":"thread.started","thread_id":"019a-thread"}"#,
            r#"{"type":"turn.started"}"#,
            r#"{"type":"item.completed","item":{"id":"item_0","type":"agent_message","text":"Checking...","phase":"commentary"}}"#,
            r#"{"type":"item.completed","item":{"id":"item_1","type":"agent_message","text":"All done.","phase":"final_answer"}}"#,
            r#"{"type":"turn.completed","usage":{"input_tokens":12,"cached_input_tokens":4,"output_tokens":6,"reasoning_output_tokens":1}}"#,
        ]
        .join("\n");

        let result = parse_exec_output(&stdout, "", ok_status()).unwrap();
        assert!(RESULT_SHAPE.accepts(&result));
        assert_eq!(result["thread_id"], "019a-thread");
        assert_eq!(result["status"], "completed");
        assert_eq!(result["text"], "All done.");
        assert_eq!(result["message_id"], "item_1");
        assert_eq!(result["phase"], "final_answer");
        assert_eq!(result["messages"].as_array().unwrap().len(), 2);
        assert_eq!(result["messages"][0]["text"], "Checking...");
        assert_eq!(result["messages"][1]["text"], "All done.");
        assert_eq!(result["usage"]["input_tokens"], 12);
        assert_eq!(result["usage"]["cached_input_tokens"], 4);
        assert_eq!(result["usage"]["cache_write_input_tokens"], Value::Null);
        assert_eq!(result["usage"]["output_tokens"], 6);
        assert_eq!(result["usage"]["reasoning_output_tokens"], 1);
        assert_eq!(result["exit_code"], 0);
        assert_eq!(result["signal"], Value::Null);
        assert_eq!(result["error"], Value::Null);
        assert_eq!(result["events"].as_array().unwrap().len(), 5);
    }

    #[test]
    fn parses_completed_turn_without_agent_message() {
        let stdout = [
            r#"{"type":"thread.started","thread_id":"019a-empty"}"#,
            r#"{"type":"turn.started"}"#,
            r#"{"type":"turn.completed","usage":{"input_tokens":5,"cached_input_tokens":0,"cache_write_input_tokens":2,"output_tokens":0,"reasoning_output_tokens":0}}"#,
        ]
        .join("\n");

        let result = parse_exec_output(&stdout, "", ok_status()).unwrap();
        assert!(RESULT_SHAPE.accepts(&result));
        assert_eq!(result["text"], Value::Null);
        assert_eq!(result["message_id"], Value::Null);
        assert_eq!(result["phase"], Value::Null);
        assert_eq!(result["messages"], json!([]));
        assert_eq!(result["usage"]["cache_write_input_tokens"], 2);

        let stdout_zero = [
            r#"{"type":"thread.started","thread_id":"019a-zero"}"#,
            r#"{"type":"turn.started"}"#,
            r#"{"type":"turn.completed","usage":{"input_tokens":5,"cached_input_tokens":0,"cache_write_input_tokens":0,"output_tokens":0,"reasoning_output_tokens":0}}"#,
        ]
        .join("\n");
        let result_zero = parse_exec_output(&stdout_zero, "", ok_status()).unwrap();
        assert!(RESULT_SHAPE.accepts(&result_zero));
        assert_eq!(result_zero["usage"]["cache_write_input_tokens"], 0);
    }

    #[test]
    fn fails_closed_on_turn_failed_stream_errors_or_truncated_output() {
        let failed = [
            r#"{"type":"thread.started","thread_id":"t1"}"#,
            r#"{"type":"turn.started"}"#,
            r#"{"type":"item.completed","item":{"id":"m0","type":"agent_message","text":"partial reply","phase":"commentary"}}"#,
            r#"{"type":"error","message":"upstream rate limit"}"#,
            r#"{"type":"turn.failed","error":{"message":"rate limit exceeded","code":"rate_limit"}}"#,
        ]
        .join("\n");
        let err = parse_exec_output(&failed, "stderr note", fail_status(1)).unwrap_err();
        assert!(err.message.contains("rate limit exceeded"));
        assert!(RESULT_SHAPE.accepts(&err.result));
        assert_eq!(err.result["thread_id"], "t1");
        assert_eq!(err.result["status"], "failed");
        assert_eq!(err.result["exit_code"], 1);
        assert_eq!(err.result["signal"], Value::Null);
        assert_eq!(err.result["text"], "partial reply");
        assert_eq!(err.result["message_id"], "m0");
        assert_eq!(err.result["messages"].as_array().unwrap().len(), 1);
        assert_eq!(err.result["events"].as_array().unwrap().len(), 5);
        assert_eq!(err.result["error"]["kind"], "turn_failed");
        assert_eq!(
            err.result["error"]["native_error"],
            json!({"message": "rate limit exceeded", "code": "rate_limit"})
        );
        assert_eq!(
            err.result["error"]["stream_error"],
            json!({"type": "error", "message": "upstream rate limit"})
        );
        assert_eq!(err.result["error"]["stderr"], "stderr note");
        assert_eq!(err.result["error"]["stderr_truncated"], false);

        let partial_malformed = [
            r#"{"type":"thread.started","thread_id":"t-mal"}"#,
            "not-json",
        ]
        .join("\n");
        let err_mal = parse_exec_output(&partial_malformed, "", ok_status()).unwrap_err();
        assert!(RESULT_SHAPE.accepts(&err_mal.result));
        assert_eq!(err_mal.result["thread_id"], "t-mal");
        assert_eq!(err_mal.result["events"].as_array().unwrap().len(), 1);
        assert_eq!(err_mal.result["error"]["kind"], "invalid_jsonl");
        assert_eq!(err_mal.result["error"]["parse_error"]["line"], 2);

        let missing_turn_completed = [
            r#"{"type":"thread.started","thread_id":"t1"}"#,
            r#"{"type":"turn.started"}"#,
        ]
        .join("\n");
        let err_trunc = parse_exec_output(&missing_turn_completed, "", ok_status()).unwrap_err();
        assert!(RESULT_SHAPE.accepts(&err_trunc.result));
        assert_eq!(err_trunc.result["thread_id"], "t1");
        assert_eq!(err_trunc.result["events"].as_array().unwrap().len(), 2);
        assert_eq!(err_trunc.result["error"]["kind"], "incomplete_stream");

        let missing_thread_started = r#"{"type":"turn.completed","usage":{"input_tokens":1,"cached_input_tokens":0,"output_tokens":1,"reasoning_output_tokens":0}}"#;
        let err_no_thread = parse_exec_output(missing_thread_started, "", ok_status()).unwrap_err();
        assert!(RESULT_SHAPE.accepts(&err_no_thread.result));
        assert_eq!(err_no_thread.result["thread_id"], Value::Null);
        assert_eq!(err_no_thread.result["events"].as_array().unwrap().len(), 1);
        assert_eq!(err_no_thread.result["error"]["kind"], "incomplete_stream");

        let nonzero = parse_exec_output("", "Authorization: Bearer secret_tok boom", fail_status(2)).unwrap_err();
        assert!(RESULT_SHAPE.accepts(&nonzero.result));
        assert!(nonzero.message.contains("boom"));
        assert!(!nonzero.message.contains("secret_tok"));
        assert_eq!(nonzero.result["exit_code"], 2);
        assert_eq!(nonzero.result["events"], json!([]));
        assert_eq!(nonzero.result["error"]["kind"], "process_exit");
        assert_eq!(
            nonzero.result["error"]["stderr"],
            "Authorization: Bearer <redacted> boom"
        );
    }

    #[test]
    fn instructions_and_file_emit_toml_config_overrides_and_annotate_trace() {
        let dir = std::env::temp_dir();
        let instr_path = dir.join(format!("harnctl-exec-instr-{}.txt", std::process::id()));
        std::fs::write(&instr_path, "File base instructions\nline 2").unwrap();
        let canonical_instr = instr_path.canonicalize().unwrap();

        let tricky = "true\nline2 = \"quoted\" [sec] # hash \\ slash";
        let cmd =
            build_command(&s(&["--instructions", tricky, "--strict-config", "hello"])).unwrap();
        let args: Vec<_> = cmd.get_args().map(|a| a.to_str().unwrap()).collect();
        assert_eq!(
            args,
            vec![
                "exec",
                "--json",
                "-c",
                r#"instructions="true\nline2 = \"quoted\" [sec] # hash \\ slash""#,
                "--strict-config",
                "--",
                "hello",
            ]
        );

        let cmd_file = build_command(&s(&[
            "--instructions-file",
            instr_path.to_str().unwrap(),
            "--ephemeral",
            "hello",
        ]))
        .unwrap();
        let file_args: Vec<_> = cmd_file.get_args().map(|a| a.to_str().unwrap()).collect();
        assert_eq!(
            file_args,
            vec![
                "exec",
                "--json",
                "-c",
                &format!(
                    "model_instructions_file={}",
                    toml_basic_string(canonical_instr.to_str().unwrap())
                ),
                "--ephemeral",
                "--",
                "hello",
            ]
        );

        let mut plain_receipt = json!({"binding": "launch.exec"});
        annotate(&mut plain_receipt, &s(&["hello"])).unwrap();
        assert_eq!(plain_receipt["controls"], json!([]));

        let mut inline_receipt = json!({"binding": "launch.exec"});
        annotate(
            &mut inline_receipt,
            &s(&["--instructions", tricky, "hello"]),
        )
        .unwrap();
        assert_eq!(
            inline_receipt["controls"],
            json!(["launch.exec.instructions"])
        );

        let mut file_receipt = json!({"binding": "launch.exec"});
        annotate(
            &mut file_receipt,
            &s(&["--instructions-file", instr_path.to_str().unwrap(), "hello"]),
        )
        .unwrap();
        assert_eq!(
            file_receipt["controls"],
            json!(["launch.exec.instructions-file"])
        );

        let _ = std::fs::remove_file(&instr_path);
    }

    #[test]
    fn rejects_invalid_or_conflicting_instructions_before_spawn() {
        let dir = std::env::temp_dir();
        let empty_file = dir.join(format!("harnctl-empty-instr-{}.txt", std::process::id()));
        std::fs::write(&empty_file, "   \n\t  ").unwrap();
        let nul_file = dir.join(format!("harnctl-nul-instr-{}.txt", std::process::id()));
        std::fs::write(&nul_file, "hello\0world").unwrap();
        let valid_file = dir.join(format!("harnctl-valid-instr-{}.txt", std::process::id()));
        std::fs::write(&valid_file, "Valid instructions").unwrap();

        for bad in [
            s(&["--instructions", "", "hi"]),
            s(&["--instructions", "   \n\t ", "hi"]),
            s(&["--instructions", "bad\0text", "hi"]),
            s(&["--instructions-file", "", "hi"]),
            s(&["--instructions-file", dir.to_str().unwrap(), "hi"]),
            s(&[
                "--instructions-file",
                "/nonexistent/harnctl-instr-does-not-exist.txt",
                "hi",
            ]),
            s(&["--instructions-file", empty_file.to_str().unwrap(), "hi"]),
            s(&["--instructions-file", nul_file.to_str().unwrap(), "hi"]),
            s(&[
                "--instructions",
                "inline",
                "--instructions-file",
                valid_file.to_str().unwrap(),
                "hi",
            ]),
        ] {
            assert!(build_command(&bad).is_err(), "{bad:?}");
        }

        let _ = std::fs::remove_file(&empty_file);
        let _ = std::fs::remove_file(&nul_file);
        let _ = std::fs::remove_file(&valid_file);
    }

    #[test]
    fn builds_native_exec_resume_command_with_parent_flags_and_prompt() {
        let dir = std::env::temp_dir();
        let id = "019e72f4-e09a-70f2-b2c2-a153a57b8cc0";
        let args_in = s(&[
            "--resume",
            id,
            "--sandbox",
            "read-only",
            "--cd",
            dir.to_str().unwrap(),
            "--instructions",
            "Be concise.",
            "continue the task",
        ]);
        let (cmd, resume_id) = build_command_with_target(&args_in).unwrap();
        assert_eq!(resume_id.as_deref(), Some(id));

        let argv: Vec<_> = cmd.get_args().map(|a| a.to_str().unwrap()).collect();
        assert_eq!(
            argv,
            vec![
                "exec",
                "--json",
                "--sandbox",
                "read-only",
                "--cd",
                dir.to_str().unwrap(),
                "-c",
                "instructions=\"Be concise.\"",
                "resume",
                id,
                "--",
                "continue the task",
            ]
        );

        let mut receipt = json!({"binding": "launch.exec"});
        annotate(&mut receipt, &args_in).unwrap();
        assert_eq!(
            receipt["controls"],
            json!([
                "launch.exec.sandbox",
                "launch.exec.cd",
                "exec.control.resume",
                "launch.exec.instructions"
            ])
        );
    }

    #[test]
    fn rejects_invalid_exec_resume_inputs() {
        let id = "019e72f4-e09a-70f2-b2c2-a153a57b8cc0";
        assert!(build_command(&s(&["--resume", id, "--ephemeral", "hi"])).is_ok());
        for bad in [
            s(&["--resume", "not-a-uuid", "hi"]),
            s(&["--resume", "--last", "hi"]),
            s(&["--resume", "", "hi"]),
        ] {
            assert!(build_command(&bad).is_err(), "{bad:?}");
        }
    }

    #[test]
    fn validates_resumed_thread_id_matches_requested_id() {
        let id = "019e72f4-e09a-70f2-b2c2-a153a57b8cc0";
        let upper = "019E72F4-E09A-70F2-B2C2-A153A57B8CC0";
        let other = "019e72f4-e09a-70f2-b2c2-a153a57b8cc1";

        assert!(validate_resumed_thread_id(&json!({"thread_id": id}), id).is_ok());
        assert!(validate_resumed_thread_id(&json!({"thread_id": upper}), id).is_ok());
        assert!(validate_resumed_thread_id(&json!({"thread_id": other}), id).is_err());
        assert!(validate_resumed_thread_id(&json!({}), id).is_err());
    }

    #[test]
    fn temp_hooks_emit_session_flags_without_modifying_prompt_and_validate_inputs() {
        let cmd = build_command(&s(&[
            "--on",
            "SessionStart",
            "echo s1",
            "--on",
            "UserPromptSubmit",
            "echo u1",
            "original prompt",
        ]))
        .unwrap();
        let argv: Vec<_> = cmd.get_args().map(|a| a.to_str().unwrap()).collect();
        assert_eq!(
            argv,
            vec![
                "exec",
                "--json",
                "-c",
                r#"hooks.SessionStart=[{hooks=[{type="command",command="echo s1",timeout=10}]}]"#,
                "-c",
                r#"hooks.UserPromptSubmit=[{hooks=[{type="command",command="echo u1",timeout=10}]}]"#,
                "--",
                "original prompt",
            ]
        );

        let mut receipt = json!({"binding": "launch.exec"});
        annotate(
            &mut receipt,
            &s(&["--on", "SessionStart", "echo s1", "original prompt"]),
        )
        .unwrap();
        assert_eq!(receipt["controls"], json!(["launch.exec.on"]));

        for bad in [
            s(&["--trust-hooks", "hi"]),
            s(&["--on", "PreToolUse", "echo no", "hi"]),
            s(&["--on", "SessionStart", "  ", "hi"]),
            s(&["--on", "UserPromptSubmit", "echo\nbad", "hi"]),
        ] {
            assert!(build_command(&bad).is_err(), "{bad:?}");
        }
    }

    #[test]
    fn annotate_records_native_exec_parameters() {
        let dir = std::env::temp_dir();
        let schema = dir.join(format!(
            "harnctl-exec-annotate-schema-{}.json",
            std::process::id()
        ));
        std::fs::write(&schema, r#"{"type":"object"}"#).unwrap();

        let mut single = json!({"binding": "launch.exec"});
        annotate(
            &mut single,
            &s(&["--output-schema", schema.to_str().unwrap(), "hi"]),
        )
        .unwrap();
        assert_eq!(single["controls"], json!(["launch.exec.output_schema"]));

        let mut combined = json!({"binding": "launch.exec"});
        annotate(
            &mut combined,
            &s(&[
                "--output-schema",
                schema.to_str().unwrap(),
                "--ephemeral",
                "--skip-git-repo-check",
                "--strict-config",
                "hi",
            ]),
        )
        .unwrap();
        assert_eq!(
            combined["controls"],
            json!([
                "launch.exec.output_schema",
                "launch.exec.ephemeral",
                "launch.exec.skip_git_repo_check",
                "launch.exec.strict_config",
            ])
        );

        let _ = std::fs::remove_file(&schema);
    }
}
