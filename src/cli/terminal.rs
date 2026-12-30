//! Execute the private session hooks installed by terminal launch controls.
use crate::{core::Result, harnesses::terminal};
use serde_json::{Value, json};
use std::{
    env,
    io::{Read, Write},
    os::unix::net::UnixStream,
    process::{Command, ExitCode, Stdio},
    time::Duration,
};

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
    let out = terminal::observation(kind, &data);
    report(socket, &out);
    if delegate {
        let command = terminal::status_command(kind)?;
        let mut child = Command::new("/bin/sh")
            .arg("-c")
            .arg(command)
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
pub(crate) fn maybe_run() -> Option<ExitCode> {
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
        [kind, socket] if kind == "claude-mode" => {
            run(kind, socket, false).unwrap_or(ExitCode::FAILURE)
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
