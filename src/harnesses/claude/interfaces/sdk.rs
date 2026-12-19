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
use serde_json::{Map, Value, json};
use std::path::Path;
use std::process::{Command, Stdio};

fn invoke(root: &str, action: &str, request: &Value) -> Result<Value> {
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
        .arg(action)
        .arg(request.to_string())
        .stdin(Stdio::null())
        .output()?;
    if !result.status.success() {
        return Err("Agent SDK operation failed; check Node and the pinned SDK package".into());
    }
    Ok(serde_json::from_slice(&result.stdout)?)
}

pub fn available(root: &str) -> bool {
    invoke(root, "probe", &json!({})).is_ok_and(|value| value == true)
}

fn parse_sdk_project(args: &clap::ArgMatches) -> Result<(&str, String)> {
    let root = args
        .get_one::<String>("sdk")
        .ok_or("missing SDK package directory")?;
    let project =
        Path::new(args.get_one::<String>("project").ok_or("missing project")?).canonicalize()?;
    if !project.is_dir() {
        return Err("expected project directory".into());
    }
    let dir = project
        .to_str()
        .ok_or("expected UTF-8 project path")?
        .to_owned();
    Ok((root.as_str(), dir))
}

fn parse_session_id(args: &clap::ArgMatches) -> Result<&str> {
    let id = args
        .get_one::<String>("SESSION_ID")
        .ok_or("missing session ID")?;
    if !super::super::launch::uuid(id) {
        return Err("expected session UUID".into());
    }
    Ok(id.as_str())
}

fn parse_pagination(args: &clap::ArgMatches) -> Result<(Option<usize>, Option<usize>)> {
    let limit = match args.try_get_one::<String>("limit").ok().flatten() {
        Some(raw) => {
            let n: usize = raw
                .parse()
                .map_err(|_| "expected positive integer for --limit")?;
            if n == 0 {
                return Err("expected positive integer for --limit".into());
            }
            Some(n)
        }
        None => None,
    };
    let offset = match args.try_get_one::<String>("offset").ok().flatten() {
        Some(raw) => Some(
            raw.parse::<usize>()
                .map_err(|_| "expected non-negative integer for --offset")?,
        ),
        None => None,
    };
    Ok((limit, offset))
}

pub fn session(args: &clap::ArgMatches) -> Result<Output> {
    let (root, dir) = parse_sdk_project(args)?;
    let id = args.try_get_one::<String>("SESSION_ID").ok().flatten();
    if let Some(id) = id
        && !super::super::launch::uuid(id)
    {
        return Err("expected session UUID".into());
    }
    let request = match id {
        Some(id) => json!({ "dir": dir, "id": id }),
        None => json!({ "dir": dir }),
    };
    let value = invoke(root, if id.is_some() { "info" } else { "list" }, &request)?;
    if let Some(id) = id
        && value["sessionId"].as_str() != Some(id.as_str())
    {
        return Err("no matching persisted session metadata".into());
    }
    Ok(Output::Json(value))
}

pub fn messages(args: &clap::ArgMatches) -> Result<Output> {
    let (root, dir) = parse_sdk_project(args)?;
    let id = parse_session_id(args)?;
    let (limit, offset) = parse_pagination(args)?;
    let mut request = Map::new();
    request.insert("dir".into(), Value::String(dir));
    request.insert("id".into(), Value::String(id.to_owned()));
    if let Some(limit) = limit {
        request.insert("limit".into(), json!(limit));
    }
    if let Some(offset) = offset {
        request.insert("offset".into(), json!(offset));
    }
    if args.get_flag("include-system-messages") {
        request.insert("includeSystemMessages".into(), Value::Bool(true));
    }
    let value = invoke(root, "messages", &Value::Object(request))?;
    if value.is_null() {
        return Err("no matching persisted session".into());
    }
    Ok(Output::Json(value))
}

pub fn subagents(args: &clap::ArgMatches) -> Result<Output> {
    let (root, dir) = parse_sdk_project(args)?;
    let id = parse_session_id(args)?;
    let value = invoke(root, "subagents", &json!({ "dir": dir, "id": id }))?;
    if value.is_null() {
        return Err("no matching persisted session".into());
    }
    Ok(Output::Json(value))
}
