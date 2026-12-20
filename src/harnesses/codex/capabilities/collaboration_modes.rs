use crate::core::contract::*;
use crate::core::{Implementation, Operation, Output, Result, Target};
use crate::harnesses::codex::interfaces::app_server::{
    AppServerClient, Config, InitializeCapabilities, NeutralWorkdir, codex_stdio_command,
};
use clap::{Arg, ArgMatches};
use serde_json::{Value, json};
use std::path::{Path, PathBuf};
use std::process::Command;

const MODE_KINDS: [&str; 2] = ["plan", "default"];

const COLLABORATION_MODE_MASK: Shape = Shape::Object(&[
    ("name", Shape::String),
    ("mode", Shape::Nullable(&Shape::String)),
    ("model", Shape::Nullable(&Shape::String)),
    ("reasoning_effort", Shape::Nullable(&Shape::String)),
]);

const COLLABORATION_MODE_LIST_RESPONSE: Shape =
    Shape::Object(&[("data", Shape::Array(&COLLABORATION_MODE_MASK))]);

const APP_SERVER_LIST: &[Implementation] = &[Implementation {
    id: "app-server",
    interface: "App Server (stdio)",
    custom: false,
    target: Target::Library(list),
    tested: None,
}
.tested_on(
    "0.179.0",
    "tests/codex_collaboration_modes.py",
    "disposable stdio App Server (experimentalApi) against isolated local Codex fixtures",
)];

fn list_args() -> Vec<Arg> {
    vec![option("project", "DIR")]
}

pub const INVENTORY: &[Operation] = &[Operation::new(
    "protocol.collaboration_mode.list",
    "List available collaboration mode presets via disposable stdio App Server (experimentalApi)",
    "client->server collaborationMode/list (experimentalApi) · app-server-protocol/src/protocol/common.rs#ClientRequest::CollaborationModeList",
    APP_SERVER_LIST,
)
.bind(Contract::read(
    "app-server collaboration-mode list",
    list_args,
    COLLABORATION_MODE_LIST_RESPONSE,
))];

#[derive(Debug, Clone, PartialEq, Eq)]
struct ListQuery {
    project: Option<PathBuf>,
}

impl ListQuery {
    fn from_matches(args: &ArgMatches) -> Result<Self> {
        let project = parse_optional_project(args)?;
        Ok(Self { project })
    }
}

fn app_server_config() -> Config {
    Config {
        capabilities: Some(InitializeCapabilities {
            experimental_api: true,
            ..InitializeCapabilities::default()
        }),
        ..Config::default()
    }
}

pub fn list(args: &ArgMatches) -> Result<Output> {
    let query = ListQuery::from_matches(args)?;
    let neutral_workdir = if query.project.is_none() {
        Some(NeutralWorkdir::new()?)
    } else {
        None
    };
    let mut cmd = codex_stdio_command(super::super::NAME);
    if let Some(project) = &query.project {
        cmd.current_dir(project);
    } else if let Some(workdir) = &neutral_workdir {
        cmd.current_dir(workdir.path());
    }
    let response = list_with_command(cmd, app_server_config())?;
    Ok(Output::Json(response))
}

fn list_with_command(command: Command, config: Config) -> Result<Value> {
    let mut client = AppServerClient::connect(command, config)?;
    let raw = client.request_raw("collaborationMode/list", Some(json!({})))?;
    let validated = validate_list_response(raw)?;
    client.shutdown()?;
    Ok(validated)
}

fn parse_optional_project(args: &ArgMatches) -> Result<Option<PathBuf>> {
    let Some(raw) = args.get_one::<String>("project") else {
        return Ok(None);
    };
    if raw.is_empty() {
        return Err("expected non-empty --project directory".into());
    }
    let canonical = Path::new(raw)
        .canonicalize()
        .map_err(|_| "project directory does not exist or cannot be resolved")?;
    if !canonical.is_dir() {
        return Err("expected --project to be a directory".into());
    }
    if canonical.to_str().is_none() {
        return Err("expected UTF-8 --project path".into());
    }
    Ok(Some(canonical))
}

fn validate_list_response(raw: Value) -> Result<Value> {
    let obj = raw
        .as_object()
        .ok_or("collaborationMode/list response must be a JSON object")?;

    let data = obj
        .get("data")
        .and_then(Value::as_array)
        .ok_or("collaborationMode/list response missing `data` array")?;

    for (idx, item) in data.iter().enumerate() {
        validate_preset(item, idx)?;
    }

    if !COLLABORATION_MODE_LIST_RESPONSE.accepts(&raw) {
        return Err("collaborationMode/list response does not match expected schema".into());
    }

    Ok(raw)
}

fn validate_preset(value: &Value, index: usize) -> Result<()> {
    let obj = value
        .as_object()
        .ok_or_else(|| format!("collaborationMode/list data[{index}] must be an object"))?;

    match obj.get("name").and_then(Value::as_str) {
        Some(name) if !name.is_empty() => {}
        _ => {
            return Err(format!(
                "collaborationMode/list data[{index}] missing non-empty string `name`"
            )
            .into());
        }
    }

    match obj.get("mode") {
        Some(Value::Null) => {}
        Some(Value::String(mode)) if MODE_KINDS.contains(&mode.as_str()) => {}
        Some(Value::String(mode)) => {
            return Err(format!(
                "collaborationMode/list data[{index}] has unrecognized `mode` `{mode}`"
            )
            .into());
        }
        _ => {
            return Err(format!(
                "collaborationMode/list data[{index}] missing nullable string `mode`"
            )
            .into());
        }
    }

    match obj.get("model") {
        Some(Value::Null) => {}
        Some(Value::String(model)) if !model.is_empty() => {}
        Some(Value::String(_)) => {
            return Err(
                format!("collaborationMode/list data[{index}] `model` must not be empty").into(),
            );
        }
        _ => {
            return Err(format!(
                "collaborationMode/list data[{index}] missing nullable string `model`"
            )
            .into());
        }
    }

    match obj.get("reasoning_effort") {
        Some(Value::Null) => {}
        Some(Value::String(effort)) if !effort.is_empty() => {}
        Some(Value::String(_)) => {
            return Err(format!(
                "collaborationMode/list data[{index}] `reasoning_effort` must not be empty"
            )
            .into());
        }
        _ => {
            return Err(format!(
                "collaborationMode/list data[{index}] missing nullable string `reasoning_effort`"
            )
            .into());
        }
    }

    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::time::{Duration, SystemTime, UNIX_EPOCH};

    fn parse_matches(argv: &[&str]) -> ArgMatches {
        let contract = INVENTORY[0]
            .contract
            .expect("collaboration-mode list contract");
        contract
            .parser()
            .try_get_matches_from(
                std::iter::once("app-server collaboration-mode list").chain(argv.iter().copied()),
            )
            .expect("valid CLI args")
    }

    fn temp_dir(label: &str) -> PathBuf {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let dir = std::env::temp_dir().join(format!(
            "harnctl-codex-collab-{label}-{}-{nanos}",
            std::process::id()
        ));
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn parses_default_and_project_arguments() {
        let empty = ListQuery::from_matches(&parse_matches(&[])).unwrap();
        assert_eq!(empty.project, None);

        let dir = temp_dir("valid-project");
        let canonical = dir.canonicalize().unwrap();
        let dir_str = dir.to_string_lossy().to_string();
        let with_project =
            ListQuery::from_matches(&parse_matches(&["--project", &dir_str])).unwrap();
        assert_eq!(with_project.project, Some(canonical));
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn rejects_invalid_project_arguments() {
        for bad_args in [
            vec!["--project", ""],
            vec!["--project", "/nonexistent/harnctl/collaboration/dir"],
        ] {
            let matches = parse_matches(&bad_args);
            assert!(
                ListQuery::from_matches(&matches).is_err(),
                "expected error for {bad_args:?}"
            );
        }

        let dir = temp_dir("file-project");
        let file = dir.join("not-a-dir.txt");
        fs::write(&file, "x").unwrap();
        let file_str = file.to_string_lossy().to_string();
        let matches = parse_matches(&["--project", &file_str]);
        assert!(ListQuery::from_matches(&matches).is_err());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn validates_response_and_rejects_malformed_shapes() {
        let valid = json!({
            "data": [
                {
                    "name": "Plan",
                    "mode": "plan",
                    "model": null,
                    "reasoning_effort": "medium"
                },
                {
                    "name": "Default",
                    "mode": "default",
                    "model": "gpt-5",
                    "reasoning_effort": null
                },
                {
                    "name": "Custom Mask",
                    "mode": null,
                    "model": null,
                    "reasoning_effort": null
                }
            ]
        });
        assert!(validate_list_response(valid).is_ok());

        for bad in [
            json!([]),
            json!({}),
            json!({"data": "not-an-array"}),
            json!({"data": [{}]}),
            json!({"data": [{"name": "", "mode": "plan", "model": null, "reasoning_effort": null}]}),
            json!({"data": [{"name": "Plan", "mode": "unknown", "model": null, "reasoning_effort": null}]}),
            json!({"data": [{"name": "Plan", "mode": 123, "model": null, "reasoning_effort": null}]}),
            json!({"data": [{"name": "Plan", "mode": "plan", "model": "", "reasoning_effort": null}]}),
            json!({"data": [{"name": "Plan", "mode": "plan", "model": null, "reasoning_effort": ""}]}),
            json!({"data": [{"name": "Plan", "mode": "plan", "model": null}]}),
        ] {
            assert!(
                validate_list_response(bad.clone()).is_err(),
                "expected error for {bad}"
            );
        }
    }

    #[test]
    fn mock_app_server_round_trip_and_experimental_gating() {
        let dir = temp_dir("mock-rpc");
        let script = dir.join("mock_server.py");
        fs::write(
            &script,
            r#"import json, sys

experimental_api = False
for line in sys.stdin:
    msg = json.loads(line)
    method = msg.get("method")
    req_id = msg.get("id")
    if method == "initialize":
        caps = (msg.get("params") or {}).get("capabilities") or {}
        experimental_api = bool(caps.get("experimentalApi"))
        sys.stdout.write(json.dumps({
            "id": req_id,
            "result": {
                "userAgent": "codex-mock/0.179.0",
                "codexHome": "/tmp/mock",
                "platformFamily": "unix",
                "platformOs": "macos"
            }
        }) + "\n")
        sys.stdout.flush()
    elif method == "initialized":
        continue
    elif method == "collaborationMode/list":
        if not experimental_api:
            sys.stdout.write(json.dumps({
                "id": req_id,
                "error": {
                    "code": -32600,
                    "message": "collaborationMode/list requires experimentalApi capability"
                }
            }) + "\n")
            sys.stdout.flush()
            continue
        if msg.get("params") != {}:
            sys.stdout.write(json.dumps({
                "id": req_id,
                "error": {"code": -32602, "message": "expected empty params object"}
            }) + "\n")
            sys.stdout.flush()
            continue
        sys.stdout.write(json.dumps({
            "method": "remoteControl/status/changed",
            "params": {"status": "disabled"}
        }) + "\n")
        sys.stdout.write(json.dumps({
            "id": req_id,
            "result": {
                "data": [
                    {
                        "name": "Plan",
                        "mode": "plan",
                        "model": None,
                        "reasoning_effort": "medium"
                    },
                    {
                        "name": "Default",
                        "mode": "default",
                        "model": None,
                        "reasoning_effort": None
                    }
                ]
            }
        }) + "\n")
        sys.stdout.flush()
"#,
        )
        .unwrap();

        let exp_cfg = Config {
            timeout: Duration::from_secs(5),
            shutdown_timeout: Duration::from_secs(2),
            ..app_server_config()
        };
        let mut cmd_ok = Command::new("python3");
        cmd_ok.args(["-B", script.to_str().unwrap()]);
        let res = list_with_command(cmd_ok, exp_cfg).unwrap();
        let data = res["data"].as_array().unwrap();
        assert_eq!(data.len(), 2);
        assert_eq!(data[0]["name"], "Plan");
        assert_eq!(data[0]["mode"], "plan");
        assert_eq!(data[0]["reasoning_effort"], "medium");
        assert_eq!(data[1]["name"], "Default");
        assert_eq!(data[1]["mode"], "default");
        assert_eq!(data[1]["reasoning_effort"], Value::Null);

        // Without experimentalApi capability, server error surfaces cleanly.
        let non_exp_cfg = Config {
            timeout: Duration::from_secs(5),
            shutdown_timeout: Duration::from_secs(2),
            ..Config::default()
        };
        let mut cmd_err = Command::new("python3");
        cmd_err.args(["-B", script.to_str().unwrap()]);
        let err = list_with_command(cmd_err, non_exp_cfg).unwrap_err();
        assert!(
            err.to_string().contains("experimentalApi"),
            "unexpected error: {err}"
        );

        let _ = fs::remove_dir_all(&dir);
    }
}
