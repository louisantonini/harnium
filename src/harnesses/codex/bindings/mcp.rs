use crate::core::contract::*;
use crate::core::{Binding, Implementation, Output, Result, Target};
use crate::harnesses::codex::interfaces::app_server::{
    AppServerClient, Config, codex_stdio_command,
};
use clap::{Arg, ArgMatches};
use serde_json::{Map, Value, json};
use std::path::{Path, PathBuf};
use std::process::Command;

const AUTH_STATUSES: [&str; 5] = [
    "unknown",
    "unsupported",
    "notLoggedIn",
    "bearerToken",
    "oAuth",
];

const RUNTIME_STATUSES: [&str; 7] = [
    "notStarted",
    "starting",
    "connected",
    "authenticationRequired",
    "failed",
    "cancelled",
    "disabled",
];

const DETAIL_VALUES: [&str; 2] = ["full", "toolsAndAuthOnly"];

const MCP_SERVER_INFO: Shape =
    Shape::Object(&[("name", Shape::String), ("version", Shape::String)]);

const MCP_SERVER_STATUS: Shape = Shape::Object(&[
    ("name", Shape::String),
    ("environmentId", Shape::Nullable(&Shape::String)),
    ("runtimeStatus", Shape::Nullable(&Shape::String)),
    ("pluginId", Shape::Nullable(&Shape::String)),
    ("httpOrigin", Shape::Nullable(&Shape::String)),
    ("serverInfo", Shape::Nullable(&MCP_SERVER_INFO)),
    ("serverCapabilities", Shape::Nullable(&Shape::Any)),
    ("toolListMeta", Shape::Nullable(&Shape::Any)),
    ("tools", Shape::Object(&[])),
    ("toolsError", Shape::Nullable(&Shape::String)),
    ("resources", Shape::Array(&Shape::Object(&[]))),
    ("resourceTemplates", Shape::Array(&Shape::Object(&[]))),
    ("authStatus", Shape::String),
]);

const MCP_SERVER_STATUS_LIST_RESPONSE: Shape = Shape::Object(&[
    ("data", Shape::Array(&MCP_SERVER_STATUS)),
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
            .required(true)
            .help("Project directory used as the App Server working directory (scopes project MCP config)"),
        super::limit_arg("COUNT"),
        super::cursor_arg(),
        option("detail", "DETAIL")
            .value_parser(DETAIL_VALUES)
            .help("Response detail level (`full` or `toolsAndAuthOnly`)"),
        option("server", "NAME")
            .help("Filter status results to a single MCP server name"),
        option("connector", "ID")
            .help("Filter status results to a single connector ID"),
    ]
}

pub const BINDINGS: &[Binding] = &[Binding::new(
    "protocol.mcp_server.status.list",
    "List sanitized status, auth state, tools, and resources of configured MCP servers via project-scoped disposable stdio App Server",
    "client->server mcpServerStatus/list · app-server-protocol/src/protocol/common.rs#ClientRequest::McpServerStatusList",
    APP_SERVER_LIST,
)
.bind(Contract::read(
    "app-server mcp status",
    list_args,
    MCP_SERVER_STATUS_LIST_RESPONSE,
))];

#[derive(Debug, Clone, PartialEq, Eq)]
struct ListQuery {
    project: PathBuf,
    limit: Option<u32>,
    cursor: Option<String>,
    detail: Option<String>,
    server_name: Option<String>,
    connector_id: Option<String>,
}

impl ListQuery {
    fn from_matches(args: &ArgMatches) -> Result<Self> {
        let project = parse_project(args)?;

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

        let detail = match args.get_one::<String>("detail") {
            Some(raw) => {
                if !DETAIL_VALUES.contains(&raw.as_str()) {
                    return Err(format!("unsupported --detail `{raw}`").into());
                }
                Some(raw.clone())
            }
            None => None,
        };

        let server_name = match args.get_one::<String>("server") {
            Some(raw) => {
                if raw.is_empty() || raw.trim() != raw || raw.chars().any(char::is_control) {
                    return Err(
                        "expected non-empty --server without control characters or surrounding whitespace"
                            .into(),
                    );
                }
                Some(raw.clone())
            }
            None => None,
        };

        let connector_id = match args.get_one::<String>("connector") {
            Some(raw) => {
                if raw.is_empty() || raw.trim() != raw || raw.chars().any(char::is_control) {
                    return Err(
                        "expected non-empty --connector without control characters or surrounding whitespace"
                            .into(),
                    );
                }
                Some(raw.clone())
            }
            None => None,
        };

        Ok(Self {
            project,
            limit,
            cursor,
            detail,
            server_name,
            connector_id,
        })
    }

    fn to_rpc_params(&self) -> Value {
        let mut map = Map::new();
        if let Some(limit) = self.limit {
            map.insert("limit".into(), json!(limit));
        }
        if let Some(cursor) = &self.cursor {
            map.insert("cursor".into(), Value::String(cursor.clone()));
        }
        if let Some(detail) = &self.detail {
            map.insert("detail".into(), Value::String(detail.clone()));
        }
        if let Some(server_name) = &self.server_name {
            map.insert("serverName".into(), Value::String(server_name.clone()));
        }
        if let Some(connector_id) = &self.connector_id {
            map.insert("connectorId".into(), Value::String(connector_id.clone()));
        }
        Value::Object(map)
    }
}

pub fn list(args: &ArgMatches) -> Result<Output> {
    let query = ListQuery::from_matches(args)?;
    let mut cmd = codex_stdio_command(super::super::NAME);
    cmd.current_dir(&query.project);
    let response = list_with_command(cmd, Config::default(), &query)?;
    Ok(Output::Json(response))
}

fn list_with_command(command: Command, config: Config, query: &ListQuery) -> Result<Value> {
    let params = query.to_rpc_params();
    with_app_server(command, config, |client| {
        let raw = client.request_raw("mcpServerStatus/list", Some(params))?;
        sanitize_list_response(raw, query)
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

fn parse_project(args: &ArgMatches) -> Result<PathBuf> {
    let raw = args
        .get_one::<String>("project")
        .ok_or("missing --project directory")?;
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
    Ok(canonical)
}

/// Strip userinfo, query parameters, and fragments from any `http://` or `https://` URL
/// appearing in diagnostic error text so embedded credentials or tokens are never leaked.
fn redact_urls_in_text(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let mut rest = input;
    while let Some(pos) = find_http_scheme(rest) {
        out.push_str(&rest[..pos]);
        let after = &rest[pos..];
        let end = after
            .find(|c: char| {
                c.is_whitespace() || matches!(c, '"' | '\'' | '<' | '>' | ')' | ']' | '}')
            })
            .unwrap_or(after.len());
        let url_token = &after[..end];
        out.push_str(&redact_url_token(url_token));
        rest = &after[end..];
    }
    out.push_str(rest);
    out
}

fn find_http_scheme(text: &str) -> Option<usize> {
    let bytes = text.as_bytes();
    for i in 0..bytes.len() {
        if bytes[i..].starts_with(b"http://") || bytes[i..].starts_with(b"https://") {
            return Some(i);
        }
    }
    None
}

fn redact_url_token(token: &str) -> String {
    let Some(scheme_end) = token.find("://") else {
        return token.to_owned();
    };
    let scheme = &token[..scheme_end + 3];
    let after_scheme = &token[scheme_end + 3..];

    // Cut query and fragment first so we never emit query-string secrets.
    let without_qf = after_scheme
        .split(['?', '#'])
        .next()
        .unwrap_or(after_scheme);
    let has_qf = without_qf.len() < after_scheme.len();

    // Split authority from path.
    let (authority, path) = match without_qf.find('/') {
        Some(idx) => (&without_qf[..idx], &without_qf[idx..]),
        None => (without_qf, ""),
    };

    // Strip userinfo (`user:pass@`) from authority if present.
    let clean_authority = match authority.rsplit_once('@') {
        Some((_, host)) => host,
        None => authority,
    };

    let mut sanitized =
        String::with_capacity(scheme.len() + clean_authority.len() + path.len() + 12);
    sanitized.push_str(scheme);
    sanitized.push_str(clean_authority);
    sanitized.push_str(path);
    if has_qf {
        sanitized.push_str("?<redacted>");
    }
    sanitized
}

fn sanitize_http_origin(value: Option<&Value>, index: usize) -> Result<Value> {
    match value {
        None | Some(Value::Null) => Ok(Value::Null),
        Some(Value::String(origin)) => {
            if origin.is_empty()
                || origin.contains('@')
                || origin.contains('?')
                || origin.contains('#')
                || !(origin.starts_with("http://") || origin.starts_with("https://"))
            {
                return Err(format!(
                    "mcpServerStatus/list data[{index}] returned invalid `httpOrigin`"
                )
                .into());
            }
            let after_scheme = origin.split_once("://").map(|(_, rest)| rest).unwrap_or("");
            if after_scheme.is_empty() || after_scheme.contains('/') {
                return Err(format!(
                    "mcpServerStatus/list data[{index}] returned non-origin `httpOrigin`"
                )
                .into());
            }
            Ok(Value::String(origin.clone()))
        }
        Some(_) => Err(format!(
            "mcpServerStatus/list data[{index}] field `httpOrigin` must be a nullable string"
        )
        .into()),
    }
}

fn sanitize_optional_string(obj: &Map<String, Value>, key: &str, index: usize) -> Result<Value> {
    match obj.get(key) {
        None | Some(Value::Null) => Ok(Value::Null),
        Some(Value::String(s)) => Ok(Value::String(s.clone())),
        Some(_) => Err(format!(
            "mcpServerStatus/list data[{index}] field `{key}` must be a nullable string"
        )
        .into()),
    }
}

fn sanitize_server_status(value: &Value, index: usize, query: &ListQuery) -> Result<Value> {
    let obj = value
        .as_object()
        .ok_or_else(|| format!("mcpServerStatus/list data[{index}] must be an object"))?;

    let name = match obj.get("name").and_then(Value::as_str) {
        Some(s) if !s.is_empty() => s.to_owned(),
        _ => {
            return Err(format!(
                "mcpServerStatus/list data[{index}] missing non-empty string `name`"
            )
            .into());
        }
    };
    if let Some(expected) = &query.server_name
        && &name != expected
    {
        return Err(format!(
            "mcpServerStatus/list returned server `{name}` outside requested --server `{expected}`"
        )
        .into());
    }

    let environment_id = sanitize_optional_string(obj, "environmentId", index)?;
    let runtime_status = match obj.get("runtimeStatus") {
        None | Some(Value::Null) => Value::Null,
        Some(Value::String(status)) if RUNTIME_STATUSES.contains(&status.as_str()) => {
            Value::String(status.clone())
        }
        Some(Value::String(status)) => {
            return Err(format!(
                "mcpServerStatus/list data[{index}] returned unrecognized runtimeStatus `{status}`"
            )
            .into());
        }
        Some(_) => {
            return Err(format!(
                "mcpServerStatus/list data[{index}] field `runtimeStatus` must be a nullable string"
            )
            .into());
        }
    };
    let plugin_id = sanitize_optional_string(obj, "pluginId", index)?;
    let http_origin = sanitize_http_origin(obj.get("httpOrigin"), index)?;

    // Intentionally omit `httpUrl` and any unprojected fields so full URLs containing
    // credentials, paths, or query tokens are never surfaced.
    let server_info = match obj.get("serverInfo") {
        None | Some(Value::Null) => Value::Null,
        Some(Value::Object(info)) => {
            let info_name = info.get("name").and_then(Value::as_str).ok_or_else(|| {
                format!("mcpServerStatus/list data[{index}].serverInfo missing string `name`")
            })?;
            let info_version = info.get("version").and_then(Value::as_str).ok_or_else(|| {
                format!("mcpServerStatus/list data[{index}].serverInfo missing string `version`")
            })?;
            let mut projected = Map::new();
            projected.insert("name".into(), Value::String(info_name.to_owned()));
            projected.insert("version".into(), Value::String(info_version.to_owned()));
            if let Some(title) = info.get("title") {
                match title {
                    Value::Null => {}
                    Value::String(s) => {
                        projected.insert("title".into(), Value::String(s.clone()));
                    }
                    _ => {
                        return Err(format!(
                            "mcpServerStatus/list data[{index}].serverInfo field `title` must be a nullable string"
                        )
                        .into());
                    }
                }
            }
            Value::Object(projected)
        }
        Some(_) => {
            return Err(format!(
                "mcpServerStatus/list data[{index}] field `serverInfo` must be a nullable object"
            )
            .into());
        }
    };

    let server_capabilities = obj
        .get("serverCapabilities")
        .cloned()
        .unwrap_or(Value::Null);
    let tool_list_meta = obj.get("toolListMeta").cloned().unwrap_or(Value::Null);

    let tools_obj = obj
        .get("tools")
        .and_then(Value::as_object)
        .ok_or_else(|| format!("mcpServerStatus/list data[{index}] missing object `tools`"))?;
    for (tool_name, tool_val) in tools_obj {
        if !tool_val.is_object() {
            return Err(format!(
                "mcpServerStatus/list data[{index}].tools[`{tool_name}`] must be an object"
            )
            .into());
        }
    }

    let tools_error = match obj.get("toolsError") {
        None | Some(Value::Null) => Value::Null,
        Some(Value::String(msg)) => Value::String(redact_urls_in_text(msg)),
        Some(_) => {
            return Err(format!(
                "mcpServerStatus/list data[{index}] field `toolsError` must be a nullable string"
            )
            .into());
        }
    };

    let resources = obj
        .get("resources")
        .and_then(Value::as_array)
        .ok_or_else(|| format!("mcpServerStatus/list data[{index}] missing array `resources`"))?;
    if !resources.iter().all(Value::is_object) {
        return Err(format!(
            "mcpServerStatus/list data[{index}].resources must contain only objects"
        )
        .into());
    }

    let resource_templates = obj
        .get("resourceTemplates")
        .and_then(Value::as_array)
        .ok_or_else(|| {
            format!("mcpServerStatus/list data[{index}] missing array `resourceTemplates`")
        })?;
    if !resource_templates.iter().all(Value::is_object) {
        return Err(format!(
            "mcpServerStatus/list data[{index}].resourceTemplates must contain only objects"
        )
        .into());
    }

    let auth_status = match obj.get("authStatus").and_then(Value::as_str) {
        Some(status) if AUTH_STATUSES.contains(&status) => status.to_owned(),
        Some(status) => {
            return Err(format!(
                "mcpServerStatus/list data[{index}] returned unrecognized authStatus `{status}`"
            )
            .into());
        }
        None => {
            return Err(
                format!("mcpServerStatus/list data[{index}] missing string `authStatus`").into(),
            );
        }
    };

    Ok(json!({
        "name": name,
        "environmentId": environment_id,
        "runtimeStatus": runtime_status,
        "pluginId": plugin_id,
        "httpOrigin": http_origin,
        "serverInfo": server_info,
        "serverCapabilities": server_capabilities,
        "toolListMeta": tool_list_meta,
        "tools": Value::Object(tools_obj.clone()),
        "toolsError": tools_error,
        "resources": Value::Array(resources.clone()),
        "resourceTemplates": Value::Array(resource_templates.clone()),
        "authStatus": auth_status,
    }))
}

fn sanitize_list_response(raw: Value, query: &ListQuery) -> Result<Value> {
    let obj = raw
        .as_object()
        .ok_or("mcpServerStatus/list response must be a JSON object")?;

    let data = obj
        .get("data")
        .and_then(Value::as_array)
        .ok_or("mcpServerStatus/list response missing `data` array")?;

    if let Some(limit) = query.limit
        && data.len() > limit as usize
    {
        return Err(format!(
            "mcpServerStatus/list returned {} servers, exceeding requested --limit {}",
            data.len(),
            limit
        )
        .into());
    }

    let next_cursor = match obj.get("nextCursor") {
        Some(Value::Null) | None => Value::Null,
        Some(Value::String(cursor)) if !cursor.is_empty() => Value::String(cursor.clone()),
        Some(Value::String(_)) => {
            return Err("mcpServerStatus/list response `nextCursor` must not be empty".into());
        }
        Some(_) => {
            return Err(
                "mcpServerStatus/list response `nextCursor` must be a nullable string".into(),
            );
        }
    };

    let mut sanitized_data = Vec::with_capacity(data.len());
    for (idx, item) in data.iter().enumerate() {
        sanitized_data.push(sanitize_server_status(item, idx, query)?);
    }

    let result = json!({
        "data": sanitized_data,
        "nextCursor": next_cursor,
    });

    if !MCP_SERVER_STATUS_LIST_RESPONSE.accepts(&result) {
        return Err("mcpServerStatus/list response does not match expected schema".into());
    }

    Ok(result)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::os::unix::fs::symlink;
    use std::time::{Duration, SystemTime, UNIX_EPOCH};

    struct TempDir(PathBuf);

    impl TempDir {
        fn new(label: &str) -> Self {
            let nanos = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos();
            let dir = std::env::temp_dir().join(format!(
                "harnctl-codex-mcp-{label}-{}-{nanos}",
                std::process::id()
            ));
            fs::create_dir_all(&dir).unwrap();
            Self(dir.canonicalize().unwrap())
        }

        fn path(&self) -> &Path {
            &self.0
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    fn parser() -> clap::Command {
        BINDINGS[0].contract.unwrap().parser()
    }

    fn sample_status(name: &str) -> Value {
        json!({
            "name": name,
            "environmentId": null,
            "runtimeStatus": null,
            "pluginId": null,
            "httpOrigin": "http://127.0.0.1:8080",
            "httpUrl": "http://user:topsecret@127.0.0.1:8080/mcp?api_key=SECRET_TOKEN",
            "serverInfo": {"name": "mock-mcp", "version": "1.0.0"},
            "serverCapabilities": {"tools": {}},
            "toolListMeta": null,
            "tools": {"ping": {"name": "ping", "inputSchema": {"type": "object"}}},
            "toolsError": "failed to connect to http://user:topsecret@127.0.0.1:8080/mcp?api_key=SECRET_TOKEN",
            "resources": [],
            "resourceTemplates": [],
            "authStatus": "unsupported",
            "unexpectedSecretField": "should-never-surface"
        })
    }

    #[test]
    fn parses_project_and_builds_rpc_params() {
        let tmp = TempDir::new("params");
        let real = tmp.path().join("proj");
        let link = tmp.path().join("proj-link");
        fs::create_dir(&real).unwrap();
        symlink(&real, &link).unwrap();

        let minimal = parser()
            .try_get_matches_from(["app-server mcp status", "--project", link.to_str().unwrap()])
            .unwrap();
        let q_min = ListQuery::from_matches(&minimal).unwrap();
        assert_eq!(q_min.project, real.canonicalize().unwrap());
        assert_eq!(q_min.to_rpc_params(), json!({}));

        let full = parser()
            .try_get_matches_from([
                "app-server mcp status",
                "--project",
                real.to_str().unwrap(),
                "--limit",
                "2",
                "--cursor",
                "1",
                "--detail",
                "toolsAndAuthOnly",
                "--server",
                "alpha",
                "--connector",
                "conn-1",
            ])
            .unwrap();
        let q_full = ListQuery::from_matches(&full).unwrap();
        assert_eq!(
            q_full.to_rpc_params(),
            json!({
                "limit": 2,
                "cursor": "1",
                "detail": "toolsAndAuthOnly",
                "serverName": "alpha",
                "connectorId": "conn-1",
            })
        );
    }

    #[test]
    fn rejects_invalid_query_arguments() {
        let tmp = TempDir::new("bad-args");
        let proj = tmp.path().join("proj");
        let file = tmp.path().join("not-a-dir.txt");
        fs::create_dir(&proj).unwrap();
        fs::write(&file, "x").unwrap();
        let proj_str = proj.to_str().unwrap();
        let file_str = file.to_str().unwrap();

        // Missing required --project or invalid --detail rejected by clap.
        assert!(
            parser()
                .try_get_matches_from(["app-server mcp status"])
                .is_err()
        );
        assert!(
            parser()
                .try_get_matches_from([
                    "app-server mcp status",
                    "--project",
                    proj_str,
                    "--detail",
                    "bogus"
                ])
                .is_err()
        );

        for bad in [
            vec!["app-server mcp status", "--project", ""],
            vec![
                "app-server mcp status",
                "--project",
                "/nonexistent/harnctl/mcp/dir",
            ],
            vec!["app-server mcp status", "--project", file_str],
            vec![
                "app-server mcp status",
                "--project",
                proj_str,
                "--limit",
                "0",
            ],
            vec![
                "app-server mcp status",
                "--project",
                proj_str,
                "--limit",
                "abc",
            ],
            vec![
                "app-server mcp status",
                "--project",
                proj_str,
                "--cursor",
                "",
            ],
            vec![
                "app-server mcp status",
                "--project",
                proj_str,
                "--cursor",
                "bad\ncursor",
            ],
            vec![
                "app-server mcp status",
                "--project",
                proj_str,
                "--server",
                "",
            ],
            vec![
                "app-server mcp status",
                "--project",
                proj_str,
                "--server",
                " padded ",
            ],
            vec![
                "app-server mcp status",
                "--project",
                proj_str,
                "--server",
                "bad\tname",
            ],
            vec![
                "app-server mcp status",
                "--project",
                proj_str,
                "--connector",
                "",
            ],
            vec![
                "app-server mcp status",
                "--project",
                proj_str,
                "--connector",
                " bad ",
            ],
        ] {
            let matches = parser().try_get_matches_from(&bad).unwrap();
            assert!(
                ListQuery::from_matches(&matches).is_err(),
                "expected error for {bad:?}"
            );
        }
    }

    #[test]
    fn strips_http_url_extra_fields_and_redacts_error_urls() {
        let tmp = TempDir::new("sanitize");
        let query = ListQuery {
            project: tmp.path().to_path_buf(),
            limit: Some(2),
            cursor: None,
            detail: None,
            server_name: None,
            connector_id: None,
        };
        let raw = json!({
            "data": [sample_status("alpha")],
            "nextCursor": null
        });
        let sanitized = sanitize_list_response(raw, &query).unwrap();
        let serialized = serde_json::to_string(&sanitized).unwrap();
        assert!(!serialized.contains("topsecret"), "{serialized}");
        assert!(!serialized.contains("SECRET_TOKEN"), "{serialized}");
        assert!(!serialized.contains("should-never-surface"), "{serialized}");

        let entry = &sanitized["data"][0];
        assert!(entry.get("httpUrl").is_none());
        assert_eq!(entry["httpOrigin"], "http://127.0.0.1:8080");
        assert_eq!(
            entry["toolsError"],
            "failed to connect to http://127.0.0.1:8080/mcp?<redacted>"
        );
        assert_eq!(entry["authStatus"], "unsupported");
    }

    #[test]
    fn rejects_malformed_or_out_of_scope_responses() {
        let tmp = TempDir::new("reject");
        let query = ListQuery {
            project: tmp.path().to_path_buf(),
            limit: Some(1),
            cursor: None,
            detail: None,
            server_name: Some("alpha".into()),
            connector_id: None,
        };

        // Exceeds limit
        assert!(
            sanitize_list_response(
                json!({"data": [sample_status("alpha"), sample_status("alpha")], "nextCursor": null}),
                &query,
            )
            .is_err()
        );

        // Wrong server returned when --server is set
        assert!(
            sanitize_list_response(
                json!({"data": [sample_status("beta")], "nextCursor": null}),
                &query,
            )
            .is_err()
        );

        // Empty nextCursor
        assert!(sanitize_list_response(json!({"data": [], "nextCursor": ""}), &query).is_err());

        // Invalid authStatus
        let mut bad_auth = sample_status("alpha");
        bad_auth["authStatus"] = json!("magic");
        assert!(
            sanitize_list_response(json!({"data": [bad_auth], "nextCursor": null}), &query)
                .is_err()
        );

        // Leaking httpOrigin with credentials or query string rejected
        let mut bad_origin = sample_status("alpha");
        bad_origin["httpOrigin"] = json!("http://user:pw@127.0.0.1:8080");
        assert!(
            sanitize_list_response(json!({"data": [bad_origin], "nextCursor": null}), &query)
                .is_err()
        );
    }

    #[test]
    fn mock_app_server_round_trip_pagination_and_errors() {
        let tmp = TempDir::new("mock-rpc");
        let script = tmp.path().join("mock_server.py");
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
    elif method == "mcpServerStatus/list":
        params = msg.get("params") or {}
        if params.get("cursor") == "bad":
            sys.stdout.write(json.dumps({
                "id": req_id,
                "error": {"code": -32600, "message": "invalid cursor: bad"}
            }) + "\n")
            sys.stdout.flush()
            continue
        servers = [
            {
                "name": "alpha",
                "environmentId": None,
                "runtimeStatus": None,
                "pluginId": None,
                "httpOrigin": "http://127.0.0.1:1",
                "httpUrl": "http://user:pw@127.0.0.1:1/alpha?key=SECRET_A",
                "serverInfo": None,
                "serverCapabilities": None,
                "toolListMeta": None,
                "tools": {},
                "toolsError": "connect error at http://user:pw@127.0.0.1:1/alpha?key=SECRET_A",
                "resources": [],
                "resourceTemplates": [],
                "authStatus": "unsupported",
            },
            {
                "name": "beta",
                "environmentId": None,
                "runtimeStatus": None,
                "pluginId": None,
                "httpOrigin": "http://127.0.0.1:2",
                "httpUrl": "http://127.0.0.1:2/beta?key=SECRET_B",
                "serverInfo": None,
                "serverCapabilities": None,
                "toolListMeta": None,
                "tools": {},
                "toolsError": None,
                "resources": [],
                "resourceTemplates": [],
                "authStatus": "notLoggedIn",
            },
        ]
        if params.get("serverName"):
            servers = [s for s in servers if s["name"] == params["serverName"]]
        start = int(params.get("cursor") or 0)
        limit = params.get("limit") or len(servers)
        page = servers[start:start + limit]
        next_cursor = str(start + limit) if start + limit < len(servers) else None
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

        let q1 = ListQuery {
            project: tmp.path().to_path_buf(),
            limit: Some(1),
            cursor: None,
            detail: Some("toolsAndAuthOnly".into()),
            server_name: None,
            connector_id: None,
        };
        let mut cmd1 = Command::new("python3");
        cmd1.args(["-B", script.to_str().unwrap()]);
        let res1 = list_with_command(cmd1, cfg.clone(), &q1).unwrap();
        assert_eq!(res1["data"].as_array().unwrap().len(), 1);
        assert_eq!(res1["data"][0]["name"], "alpha");
        assert!(res1["data"][0].get("httpUrl").is_none());
        assert!(!res1.to_string().contains("SECRET_A"));
        assert_eq!(res1["nextCursor"], "1");

        let q2 = ListQuery {
            cursor: Some("1".into()),
            ..q1.clone()
        };
        let mut cmd2 = Command::new("python3");
        cmd2.args(["-B", script.to_str().unwrap()]);
        let res2 = list_with_command(cmd2, cfg.clone(), &q2).unwrap();
        assert_eq!(res2["data"][0]["name"], "beta");
        assert_eq!(res2["nextCursor"], Value::Null);

        let q_err = ListQuery {
            cursor: Some("bad".into()),
            ..q1
        };
        let mut cmd_err = Command::new("python3");
        cmd_err.args(["-B", script.to_str().unwrap()]);
        assert!(list_with_command(cmd_err, cfg, &q_err).is_err());
    }
}
