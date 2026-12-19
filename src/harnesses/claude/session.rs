use super::native;
use crate::core::{Operation, Output, Result};
use serde_json::Value;
use std::process::Command;

pub const LIST: Operation = Operation::new(
    "list",
    "[--all]  Print native session records as JSON",
    "claude agents --help · --json",
    |args| {
        let all = match args {
            [] => false,
            [flag] if flag == "--all" => true,
            _ => return Err("expected list [--all]".into()),
        };
        Ok(Output::Json(Value::Array(records(all)?)))
    },
);

pub const INSPECT: Operation = Operation::new(
    "inspect",
    "ID  Print one listed session as JSON",
    "claude agents --help · --json --all",
    |args| Ok(Output::Json(one(args, true)?)),
)
.targeted(|_| true);

pub const LOGS: Operation = Operation::new(
    "logs",
    "ID  Print recent background session output",
    "claude logs --help",
    |args| native_session(&LOGS, args, true),
)
.targeted(background);
pub const ATTACH: Operation = Operation::new(
    "attach",
    "ID  Open a background session in this terminal",
    "claude attach --help",
    |args| native_session(&ATTACH, args, true),
)
.targeted(background);
pub const STOP: Operation = Operation::new(
    "stop",
    "ID  Stop a background session",
    "claude stop --help · /stop",
    |args| native_session(&STOP, args, false),
)
.targeted(running);

fn background(row: &Value) -> bool {
    row["kind"] == "background"
}
fn running(row: &Value) -> bool {
    background(row) && row["state"] != "stopped" && row["pid"].as_u64().is_some()
}

fn native_session(op: &Operation, args: &[String], all: bool) -> Result<Output> {
    let row = one(args, all)?;
    if !op.accepts.is_some_and(|accepts| accepts(&row)) {
        return Err("operation unavailable for this session".into());
    }
    let mut cmd = Command::new(super::NAME);
    cmd.args([op.name, &args[0]]);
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
