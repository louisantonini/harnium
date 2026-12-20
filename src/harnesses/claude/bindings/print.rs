use super::launch::uuid;
use crate::core::contract::*;
use crate::core::{Binding, Implementation, Output, Result, Target};
use clap::Arg;
use serde_json::{Value, json};
use std::io::{BufRead, BufReader, Read, Write};
use std::process::{Command, Stdio};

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
            .requires("resume")
            .help("Resume under a new session identity"),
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
    args.push(positional("PROMPT"));
    args
}

fn stream_arguments() -> Vec<Arg> {
    let mut args = vec![
        flag("include-partial-messages").help("Emit partial stream_event deltas as they arrive"),
        flag("include-hook-events").help("Emit hook lifecycle events in the stream"),
        flag("forward-subagent-text").help("Forward subagent text and thinking blocks"),
    ];
    args.extend(common_arguments());
    args.push(positional("PROMPT"));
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

fn format_failure(status: std::process::ExitStatus, stderr: &str, stdout: &str) -> String {
    let err = stderr.trim();
    if !err.is_empty() {
        return format!("claude --print failed ({status}): {err}");
    }
    if let Ok(parsed) = serde_json::from_str::<Value>(stdout.trim())
        && let Some(msg) = parsed.get("result").and_then(Value::as_str)
        && !msg.trim().is_empty()
    {
        return format!("claude --print failed ({status}): {}", msg.trim());
    }
    format!("claude --print failed ({status})")
}

fn parse_print_output(format: &str, raw: String) -> Result<Value> {
    match format {
        "text" => {
            let trimmed = raw
                .strip_suffix("\r\n")
                .or_else(|| raw.strip_suffix('\n'))
                .unwrap_or(&raw)
                .to_owned();
            Ok(json!({
                "format": "text",
                "text": trimmed,
                "raw": raw,
                "session_id": Value::Null,
                "stop_reason": Value::Null,
                "subtype": Value::Null,
                "is_error": false,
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
            if is_error {
                let detail = payload
                    .get("result")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .unwrap_or("print turn returned is_error=true");
                return Err(format!("claude --print failed: {detail}").into());
            }
            let session_id = payload
                .get("session_id")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
                .ok_or("claude --print JSON payload missing session_id")?
                .to_owned();
            let text = match payload.get("result") {
                None | Some(Value::Null) => Value::Null,
                Some(Value::String(s)) => Value::String(s.clone()),
                _ => return Err("claude --print JSON payload has non-string result".into()),
            };
            let stop_reason = match payload.get("stop_reason") {
                None | Some(Value::Null) => Value::Null,
                Some(Value::String(s)) => Value::String(s.clone()),
                _ => return Err("claude --print JSON payload has non-string stop_reason".into()),
            };
            let subtype = match payload.get("subtype") {
                None | Some(Value::Null) => Value::Null,
                Some(Value::String(s)) => Value::String(s.clone()),
                _ => return Err("claude --print JSON payload has non-string subtype".into()),
            };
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
                "is_error": false,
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
    let output = Command::new(super::NAME)
        .args(&native_args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .output()?;
    let stdout = String::from_utf8(output.stdout)?;
    let stderr = String::from_utf8_lossy(&output.stderr);
    if !output.status.success() {
        return Err(format_failure(output.status, &stderr, &stdout).into());
    }
    Ok(Output::Json(parse_print_output(&format, stdout)?))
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
    let subtype = match event.get("subtype") {
        None | Some(Value::Null) => Value::Null,
        Some(Value::String(s)) => Value::String(s.clone()),
        _ => return Err("claude print stream event has non-string subtype".into()),
    };
    let session_id = match event.get("session_id") {
        None | Some(Value::Null) => Value::Null,
        Some(Value::String(s)) => Value::String(s.clone()),
        _ => return Err("claude print stream event has non-string session_id".into()),
    };
    let is_result = event_type == "result";
    let result_error = if is_result && event.get("is_error").and_then(Value::as_bool) == Some(true)
    {
        let detail = event
            .get("result")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or("print stream returned is_error=true");
        Some(detail.to_owned())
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

fn run_stream(args: &[String]) -> Result<Output> {
    let native_args = build_stream_args(args)?;
    let mut child = Command::new(super::NAME)
        .args(&native_args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()?;

    let stdout = child.stdout.take().ok_or("missing claude stdout pipe")?;
    let mut stderr = child.stderr.take().ok_or("missing claude stderr pipe")?;
    let stderr_handle = std::thread::spawn(move || {
        let mut buf = String::new();
        let _ = stderr.read_to_string(&mut buf);
        buf
    });

    let mut saw_result = false;
    let mut result_error: Option<String> = None;
    let mut stream_err: Option<Box<dyn std::error::Error>> = None;
    let reader = BufReader::new(stdout);
    let mut out = std::io::stdout().lock();

    for line in reader.lines() {
        let line = match line {
            Ok(line) => line,
            Err(err) => {
                stream_err = Some(err.into());
                break;
            }
        };
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        match parse_stream_event(trimmed) {
            Ok((item, is_result, err_msg)) => {
                if is_result {
                    saw_result = true;
                }
                if err_msg.is_some() {
                    result_error = err_msg;
                    continue;
                }
                let record = json!({
                    "meta": {
                        "harness": super::NAME,
                        "namespace":"cli","binding": PRINT_STREAM.name,
                        "implementation": "cli",
                        "outcome": "observed",
                    },
                    "result": item,
                });
                if let Err(err) = writeln!(out, "{record}").and_then(|()| out.flush()) {
                    stream_err = Some(err.into());
                    break;
                }
            }
            Err(err) => {
                stream_err = Some(err);
                break;
            }
        }
    }
    drop(out);

    if stream_err.is_some() {
        let _ = child.kill();
    }
    let status = child.wait()?;
    let stderr_text = stderr_handle.join().unwrap_or_default();

    if let Some(err) = stream_err {
        return Err(err);
    }
    if !status.success() {
        return Err(format_failure(status, &stderr_text, "").into());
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
        let text = parse_print_output("text", "hello world\n".into()).unwrap();
        assert!(PRINT_RESULT_SHAPE.accepts(&text));
        assert_eq!(text["format"], "text");
        assert_eq!(text["text"], "hello world");
        assert_eq!(text["raw"], "hello world\n");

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
        let parsed = parse_print_output("json", ok_json).unwrap();
        assert!(PRINT_RESULT_SHAPE.accepts(&parsed));
        assert_eq!(parsed["text"], "ok");
        assert_eq!(parsed["structured_output"], json!({"answer": "42"}));

        for bad in [
            "",
            "not json",
            "[]",
            r#"{"type":"assistant","is_error":false,"session_id":"s1"}"#,
            r#"{"type":"result","is_error":true,"result":"budget exceeded","session_id":"s1"}"#,
            r#"{"type":"result","is_error":false}"#,
            r#"{"type":"result","session_id":"s1"}"#,
        ] {
            assert!(
                parse_print_output("json", bad.into()).is_err(),
                "expected parse error for {bad}"
            );
        }
    }

    #[test]
    fn parses_stream_events_and_fails_closed() {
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
}
