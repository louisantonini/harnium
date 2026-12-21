use crate::core::{Binding, Implementation, Output, Result, Target, contract::*};
use serde_json::{Value, json};
use std::process::Command;

pub const DISCOVER: Binding = Binding::new(
    "extensions.skill.discover",
    "List skills discovered by Antigravity for a project (requires authentication)",
    "agy --print /skills --output-format json · command.data.skills",
    &Implementation::cli(Target::Library(discover)),
)
.bind(Contract {
    path: "extensions skill discover",
    args: || {
        vec![
            option("project", "DIR")
                .required(true)
                .help("Project directory to inspect for discovered Antigravity skills (runs `agy --print /skills`; requires auth)"),
        ]
    },
    effect: Effect::Read,
    response: Response::Json(Shape::Object(&[
        ("project", Shape::String),
        (
            "skills",
            Shape::Array(&Shape::Object(&[("name", Shape::String)])),
        ),
    ])),
});

fn discover(m: &clap::ArgMatches) -> Result<Output> {
    let path = std::path::Path::new(m.get_one::<String>("project").ok_or("missing project")?)
        .canonicalize()?;
    if !path.is_dir() {
        return Err("project is not a directory".into());
    }
    let out = Command::new("agy")
        .current_dir(&path)
        .stderr(std::process::Stdio::inherit())
        .args([
            "--print",
            "/skills",
            "--output-format",
            "json",
            "--print-timeout",
            "15s",
        ])
        .output()?;
    if !out.status.success() {
        return Err(format!("agy /skills failed ({})", out.status).into());
    }
    let reply: Value = serde_json::from_slice(&out.stdout)?;
    if reply["status"] != "SUCCESS"
        || reply["command"]["name"] != "skills"
        || reply["num_turns"] != 0
        || reply["conversation_id"] != ""
    {
        return Err("expected native /skills command without a model turn".into());
    }
    let skills = reply
        .pointer("/command/data/skills")
        .and_then(Value::as_array)
        .ok_or("missing native skills array")?;
    Ok(Output::Json(json!({"project":path,"skills":skills})))
}
