//! Session-scoped terminal controls and the short-lived callback they install.
use crate::core::{Inputs, Result};
use serde_json::{Value, json};
use std::{
    env, fs,
    io::{ErrorKind, Read, Write},
    os::unix::net::UnixStream,
    path::{Path, PathBuf},
    process::{Command, ExitCode, Stdio},
    time::Duration,
};

pub(super) fn status_arg() -> clap::Arg {
    clap::Arg::new("status-socket").long("status-socket").num_args(2).value_names(["SOCKET","HARNCTL"])
        .help("Report native identity, model, directory, context and cost metadata to a private Unix socket via an absolute harnctl path. Delegate home commands. Skip incompatible layouts. Conflicts with --settings or --on.")
}

fn quoted_path(path: &str) -> Result<String> {
    if !Path::new(path).is_absolute() || path.chars().any(char::is_control) {
        return Err(
            "expected absolute callback and socket paths without control characters".into(),
        );
    }
    Ok(format!("'{}'", path.replace('\'', "'\\''")))
}

fn callback(kind: &str, paths: &[String]) -> Result<String> {
    let [socket, exe] = paths else {
        return Err("expected SOCKET and HARNCTL".into());
    };
    Ok(format!(
        "{} __terminal-callback {} {}",
        quoted_path(exe)?,
        kind,
        quoted_path(socket)?
    ))
}

fn context_callback(exe: &str) -> Result<String> {
    if env::var("HARNCTL_SESSION_CONTEXT").is_err() {
        return Err("set HARNCTL_SESSION_CONTEXT to the session instructions".into());
    }
    Ok(format!("{} __terminal-callback context", quoted_path(exe)?))
}

/// Expand the requested SessionStart handlers. Trust always comes from the caller.
pub(super) fn session_hooks(m: &Inputs) -> Result<Inputs> {
    let mut args = m.clone();
    let mut add = |command: String| {
        args.values
            .entry("on".into())
            .or_default()
            .extend(["SessionStart".into(), command]);
    };
    if let Some(exe) = m.text("session-context") {
        let mut command = context_callback(exe)?;
        if let Some(paths) = m.values.get("session-socket") {
            let [socket, _] = paths.as_slice() else {
                return Err("expected SOCKET and HARNCTL".into());
            };
            command.push(' ');
            command.push_str(&quoted_path(socket)?);
        }
        add(command);
    }
    if let Some(paths) = m.values.get("session-socket") {
        add(callback("codex", paths)?);
    }
    if m.enabled("trust-hooks") && !args.contains("on") {
        return Err("--trust-hooks requires --on, --session-context or --session-socket".into());
    }
    Ok(args)
}

fn read(path: PathBuf) -> Result<String> {
    match fs::read_to_string(path) {
        Ok(s) => Ok(s),
        Err(e) if e.kind() == ErrorKind::NotFound => Ok(String::new()),
        Err(e) => Err(e.into()),
    }
}
fn home() -> Option<PathBuf> {
    env::var_os("HOME")
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
}

pub(super) fn default_footer(cwd: &Path) -> bool {
    let Some(root) = env::var_os("CODEX_HOME")
        .map(PathBuf::from)
        .or_else(|| home().map(|p| p.join(".codex")))
    else {
        return false;
    };
    cwd.ancestors()
        .map(|d| d.join(".codex"))
        .chain([root])
        .all(|p| read(p.join("config.toml")).is_ok_and(|s| !s.contains("status_line")))
}

fn home_line(kind: &str, home: &Path) -> Result<Value> {
    let path = match kind {
        "claude" => ".claude/settings.json",
        "antigravity" => ".gemini/antigravity-cli/settings.json",
        _ => return Err("unknown status source".into()),
    };
    let s = read(home.join(path))?;
    let settings: Value = if s.is_empty() {
        json!({})
    } else {
        serde_json::from_str(&s)?
    };
    let obj = settings.as_object().ok_or("invalid settings")?;
    Ok(obj.get("statusLine").cloned().unwrap_or_else(|| json!({})))
}

fn layout(kind: &str, home: &Path, cwd: &Path, command: String) -> Result<Value> {
    if kind == "claude" {
        for dir in cwd.ancestors().filter(|d| *d != home) {
            for file in ["settings.json", "settings.local.json"] {
                if read(dir.join(".claude").join(file))?.contains("\"statusLine\"") {
                    return Err("project status line".into());
                }
            }
        }
    }
    let mut line = home_line(kind, home)?;
    if !line.is_object()
        || line["enabled"] == false
        || (line.get("type").is_some() && line["type"] != "command")
    {
        return Err("custom status line".into());
    }
    let delegate = line["command"].as_str().is_some_and(|s| !s.is_empty());
    line["command"] = json!(if delegate {
        command + " delegate"
    } else {
        command
    });
    line["type"] = json!("command");
    if kind == "antigravity" {
        line["enabled"] = json!(true)
    }
    Ok(line)
}

pub(super) fn settings(kind: &str, m: &Inputs) -> Result<Option<String>> {
    let mut settings = json!({});
    if kind == "claude"
        && let Some(exe) = m.text("session-context")
    {
        let command = context_callback(exe)?;
        settings["hooks"] =
            json!({"SessionStart":[{"hooks":[{"type":"command","command":command}]}]});
    }
    if kind == "antigravity" && m.enabled("inline") {
        settings["altScreenMode"] = json!("never")
    }
    if let Some(paths) = m.values.get("status-socket") {
        let command = callback(kind, paths)?;
        // Unreadable settings must not override a user's command or prevent launch.
        if let (Some(home), Ok(cwd)) = (home(), env::current_dir())
            && let Ok(line) = layout(kind, &home, &cwd, command)
        {
            settings["statusLine"] = line
        }
    }
    if settings == json!({}) {
        return Ok(None);
    }
    if m.contains("settings")
        || m.contains("on")
        || m.many("native")
            .into_iter()
            .flatten()
            .any(|a| a == "--settings" || a.starts_with("--settings="))
    {
        return Err("cannot combine generated terminal settings with --settings or --on".into());
    }
    Ok(Some(settings.to_string()))
}

// Keep native names and precision. Only forward known metadata, never arbitrary
// callback input (which can include private text, credentials or user information).
fn metadata(data: &Value) -> Value {
    let mut out = json!({});
    for key in [
        "session_id",
        "conversation_id",
        "conversationId",
        "cwd",
        "version",
    ] {
        if let Some(text) = data[key].as_str() {
            out[key] = json!(text);
        }
    }
    for (group, fields) in [
        ("model", &["id", "display_name"][..]),
        ("workspace", &["current_dir", "project_dir"][..]),
        (
            "context_window",
            &[
                "used_percentage",
                "remaining_percentage",
                "context_window_size",
                "total_input_tokens",
                "total_output_tokens",
            ][..],
        ),
        (
            "cost",
            &[
                "total_cost_usd",
                "total_duration_ms",
                "total_api_duration_ms",
                "total_lines_added",
                "total_lines_removed",
            ][..],
        ),
    ] {
        for &field in fields {
            let v = &data[group][field];
            if v.is_number() || (matches!(group, "model" | "workspace") && v.is_string()) {
                out[group][field] = v.clone();
            }
        }
    }
    out
}

fn report(socket: &str, out: &Value) {
    if let Ok(mut stream) = UnixStream::connect(socket) {
        let _ = stream.set_write_timeout(Some(Duration::from_secs(1)));
        let _ = stream.write_all(out.to_string().as_bytes());
    }
}

// Only acknowledge a flushed hook response. The harness owns subsequent delivery.
fn emit_context() -> Result<()> {
    std::io::copy(&mut std::io::stdin(), &mut std::io::sink())?;
    let context = env::var("HARNCTL_SESSION_CONTEXT")?;
    if context.trim().is_empty() {
        return Err("empty session context".into());
    }
    let mut stdout = std::io::stdout().lock();
    writeln!(
        stdout,
        "{}",
        json!({"hookSpecificOutput":{"hookEventName":"SessionStart","additionalContext":context}})
    )?;
    stdout.flush()?;
    Ok(())
}

fn run(kind: &str, socket: &str, delegate: bool) -> Result<ExitCode> {
    let mut input = Vec::new();
    std::io::stdin().read_to_end(&mut input)?;
    let data: Value = serde_json::from_slice(&input).unwrap_or(Value::Null);
    let out = if kind == "codex" {
        json!({"session_id":data["session_id"].as_str()})
    } else {
        metadata(&data)
    };
    report(socket, &out);
    if delegate {
        let line = home_line(kind, &home().ok_or("missing HOME")?)?;
        let command = line["command"].as_str().ok_or("missing status command")?;
        let mut child = Command::new("/bin/sh")
            .args(["-c", command])
            .stdin(Stdio::piped())
            .spawn()?;
        if let Some(mut stdin) = child.stdin.take() {
            let _ = stdin.write_all(&input);
        }
        return Ok(ExitCode::from(child.wait()?.code().unwrap_or(1) as u8));
    }
    Ok(ExitCode::SUCCESS)
}

/// Called by the supplied harnctl driver only, with native event bytes on stdin.
pub fn maybe_run() -> Option<ExitCode> {
    let mut args = env::args_os().skip(1);
    if args.next()?.to_str()? != "__terminal-callback" {
        return None;
    }
    let args: Vec<_> = args.map(|v| v.to_string_lossy().into_owned()).collect();
    Some(match args.as_slice() {
        [kind, rest @ ..] if kind == "context" && rest.len() <= 1 => {
            let emitted = emit_context().is_ok();
            if let Some(socket) = rest.first() {
                report(socket, &json!({"context_emitted":emitted}));
            }
            if emitted {
                ExitCode::SUCCESS
            } else {
                ExitCode::FAILURE
            }
        }
        [kind, socket, rest @ ..]
            if matches!(kind.as_str(), "codex" | "claude" | "antigravity")
                && (rest.is_empty() || rest == ["delegate"]) =>
        {
            run(kind, socket, !rest.is_empty()).unwrap_or(ExitCode::FAILURE)
        }
        _ => ExitCode::FAILURE,
    })
}
mod messages;
pub use messages::AssistantMessages;
