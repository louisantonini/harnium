use super::{Harness, Interface};
use crate::{
    core::{
        Binding, Inputs, Output, Result, Streams,
        contract::{Effect, Response},
    },
    harnesses::{antigravity, claude, codex},
};
use serde_json::{Value, json};
use std::io::{self, Write};
use std::os::fd::AsFd;
use std::os::unix::process::CommandExt;

fn status(name: &str, op: &Binding, result: &Result<Output>) -> &'static str {
    match result {
        Err(_) => "unknown",
        Ok(Output::Streamed) => "streamed",
        Ok(Output::Exec(_)) => "handoff_requested",
        Ok(Output::Json(v))
            if name == codex::NAME
                && op.name == "protocol.turn.settings.update"
                && v["status"] == "targetUnavailable" =>
        {
            "observed"
        }
        Ok(Output::Json(_)) => match op.contract.unwrap().effect {
            Effect::Read | Effect::Observe => "observed",
            _ if name == antigravity::NAME => "confirmed",
            Effect::Edit | Effect::Stop => "confirmed",
            Effect::Submit => "dispatched",
            Effect::Queue if name == claude::NAME => "queued",
            _ => "observed",
        },
    }
}

pub(super) fn run(
    harness: &Harness,
    interface: &Interface,
    op: &Binding,
    inputs: Inputs,
    trace: Option<Box<dyn Write>>,
) -> Result<()> {
    let name = harness.name;
    let meta = |outcome: &str| json!({"harness":name,"namespace":interface.name,"binding":op.name,"outcome":outcome});
    let stdin = io::stdin();
    let mut emit = |item: Value| {
        let mut out = io::stdout().lock();
        writeln!(out, "{}", json!({"meta":meta("observed"),"result":item}))?;
        out.flush()
    };
    let stdout = io::stdout();
    let supervisor = if op.needs_streams() {
        Some(crate::core::supervisor::Supervisor {
            executable: std::env::current_exe()?,
            output: Some(stdout.as_fd()),
        })
    } else {
        None
    };
    let mut streams = Streams {
        supervisor: supervisor.as_ref(),
        input: Some(stdin.as_fd()),
        output: &mut io::stdout(),
        event: &mut emit,
        disconnected: &output_disconnected,
    };
    let result = harness.execute(op, &inputs, &mut streams)?.result;
    let mut meta = meta(status(name, op, &result));
    let mut record = meta.clone();
    if result.is_ok() {
        if name == claude::NAME && op.command() == Some("cli launch") {
            claude::annotate(&mut record, &inputs);
        } else if interface.bindings().any(|b| b.parent == op.command()) {
            record["controls"] = json!(op.controls(interface.bindings(), &inputs));
        }
        if name == antigravity::NAME {
            meta = record.clone();
        }
    }
    if let Some(mut out) = trace {
        out.write_all(format!("{record}\n").as_bytes())?;
    }
    match result {
        Ok(Output::Json(value)) => {
            let envelope = json!({"meta":meta,"result":value});
            writeln!(
                io::stdout().lock(),
                "{}",
                serde_json::to_string_pretty(&envelope)?
            )?;
            Ok(())
        }
        Ok(Output::Streamed) => Ok(()),
        Ok(Output::Exec(mut command)) => Err(command.exec().into()),
        Err(err) => {
            if let Some(failure) = err.downcast_ref::<codex::ExecFailure>()
                && matches!(op.contract.unwrap().response, Response::Json(shape) if shape.accepts(&failure.result))
            {
                let envelope = json!({"meta":meta,"result":failure.result});
                let _ = writeln!(
                    io::stdout().lock(),
                    "{}",
                    serde_json::to_string_pretty(&envelope)?
                );
            }
            Err(err)
        }
    }
}

/// Check a quiet output pipe without emitting a synthetic event.
fn output_disconnected() -> std::io::Result<bool> {
    let mut fd = libc::pollfd {
        fd: libc::STDOUT_FILENO,
        events: libc::POLLOUT,
        revents: 0,
    };
    // SAFETY: fd is a single initialized pollfd valid for the duration of poll.
    if unsafe { libc::poll(&mut fd, 1, 0) } < 0 {
        return Err(std::io::Error::last_os_error());
    }
    Ok(fd.revents & (libc::POLLERR | libc::POLLHUP | libc::POLLNVAL) != 0)
}
