use super::{Connection, SessionNewRequest, project_args, stdio};
use crate::core::contract::{Contract, Effect, Response, Shape};
use crate::core::{Binding, Output, Result};
use clap::ArgMatches;
use serde_json::{Value, json};
use std::time::Duration;

pub(super) const BINDING: Binding = Binding::new(
    "acp.session.available-commands",
    "Create a disposable ACP session and list its advertised commands and skills",
    "agy acp · session/new · session/update.available_commands_update",
    &stdio(run),
)
.bind(Contract {
    path: "acp session commands",
    args: project_args,
    effect: Effect::Edit,
    response: Response::Json(Shape::Object(&[
        ("session_id", Shape::String),
        ("project", Shape::String),
        (
            "commands",
            Shape::Array(&Shape::Object(&[
                ("name", Shape::String),
                ("description", Shape::String),
            ])),
        ),
    ])),
});

fn run(m: &ArgMatches) -> Result<Output> {
    let mut c = Connection::open(m)?;
    let created = c
        .runtime
        .session_new(&SessionNewRequest::new(c.ws.path()))?;
    let snapshot = c.runtime.client_mut().session_snapshot(
        &created.session_id,
        "available_commands_update",
        Duration::from_secs(5),
    )?;
    let commands = snapshot["availableCommands"]
        .as_array()
        .ok_or("missing availableCommands array")?
        .iter()
        .map(|item| -> Result<Value> {
            let name = item["name"]
                .as_str()
                .filter(|s| !s.is_empty())
                .ok_or("missing command name")?;
            let description = item["description"]
                .as_str()
                .ok_or("missing command description")?;
            let mut obj = item.as_object().cloned().unwrap_or_default();
            obj.insert("name".into(), json!(name));
            obj.insert("description".into(), json!(description));
            Ok(Value::Object(obj))
        })
        .collect::<Result<Vec<_>>>()?;
    Ok(Output::Json(json!({
        "session_id": created.session_id,
        "project": c.ws.path(),
        "commands": commands,
    })))
}
