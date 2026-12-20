use super::temp_hooks::{
    build_cli_hook_flags, build_cli_trust_state_flag, on_argument, parse_temp_hooks,
    resolve_session_flags_trust, toml_basic_string, trust_hooks_argument,
};
use crate::core::contract::*;
use crate::core::{Binding, Implementation, Output, Result, Target};
use clap::Arg;
use serde_json::{Value, json};
use std::path::Path;
use std::process::ExitStatus;

const SANDBOX_MODES: [&str; 3] = ["read-only", "workspace-write", "danger-full-access"];

const USAGE_SHAPE: Shape = Shape::Object(&[
    ("input_tokens", Shape::Integer),
    ("cached_input_tokens", Shape::Integer),
    ("cache_write_input_tokens", Shape::Integer),
    ("output_tokens", Shape::Integer),
    ("reasoning_output_tokens", Shape::Integer),
]);

const MESSAGE_SHAPE: Shape = Shape::Object(&[
    ("id", Shape::String),
    ("text", Shape::String),
    ("phase", Shape::Nullable(&Shape::String)),
]);

pub const RESULT_SHAPE: Shape = Shape::Object(&[
    ("thread_id", Shape::String),
    ("status", Shape::String),
    ("text", Shape::Nullable(&Shape::String)),
    ("message_id", Shape::Nullable(&Shape::String)),
    ("phase", Shape::Nullable(&Shape::String)),
    ("messages", Shape::Array(&MESSAGE_SHAPE)),
    ("usage", Shape::Nullable(&USAGE_SHAPE)),
    ("events", Shape::Array(&Shape::Any)),
]);

fn arguments() -> Vec<Arg> {
    vec![
        option("model", "MODEL"),
        option("sandbox", "MODE").value_parser(SANDBOX_MODES),
        option("cd", "DIR"),
        option("output-schema", "FILE"),
        option("instructions", "TEXT")
            .conflicts_with("instructions-file")
            .help("Set base instructions unless model_instructions_file is configured. Use --instructions-file to override that file."),
        option("instructions-file", "FILE")
            .conflicts_with("instructions")
            .help(
                "Replace base system instructions from a file via `-c model_instructions_file=...`",
            ),
        flag("ephemeral"),
        option("resume", "SESSION_ID")
            .help("Resume an existing session by explicit UUID"),
        flag("skip-git-repo-check"),
        flag("strict-config"),
        on_argument(),
        trust_hooks_argument(),
        positional("PROMPT"),
    ]
}

pub const EXEC: Binding = Binding::new(
    "launch.exec",
    "Run a non-interactive Codex prompt via native exec JSON and return a structured assistant result",
    "cli/src/main.rs#Subcommand::Exec, exec/src/cli.rs#Cli, exec/src/exec_events.rs#ThreadEvent",
    &Implementation::cli(Target::Global(run)),
)
.bind(Contract {
    path: "cli exec",
    args: arguments,
    effect: Effect::Submit,
    response: Response::Json(RESULT_SHAPE),
});

pub const CONTROLS: &[Binding] = &[
    EXEC.input(
        "exec.control.resume",
        "resume",
        "Resume a saved session by explicit UUID via `codex exec resume <SESSION_ID>`",
        "exec/src/cli.rs#Command::Resume",
    ),
    EXEC.input(
        "launch.exec.instructions", "instructions",
        "Set base system instructions for non-interactive exec. A configured model_instructions_file takes precedence over --instructions. Use --instructions-file to override it.",
        "core/src/config/mod.rs#Config::base_instructions, utils/cli/src/legacy_fields.rs#instructions",
    ),
    EXEC.input(
        "launch.exec.instructions-file", "instructions-file",
        "Set model_instructions_file for non-interactive exec",
        "utils/cli/src/legacy_fields.rs#model_instructions_file",
    ),
    EXEC.input(
        "launch.exec.on",
        "on",
        "Attach a temporary SessionStart or UserPromptSubmit command hook for this invocation only via sessionFlags (repeatable)",
        "harnctl derived recipe over -c hooks.<Event>",
    )
    .derived(),
    EXEC.input(
        "launch.exec.trust_hooks",
        "trust-hooks",
        "Resolve real currentHash via disposable dry app-server and supply session-only hooks.state for requested --on hooks",
        "harnctl derived recipe over dry hooks/list and -c hooks.state",
    )
    .derived(),
];

#[cfg(test)]
fn annotate(receipt: &mut Value, args: &[String]) -> Result<()> {
    receipt["controls"] = json!(EXEC.controls(CONTROLS.iter(), &parse(args)?));
    Ok(())
}

fn parse(args: &[String]) -> Result<clap::ArgMatches> {
    Ok(EXEC
        .contract
        .unwrap()
        .parser()
        .try_get_matches_from(std::iter::once("cli exec").chain(args.iter().map(String::as_str)))?)
}

fn validate_prompt(prompt: &str) -> Result<()> {
    if prompt.trim().is_empty() {
        return Err("prompt must not be empty".into());
    }
    if prompt == "-" {
        return Err("prompt '-' (stdin sentinel) is not supported by typed exec".into());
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

fn build_exec_args_with_target(args: &[String]) -> Result<(Vec<String>, Option<String>)> {
    let matches = parse(args)?;
    let prompt = matches
        .get_one::<String>("PROMPT")
        .ok_or("missing PROMPT")?;
    validate_prompt(prompt)?;

    let resume = matches.get_one::<String>("resume").cloned();
    if resume.as_deref().is_some_and(|id| !super::is_uuid(id)) {
        return Err("expected session UUID for --resume".into());
    }
    let temp_hooks = parse_temp_hooks(&matches)?;

    let mut native_args = vec!["exec".to_owned(), "--json".to_owned()];

    let mut dry_cwd: Option<&str> = None;
    let mut extra_cli_flags: Vec<String> = Vec::new();

    if let Some(model) = matches.get_one::<String>("model") {
        validate_model(model)?;
        native_args.extend(["--model".to_owned(), model.to_owned()]);
    }
    if let Some(sandbox) = matches.get_one::<String>("sandbox") {
        native_args.extend(["--sandbox".to_owned(), sandbox.to_owned()]);
    }
    if let Some(dir) = matches.get_one::<String>("cd") {
        validate_dir(dir)?;
        dry_cwd = Some(dir.as_str());
        native_args.extend(["--cd".to_owned(), dir.to_owned()]);
    }
    if let Some(schema) = matches.get_one::<String>("output-schema") {
        validate_output_schema(schema)?;
        native_args.extend(["--output-schema".to_owned(), schema.to_owned()]);
    }
    if let Some(instructions) = matches.get_one::<String>("instructions") {
        validate_instructions(instructions)?;
        let val = format!("instructions={}", toml_basic_string(instructions));
        native_args.extend(["-c".to_owned(), val.clone()]);
        extra_cli_flags.extend(["-c".to_owned(), val]);
    }
    if let Some(path) = matches.get_one::<String>("instructions-file") {
        let resolved = validate_instructions_file(path)?;
        let val = format!("model_instructions_file={}", toml_basic_string(&resolved));
        native_args.extend(["-c".to_owned(), val.clone()]);
        extra_cli_flags.extend(["-c".to_owned(), val]);
    }
    if matches.get_flag("ephemeral") {
        native_args.push("--ephemeral".to_owned());
    }
    if matches.get_flag("skip-git-repo-check") {
        native_args.push("--skip-git-repo-check".to_owned());
    }
    if matches.get_flag("strict-config") {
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
    let (native_args, resume) = build_exec_args_with_target(args)?;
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

fn parse_i64_field(
    obj: &serde_json::Map<String, Value>,
    key: &str,
    default: Option<i64>,
) -> Result<i64> {
    match obj.get(key) {
        Some(value) => value
            .as_i64()
            .ok_or_else(|| format!("codex exec usage.{key} must be an integer").into()),
        None => default.ok_or_else(|| format!("codex exec usage missing {key}").into()),
    }
}

fn parse_usage(value: &Value) -> Result<Value> {
    let obj = value
        .as_object()
        .ok_or("codex exec turn.completed usage must be an object")?;
    Ok(json!({
        "input_tokens": parse_i64_field(obj, "input_tokens", None)?,
        "cached_input_tokens": parse_i64_field(obj, "cached_input_tokens", None)?,
        "cache_write_input_tokens": parse_i64_field(obj, "cache_write_input_tokens", Some(0))?,
        "output_tokens": parse_i64_field(obj, "output_tokens", None)?,
        "reasoning_output_tokens": parse_i64_field(obj, "reasoning_output_tokens", None)?,
    }))
}

fn parse_exec_output(stdout: &str, stderr: &str, status: ExitStatus) -> Result<Value> {
    let mut thread_id: Option<String> = None;
    let mut messages: Vec<Value> = Vec::new();
    let mut usage: Option<Value> = None;
    let mut events: Vec<Value> = Vec::new();
    let mut turn_completed = false;
    let mut turn_failed: Option<String> = None;
    let mut fatal_error: Option<String> = None;

    for (index, raw_line) in stdout.lines().enumerate() {
        let line = raw_line.trim();
        if line.is_empty() {
            continue;
        }
        let event: Value = serde_json::from_str(line).map_err(|e| {
            format!(
                "codex exec emitted invalid JSONL on line {}: {e}",
                index + 1
            )
        })?;
        let obj = event
            .as_object()
            .ok_or_else(|| format!("codex exec emitted non-object JSONL on line {}", index + 1))?;
        let kind = obj.get("type").and_then(Value::as_str).ok_or_else(|| {
            format!(
                "codex exec JSONL event missing string 'type' on line {}",
                index + 1
            )
        })?;

        match kind {
            "thread.started" => {
                let id = obj
                    .get("thread_id")
                    .and_then(Value::as_str)
                    .filter(|s| !s.is_empty())
                    .ok_or("codex exec thread.started missing non-empty thread_id")?;
                thread_id = Some(id.to_owned());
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
                turn_completed = true;
                usage = Some(parse_usage(
                    obj.get("usage")
                        .ok_or("codex exec turn.completed missing usage")?,
                )?);
            }
            "turn.failed" => {
                let message = obj
                    .get("error")
                    .and_then(|e| e.get("message"))
                    .and_then(Value::as_str)
                    .unwrap_or("turn failed");
                turn_failed = Some(message.to_owned());
            }
            "error" => {
                let message = obj
                    .get("message")
                    .and_then(Value::as_str)
                    .unwrap_or("codex exec stream error");
                fatal_error = Some(message.to_owned());
            }
            _ => {}
        }

        events.push(event);
    }

    if let Some(message) = turn_failed {
        return Err(format!("codex exec turn failed: {message}").into());
    }
    if !status.success() {
        if let Some(message) = fatal_error {
            return Err(format!("codex exec failed ({status}): {message}").into());
        }
        let detail = stderr.trim();
        if detail.is_empty() {
            return Err(format!("codex exec failed ({status})").into());
        }
        return Err(format!("codex exec failed ({status}): {detail}").into());
    }
    if let Some(message) = fatal_error
        && !turn_completed
    {
        return Err(format!("codex exec error: {message}").into());
    }
    if !turn_completed {
        return Err("codex exec stream ended without turn.completed".into());
    }
    let thread_id = thread_id.ok_or("codex exec stream missing thread.started")?;

    let (text, message_id, phase) = match messages.last() {
        Some(last) => (
            last["text"].clone(),
            last["id"].clone(),
            last["phase"].clone(),
        ),
        None => (Value::Null, Value::Null, Value::Null),
    };

    Ok(json!({
        "thread_id": thread_id,
        "status": "completed",
        "text": text,
        "message_id": message_id,
        "phase": phase,
        "messages": messages,
        "usage": usage,
        "events": events,
    }))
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

fn run(args: &[String]) -> Result<Output> {
    let (native_args, resume_id) = build_exec_args_with_target(args)?;
    let mut stdout_buf = Vec::new();
    let (status, stderr) = crate::core::supervisor::drive_supervised(
        &super::super::EXEC_SUPERVISOR,
        &native_args,
        |chunk| {
            stdout_buf.extend_from_slice(chunk);
            Ok(())
        },
    )?;
    let stdout = String::from_utf8(stdout_buf)?;
    let result = parse_exec_output(&stdout, &stderr, status)?;
    if let Some(expected) = resume_id.as_deref() {
        validate_resumed_thread_id(&result, expected)?;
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
    fn rejects_invalid_inputs_before_spawn() {
        for bad in [
            vec![],
            s(&[""]),
            s(&["   \n\t  "]),
            s(&["-"]),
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
        assert_eq!(result["usage"]["cache_write_input_tokens"], 0);
        assert_eq!(result["usage"]["output_tokens"], 6);
        assert_eq!(result["usage"]["reasoning_output_tokens"], 1);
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
    }

    #[test]
    fn fails_closed_on_turn_failed_stream_errors_or_truncated_output() {
        let failed = [
            r#"{"type":"thread.started","thread_id":"t1"}"#,
            r#"{"type":"turn.started"}"#,
            r#"{"type":"turn.failed","error":{"message":"rate limit exceeded"}}"#,
        ]
        .join("\n");
        let err = parse_exec_output(&failed, "", ok_status()).unwrap_err();
        assert!(err.to_string().contains("rate limit exceeded"));

        let malformed = "not-json\n";
        assert!(parse_exec_output(malformed, "", ok_status()).is_err());

        let missing_turn_completed = r#"{"type":"thread.started","thread_id":"t1"}"#;
        assert!(parse_exec_output(missing_turn_completed, "", ok_status()).is_err());

        let missing_thread_started = r#"{"type":"turn.completed","usage":{"input_tokens":1,"cached_input_tokens":0,"output_tokens":1,"reasoning_output_tokens":0}}"#;
        assert!(parse_exec_output(missing_thread_started, "", ok_status()).is_err());

        let nonzero = parse_exec_output("", "boom", fail_status(1)).unwrap_err();
        assert!(nonzero.to_string().contains("boom"));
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
            json!(["exec.control.resume", "launch.exec.instructions"])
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
}
