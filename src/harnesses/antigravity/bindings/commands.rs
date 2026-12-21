use super::super::acp_session::{
    SessionNewRequest, SessionResumeRequest, insert_session_response_fields,
};
use super::{
    Connection, SESSION_CONFIG_OPTIONS_SHAPE, SESSION_MODES_SHAPE, SESSION_MODELS_SHAPE, arg,
    optional_session_arg, project_args, stdio,
};
use crate::core::contract::{Contract, Effect, Response, Shape};
use crate::core::{Binding, Output, Result};
use clap::{Arg, ArgMatches};
use serde_json::{Map, Value, json};
use std::time::Duration;

fn command_args() -> Vec<Arg> {
    let mut a = project_args();
    a.push(optional_session_arg());
    a
}

pub(super) const BINDING: Binding = Binding::new(
    "acp.session.available-commands",
    "Create or resume an ACP session and list its advertised commands, inputs, and session configuration",
    "agy acp · session/new · session/resume · session/update.available_commands_update",
    &stdio(run),
)
.bind(Contract {
    path: "acp session commands",
    args: command_args,
    effect: Effect::Edit,
    response: Response::Json(Shape::Object(&[
        ("session_id", Shape::String),
        ("echoed_session_id", Shape::Nullable(&Shape::String)),
        ("project", Shape::String),
        ("source", Shape::String),
        ("model", Shape::Nullable(&Shape::String)),
        ("mode", Shape::Nullable(&Shape::String)),
        ("models", Shape::Nullable(&SESSION_MODELS_SHAPE)),
        ("modes", Shape::Nullable(&SESSION_MODES_SHAPE)),
        (
            "config_options",
            Shape::Nullable(&SESSION_CONFIG_OPTIONS_SHAPE),
        ),
        ("meta", Shape::Nullable(&Shape::Object(&[]))),
        ("extra", Shape::Nullable(&Shape::Object(&[]))),
        (
            "commands",
            Shape::Array(&Shape::Object(&[
                ("name", Shape::String),
                ("description", Shape::String),
            ])),
        ),
        ("commands_meta", Shape::Nullable(&Shape::Object(&[]))),
        ("notification_meta", Shape::Nullable(&Shape::Object(&[]))),
    ])),
});

fn optional_object<'a>(value: Option<&'a Value>, label: &str) -> Result<Value> {
    match value {
        None | Some(Value::Null) => Ok(Value::Null),
        Some(v) if v.is_object() => Ok(v.clone()),
        Some(_) => Err(format!("{label} must be an object or null").into()),
    }
}

fn validate_command(item: &Value) -> Result<Value> {
    let obj = item
        .as_object()
        .ok_or("available command entry must be an object")?;
    let _name = obj
        .get("name")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .ok_or("missing command name")?;
    let _description = obj
        .get("description")
        .and_then(Value::as_str)
        .ok_or("missing command description")?;
    if let Some(input) = obj.get("input")
        && !input.is_null()
        && !input.is_object()
    {
        return Err("available command `input` must be an object or null".into());
    }
    if let Some(meta) = obj.get("_meta")
        && !meta.is_null()
        && !meta.is_object()
    {
        return Err("available command `_meta` must be an object or null".into());
    }
    Ok(item.clone())
}

fn run(m: &ArgMatches) -> Result<Output> {
    let mut c = Connection::open(m)?;
    let mut out = Map::new();
    let session_id = if m.contains_id("session") {
        let id = arg(m, "session")?;
        c.require_session(id)?;
        let resumed = c
            .runtime
            .session_resume(&SessionResumeRequest::new(id, c.ws.path()))?;
        out.insert("session_id".into(), json!(id));
        out.insert("echoed_session_id".into(), json!(resumed.session_id));
        out.insert("project".into(), json!(c.ws.path()));
        out.insert("source".into(), json!("session/resume"));
        insert_session_response_fields(
            &mut out,
            &resumed.raw,
            resumed.models.as_ref(),
            resumed.modes.as_ref(),
        );
        id.to_owned()
    } else {
        let created = c
            .runtime
            .session_new(&SessionNewRequest::new(c.ws.path()))?;
        out.insert("session_id".into(), json!(created.session_id));
        out.insert("echoed_session_id".into(), json!(created.session_id));
        out.insert("project".into(), json!(c.ws.path()));
        out.insert("source".into(), json!("session/new"));
        insert_session_response_fields(
            &mut out,
            &created.raw,
            created.models.as_ref(),
            created.modes.as_ref(),
        );
        created.session_id
    };
    let update = c.runtime.client_mut().session_snapshot_update(
        &session_id,
        "available_commands_update",
        Duration::from_secs(5),
    )?;
    let commands = update.update["availableCommands"]
        .as_array()
        .ok_or("missing availableCommands array")?
        .iter()
        .map(validate_command)
        .collect::<Result<Vec<_>>>()?;
    let commands_meta = optional_object(update.update.get("_meta"), "available_commands_update `_meta`")?;
    let notification_meta = optional_object(update.raw.get("_meta"), "session/update `_meta`")?;
    out.insert("commands".into(), Value::Array(commands));
    out.insert("commands_meta".into(), commands_meta);
    out.insert("notification_meta".into(), notification_meta);
    Ok(Output::Json(super::redact::sanitize_json(&Value::Object(out)).0))
}
