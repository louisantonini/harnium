use crate::core::contract::*;
use crate::core::{Binding, Implementation, Output, Result, Target};
use crate::harnesses::codex::interfaces::app_server::{
    AppServerClient, Config, codex_stdio_command,
};
use clap::{Arg, ArgMatches};
use serde_json::{Map, Value, json};
use std::path::{Path, PathBuf};
use std::process::Command;

const REASONING_EFFORT_OPTION: Shape = Shape::Object(&[
    ("reasoningEffort", Shape::String),
    ("description", Shape::String),
]);

const MODEL: Shape = Shape::Object(&[
    ("id", Shape::String),
    ("model", Shape::String),
    ("displayName", Shape::String),
    ("description", Shape::String),
    ("hidden", Shape::Boolean),
    (
        "supportedReasoningEfforts",
        Shape::Array(&REASONING_EFFORT_OPTION),
    ),
    ("defaultReasoningEffort", Shape::String),
    ("inputModalities", Shape::Array(&Shape::String)),
    ("isDefault", Shape::Boolean),
]);

const MODEL_LIST_RESPONSE: Shape = Shape::Object(&[
    ("data", Shape::Array(&MODEL)),
    ("nextCursor", Shape::Nullable(&Shape::String)),
]);

const APP_SERVER_LIST: &Implementation = &Implementation {
    id: "app-server",
    mechanism: crate::core::Mechanism::Stdio,
    custom: false,
    target: Target::Library(list),
};

fn list_args() -> Vec<Arg> {
    vec![
        option("project", "DIR")
            .help("Optional project directory used as the App Server working directory"),
        option("provider", "PROVIDER")
            .help("Filter models to this provider ID (non-empty, no whitespace)"),
        super::limit_arg("COUNT"),
        super::cursor_arg(),
        flag("include-hidden").help("Include hidden models in the returned list"),
    ]
}

pub const BINDINGS: &[Binding] = &[Binding::new(
    "protocol.model.list",
    "List available models, pagination cursor, and supported reasoning efforts via disposable stdio App Server",
    "client->server model/list · app-server-protocol/src/protocol/common.rs#ClientRequest::ModelList",
    APP_SERVER_LIST,
)
.bind(Contract::read("app-server model list", list_args, MODEL_LIST_RESPONSE))];

#[derive(Debug, Clone, PartialEq, Eq)]
struct ListQuery {
    project: Option<PathBuf>,
    provider: Option<String>,
    limit: Option<u32>,
    cursor: Option<String>,
    include_hidden: bool,
}

impl ListQuery {
    fn from_matches(args: &ArgMatches) -> Result<Self> {
        let project = parse_optional_project(args)?;

        let provider = match args.get_one::<String>("provider") {
            Some(raw) => {
                if raw.is_empty()
                    || raw
                        .chars()
                        .any(|c| c.is_control() || c.is_ascii_whitespace())
                {
                    return Err(
                        "expected non-empty --provider without whitespace or control characters"
                            .into(),
                    );
                }
                Some(raw.clone())
            }
            None => None,
        };

        let limit = match args.get_one::<String>("limit") {
            Some(raw) => {
                let parsed: u32 = raw
                    .parse()
                    .map_err(|_| "expected positive integer for --limit")?;
                if parsed == 0 {
                    return Err("expected positive integer for --limit".into());
                }
                Some(parsed)
            }
            None => None,
        };

        let cursor = match args.get_one::<String>("cursor") {
            Some(raw) => {
                if raw.is_empty() || raw.chars().any(char::is_control) {
                    return Err("expected non-empty --cursor without control characters".into());
                }
                Some(raw.clone())
            }
            None => None,
        };

        let include_hidden = args.get_flag("include-hidden");

        Ok(Self {
            project,
            provider,
            limit,
            cursor,
            include_hidden,
        })
    }

    fn to_rpc_params(&self) -> Value {
        let mut map = Map::new();
        if let Some(provider) = &self.provider {
            map.insert("modelProvider".into(), Value::String(provider.clone()));
        }
        if let Some(limit) = self.limit {
            map.insert("limit".into(), json!(limit));
        }
        if let Some(cursor) = &self.cursor {
            map.insert("cursor".into(), Value::String(cursor.clone()));
        }
        if self.include_hidden {
            map.insert("includeHidden".into(), Value::Bool(true));
        }
        Value::Object(map)
    }
}

pub fn list(args: &ArgMatches) -> Result<Output> {
    let query = ListQuery::from_matches(args)?;
    let mut cmd = codex_stdio_command(super::super::NAME);
    if let Some(project) = &query.project {
        cmd.current_dir(project);
    }
    let response = list_with_command(cmd, Config::default(), &query)?;
    Ok(Output::Json(response))
}

fn list_with_command(command: Command, config: Config, query: &ListQuery) -> Result<Value> {
    let params = query.to_rpc_params();
    with_app_server(command, config, |client| {
        let raw = client.request_raw("model/list", Some(params))?;
        validate_list_response(raw, query)
    })
}

fn with_app_server<F>(command: Command, config: Config, op: F) -> Result<Value>
where
    F: FnOnce(&mut AppServerClient) -> Result<Value>,
{
    let mut client = AppServerClient::connect(command, config)?;
    let value = op(&mut client)?;
    client.shutdown()?;
    Ok(value)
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

fn validate_list_response(raw: Value, query: &ListQuery) -> Result<Value> {
    let obj = raw
        .as_object()
        .ok_or("model/list response must be a JSON object")?;

    let data = obj
        .get("data")
        .and_then(Value::as_array)
        .ok_or("model/list response missing `data` array")?;

    if let Some(limit) = query.limit
        && data.len() > limit as usize
    {
        return Err(format!(
            "model/list returned {} models, exceeding requested --limit {}",
            data.len(),
            limit
        )
        .into());
    }

    match obj.get("nextCursor") {
        Some(Value::Null) => {}
        Some(Value::String(cursor)) if !cursor.is_empty() => {}
        Some(Value::String(_)) => {
            return Err("model/list response `nextCursor` must not be empty".into());
        }
        _ => {
            return Err("model/list response missing nullable string `nextCursor`".into());
        }
    }

    for (idx, item) in data.iter().enumerate() {
        validate_model(item, idx, query.include_hidden)?;
    }

    if !MODEL_LIST_RESPONSE.accepts(&raw) {
        return Err("model/list response does not match expected schema".into());
    }

    Ok(raw)
}

fn validate_model(value: &Value, index: usize, include_hidden: bool) -> Result<()> {
    let obj = value
        .as_object()
        .ok_or_else(|| format!("model/list data[{index}] must be an object"))?;

    for key in ["id", "model"] {
        match obj.get(key).and_then(Value::as_str) {
            Some(s) if !s.is_empty() => {}
            _ => {
                return Err(
                    format!("model/list data[{index}] missing non-empty string `{key}`").into(),
                );
            }
        }
    }

    for key in ["displayName", "description", "defaultReasoningEffort"] {
        if obj.get(key).and_then(Value::as_str).is_none() {
            return Err(format!("model/list data[{index}] missing string `{key}`").into());
        }
    }

    let hidden = obj
        .get("hidden")
        .and_then(Value::as_bool)
        .ok_or_else(|| format!("model/list data[{index}] missing boolean `hidden`"))?;
    if hidden && !include_hidden {
        return Err(format!(
            "model/list data[{index}] returned hidden model without --include-hidden"
        )
        .into());
    }

    if obj.get("isDefault").and_then(Value::as_bool).is_none() {
        return Err(format!("model/list data[{index}] missing boolean `isDefault`").into());
    }

    let efforts = obj
        .get("supportedReasoningEfforts")
        .and_then(Value::as_array)
        .ok_or_else(|| {
            format!("model/list data[{index}] missing array `supportedReasoningEfforts`")
        })?;
    for (e_idx, effort) in efforts.iter().enumerate() {
        let effort_obj = effort.as_object().ok_or_else(|| {
            format!("model/list data[{index}].supportedReasoningEfforts[{e_idx}] must be an object")
        })?;
        match effort_obj.get("reasoningEffort").and_then(Value::as_str) {
            Some(s) if !s.is_empty() => {}
            _ => {
                return Err(format!(
                    "model/list data[{index}].supportedReasoningEfforts[{e_idx}] missing non-empty `reasoningEffort`"
                )
                .into());
            }
        }
        if effort_obj
            .get("description")
            .and_then(Value::as_str)
            .is_none()
        {
            return Err(format!(
                "model/list data[{index}].supportedReasoningEfforts[{e_idx}] missing string `description`"
            )
            .into());
        }
    }

    let modalities = obj
        .get("inputModalities")
        .and_then(Value::as_array)
        .ok_or_else(|| format!("model/list data[{index}] missing array `inputModalities`"))?;
    if !modalities.iter().all(Value::is_string) {
        return Err(
            format!("model/list data[{index}].inputModalities must contain only strings").into(),
        );
    }

    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::time::{Duration, SystemTime, UNIX_EPOCH};

    fn parse_matches(argv: &[&str]) -> ArgMatches {
        let contract = BINDINGS[0].contract.expect("model list contract");
        contract
            .parser()
            .try_get_matches_from(
                std::iter::once("app-server model list").chain(argv.iter().copied()),
            )
            .expect("valid CLI args")
    }

    fn sample_model(id: &str, hidden: bool, is_default: bool) -> Value {
        json!({
            "id": id,
            "model": id,
            "upgrade": null,
            "upgradeInfo": null,
            "availabilityNux": null,
            "displayName": format!("Display {id}"),
            "description": "Local test model",
            "modelSpecialty": null,
            "hidden": hidden,
            "supportedReasoningEfforts": [
                {"reasoningEffort": "low", "description": "Fast"},
                {"reasoningEffort": "high", "description": "Deep"}
            ],
            "defaultReasoningEffort": "low",
            "inputModalities": ["text", "image"],
            "supportsPersonality": false,
            "multiAgentVersion": null,
            "additionalSpeedTiers": [],
            "serviceTiers": [],
            "defaultServiceTier": null,
            "availableAccessPrograms": null,
            "isDefault": is_default
        })
    }

    fn temp_dir(label: &str) -> PathBuf {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let dir = std::env::temp_dir().join(format!(
            "harnctl-codex-models-{label}-{}-{nanos}",
            std::process::id()
        ));
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn builds_default_and_filtered_rpc_params() {
        let empty = ListQuery::from_matches(&parse_matches(&[])).unwrap();
        assert_eq!(empty.to_rpc_params(), json!({}));

        let full = ListQuery::from_matches(&parse_matches(&[
            "--provider",
            "local",
            "--limit",
            "5",
            "--cursor",
            "2",
            "--include-hidden",
        ]))
        .unwrap();
        assert_eq!(
            full.to_rpc_params(),
            json!({
                "modelProvider": "local",
                "limit": 5,
                "cursor": "2",
                "includeHidden": true,
            })
        );
    }

    #[test]
    fn rejects_invalid_query_arguments() {
        for bad_args in [
            vec!["--limit", "0"],
            vec!["--limit=-1"],
            vec!["--limit", "abc"],
            vec!["--cursor", ""],
            vec!["--cursor", "bad\ncursor"],
            vec!["--provider", ""],
            vec!["--provider", "bad provider"],
            vec!["--provider", "bad\tprovider"],
            vec!["--project", ""],
            vec!["--project", "/nonexistent/harnctl/models/dir"],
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
    fn validates_model_list_response_and_rejects_malformed_shapes() {
        let query = ListQuery {
            project: None,
            provider: None,
            limit: Some(2),
            cursor: None,
            include_hidden: false,
        };
        let valid = json!({
            "data": [
                sample_model("m-1", false, true),
                sample_model("m-2", false, false)
            ],
            "nextCursor": "2"
        });
        assert!(validate_list_response(valid, &query).is_ok());

        // Exceeds limit
        let too_many = json!({
            "data": [
                sample_model("m-1", false, true),
                sample_model("m-2", false, false),
                sample_model("m-3", false, false)
            ],
            "nextCursor": null
        });
        assert!(validate_list_response(too_many, &query).is_err());

        // Hidden model when include_hidden is false
        let unexpected_hidden = json!({
            "data": [sample_model("m-hidden", true, false)],
            "nextCursor": null
        });
        assert!(validate_list_response(unexpected_hidden.clone(), &query).is_err());

        // Hidden model allowed when include_hidden is true
        let hidden_query = ListQuery {
            include_hidden: true,
            ..query.clone()
        };
        assert!(validate_list_response(unexpected_hidden, &hidden_query).is_ok());

        // Empty nextCursor rejected
        let empty_cursor = json!({
            "data": [],
            "nextCursor": ""
        });
        assert!(validate_list_response(empty_cursor, &query).is_err());

        // Missing reasoningEffort rejected
        let mut bad_effort = sample_model("m-1", false, true);
        bad_effort["supportedReasoningEfforts"] =
            json!([{"reasoningEffort": "", "description": "bad"}]);
        let bad_effort_resp = json!({"data": [bad_effort], "nextCursor": null});
        assert!(validate_list_response(bad_effort_resp, &query).is_err());
    }

    #[test]
    fn mock_app_server_round_trip_and_error_handling() {
        let dir = temp_dir("mock-rpc");
        let script = dir.join("mock_server.py");
        fs::write(
            &script,
            r#"import json, sys

for line in sys.stdin:
    msg = json.loads(line)
    method = msg.get("method")
    req_id = msg.get("id")
    if method == "initialize":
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
    elif method == "model/list":
        params = msg.get("params") or {}
        if params.get("modelProvider") == "missing":
            sys.stdout.write(json.dumps({
                "id": req_id,
                "error": {"code": -32600, "message": "provider not configured"}
            }) + "\n")
            sys.stdout.flush()
            continue
        models = [
            {
                "id": "local-a",
                "model": "local-a",
                "displayName": "Local A",
                "description": "First local model",
                "hidden": False,
                "supportedReasoningEfforts": [
                    {"reasoningEffort": "low", "description": "Fast"},
                    {"reasoningEffort": "high", "description": "Thorough"}
                ],
                "defaultReasoningEffort": "low",
                "inputModalities": ["text"],
                "isDefault": True
            },
            {
                "id": "local-b",
                "model": "local-b",
                "displayName": "Local B",
                "description": "Hidden local model",
                "hidden": True,
                "supportedReasoningEfforts": [
                    {"reasoningEffort": "medium", "description": "Balanced"}
                ],
                "defaultReasoningEffort": "medium",
                "inputModalities": ["text", "image"],
                "isDefault": False
            }
        ]
        if not params.get("includeHidden"):
            models = [m for m in models if not m["hidden"]]
        start = int(params.get("cursor") or 0)
        limit = params.get("limit") or len(models)
        page = models[start:start + limit]
        next_cursor = str(start + limit) if start + limit < len(models) else None
        sys.stdout.write(json.dumps({
            "id": req_id,
            "result": {"data": page, "nextCursor": next_cursor}
        }) + "\n")
        sys.stdout.flush()
"#,
        )
        .unwrap();

        let cfg = Config {
            timeout: Duration::from_secs(5),
            shutdown_timeout: Duration::from_secs(2),
            ..Config::default()
        };

        // Page 1 with include_hidden + limit=1
        let q1 = ListQuery {
            project: None,
            provider: Some("local".into()),
            limit: Some(1),
            cursor: None,
            include_hidden: true,
        };
        let mut cmd1 = Command::new("python3");
        cmd1.args(["-B", script.to_str().unwrap()]);
        let res1 = list_with_command(cmd1, cfg.clone(), &q1).unwrap();
        assert_eq!(res1["data"].as_array().unwrap().len(), 1);
        assert_eq!(res1["data"][0]["id"], "local-a");
        assert_eq!(res1["nextCursor"], "1");

        // Page 2 using nextCursor
        let q2 = ListQuery {
            cursor: Some("1".into()),
            ..q1.clone()
        };
        let mut cmd2 = Command::new("python3");
        cmd2.args(["-B", script.to_str().unwrap()]);
        let res2 = list_with_command(cmd2, cfg.clone(), &q2).unwrap();
        assert_eq!(res2["data"].as_array().unwrap().len(), 1);
        assert_eq!(res2["data"][0]["id"], "local-b");
        assert_eq!(res2["data"][0]["hidden"], true);
        assert_eq!(res2["nextCursor"], Value::Null);

        // Server RPC error surfaces cleanly
        let q_err = ListQuery {
            provider: Some("missing".into()),
            ..q1
        };
        let mut cmd_err = Command::new("python3");
        cmd_err.args(["-B", script.to_str().unwrap()]);
        assert!(list_with_command(cmd_err, cfg, &q_err).is_err());

        let _ = fs::remove_dir_all(&dir);
    }
}
