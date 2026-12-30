use crate::core::{Output, Result};
use serde_json::{Map, Value, json};
use std::path::Path;
use std::process::{Command, Stdio};

pub const REQUIREMENT: &str = env!("CLAUDE_SDK_REQUIREMENT");

fn detect_node_version() -> Result<String> {
    let output = Command::new("node")
        .env_remove("NODE_OPTIONS")
        .env_remove("NODE_PATH")
        .arg("--version")
        .stdin(Stdio::null())
        .output()?;
    if !output.status.success() {
        return Err("Node unavailable".into());
    }
    let raw = String::from_utf8(output.stdout)?;
    let version = raw.trim().strip_prefix('v').unwrap_or(raw.trim());
    if version.is_empty() {
        return Err("Node returned no version".into());
    }
    Ok(version.to_owned())
}

fn check_node_engine(engine_req: &str, node_version: &str) -> Result<()> {
    let req = engine_req.trim();
    let Some(min_version) = req.strip_prefix(">=") else {
        return Err(format!("unsupported engines.node requirement syntax: {engine_req}").into());
    };
    if semver::Version::parse(min_version).is_err() {
        return Err(format!("unsupported engines.node requirement syntax: {engine_req}").into());
    }
    crate::compatibility::check(
        req,
        node_version,
        &format!("unsupported Node version {node_version} for SDK requirement {req}"),
    )?;
    Ok(())
}

fn preflight(root: &Path) -> Result<()> {
    let manifest_raw = std::fs::read_to_string(root.join("package.json"))?;
    let manifest: Value = serde_json::from_str(&manifest_raw)?;
    if manifest["name"].as_str() != Some("@anthropic-ai/claude-agent-sdk") {
        return Err("unsupported SDK package".into());
    }
    let version = manifest["version"]
        .as_str()
        .ok_or("missing SDK package version")?;
    crate::compatibility::check(REQUIREMENT, version, "unsupported Agent SDK version")?;
    let engine_req = manifest["engines"]["node"]
        .as_str()
        .ok_or("missing SDK engines.node requirement")?;
    let node_version = detect_node_version()?;
    check_node_engine(engine_req, &node_version)?;
    Ok(())
}

fn command(root: &str, action: &str, request: &Value) -> Result<Command> {
    let root = Path::new(root).canonicalize()?;
    preflight(&root)?;
    let mut cmd = Command::new("node");
    cmd.env_remove("NODE_OPTIONS")
        .env_remove("NODE_PATH")
        .args([
            "--input-type=module",
            "--eval",
            concat!(include_str!("query.mjs"), "\n", include_str!("session.mjs")),
            "--",
        ])
        .arg(root)
        .arg(action)
        .arg(request.to_string())
        .arg(env!("CLAUDE_SDK_SHA256"));
    Ok(cmd)
}

pub fn query(args: &crate::core::Inputs) -> Result<Output> {
    let version = super::super::installed()?;
    crate::compatibility::check(
        super::super::REQUIREMENT,
        &version,
        "unsupported Claude revision",
    )?;
    let (root, dir) = parse_sdk_project(args)?;
    let settings = args
        .text("apply-flag-settings")
        .map(|raw| super::super::bindings::query::settings(raw))
        .transpose()?;
    let request = json!({
        "dir":dir,
        "warm":args.enabled("startup"),
        "reloadPlugins":args.enabled("reload-plugins"),
        "reinitialize":args.enabled("reinitialize"),
        "context":args.text("context"),
        "projectSettings":args.enabled("project-settings"),
        "settings":settings,
        "reload":args.enabled("reload-skills"),
        "listSkills":args.enabled("list-skills"),
    });
    Ok(Output::Exec(command(root, "query", &request)?))
}

fn invoke(root: &str, action: &str, request: &Value) -> Result<Value> {
    let result = command(root, action, request)?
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

fn parse_sdk_project(args: &crate::core::Inputs) -> Result<(&str, String)> {
    let root = args
        .text("sdk")
        .ok_or("missing SDK package directory")?;
    let project =
        Path::new(args.text("project").ok_or("missing project")?).canonicalize()?;
    if !project.is_dir() {
        return Err("expected project directory".into());
    }
    let dir = project
        .to_str()
        .ok_or("expected UTF-8 project path")?
        .to_owned();
    Ok((root.as_str(), dir))
}

fn parse_session_id(args: &crate::core::Inputs) -> Result<&str> {
    let id = args
        .text("SESSION_ID")
        .ok_or("missing session ID")?;
    if !super::super::launch::uuid(id) {
        return Err("expected session UUID".into());
    }
    Ok(id.as_str())
}

fn parse_pagination(args: &crate::core::Inputs) -> Result<(Option<usize>, Option<usize>)> {
    let limit = match args.text("limit") {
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
    let offset = match args.text("offset") {
        Some(raw) => Some(
            raw.parse::<usize>()
                .map_err(|_| "expected non-negative integer for --offset")?,
        ),
        None => None,
    };
    Ok((limit, offset))
}

fn list_request(dir: Option<String>, args: &crate::core::Inputs) -> Result<Value> {
    let (limit, offset) = parse_pagination(args)?;
    let mut request = Map::new();
    if let Some(dir) = dir { request.insert("dir".into(), Value::String(dir)); }
    if let Some(limit) = limit {
        request.insert("limit".into(), json!(limit));
    }
    if let Some(offset) = offset {
        request.insert("offset".into(), json!(offset));
    }
    if args.enabled("include-worktrees") {
        request.insert("includeWorktrees".into(), Value::Bool(true));
    }
    if args.enabled("exclude-programmatic") {
        request.insert("includeProgrammatic".into(), Value::Bool(false));
    }
    Ok(Value::Object(request))
}

pub fn list(args: &crate::core::Inputs) -> Result<Output> {
    let (root, request) = if args.enabled("all-projects") {
        let request = list_request(None, args)?;
        (args.text("sdk").ok_or("missing SDK package directory")?.as_str(), request)
    } else {
        let (root, dir) = parse_sdk_project(args)?;
        (root, list_request(Some(dir), args)?)
    };
    let value = invoke(root, "list", &request)?;
    Ok(Output::Json(value))
}

pub fn info(args: &crate::core::Inputs) -> Result<Output> {
    let (root, dir) = parse_sdk_project(args)?;
    let id = parse_session_id(args)?;
    let value = invoke(root, "info", &json!({ "dir": dir, "id": id }))?;
    if value["sessionId"].as_str() != Some(id) {
        return Err("no matching persisted session metadata".into());
    }
    Ok(Output::Json(value))
}

pub fn messages(args: &crate::core::Inputs) -> Result<Output> {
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
    if args.enabled("include-system-messages") {
        request.insert("includeSystemMessages".into(), Value::Bool(true));
    }
    let value = invoke(root, "messages", &Value::Object(request))?;
    if value.is_null() {
        return Err("no matching persisted session".into());
    }
    Ok(Output::Json(value))
}

fn valid_agent_id(id: &str) -> bool {
    !id.is_empty()
        && !id.starts_with('-')
        && !id.contains('/')
        && !id.contains('\\')
        && !id.contains("..")
        && !id.chars().any(|c| c.is_whitespace() || c.is_control())
}

fn parse_agent_id(args: &crate::core::Inputs) -> Result<&str> {
    let id = args
        .text("AGENT_ID")
        .ok_or("missing subagent ID")?;
    if !valid_agent_id(id) {
        return Err("expected subagent ID".into());
    }
    Ok(id.as_str())
}

pub fn subagents(args: &crate::core::Inputs) -> Result<Output> {
    let (root, dir) = parse_sdk_project(args)?;
    let id = parse_session_id(args)?;
    let value = invoke(root, "subagents", &json!({ "dir": dir, "id": id }))?;
    if value.is_null() {
        return Err("no matching persisted session".into());
    }
    Ok(Output::Json(value))
}

pub fn subagent_messages(args: &crate::core::Inputs) -> Result<Output> {
    let (root, dir) = parse_sdk_project(args)?;
    let id = parse_session_id(args)?;
    let agent_id = parse_agent_id(args)?;
    let (limit, offset) = parse_pagination(args)?;
    let mut request = Map::new();
    request.insert("dir".into(), Value::String(dir));
    request.insert("id".into(), Value::String(id.to_owned()));
    request.insert("agentId".into(), Value::String(agent_id.to_owned()));
    if let Some(limit) = limit {
        request.insert("limit".into(), json!(limit));
    }
    if let Some(offset) = offset {
        request.insert("offset".into(), json!(offset));
    }
    let value = invoke(root, "subagent-messages", &Value::Object(request))?;
    if value.is_null() {
        return Err("no matching persisted session or subagent".into());
    }
    Ok(Output::Json(value))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::harnesses::claude::bindings::session::BINDINGS;

    fn list_parser() -> clap::Command {
        BINDINGS
            .iter()
            .find(|op| op.name == "sessions.list")
            .expect("sessions.list operation")
            .contract
            .expect("sessions.list contract")
            .parser()
    }

    #[test]
    fn validates_node_engine_requirement() {
        assert!(check_node_engine(">=18.0.0", "18.0.0").is_ok());
        assert!(check_node_engine(">=18.0.0", "22.1.0").is_ok());
        assert!(check_node_engine(" >=18.0.0 ", "20.0.0").is_ok());
        assert!(check_node_engine(">=18.0.0", "17.9.9").is_err());

        for bad in [
            "",
            ">= ",
            ">=18",
            ">=18.0",
            "^18.0.0",
            "~18.0.0",
            "18.0.0",
            ">=18.0.0 <22.0.0",
            ">=18.0.0 || >=20.0.0",
            ">=18.0.0, <22.0.0",
            ">=invalid",
        ] {
            assert!(
                check_node_engine(bad, "22.0.0").is_err(),
                "expected {bad:?} to be rejected"
            );
        }
    }

    #[test]
    fn validates_agent_ids() {
        assert!(valid_agent_id("a978c08e517f3b6dc"));
        assert!(valid_agent_id("agent_1-ok"));
        for bad in ["", "-flag", "../escape", "a/b", "a\\b", "has space", "a\nb"] {
            assert!(!valid_agent_id(bad), "expected {bad:?} to be rejected");
        }
    }

    #[test]
    fn builds_list_request_from_contract_and_preserves_explicit_inputs() {
        let parser = list_parser();
        assert!(
            parser
                .clone()
                .try_get_matches_from(["sdk listSessions", "--sdk", "/sdk"])
                .is_err()
        );
        assert!(
            parser
                .clone()
                .try_get_matches_from(["sdk listSessions", "--project", "/proj"])
                .is_err()
        );

        let default_matches = parser
            .clone()
            .try_get_matches_from(["sdk listSessions", "--sdk", "/sdk", "--project", "/proj"]).map(crate::core::Inputs::from)
            .unwrap();
        assert_eq!(
            list_request(Some("/proj".into()), &default_matches).unwrap(),
            json!({ "dir": "/proj" })
        );

        let full_matches = parser
            .clone()
            .try_get_matches_from([
                "sdk listSessions",
                "--sdk",
                "/sdk",
                "--project",
                "/proj",
                "--limit",
                "5",
                "--offset",
                "2",
                "--include-worktrees",
                "--exclude-programmatic",
            ]).map(crate::core::Inputs::from)
            .unwrap();
        assert_eq!(
            list_request(Some("/proj".into()), &full_matches).unwrap(),
            json!({
                "dir": "/proj",
                "limit": 5,
                "offset": 2,
                "includeWorktrees": true,
                "includeProgrammatic": false,
            })
        );

        for bad in [
            vec!["--limit", "0"],
            vec!["--limit=-1"],
            vec!["--limit", "abc"],
            vec!["--offset=-1"],
            vec!["--offset", "abc"],
        ] {
            let mut argv = vec!["sdk listSessions", "--sdk", "/sdk", "--project", "/proj"];
            argv.extend(bad);
            let matches = parser.clone().try_get_matches_from(argv).map(crate::core::Inputs::from).unwrap();
            assert!(list_request(Some("/proj".into()), &matches).is_err());
        }
    }
}
