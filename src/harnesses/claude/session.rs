use super::native;
use crate::core::contract::*;
use crate::core::{Implementation, Operation, Output, Result, Target};
use serde_json::Value;
use std::process::Command;

pub const LIST: Operation = Operation::new(
    "list",
    "[--all]  Print native session records as JSON",
    "claude agents --help · --json",
    &[Implementation::native(Target::Global(|args| {
        let all = match args {
            [] => false,
            [flag] if flag == "--all" => true,
            _ => return Err("expected list [--all]".into()),
        };
        Ok(Output::Json(Value::Array(records(all)?)))
    }))
    .tested_on("2.1.332", "tests/claude.py", "native CLI")],
)
.bind(Contract::read("instances", || vec![flag("all")], "array"));

pub const INSPECT: Operation = Operation::new(
    "inspect",
    "ID  Print one listed session as JSON",
    "claude agents --help · --json --all",
    &[Implementation::native(Target::Session {
        include_stopped: true,
        accepts: |_| true,
        handle: |_, row| Ok(Output::Json(row)),
    })
    .tested_on("2.1.332", "tests/claude.py", "native CLI")],
)
.bind(Contract::read(
    "inspect session",
    || vec![positional("ID")],
    "object",
));

pub const LOGS: Operation = Operation::new(
    "logs",
    "ID  Print recent background session output",
    "claude logs --help",
    &[Implementation::native(Target::Session {
        include_stopped: true,
        accepts: background,
        handle: |args, _| native_session("logs", args),
    })
    .tested_on("2.1.332", "tests/claude.py", "background session")],
)
.bind(Contract {
    path: "logs",
    args: || vec![positional("ID")],
    effect: Effect::Read,
    response: Response::Native("text"),
});
pub const ATTACH: Operation = Operation::new(
    "attach",
    "ID  Open a background session in this terminal",
    "claude attach --help",
    &[Implementation::native(Target::Session {
        include_stopped: true,
        accepts: background,
        handle: |args, _| native_session("attach", args),
    })
    .tested_on("2.1.332", "tests/claude.py", "background session")],
)
.bind(Contract {
    path: "attach",
    args: || vec![positional("ID")],
    effect: Effect::Attach,
    response: Response::Native("terminal"),
});
pub const STOP: Operation = Operation::new(
    "stop",
    "ID  Stop a background session",
    "claude stop --help · /stop",
    &[Implementation::native(Target::Session {
        include_stopped: false,
        accepts: running,
        handle: |args, _| native_session("stop", args),
    })
    .tested_on("2.1.332", "tests/claude.py", "background session")],
)
.bind(Contract {
    path: "stop",
    args: || vec![positional("ID")],
    effect: Effect::Stop,
    response: Response::Native("native status"),
});

fn background(row: &Value) -> bool {
    row["kind"] == "background"
}
fn running(row: &Value) -> bool {
    background(row) && row["state"] != "stopped" && row["pid"].as_u64().is_some()
}

fn native_session(name: &str, args: &[String]) -> Result<Output> {
    let mut cmd = Command::new(super::NAME);
    cmd.args([name, &args[0]]);
    Ok(Output::Exec(cmd))
}

pub fn one(args: &[String], all: bool) -> Result<Value> {
    let [id] = args else {
        return Err("expected one session id".into());
    };
    lookup(&records(all)?, id)
}
fn records(all: bool) -> Result<Vec<Value>> {
    let mut args = vec!["agents", "--json"];
    if all {
        args.push("--all")
    }
    Ok(serde_json::from_str(&native(&args)?)?)
}

fn lookup(rows: &[Value], id: &str) -> Result<Value> {
    if id.is_empty() || id.starts_with('-') {
        return Err("expected a session id".into());
    }
    let mut matches = rows.iter().filter(|row| row["id"].as_str() == Some(id));
    let row = matches
        .next()
        .ok_or("no listed session with that exact id")?;
    if matches.next().is_some() {
        return Err("ambiguous session id".into());
    }
    Ok(row.clone())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    #[test]
    fn stopped_session_can_retain_a_pid() {
        assert!(!running(
            &json!({"state":"stopped","kind":"background","pid":123})
        ));
    }

    #[test]
    fn exact_id_required() {
        let row = json!({"id":"abc123","name":"abc"});
        let rows = std::slice::from_ref(&row);
        assert_eq!(lookup(rows, "abc123").unwrap(), row);
        for id in ["abc", "--help", ""] {
            assert!(lookup(rows, id).is_err())
        }
        assert!(lookup(&[row.clone(), row], "abc123").is_err());
    }
}
