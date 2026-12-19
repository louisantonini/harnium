// The SDK manifest maps this release to the target CLI. Query methods require an SDK query.
// Excluded top-level SDK exports (in-process host builders or pure helpers, not harness/session
// operations): createSdkMcpServer, filterEscalatingDefaultMode, foldSessionSummary,
// matchDeniedModels, tool.
macro_rules! query {
    ($name:literal,$method:ident,$effect:literal $(,$alias:literal)?) => {
        Operation::discovered(
            $name,
            $effect,
            concat!(
                "@anthropic-ai/claude-agent-sdk@0.3.332/sdk.d.ts#Query.",
                stringify!($method)
                $(," · ",$alias)?
            ),
        )
    };
}

macro_rules! export {
    ($name:literal,$func:ident,$effect:literal $(,$alias:literal)?) => {
        Operation::discovered(
            $name,
            $effect,
            concat!(
                "@anthropic-ai/claude-agent-sdk@0.3.332/sdk.d.ts#",
                stringify!($func)
                $(," · ",$alias)?
            ),
        )
    };
}

use crate::core::{Output, Result};
use serde_json::Value;
use std::path::Path;
use std::process::{Command, Stdio};

fn invoke(root: &str, action: &str, project: &str, id: &str) -> Result<Value> {
    let root = Path::new(root).canonicalize()?;
    let result = Command::new("node")
        .env_remove("NODE_OPTIONS")
        .env_remove("NODE_PATH")
        .args([
            "--input-type=module",
            "--eval",
            include_str!("session.mjs"),
            "--",
        ])
        .arg(root)
        .args([action, project, id])
        .stdin(Stdio::null())
        .output()?;
    if !result.status.success() {
        return Err("Agent SDK operation failed; check Node and the pinned SDK package".into());
    }
    Ok(serde_json::from_slice(&result.stdout)?)
}

pub fn available(root: &str) -> bool {
    invoke(root, "probe", "", "").is_ok_and(|value| value == true)
}

pub fn session(args: &clap::ArgMatches) -> Result<Output> {
    let root = args
        .get_one::<String>("sdk")
        .ok_or("missing SDK package directory")?;
    let project =
        Path::new(args.get_one::<String>("project").ok_or("missing project")?).canonicalize()?;
    if !project.is_dir() {
        return Err("expected project directory".into());
    }
    let id = args.try_get_one::<String>("SESSION_ID").ok().flatten();
    if let Some(id) = id
        && !super::super::launch::uuid(id)
    {
        return Err("expected session UUID".into());
    }
    let value = invoke(
        root,
        if id.is_some() { "info" } else { "list" },
        project.to_str().ok_or("expected UTF-8 project path")?,
        id.map_or("", String::as_str),
    )?;
    if let Some(id) = id
        && value["sessionId"].as_str() != Some(id.as_str())
    {
        return Err("no matching persisted session metadata".into());
    }
    Ok(Output::Json(value))
}
