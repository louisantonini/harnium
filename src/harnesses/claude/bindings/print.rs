use super::launch::uuid;
use crate::core::contract::*;
use crate::core::{Binding, Implementation, Output, Result, Target};
use clap::Arg;
use serde_json::{Value, json};
use std::io::Write;

const OUTPUT_FORMATS: [&str; 2] = ["text", "json"];
const EFFORT_LEVELS: [&str; 5] = ["low", "medium", "high", "xhigh", "max"];
const PERMISSION_PROMPT_TARGETS: [&str; 2] = ["host", "none"];
const SETTING_SOURCES: [&str; 3] = ["user", "project", "local"];

pub const PRINT_RESULT_SHAPE: Shape = Shape::Object(&[
    ("format", Shape::String),
    ("text", Shape::Nullable(&Shape::String)),
    ("raw", Shape::String),
    ("session_id", Shape::Nullable(&Shape::String)),
    ("stop_reason", Shape::Nullable(&Shape::String)),
    ("subtype", Shape::Nullable(&Shape::String)),
    ("is_error", Shape::Boolean),
    ("exit_code", Shape::Integer),
    ("stderr", Shape::Nullable(&Shape::String)),
    ("errors", Shape::Any),
    ("structured_output", Shape::Any),
    ("usage", Shape::Any),
    ("payload", Shape::Any),
]);

pub const STREAM_EVENT_SHAPE: Shape = Shape::Object(&[
    ("type", Shape::String),
    ("subtype", Shape::Nullable(&Shape::String)),
    ("session_id", Shape::Nullable(&Shape::String)),
    ("event", Shape::Any),
]);

fn common_arguments() -> Vec<Arg> {
    vec![
        option("model", "MODEL").help("Model alias or full name for this print turn"),
        option("effort", "LEVEL")
            .value_parser(EFFORT_LEVELS)
            .help("Effort level for this print turn"),
        option("system-prompt", "TEXT")
            .conflicts_with("append-system-prompt")
            .help("Replace the session system prompt"),
        option("append-system-prompt", "TEXT")
            .conflicts_with("system-prompt")
            .help("Append instructions to the default system prompt"),
        option("tools", "TOOLS")
            .help("Built-in tools to expose (\"\", \"default\", or comma-separated names)"),
        option("disallowed-tools", "RULES").help("Comma-separated tool deny rules"),
        option("json-schema", "SCHEMA")
            .help("JSON Schema object string for structured output validation"),
        option("max-budget-usd", "AMOUNT").help("Maximum dollar budget for API calls"),
        flag("no-session-persistence").help("Do not persist the session transcript to disk"),
        option("resume", "SESSION_ID")
            .conflicts_with("session-id")
            .help("Resume an existing session by UUID"),
        flag("fork-session")
            .requires_arg("resume")
            .help("Fork the resumed session under a new session UUID (requires --resume)"),
        option("session-id", "UUID")
            .conflicts_with("resume")
            .help("Use an explicit UUID for the new session"),
        option("setting-sources", "SOURCES")
            .help("Comma-separated setting sources (user, project, local; empty for none)"),
        option("permission-mode", "MODE")
            .value_parser(super::launch::PERMISSION_MODES)
            .help("Set the initial permission mode without bypass"),
        option("permission-prompts", "TARGET")
            .value_parser(PERMISSION_PROMPT_TARGETS)
            .help("Who answers permission prompts in print mode"),
    ]
}

fn print_arguments() -> Vec<Arg> {
    let mut args = vec![
        option("output-format", "FORMAT")
            .value_parser(OUTPUT_FORMATS)
            .help("Output format: json (default) or text"),
    ];
    args.extend(common_arguments());
    args.push(positional("PROMPT").help("Non-empty prompt text to run noninteractively"));
    args
}

fn stream_arguments() -> Vec<Arg> {
    let mut args = vec![
        flag("include-partial-messages").help("Emit partial stream_event deltas as they arrive"),
        flag("include-hook-events").help("Emit hook lifecycle events in the stream"),
        flag("forward-subagent-text").help("Forward subagent text and thinking blocks"),
    ];
    args.extend(common_arguments());
    args.push(positional("PROMPT").help("Non-empty prompt text to run and stream as NDJSON"));
    args
}

pub const PRINT: Binding = Binding::new(
    "cli.print",
    "Run a prompt noninteractively and return the formatted result",
    "claude --help · --print --output-format --json-schema --max-budget-usd --no-session-persistence",
    &Implementation::cli(Target::Global(run_print)),
)
.bind(Contract {
    path: "cli print",
    args: print_arguments,
    effect: Effect::Submit,
    response: Response::Json(PRINT_RESULT_SHAPE),
});

pub const PRINT_STREAM: Binding = Binding::new(
    "cli.print.stream",
    "Stream prompt events and partial responses noninteractively as NDJSON",
    "claude --help · --print --output-format=stream-json --verbose --include-partial-messages --include-hook-events --forward-subagent-text",
    &Implementation::cli(Target::Global(run_stream)),
)
.bind(Contract {
    path: "cli print stream",
    args: stream_arguments,
    effect: Effect::Submit,
    response: Response::Stream(STREAM_EVENT_SHAPE),
});

pub const BINDINGS: &[Binding] = &[PRINT, PRINT_STREAM];

pub const CONTROLS: &[Binding] = &[
    PRINT.input(
        "cli.print.resume",
        "resume",
        "Resume by explicit session ID",
        "claude --help · --resume",
    ),
    PRINT.input(
        "cli.print.model",
        "model",
        "Select the model for this print turn",
        "claude --help · --model",
    ),
    PRINT.input(
        "cli.print.effort",
        "effort",
        "Set effort for this print turn",
        "claude --help · --effort",
    ),
    PRINT.input(
        "cli.print.permission-mode",
        "permission-mode",
        "Set the initial permission mode without bypass",
        "claude --help · --permission-mode",
    ),
    PRINT.input(
        "cli.print.fork-session",
        "fork-session",
        "Resume under a new session identity",
        "claude --help · --fork-session",
    ),
    PRINT.input(
        "cli.print.output-format",
        "output-format",
        "Output format: json (default) or text",
        "claude --help · --output-format",
    ),
    PRINT.input(
        "cli.print.json-schema",
        "json-schema",
        "JSON Schema object string for structured output validation",
        "claude --help · --json-schema",
    ),
    PRINT.input(
        "cli.print.max-budget-usd",
        "max-budget-usd",
        "Maximum dollar budget for API calls",
        "claude --help · --max-budget-usd",
    ),
    PRINT.input(
        "cli.print.no-session-persistence",
        "no-session-persistence",
        "Do not persist the session transcript to disk",
        "claude --help · --no-session-persistence",
    ),
    PRINT.input(
        "cli.permission-prompts",
        "permission-prompts",
        "Who answers permission prompts in print mode",
        "claude --help · --permission-prompts",
    ),
    PRINT_STREAM.input(
        "cli.print.stream.resume",
        "resume",
        "Resume by explicit session ID",
        "claude --help · --resume",
    ),
    PRINT_STREAM.input(
        "cli.print.stream.model",
        "model",
        "Select the model for this print turn",
        "claude --help · --model",
    ),
    PRINT_STREAM.input(
        "cli.print.stream.effort",
        "effort",
        "Set effort for this print turn",
        "claude --help · --effort",
    ),
    PRINT_STREAM.input(
        "cli.print.stream.permission-mode",
        "permission-mode",
        "Set the initial permission mode without bypass",
        "claude --help · --permission-mode",
    ),
    PRINT_STREAM.input(
        "cli.print.stream.fork-session",
        "fork-session",
        "Resume under a new session identity",
        "claude --help · --fork-session",
    ),
    PRINT_STREAM.input(
        "cli.print.include-partial-messages",
        "include-partial-messages",
        "Emit partial stream_event deltas as they arrive",
        "claude --help · --include-partial-messages",
    ),
    PRINT_STREAM.input(
        "cli.print.include-hook-events",
        "include-hook-events",
        "Emit hook lifecycle events in the stream",
        "claude --help · --include-hook-events",
    ),
    PRINT_STREAM.input(
        "cli.print.forward-subagent-text",
        "forward-subagent-text",
        "Forward subagent text and thinking blocks",
        "claude --help · --forward-subagent-text",
    ),
];

fn parse_for(op: &Binding, args: &[String]) -> Result<clap::ArgMatches> {
    let contract = op.contract.ok_or("missing print contract")?;
    Ok(contract.parser().try_get_matches_from(
        std::iter::once(contract.path).chain(args.iter().map(String::as_str)),
    )?)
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

fn validate_model(value: &str) -> Result<()> {
    if value.is_empty()
        || value.starts_with('-')
        || value.chars().any(|c| c.is_control() || c.is_whitespace())
    {
        return Err("invalid --model".into());
    }
    Ok(())
}

fn validate_text_arg(flag_name: &str, value: &str) -> Result<()> {
    if value.is_empty() || value.contains('\0') {
        return Err(format!("invalid {flag_name}").into());
    }
    Ok(())
}

fn valid_tool_name(name: &str, allow_pattern_chars: bool) -> bool {
    name.as_bytes().first().is_some_and(u8::is_ascii_alphabetic)
        && name.bytes().all(|b| {
            b.is_ascii_alphanumeric()
                || matches!(b, b'_' | b'-')
                || (allow_pattern_chars && matches!(b, b':' | b'*'))
        })
}

fn validate_tools(raw: &str) -> Result<()> {
    if raw.is_empty() {
        return Ok(());
    }
    if raw.chars().any(|c| c.is_control() || c.is_whitespace()) {
        return Err("invalid --tools".into());
    }
    let items: Vec<&str> = raw.split(',').collect();
    if items == ["default"] {
        return Ok(());
    }
    let mut seen: Vec<&str> = Vec::with_capacity(items.len());
    for item in items {
        if item.eq_ignore_ascii_case("default") {
            return Err("conflicting --tools value".into());
        }
        if !valid_tool_name(item, false) {
            return Err("invalid --tools".into());
        }
        if seen.iter().any(|prev| prev.eq_ignore_ascii_case(item)) {
            return Err("duplicate tool in --tools".into());
        }
        seen.push(item);
    }
    Ok(())
}

fn validate_disallowed_tools(raw: &str) -> Result<()> {
    if raw.is_empty() || raw.chars().any(char::is_control) {
        return Err("invalid --disallowed-tools".into());
    }
    let mut rules = Vec::new();
    let mut depth = 0usize;
    let mut start = 0usize;
    for (i, ch) in raw.char_indices() {
        match ch {
            '(' => depth += 1,
            ')' => {
                if depth == 0 {
                    return Err("invalid --disallowed-tools".into());
                }
                depth -= 1;
            }
            ',' if depth == 0 => {
                rules.push(&raw[start..i]);
                start = i + 1;
            }
            _ => {}
        }
    }
    if depth != 0 {
        return Err("invalid --disallowed-tools".into());
    }
    rules.push(&raw[start..]);
    let mut seen: Vec<&str> = Vec::with_capacity(rules.len());
    for rule in rules {
        if rule.is_empty() {
            return Err("invalid --disallowed-tools".into());
        }
        if seen.contains(&rule) {
            return Err("duplicate rule in --disallowed-tools".into());
        }
        seen.push(rule);
        if let Some((name, rest)) = rule.split_once('(') {
            if !valid_tool_name(name, true) || !rest.ends_with(')') {
                return Err("invalid --disallowed-tools".into());
            }
            let spec = &rest[..rest.len() - 1];
            if spec.trim().is_empty() {
                return Err("invalid --disallowed-tools".into());
            }
        } else if !valid_tool_name(rule, true) {
            return Err("invalid --disallowed-tools".into());
        }
    }
    Ok(())
}

fn validate_json_schema(raw: &str) -> Result<()> {
    if raw.trim().is_empty() || raw.contains('\0') {
        return Err("invalid --json-schema".into());
    }
    let parsed: Value =
        serde_json::from_str(raw).map_err(|e| format!("invalid --json-schema JSON: {e}"))?;
    if !parsed.is_object() {
        return Err("invalid --json-schema: expected a JSON object".into());
    }
    Ok(())
}

fn validate_max_budget_usd(raw: &str) -> Result<()> {
    if raw.is_empty()
        || raw.starts_with(['+', '-'])
        || raw.chars().any(|c| c.is_whitespace() || c.is_control())
    {
        return Err("invalid --max-budget-usd".into());
    }
    let amount: f64 = raw.parse().map_err(|_| "invalid --max-budget-usd")?;
    if !amount.is_finite() || amount <= 0.0 {
        return Err("invalid --max-budget-usd: must be a positive finite number".into());
    }
    Ok(())
}

fn validate_setting_sources(raw: &str) -> Result<()> {
    if raw.is_empty() {
        return Ok(());
    }
    if raw.chars().any(|c| c.is_control() || c.is_whitespace()) {
        return Err("invalid --setting-sources".into());
    }
    let mut seen: Vec<&str> = Vec::new();
    for item in raw.split(',') {
        if !SETTING_SOURCES.contains(&item) {
            return Err(format!("invalid --setting-sources entry {item:?}").into());
        }
        if seen.contains(&item) {
            return Err("duplicate entry in --setting-sources".into());
        }
        seen.push(item);
    }
    Ok(())
}

fn push_common_args(matches: &clap::ArgMatches, native: &mut Vec<String>) -> Result<()> {
    if let Some(model) = matches.get_one::<String>("model") {
        validate_model(model)?;
        native.extend(["--model".into(), model.clone()]);
    }
    if let Some(effort) = matches.get_one::<String>("effort") {
        native.extend(["--effort".into(), effort.clone()]);
    }
    if let Some(prompt) = matches.get_one::<String>("system-prompt") {
        validate_text_arg("--system-prompt", prompt)?;
        native.extend(["--system-prompt".into(), prompt.clone()]);
    }
    if let Some(prompt) = matches.get_one::<String>("append-system-prompt") {
        validate_text_arg("--append-system-prompt", prompt)?;
        native.extend(["--append-system-prompt".into(), prompt.clone()]);
    }
    if let Some(tools) = matches.get_one::<String>("tools") {
        validate_tools(tools)?;
        native.extend(["--tools".into(), tools.clone()]);
    }
    if let Some(rules) = matches.get_one::<String>("disallowed-tools") {
        validate_disallowed_tools(rules)?;
        native.extend(["--disallowed-tools".into(), rules.clone()]);
    }
    if let Some(schema) = matches.get_one::<String>("json-schema") {
        validate_json_schema(schema)?;
        native.extend(["--json-schema".into(), schema.clone()]);
    }
    if let Some(budget) = matches.get_one::<String>("max-budget-usd") {
        validate_max_budget_usd(budget)?;
        native.extend(["--max-budget-usd".into(), budget.clone()]);
    }
    if matches.get_flag("no-session-persistence") {
        native.push("--no-session-persistence".into());
    }
    if let Some(resume) = matches.get_one::<String>("resume") {
        if !uuid(resume) {
            return Err("invalid --resume: expected a UUID".into());
        }
        native.extend(["--resume".into(), resume.clone()]);
    }
    if matches.get_flag("fork-session") {
        native.push("--fork-session".into());
    }
    if let Some(session_id) = matches.get_one::<String>("session-id") {
        if !uuid(session_id) {
            return Err("invalid --session-id: expected a UUID".into());
        }
        native.extend(["--session-id".into(), session_id.clone()]);
    }
    if let Some(sources) = matches.get_one::<String>("setting-sources") {
        validate_setting_sources(sources)?;
        native.extend(["--setting-sources".into(), sources.clone()]);
    }
    if let Some(mode) = matches.get_one::<String>("permission-mode") {
        if !super::launch::PERMISSION_MODES.contains(&mode.as_str()) {
            return Err("invalid --permission-mode".into());
        }
        native.extend(["--permission-mode".into(), mode.clone()]);
    }
    if let Some(target) = matches.get_one::<String>("permission-prompts") {
        native.extend(["--permission-prompts".into(), target.clone()]);
    }
    Ok(())
}

fn build_print_args(args: &[String]) -> Result<(String, Vec<String>)> {
    let matches = parse_for(&PRINT, args)?;
    let format = matches
        .get_one::<String>("output-format")
        .map_or("json", String::as_str)
        .to_owned();
    let prompt = matches
        .get_one::<String>("PROMPT")
        .ok_or("missing PROMPT")?;
    validate_prompt(prompt)?;

    let mut native = vec!["--print".into(), "--output-format".into(), format.clone()];
    push_common_args(&matches, &mut native)?;
    native.push("--".into());
    native.push(prompt.clone());
    Ok((format, native))
}

fn build_stream_args(args: &[String]) -> Result<Vec<String>> {
    let matches = parse_for(&PRINT_STREAM, args)?;
    let prompt = matches
        .get_one::<String>("PROMPT")
        .ok_or("missing PROMPT")?;
    validate_prompt(prompt)?;

    let mut native = vec![
        "--print".into(),
        "--output-format".into(),
        "stream-json".into(),
        "--verbose".into(),
    ];
    if matches.get_flag("include-partial-messages") {
        native.push("--include-partial-messages".into());
    }
    if matches.get_flag("include-hook-events") {
        native.push("--include-hook-events".into());
    }
    if matches.get_flag("forward-subagent-text") {
        native.push("--forward-subagent-text".into());
    }
    push_common_args(&matches, &mut native)?;
    native.push("--".into());
    native.push(prompt.clone());
    Ok(native)
}

fn extract_result_error(value: &Value) -> Option<String> {
    if let Some(msg) = value
        .get("result")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        return Some(msg.to_owned());
    }
    if let Some(errors) = value.get("errors").and_then(Value::as_array) {
        let msgs: Vec<&str> = errors
            .iter()
            .filter_map(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .collect();
        if !msgs.is_empty() {
            return Some(msgs.join("; "));
        }
    }
    None
}

fn format_failure(status: std::process::ExitStatus, stderr: &str, stdout: &str) -> String {
    let err = stderr.trim();
    if !err.is_empty() {
        return format!("claude --print failed ({status}): {err}");
    }
    let out = stdout.trim();
    if !out.is_empty() {
        if let Ok(parsed) = serde_json::from_str::<Value>(out)
            && let Some(msg) = extract_result_error(&parsed)
        {
            return format!("claude --print failed ({status}): {msg}");
        }
        return format!("claude --print failed ({status}): {out}");
    }
    format!("claude --print failed ({status})")
}

fn optional_string_field(payload: &Value, key: &str) -> Result<Value> {
    match payload.get(key) {
        None | Some(Value::Null) => Ok(Value::Null),
        Some(Value::String(s)) => Ok(Value::String(s.clone())),
        _ => Err(format!("claude --print JSON payload has non-string {key}").into()),
    }
}

fn parse_print_output(format: &str, raw: &str, exit_code: i32, stderr: &str) -> Result<Value> {
    let stderr_value = if stderr.is_empty() {
        Value::Null
    } else {
        Value::String(stderr.to_owned())
    };
    match format {
        "text" => {
            let trimmed = raw
                .strip_suffix("\r\n")
                .or_else(|| raw.strip_suffix('\n'))
                .unwrap_or(raw)
                .to_owned();
            Ok(json!({
                "format": "text",
                "text": trimmed,
                "raw": raw,
                "session_id": Value::Null,
                "stop_reason": Value::Null,
                "subtype": Value::Null,
                "is_error": false,
                "exit_code": exit_code,
                "stderr": stderr_value,
                "errors": Value::Null,
                "structured_output": Value::Null,
                "usage": Value::Null,
                "payload": Value::Null,
            }))
        }
        "json" => {
            let trimmed = raw.trim();
            if trimmed.is_empty() {
                return Err("claude --print returned empty JSON output".into());
            }
            let payload: Value = serde_json::from_str(trimmed)
                .map_err(|e| format!("claude --print returned invalid JSON: {e}"))?;
            if !payload.is_object() {
                return Err("claude --print JSON result must be an object".into());
            }
            if payload.get("type").and_then(Value::as_str) != Some("result") {
                return Err("claude --print JSON payload missing type=\"result\"".into());
            }
            let is_error = payload
                .get("is_error")
                .and_then(Value::as_bool)
                .ok_or("claude --print JSON payload missing boolean is_error")?;
            let session_id = match optional_string_field(&payload, "session_id")? {
                Value::String(s) if !s.is_empty() => Value::String(s),
                Value::Null if is_error => Value::Null,
                Value::String(_) if is_error => Value::Null,
                _ => return Err("claude --print JSON payload missing session_id".into()),
            };
            let text = optional_string_field(&payload, "result")?;
            let stop_reason = optional_string_field(&payload, "stop_reason")?;
            let subtype = optional_string_field(&payload, "subtype")?;
            let errors = payload.get("errors").cloned().unwrap_or(Value::Null);
            let structured_output = payload
                .get("structured_output")
                .cloned()
                .unwrap_or(Value::Null);
            let usage = payload.get("usage").cloned().unwrap_or(Value::Null);
            Ok(json!({
                "format": "json",
                "text": text,
                "raw": raw,
                "session_id": session_id,
                "stop_reason": stop_reason,
                "subtype": subtype,
                "is_error": is_error,
                "exit_code": exit_code,
                "stderr": stderr_value,
                "errors": errors,
                "structured_output": structured_output,
                "usage": usage,
                "payload": payload,
            }))
        }
        other => Err(format!("unsupported output format {other:?}").into()),
    }
}

fn run_print(args: &[String]) -> Result<Output> {
    let (format, native_args) = build_print_args(args)?;
    let mut stdout_buf = Vec::new();
    let (status, stderr) = crate::core::supervisor::drive_supervised(
        &super::super::PRINT_SUPERVISOR,
        &native_args,
        |chunk| {
            stdout_buf.extend_from_slice(chunk);
            Ok(())
        },
    )?;
    let stdout = String::from_utf8(stdout_buf)?;
    let Some(exit_code) = status.code() else {
        return Err(format_failure(status, &stderr, &stdout).into());
    };
    if format == "json" {
        match parse_print_output(&format, &stdout, exit_code, &stderr) {
            Ok(parsed) => return Ok(Output::Json(parsed)),
            Err(parse_err) => {
                if !status.success() {
                    return Err(format_failure(status, &stderr, &stdout).into());
                }
                return Err(parse_err);
            }
        }
    }
    if !status.success() {
        return Err(format_failure(status, &stderr, &stdout).into());
    }
    Ok(Output::Json(parse_print_output(
        &format, &stdout, exit_code, &stderr,
    )?))
}

fn parse_stream_event(line: &str) -> Result<(Value, bool, Option<String>)> {
    let event: Value = serde_json::from_str(line)
        .map_err(|e| format!("claude print stream returned invalid JSONL: {e}"))?;
    if !event.is_object() {
        return Err("claude print stream event must be a JSON object".into());
    }
    let event_type = event
        .get("type")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .ok_or("claude print stream event missing non-empty string type")?
        .to_owned();
    let subtype = optional_string_field(&event, "subtype")?;
    let session_id = optional_string_field(&event, "session_id")?;
    let is_result = event_type == "result";
    let result_error = if is_result && event.get("is_error").and_then(Value::as_bool) == Some(true)
    {
        Some(
            extract_result_error(&event)
                .unwrap_or_else(|| "print stream returned is_error=true".to_owned()),
        )
    } else {
        None
    };
    let item = json!({
        "type": event_type,
        "subtype": subtype,
        "session_id": session_id,
        "event": event,
    });
    if !STREAM_EVENT_SHAPE.accepts(&item) {
        return Err("unexpected print stream event shape".into());
    }
    Ok((item, is_result, result_error))
}

fn emit_stream_line(
    line: &str,
    saw_result: &mut bool,
    result_error: &mut Option<String>,
    out: &mut impl Write,
) -> Result<()> {
    let trimmed = line.trim();
    if trimmed.is_empty() {
        return Ok(());
    }
    let (item, is_result, err_msg) = parse_stream_event(trimmed)?;
    if is_result {
        *saw_result = true;
    }
    if err_msg.is_some() {
        *result_error = err_msg;
    }
    let record = json!({
        "meta": {
            "harness": super::NAME,
            "namespace": "cli",
            "binding": PRINT_STREAM.name,
            "implementation": "cli",
            "outcome": "observed",
        },
        "result": item,
    });
    writeln!(out, "{record}")?;
    out.flush()?;
    Ok(())
}

fn run_stream(args: &[String]) -> Result<Output> {
    let native_args = build_stream_args(args)?;
    let mut saw_result = false;
    let mut result_error: Option<String> = None;
    let mut line_buf: Vec<u8> = Vec::new();
    let mut out = std::io::stdout().lock();

    let (status, stderr_text) = crate::core::supervisor::drive_supervised(
        &super::super::PRINT_SUPERVISOR,
        &native_args,
        |chunk| {
            line_buf.extend_from_slice(chunk);
            while let Some(pos) = line_buf.iter().position(|&b| b == b'\n') {
                let line_bytes: Vec<u8> = line_buf.drain(..=pos).collect();
                let line = std::str::from_utf8(&line_bytes)?;
                emit_stream_line(line, &mut saw_result, &mut result_error, &mut out)?;
            }
            Ok(())
        },
    )?;
    if !line_buf.is_empty() {
        let line = std::str::from_utf8(&line_buf)?;
        emit_stream_line(line, &mut saw_result, &mut result_error, &mut out)?;
    }
    drop(out);

    if !status.success() {
        if !stderr_text.trim().is_empty() || result_error.is_none() {
            return Err(format_failure(status, &stderr_text, "").into());
        }
        if let Some(detail) = result_error {
            return Err(format!("claude --print failed ({status}): {detail}").into());
        }
    }
    if let Some(detail) = result_error {
        return Err(format!("claude print stream failed: {detail}").into());
    }
    if !saw_result {
        return Err("claude print stream ended without a terminal result event".into());
    }
    Ok(Output::Streamed)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn args(items: &[&str]) -> Vec<String> {
        items.iter().map(|s| (*s).to_owned()).collect()
    }

    #[test]
    fn builds_valid_print_args_with_defaults_and_composable_options() {
        let (fmt, native) = build_print_args(&args(&["hello"])).unwrap();
        assert_eq!(fmt, "json");
        assert_eq!(
            native,
            ["--print", "--output-format", "json", "--", "hello"]
        );

        let schema = r#"{"type":"object","properties":{"ok":{"type":"boolean"}}}"#;
        let sid = "11111111-2222-4333-8444-555555555555";
        let (fmt, native) = build_print_args(&args(&[
            "--output-format",
            "text",
            "--model",
            "sonnet",
            "--effort",
            "low",
            "--append-system-prompt",
            "be concise",
            "--tools",
            "Read,Edit",
            "--disallowed-tools",
            "Bash(rm *)",
            "--json-schema",
            schema,
            "--max-budget-usd",
            "0.25",
            "--no-session-persistence",
            "--session-id",
            sid,
            "--setting-sources",
            "user,local",
            "--permission-prompts",
            "none",
            "--",
            "--version",
        ]))
        .unwrap();
        assert_eq!(fmt, "text");
        assert_eq!(
            native,
            [
                "--print",
                "--output-format",
                "text",
                "--model",
                "sonnet",
                "--effort",
                "low",
                "--append-system-prompt",
                "be concise",
                "--tools",
                "Read,Edit",
                "--disallowed-tools",
                "Bash(rm *)",
                "--json-schema",
                schema,
                "--max-budget-usd",
                "0.25",
                "--no-session-persistence",
                "--session-id",
                sid,
                "--setting-sources",
                "user,local",
                "--permission-prompts",
                "none",
                "--",
                "--version",
            ]
        );
    }

    #[test]
    fn builds_valid_stream_args() {
        let native = build_stream_args(&args(&[
            "--include-partial-messages",
            "--include-hook-events",
            "--forward-subagent-text",
            "--no-session-persistence",
            "--system-prompt",
            "custom system",
            "stream me",
        ]))
        .unwrap();
        assert_eq!(
            native,
            [
                "--print",
                "--output-format",
                "stream-json",
                "--verbose",
                "--include-partial-messages",
                "--include-hook-events",
                "--forward-subagent-text",
                "--system-prompt",
                "custom system",
                "--no-session-persistence",
                "--",
                "stream me",
            ]
        );
    }

    #[test]
    fn rejects_invalid_print_and_stream_args() {
        for raw in [
            &[][..],
            &[""],
            &["   "],
            &["--output-format", "stream-json", "hi"],
            &["--output-format", "yaml", "hi"],
            &["--model", "", "hi"],
            &["--model", "-bad", "hi"],
            &["--model", "bad model", "hi"],
            &["--effort", "extreme", "hi"],
            &["--system-prompt", "a", "--append-system-prompt", "b", "hi"],
            &["--tools", "default,Read", "hi"],
            &["--tools", "Read,read", "hi"],
            &["--disallowed-tools", "", "hi"],
            &["--disallowed-tools", "Bash(", "hi"],
            &["--json-schema", "not-json", "hi"],
            &["--json-schema", "[1,2,3]", "hi"],
            &["--max-budget-usd", "0", "hi"],
            &["--max-budget-usd", "-1", "hi"],
            &["--max-budget-usd", "+1", "hi"],
            &["--max-budget-usd", "NaN", "hi"],
            &["--resume", "not-a-uuid", "hi"],
            &["--session-id", "not-a-uuid", "hi"],
            &[
                "--resume",
                "11111111-2222-4333-8444-555555555555",
                "--session-id",
                "22222222-3333-4444-8555-666666666666",
                "hi",
            ],
            &["--setting-sources", "managed", "hi"],
            &["--setting-sources", "user,user", "hi"],
            &["--permission-prompts", "auto", "hi"],
            &["--unknown-flag", "hi"],
        ] {
            assert!(
                build_print_args(&args(raw)).is_err(),
                "expected print error for {raw:?}"
            );
        }

        for raw in [
            &[][..],
            &["   "],
            &["--output-format", "json", "hi"],
            &["--max-budget-usd", "0", "hi"],
            &["--json-schema", "123", "hi"],
        ] {
            assert!(
                build_stream_args(&args(raw)).is_err(),
                "expected stream error for {raw:?}"
            );
        }
    }

    #[test]
    fn parses_print_outputs_and_fails_closed() {
        let text = parse_print_output("text", "hello world\n", 0, "").unwrap();
        assert!(PRINT_RESULT_SHAPE.accepts(&text));
        assert_eq!(text["format"], "text");
        assert_eq!(text["text"], "hello world");
        assert_eq!(text["raw"], "hello world\n");
        assert_eq!(text["exit_code"], 0);
        assert!(text["stderr"].is_null());

        let ok_json = json!({
            "type": "result",
            "subtype": "success",
            "is_error": false,
            "result": "ok",
            "session_id": "11111111-2222-4333-8444-555555555555",
            "stop_reason": "end_turn",
            "structured_output": {"answer": "42"},
            "usage": {"input_tokens": 5, "output_tokens": 2}
        })
        .to_string();
        let parsed = parse_print_output("json", &ok_json, 0, "").unwrap();
        assert!(PRINT_RESULT_SHAPE.accepts(&parsed));
        assert_eq!(parsed["text"], "ok");
        assert_eq!(parsed["exit_code"], 0);
        assert_eq!(parsed["structured_output"], json!({"answer": "42"}));

        let err_json = json!({
            "type": "result",
            "subtype": "error_max_structured_output_retries",
            "is_error": true,
            "errors": ["Failed to provide valid structured output"],
            "session_id": "11111111-2222-4333-8444-555555555555",
            "stop_reason": "tool_use",
            "terminal_reason": "structured_output_retry_exhausted",
            "usage": {"input_tokens": 50, "output_tokens": 25},
            "structured_output": {"partial": true}
        })
        .to_string();
        let parsed_err = parse_print_output("json", &err_json, 1, "warn\n").unwrap();
        assert!(PRINT_RESULT_SHAPE.accepts(&parsed_err));
        assert_eq!(parsed_err["is_error"], true);
        assert_eq!(parsed_err["exit_code"], 1);
        assert_eq!(parsed_err["stderr"], "warn\n");
        assert_eq!(parsed_err["subtype"], "error_max_structured_output_retries");
        assert_eq!(parsed_err["stop_reason"], "tool_use");
        assert_eq!(
            parsed_err["errors"],
            json!(["Failed to provide valid structured output"])
        );
        assert_eq!(parsed_err["structured_output"], json!({"partial": true}));
        assert_eq!(parsed_err["usage"]["output_tokens"], 25);
        assert_eq!(
            parsed_err["payload"]["terminal_reason"],
            "structured_output_retry_exhausted"
        );
        assert_eq!(parsed_err["raw"], err_json);

        // Fatal startup error result without session_id still preserves payload when is_error=true.
        let no_sid_err = json!({
            "type": "result",
            "subtype": "error_during_execution",
            "is_error": true,
            "errors": ["startup failed"]
        })
        .to_string();
        let parsed_no_sid = parse_print_output("json", &no_sid_err, 1, "").unwrap();
        assert!(PRINT_RESULT_SHAPE.accepts(&parsed_no_sid));
        assert!(parsed_no_sid["session_id"].is_null());
        assert_eq!(parsed_no_sid["errors"], json!(["startup failed"]));

        for bad in [
            "",
            "not json",
            "[]",
            r#"{"type":"assistant","is_error":false,"session_id":"s1"}"#,
            r#"{"type":"result","is_error":false}"#,
            r#"{"type":"result","session_id":"s1"}"#,
            r#"{"type":"result","is_error":false,"session_id":123}"#,
        ] {
            assert!(
                parse_print_output("json", bad, 0, "").is_err(),
                "expected parse error for {bad}"
            );
        }
    }

    #[test]
    fn parses_and_emits_stream_events_including_error_results() {
        let (item, is_result, err) = parse_stream_event(
            r#"{"type":"system","subtype":"init","session_id":"sid-1","model":"opus"}"#,
        )
        .unwrap();
        assert!(!is_result);
        assert!(err.is_none());
        assert_eq!(item["type"], "system");
        assert_eq!(item["subtype"], "init");
        assert_eq!(item["session_id"], "sid-1");

        let (item, is_result, err) = parse_stream_event(
            r#"{"type":"result","subtype":"error","is_error":true,"result":"boom","session_id":"sid-1"}"#,
        )
        .unwrap();
        assert!(is_result);
        assert_eq!(err.as_deref(), Some("boom"));
        assert_eq!(item["type"], "result");

        let (item_errors, is_result_2, err_2) = parse_stream_event(
            r#"{"type":"result","subtype":"error_max_budget_usd","is_error":true,"errors":["budget hit"],"session_id":"sid-2","usage":{"output_tokens":3}}"#,
        )
        .unwrap();
        assert!(is_result_2);
        assert_eq!(err_2.as_deref(), Some("budget hit"));
        assert_eq!(item_errors["event"]["usage"]["output_tokens"], 3);

        let mut saw_result = false;
        let mut result_error = None;
        let mut buf = Vec::new();
        emit_stream_line(
            r#"{"type":"system","subtype":"init","session_id":"sid-2"}"#,
            &mut saw_result,
            &mut result_error,
            &mut buf,
        )
        .unwrap();
        emit_stream_line(
            r#"{"type":"result","subtype":"error_max_budget_usd","is_error":true,"errors":["budget hit"],"session_id":"sid-2","usage":{"output_tokens":3}}"#,
            &mut saw_result,
            &mut result_error,
            &mut buf,
        )
        .unwrap();
        assert!(saw_result);
        assert_eq!(result_error.as_deref(), Some("budget hit"));
        let emitted: Vec<Value> = String::from_utf8(buf)
            .unwrap()
            .lines()
            .map(|l| serde_json::from_str(l).unwrap())
            .collect();
        assert_eq!(emitted.len(), 2);
        assert_eq!(emitted[0]["result"]["type"], "system");
        assert_eq!(emitted[1]["result"]["type"], "result");
        assert_eq!(emitted[1]["result"]["event"]["is_error"], true);
        assert_eq!(
            emitted[1]["result"]["event"]["errors"],
            json!(["budget hit"])
        );

        for bad in [
            "not json",
            "[]",
            "{}",
            r#"{"type":""}"#,
            r#"{"type":123}"#,
            r#"{"type":"system","subtype":1}"#,
            r#"{"type":"system","session_id":1}"#,
        ] {
            assert!(
                parse_stream_event(bad).is_err(),
                "expected stream parse error for {bad}"
            );
        }
    }

    #[test]
    fn headless_settings_controls_validate_and_forward() {
        for mode in super::super::launch::PERMISSION_MODES {
            let (_, print_native) =
                build_print_args(&args(&["--permission-mode", mode, "hello"])).unwrap();
            assert!(
                print_native
                    .windows(2)
                    .any(|w| w == ["--permission-mode", mode])
            );
            let stream_native =
                build_stream_args(&args(&["--permission-mode", mode, "hello"])).unwrap();
            assert!(
                stream_native
                    .windows(2)
                    .any(|w| w == ["--permission-mode", mode])
            );
        }

        for bad in ["bypassPermissions", "bogus", "Plan", ""] {
            assert!(build_print_args(&args(&["--permission-mode", bad, "hello"])).is_err());
            assert!(build_stream_args(&args(&["--permission-mode", bad, "hello"])).is_err());
        }

        let sid = "11111111-1111-4111-8111-111111111111";
        let (_, print_fork) =
            build_print_args(&args(&["--resume", sid, "--fork-session", "hello"])).unwrap();
        assert!(print_fork.windows(2).any(|w| w == ["--resume", sid]));
        assert!(print_fork.iter().any(|a| a == "--fork-session"));

        let stream_fork =
            build_stream_args(&args(&["--resume", sid, "--fork-session", "hello"])).unwrap();
        assert!(stream_fork.windows(2).any(|w| w == ["--resume", sid]));
        assert!(stream_fork.iter().any(|a| a == "--fork-session"));

        assert!(build_print_args(&args(&["--fork-session", "hello"])).is_err());
        assert!(build_stream_args(&args(&["--fork-session", "hello"])).is_err());
    }

    #[test]
    fn registered_print_and_stream_controls_match_invocation_scope_and_receipts() {
        let schema = r#"{"type":"object","properties":{"ok":{"type":"boolean"}}}"#;
        let print_matches = parse_for(
            &PRINT,
            &args(&[
                "--output-format",
                "text",
                "--json-schema",
                schema,
                "--max-budget-usd",
                "0.50",
                "--no-session-persistence",
                "--permission-prompts",
                "none",
                "hello",
            ]),
        )
        .unwrap();
        assert_eq!(
            PRINT.controls(CONTROLS.iter(), &print_matches),
            [
                "cli.print.output-format",
                "cli.print.json-schema",
                "cli.print.max-budget-usd",
                "cli.print.no-session-persistence",
                "cli.permission-prompts",
            ]
        );

        let stream_matches = parse_for(
            &PRINT_STREAM,
            &args(&[
                "--include-partial-messages",
                "--include-hook-events",
                "--forward-subagent-text",
                "hello",
            ]),
        )
        .unwrap();
        assert_eq!(
            PRINT_STREAM.controls(CONTROLS.iter(), &stream_matches),
            [
                "cli.print.include-partial-messages",
                "cli.print.include-hook-events",
                "cli.print.forward-subagent-text",
            ]
        );
    }
}
