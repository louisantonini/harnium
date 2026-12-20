use crate::core::contract::*;
use crate::core::{Implementation, Operation, Output, Result, Target};
use serde_json::{Map, Value, json};
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};

const MAX_CONFIG_BYTES: u64 = 2 * 1024 * 1024;
const REDACTED: &str = "[REDACTED]";

const MCP_GET_SHAPE: Shape = Shape::Object(&[
    ("name", Shape::String),
    ("scope", Shape::String),
    ("source_path", Shape::String),
    ("project", Shape::String),
    ("transport", Shape::String),
    ("enabled", Shape::Boolean),
    ("approval", Shape::String),
    ("health_checked", Shape::Boolean),
    ("redacted", Shape::Boolean),
    ("redacted_fields", Shape::Array(&Shape::String)),
    ("config", Shape::Object(&[])),
]);

pub(super) const OPERATION: Operation = Operation::new(
    "cli.mcp.get",
    "<NAME> [--project DIR] [--scope local|project|user]  Read redacted local configuration for a named MCP server without connecting or executing commands",
    "claude mcp get --help · <CLAUDE_CONFIG_DIR>/.claude.json · .mcp.json",
    &[Implementation {
        id: "local-config",
        interface: "Claude local MCP config (<CLAUDE_CONFIG_DIR>/.claude.json and .mcp.json; read-only, redacted, no health-check)",
        custom: false,
        target: Target::Global(handle),
        tested: None,
    }.tested_on("2.1.332", "tests/claude_mcp_get.py", "redacted reads of CLI-created local configuration without server contact")],
)
.bind(Contract::read(
    "config mcp get",
    || {
        vec![
            positional("NAME"),
            option("project", "DIR"),
            option("scope", "SCOPE").value_parser(["local", "project", "user"]),
        ]
    },
    MCP_GET_SHAPE,
));

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Scope {
    Local,
    Project,
    User,
}

impl Scope {
    fn parse(raw: &str) -> Result<Self> {
        match raw {
            "local" => Ok(Self::Local),
            "project" => Ok(Self::Project),
            "user" => Ok(Self::User),
            _ => Err(format!("invalid --scope {raw:?}: expected local, project, or user").into()),
        }
    }

    fn as_str(self) -> &'static str {
        match self {
            Self::Local => "local",
            Self::Project => "project",
            Self::User => "user",
        }
    }
}

#[derive(Debug, PartialEq, Eq)]
struct ParsedArgs {
    name: String,
    project: Option<String>,
    scope: Option<Scope>,
}

fn parse_args(args: &[String]) -> Result<ParsedArgs> {
    let mut name: Option<String> = None;
    let mut project: Option<String> = None;
    let mut scope: Option<Scope> = None;

    let mut i = 0;
    while i < args.len() {
        let arg = args[i].as_str();
        if arg == "--project" {
            if project.is_some() {
                return Err("duplicate --project option".into());
            }
            i += 1;
            let value = args.get(i).ok_or("missing value for --project")?;
            project = Some(value.clone());
        } else if let Some(value) = arg.strip_prefix("--project=") {
            if project.is_some() {
                return Err("duplicate --project option".into());
            }
            project = Some(value.to_owned());
        } else if arg == "--scope" {
            if scope.is_some() {
                return Err("duplicate --scope option".into());
            }
            i += 1;
            let value = args.get(i).ok_or("missing value for --scope")?;
            scope = Some(Scope::parse(value)?);
        } else if let Some(value) = arg.strip_prefix("--scope=") {
            if scope.is_some() {
                return Err("duplicate --scope option".into());
            }
            scope = Some(Scope::parse(value)?);
        } else if arg.starts_with('-') {
            return Err(format!("unexpected option {arg:?}").into());
        } else if name.is_some() {
            return Err("unexpected extra argument".into());
        } else {
            validate_server_name(arg)?;
            name = Some(arg.to_owned());
        }
        i += 1;
    }

    let name = name.ok_or("expected config mcp get <NAME>")?;
    Ok(ParsedArgs {
        name,
        project,
        scope,
    })
}

fn validate_server_name(name: &str) -> Result<()> {
    if name.trim().is_empty()
        || name.len() > 256
        || name.starts_with('-')
        || name.chars().any(char::is_control)
    {
        return Err("expected a valid MCP server name".into());
    }
    Ok(())
}

fn resolve_project_dir(raw: Option<&str>) -> Result<PathBuf> {
    let candidate = match raw {
        Some(dir) => {
            if dir.trim().is_empty() || dir.chars().any(char::is_control) {
                return Err("invalid --project directory".into());
            }
            PathBuf::from(dir)
        }
        None => {
            std::env::current_dir().map_err(|_| "cannot determine current working directory")?
        }
    };
    let canonical = candidate
        .canonicalize()
        .map_err(|_| "project directory does not exist")?;
    if !canonical.is_dir() {
        return Err("project path is not a directory".into());
    }
    Ok(canonical)
}

fn resolve_claude_json_path() -> Result<(PathBuf, Option<PathBuf>)> {
    let home = std::env::var("HOME")
        .ok()
        .filter(|v| !v.trim().is_empty())
        .map(|v| -> Result<PathBuf> {
            if v.chars().any(char::is_control) {
                Err("invalid HOME".into())
            } else {
                Ok(PathBuf::from(v))
            }
        })
        .transpose()?;

    if let Ok(config_dir) = std::env::var("CLAUDE_CONFIG_DIR")
        && !config_dir.trim().is_empty()
    {
        if config_dir.chars().any(char::is_control) {
            return Err("invalid CLAUDE_CONFIG_DIR".into());
        }
        return Ok((PathBuf::from(config_dir).join(".claude.json"), home));
    }

    if let Some(ref home_dir) = home {
        return Ok((home_dir.join(".claude.json"), home));
    }

    Err("neither CLAUDE_CONFIG_DIR nor HOME is set".into())
}

fn read_json_object_if_exists(path: &Path) -> Result<Option<Map<String, Value>>> {
    let meta = match fs::symlink_metadata(path) {
        Ok(meta) => meta,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(_) => return Err(format!("cannot inspect {}", path.display()).into()),
    };
    if meta.file_type().is_symlink() {
        return Err(format!("refusing symlinked config file {}", path.display()).into());
    }
    if !meta.is_file() {
        return Err(format!("config path is not a regular file {}", path.display()).into());
    }
    if meta.len() > MAX_CONFIG_BYTES {
        return Err(format!("config file exceeds size limit {}", path.display()).into());
    }
    let raw = fs::read_to_string(path)
        .map_err(|_| format!("cannot read config file {}", path.display()))?;
    let parsed: Value = serde_json::from_str(&raw)
        .map_err(|_| format!("malformed JSON in config file {}", path.display()))?;
    let object = parsed
        .as_object()
        .ok_or_else(|| format!("expected JSON object in config file {}", path.display()))?;
    Ok(Some(object.clone()))
}

#[derive(Default)]
struct ProjectChoices {
    disabled_servers: BTreeSet<String>,
    enabled_mcpjson: BTreeSet<String>,
    disabled_mcpjson: BTreeSet<String>,
    enable_all_project_mcp: bool,
}

fn extend_string_set(
    target: &mut BTreeSet<String>,
    value: Option<&Value>,
    label: &str,
) -> Result<()> {
    let Some(value) = value else {
        return Ok(());
    };
    let arr = value
        .as_array()
        .ok_or_else(|| format!("expected array for {label}"))?;
    for item in arr {
        let name = item
            .as_str()
            .ok_or_else(|| format!("expected string entries in {label}"))?;
        target.insert(name.to_owned());
    }
    Ok(())
}

fn find_project_entry<'a>(
    claude_json: &'a Map<String, Value>,
    project_dir: &Path,
) -> Result<Option<&'a Map<String, Value>>> {
    let Some(projects_val) = claude_json.get("projects") else {
        return Ok(None);
    };
    let projects = projects_val
        .as_object()
        .ok_or("expected object for projects in .claude.json")?;

    let canonical_key = project_dir.to_string_lossy();
    if let Some(entry) = projects.get(canonical_key.as_ref()) {
        return entry
            .as_object()
            .map(Some)
            .ok_or_else(|| "expected object for project entry in .claude.json".into());
    }

    for (key, value) in projects {
        if let Ok(resolved) = Path::new(key).canonicalize()
            && resolved == project_dir
        {
            return value
                .as_object()
                .map(Some)
                .ok_or_else(|| "expected object for project entry in .claude.json".into());
        }
    }
    Ok(None)
}

fn load_project_choices(
    project_entry: Option<&Map<String, Value>>,
    project_dir: &Path,
) -> Result<ProjectChoices> {
    let mut choices = ProjectChoices::default();
    if let Some(entry) = project_entry {
        extend_string_set(
            &mut choices.disabled_servers,
            entry.get("disabledMcpServers"),
            "disabledMcpServers",
        )?;
        extend_string_set(
            &mut choices.enabled_mcpjson,
            entry.get("enabledMcpjsonServers"),
            "enabledMcpjsonServers",
        )?;
        extend_string_set(
            &mut choices.disabled_mcpjson,
            entry.get("disabledMcpjsonServers"),
            "disabledMcpjsonServers",
        )?;
        if let Some(flag) = entry.get("enableAllProjectMcpServers") {
            choices.enable_all_project_mcp |= flag
                .as_bool()
                .ok_or("expected boolean for enableAllProjectMcpServers")?;
        }
    }

    for settings_path in [
        project_dir.join(".claude").join("settings.json"),
        project_dir.join(".claude").join("settings.local.json"),
    ] {
        if let Some(settings) = read_json_object_if_exists(&settings_path)? {
            extend_string_set(
                &mut choices.enabled_mcpjson,
                settings.get("enabledMcpjsonServers"),
                "enabledMcpjsonServers",
            )?;
            extend_string_set(
                &mut choices.disabled_mcpjson,
                settings.get("disabledMcpjsonServers"),
                "disabledMcpjsonServers",
            )?;
            if let Some(flag) = settings.get("enableAllProjectMcpServers") {
                choices.enable_all_project_mcp |= flag
                    .as_bool()
                    .ok_or("expected boolean for enableAllProjectMcpServers")?;
            }
        }
    }

    Ok(choices)
}

fn lookup_server_in_map(
    root: &Map<String, Value>,
    name: &str,
    label: &str,
) -> Result<Option<Map<String, Value>>> {
    let Some(servers_val) = root.get("mcpServers") else {
        return Ok(None);
    };
    let servers = servers_val
        .as_object()
        .ok_or_else(|| format!("expected object for mcpServers in {label}"))?;
    let Some(entry) = servers.get(name) else {
        return Ok(None);
    };
    let obj = entry
        .as_object()
        .ok_or_else(|| format!("expected object for MCP server {name:?} in {label}"))?;
    Ok(Some(obj.clone()))
}

fn find_project_mcp_server(
    project_dir: &Path,
    home_dir: Option<&Path>,
    name: &str,
) -> Result<Option<(PathBuf, Map<String, Value>)>> {
    let canonical_home = home_dir.and_then(|h| h.canonicalize().ok());
    let stop_at_home = canonical_home
        .as_ref()
        .is_some_and(|h| project_dir.starts_with(h));

    let mut current = Some(project_dir);
    while let Some(dir) = current {
        let candidate = dir.join(".mcp.json");
        if let Some(doc) = read_json_object_if_exists(&candidate)?
            && let Some(server) = lookup_server_in_map(&doc, name, ".mcp.json")?
        {
            return Ok(Some((candidate, server)));
        }
        if stop_at_home && canonical_home.as_deref() == Some(dir) {
            break;
        }
        current = dir.parent();
    }
    Ok(None)
}

fn project_approval(name: &str, choices: &ProjectChoices) -> &'static str {
    if choices.disabled_mcpjson.contains(name) {
        "rejected"
    } else if choices.enabled_mcpjson.contains(name) || choices.enable_all_project_mcp {
        "approved"
    } else {
        "pending"
    }
}

fn handle(args: &[String]) -> Result<Output> {
    let parsed = parse_args(args)?;
    let project_dir = resolve_project_dir(parsed.project.as_deref())?;
    let (claude_json_path, home_dir) = resolve_claude_json_path()?;

    let claude_json = read_json_object_if_exists(&claude_json_path)?;
    let project_entry = match claude_json.as_ref() {
        Some(doc) => find_project_entry(doc, &project_dir)?,
        None => None,
    };
    let choices = load_project_choices(project_entry, &project_dir)?;

    let local_match = match project_entry {
        Some(entry) => lookup_server_in_map(entry, &parsed.name, "local config")?
            .map(|cfg| (Scope::Local, claude_json_path.clone(), cfg)),
        None => None,
    };
    let user_match = match claude_json.as_ref() {
        Some(doc) => lookup_server_in_map(doc, &parsed.name, "user config")?
            .map(|cfg| (Scope::User, claude_json_path.clone(), cfg)),
        None => None,
    };
    let project_match = if matches!(parsed.scope, None | Some(Scope::Project)) {
        find_project_mcp_server(&project_dir, home_dir.as_deref(), &parsed.name)?
            .map(|(path, cfg)| (Scope::Project, path, cfg))
    } else {
        None
    };

    let selected = match parsed.scope {
        Some(Scope::Local) => local_match,
        Some(Scope::Project) => project_match,
        Some(Scope::User) => user_match,
        None => {
            if let Some(found) = local_match {
                Some(found)
            } else if let Some(found) = project_match {
                let approval = project_approval(&parsed.name, &choices);
                if approval == "approved" || user_match.is_none() {
                    Some(found)
                } else {
                    user_match
                }
            } else {
                user_match
            }
        }
    };

    let Some((scope, source_path, raw_config)) = selected else {
        return Err(match parsed.scope {
            Some(scope) => format!(
                "MCP server {:?} not found in {} scope",
                parsed.name,
                scope.as_str()
            )
            .into(),
            None => format!(
                "MCP server {:?} not found in local, project, or user configuration",
                parsed.name
            )
            .into(),
        });
    };

    let approval = match scope {
        Scope::Project => project_approval(&parsed.name, &choices),
        Scope::Local | Scope::User => "not_applicable",
    };
    let enabled = !choices.disabled_servers.contains(&parsed.name) && approval != "rejected";

    let (transport, redacted_config, redacted_fields) = redact_server_config(&raw_config)?;

    Ok(Output::Json(json!({
        "name": parsed.name,
        "scope": scope.as_str(),
        "source_path": source_path.to_string_lossy(),
        "project": project_dir.to_string_lossy(),
        "transport": transport,
        "enabled": enabled,
        "approval": approval,
        "health_checked": false,
        "redacted": true,
        "redacted_fields": redacted_fields,
        "config": redacted_config,
    })))
}

fn sanitize_text(raw: &str) -> String {
    raw.chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .collect()
}

fn is_sensitive_key(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    const KEYWORDS: &[&str] = &[
        "secret", "token", "key", "pass", "pwd", "auth", "cred", "cookie", "session", "bearer",
        "header", "env", "dsn", "conn", "cert", "pem", "sig", "jwt", "oauth", "private",
    ];
    KEYWORDS.iter().any(|kw| lower.contains(kw))
}

fn looks_like_secret_value(value: &str) -> bool {
    let trimmed = value.trim();
    if trimmed.is_empty() {
        return false;
    }
    let lower = trimmed.to_ascii_lowercase();
    if lower.starts_with("bearer ")
        || lower.starts_with("basic ")
        || lower.starts_with("authorization:")
        || trimmed.contains("-----BEGIN ")
    {
        return true;
    }
    const PREFIXES: &[&str] = &[
        "sk-",
        "pk_",
        "rk_",
        "ghp_",
        "gho_",
        "ghu_",
        "ghs_",
        "ghr_",
        "github_pat_",
        "xoxb-",
        "xoxp-",
        "xoxa-",
        "xoxr-",
        "AKIA",
        "ASIA",
        "AIza",
        "glpat-",
        "npm_",
        "pypi-",
    ];
    if PREFIXES.iter().any(|p| trimmed.starts_with(p)) {
        return true;
    }
    // JWT shape: eyJ... . ... . ...
    if trimmed.starts_with("eyJ") && trimmed.matches('.').count() == 2 {
        return true;
    }
    false
}

fn redact_url(raw: &str) -> (String, bool) {
    let clean = sanitize_text(raw);
    let trimmed = clean.trim();
    let Some(scheme_end) = trimmed.find("://") else {
        return (REDACTED.to_owned(), true);
    };
    let scheme = &trimmed[..scheme_end];
    if scheme.is_empty()
        || !scheme
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'+' | b'-' | b'.'))
    {
        return (REDACTED.to_owned(), true);
    }

    let mut changed = false;
    let rest = &trimmed[scheme_end + 3..];

    let (without_frag, has_frag) = match rest.find('#') {
        Some(idx) => {
            changed = true;
            (&rest[..idx], true)
        }
        None => (rest, false),
    };

    let (before_query, query) = match without_frag.find('?') {
        Some(idx) => (&without_frag[..idx], Some(&without_frag[idx + 1..])),
        None => (without_frag, None),
    };

    let (authority, path) = match before_query.find('/') {
        Some(idx) => (&before_query[..idx], &before_query[idx..]),
        None => (before_query, ""),
    };

    if authority.is_empty() {
        return (REDACTED.to_owned(), true);
    }

    let redacted_authority = match authority.rfind('@') {
        Some(at_idx) => {
            changed = true;
            format!("{REDACTED}@{}", &authority[at_idx + 1..])
        }
        None => authority.to_owned(),
    };

    let redacted_path = if path.is_empty() {
        String::new()
    } else {
        let mut out = String::new();
        for (idx, seg) in path.split('/').enumerate() {
            if idx > 0 {
                out.push('/');
            }
            if looks_like_secret_value(seg) {
                changed = true;
                out.push_str(REDACTED);
            } else {
                out.push_str(seg);
            }
        }
        out
    };

    let mut result = format!("{scheme}://{redacted_authority}{redacted_path}");
    if let Some(q) = query {
        changed = true;
        result.push('?');
        let mut first = true;
        for pair in q.split('&') {
            if !first {
                result.push('&');
            }
            first = false;
            if pair.is_empty() {
                continue;
            }
            match pair.split_once('=') {
                Some((k, _)) if !k.is_empty() => {
                    result.push_str(k);
                    result.push('=');
                    result.push_str(REDACTED);
                }
                _ => result.push_str(REDACTED),
            }
        }
    }
    if has_frag {
        result.push('#');
        result.push_str(REDACTED);
    }
    (result, changed)
}

#[derive(Clone, Copy)]
enum PendingArgRedaction {
    None,
    WholeValue,
    KeyValue,
    HeaderValue,
}

fn flag_redaction_mode(flag: &str) -> PendingArgRedaction {
    match flag {
        "-H" | "--header" => PendingArgRedaction::HeaderValue,
        "-e" | "--env" => PendingArgRedaction::KeyValue,
        "-p" | "-k" | "-t" => PendingArgRedaction::WholeValue,
        _ if flag.starts_with("--") && is_sensitive_key(&flag[2..]) => {
            PendingArgRedaction::WholeValue
        }
        _ => PendingArgRedaction::None,
    }
}

fn redact_header_inline(raw: &str) -> String {
    match raw.split_once(':') {
        Some((name, _)) if !name.trim().is_empty() => format!("{}: {REDACTED}", name.trim()),
        _ => REDACTED.to_owned(),
    }
}

fn redact_kv_inline(raw: &str) -> String {
    match raw.split_once('=') {
        Some((key, _)) if !key.trim().is_empty() => format!("{}={REDACTED}", key.trim()),
        _ => REDACTED.to_owned(),
    }
}

fn is_env_assignment_key(key: &str) -> bool {
    !key.is_empty()
        && key
            .bytes()
            .all(|b| b.is_ascii_uppercase() || b.is_ascii_digit() || b == b'_')
        && key.bytes().next().is_some_and(|b| b.is_ascii_uppercase())
}

fn redact_args(items: &[Value]) -> Result<(Vec<Value>, bool)> {
    let mut out = Vec::with_capacity(items.len());
    let mut redacted_any = false;
    let mut pending = PendingArgRedaction::None;

    for item in items {
        let raw = item
            .as_str()
            .ok_or("expected string entries in MCP server args")?;
        let clean = sanitize_text(raw);

        match pending {
            PendingArgRedaction::WholeValue => {
                redacted_any = true;
                out.push(Value::String(REDACTED.to_owned()));
                pending = PendingArgRedaction::None;
                continue;
            }
            PendingArgRedaction::KeyValue => {
                redacted_any = true;
                out.push(Value::String(redact_kv_inline(&clean)));
                pending = PendingArgRedaction::None;
                continue;
            }
            PendingArgRedaction::HeaderValue => {
                redacted_any = true;
                out.push(Value::String(redact_header_inline(&clean)));
                pending = PendingArgRedaction::None;
                continue;
            }
            PendingArgRedaction::None => {}
        }

        if let Some((flag, value)) = clean.split_once('=')
            && flag.starts_with('-')
        {
            match flag_redaction_mode(flag) {
                PendingArgRedaction::WholeValue => {
                    redacted_any = true;
                    out.push(Value::String(format!("{flag}={REDACTED}")));
                    continue;
                }
                PendingArgRedaction::KeyValue => {
                    redacted_any = true;
                    out.push(Value::String(format!("{flag}={}", redact_kv_inline(value))));
                    continue;
                }
                PendingArgRedaction::HeaderValue => {
                    redacted_any = true;
                    out.push(Value::String(format!(
                        "{flag}={}",
                        redact_header_inline(value)
                    )));
                    continue;
                }
                PendingArgRedaction::None => {
                    if value.contains("://") {
                        let (url_out, changed) = redact_url(value);
                        redacted_any |= changed;
                        out.push(Value::String(format!("{flag}={url_out}")));
                        continue;
                    }
                    if looks_like_secret_value(value) {
                        redacted_any = true;
                        out.push(Value::String(format!("{flag}={REDACTED}")));
                        continue;
                    }
                }
            }
        }

        if clean.starts_with('-') {
            pending = flag_redaction_mode(&clean);
            out.push(Value::String(clean));
            continue;
        }

        if clean.contains("://") {
            let (url_out, changed) = redact_url(&clean);
            redacted_any |= changed;
            out.push(Value::String(url_out));
            continue;
        }

        if let Some((key, _)) = clean.split_once('=')
            && (is_env_assignment_key(key) || is_sensitive_key(key))
        {
            redacted_any = true;
            out.push(Value::String(format!("{key}={REDACTED}")));
            continue;
        }

        if looks_like_secret_value(&clean) {
            redacted_any = true;
            out.push(Value::String(REDACTED.to_owned()));
            continue;
        }

        out.push(Value::String(clean));
    }

    Ok((out, redacted_any))
}

fn redact_string_map(value: &Value, field: &str) -> Result<(Value, bool)> {
    let obj = value
        .as_object()
        .ok_or_else(|| format!("expected object for MCP server {field}"))?;
    let mut sorted = BTreeMap::new();
    for key in obj.keys() {
        sorted.insert(sanitize_text(key), Value::String(REDACTED.to_owned()));
    }
    let redacted_any = !sorted.is_empty();
    let map: Map<String, Value> = sorted.into_iter().collect();
    Ok((Value::Object(map), redacted_any))
}

fn redact_oauth(value: &Value) -> Result<(Value, bool)> {
    let obj = value
        .as_object()
        .ok_or("expected object for MCP server oauth")?;
    let mut sorted = BTreeMap::new();
    let mut redacted_any = false;
    for (key, val) in obj {
        let clean_key = sanitize_text(key);
        if clean_key == "callbackPort"
            && let Some(port) = val.as_u64()
        {
            sorted.insert(clean_key, json!(port));
        } else {
            redacted_any = true;
            sorted.insert(clean_key, Value::String(REDACTED.to_owned()));
        }
    }
    let map: Map<String, Value> = sorted.into_iter().collect();
    Ok((Value::Object(map), redacted_any))
}

fn infer_transport(raw: &Map<String, Value>) -> Result<String> {
    if let Some(t) = raw.get("type") {
        let s = t
            .as_str()
            .ok_or("expected string for MCP server type")?
            .trim();
        if s.is_empty() || s.len() > 64 || s.chars().any(char::is_control) {
            return Err("invalid MCP server transport type".into());
        }
        return Ok(s.to_owned());
    }
    if raw.contains_key("command") {
        return Ok("stdio".to_owned());
    }
    if raw.contains_key("url") {
        return Ok("http".to_owned());
    }
    Err("MCP server configuration has neither type, command, nor url".into())
}

fn redact_server_config(raw: &Map<String, Value>) -> Result<(String, Value, Vec<String>)> {
    let transport = infer_transport(raw)?;
    let mut out = BTreeMap::new();
    let mut redacted_fields = BTreeSet::new();

    out.insert("type".to_owned(), Value::String(transport.clone()));

    for (key, value) in raw {
        match key.as_str() {
            "type" => {}
            "command" => {
                let cmd = value
                    .as_str()
                    .ok_or("expected string for MCP server command")?;
                let clean = sanitize_text(cmd);
                if clean.contains("://") {
                    let (redacted_cmd, changed) = redact_url(&clean);
                    if changed {
                        redacted_fields.insert("command".to_owned());
                    }
                    out.insert("command".to_owned(), Value::String(redacted_cmd));
                } else if looks_like_secret_value(&clean) {
                    redacted_fields.insert("command".to_owned());
                    out.insert("command".to_owned(), Value::String(REDACTED.to_owned()));
                } else {
                    out.insert("command".to_owned(), Value::String(clean));
                }
            }
            "args" => {
                let arr = value
                    .as_array()
                    .ok_or("expected array for MCP server args")?;
                let (redacted_arr, changed) = redact_args(arr)?;
                if changed {
                    redacted_fields.insert("args".to_owned());
                }
                out.insert("args".to_owned(), Value::Array(redacted_arr));
            }
            "env" => {
                let (redacted_env, changed) = redact_string_map(value, "env")?;
                if changed {
                    redacted_fields.insert("env".to_owned());
                }
                out.insert("env".to_owned(), redacted_env);
            }
            "cwd" => {
                let cwd = value.as_str().ok_or("expected string for MCP server cwd")?;
                out.insert("cwd".to_owned(), Value::String(sanitize_text(cwd)));
            }
            "url" => {
                let url = value.as_str().ok_or("expected string for MCP server url")?;
                let (redacted_url, changed) = redact_url(url);
                if changed {
                    redacted_fields.insert("url".to_owned());
                }
                out.insert("url".to_owned(), Value::String(redacted_url));
            }
            "headers" => {
                let (redacted_headers, changed) = redact_string_map(value, "headers")?;
                if changed {
                    redacted_fields.insert("headers".to_owned());
                }
                out.insert("headers".to_owned(), redacted_headers);
            }
            "oauth" => {
                let (redacted_oauth, changed) = redact_oauth(value)?;
                if changed {
                    redacted_fields.insert("oauth".to_owned());
                }
                out.insert("oauth".to_owned(), redacted_oauth);
            }
            other => {
                let clean_key = sanitize_text(other);
                redacted_fields.insert(clean_key.clone());
                out.insert(clean_key, Value::String(REDACTED.to_owned()));
            }
        }
    }

    let map: Map<String, Value> = out.into_iter().collect();
    Ok((
        transport,
        Value::Object(map),
        redacted_fields.into_iter().collect(),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn vec_args(items: &[&str]) -> Vec<String> {
        items.iter().map(|s| (*s).to_owned()).collect()
    }

    #[test]
    fn parses_valid_arguments() {
        let parsed = parse_args(&vec_args(&["my-server"])).unwrap();
        assert_eq!(
            parsed,
            ParsedArgs {
                name: "my-server".into(),
                project: None,
                scope: None,
            }
        );

        let parsed = parse_args(&vec_args(&[
            "--scope",
            "local",
            "--project=/tmp/proj",
            "srv",
        ]))
        .unwrap();
        assert_eq!(
            parsed,
            ParsedArgs {
                name: "srv".into(),
                project: Some("/tmp/proj".into()),
                scope: Some(Scope::Local),
            }
        );
    }

    #[test]
    fn rejects_invalid_arguments() {
        for raw in [
            &[][..],
            &[""],
            &["   "],
            &["-h"],
            &["--help"],
            &["--unknown"],
            &["srv", "extra"],
            &["srv", "--scope"],
            &["srv", "--scope", "global"],
            &["srv", "--scope", "local", "--scope=user"],
            &["srv", "--project"],
            &["srv", "--project", "/a", "--project=/b"],
            &["bad\nname"],
        ] {
            assert!(
                parse_args(&vec_args(raw)).is_err(),
                "expected error for {raw:?}"
            );
        }
    }

    #[test]
    fn redacts_url_credentials_query_and_fragment() {
        let (out, changed) =
            redact_url("https://alice:s3cr3t@example.com:8443/mcp/v1?api_key=abc&mode=fast#frag");
        assert!(changed);
        assert_eq!(
            out,
            "https://[REDACTED]@example.com:8443/mcp/v1?api_key=[REDACTED]&mode=[REDACTED]#[REDACTED]"
        );

        let (plain, plain_changed) = redact_url("http://127.0.0.1:8080/mcp");
        assert!(!plain_changed);
        assert_eq!(plain, "http://127.0.0.1:8080/mcp");

        let (bad, bad_changed) = redact_url("not-a-url-secret");
        assert!(bad_changed);
        assert_eq!(bad, REDACTED);
    }

    #[test]
    fn redacts_sensitive_args_env_headers_and_unknown_fields() {
        let raw = json!({
            "type": "stdio",
            "command": "/usr/bin/env",
            "args": [
                "--port",
                "8080",
                "--api-key",
                "TOP_SECRET_1",
                "--token=TOP_SECRET_2",
                "-H",
                "Authorization: Bearer TOP_SECRET_3",
                "-e",
                "DB_PASS=TOP_SECRET_4",
                "CUSTOM_ENV=TOP_SECRET_5",
                "https://u:p@host.local/sse?k=TOP_SECRET_6",
                "sk-live-TOP_SECRET_7",
                "eyJhbGciOiJIUzI1NiJ9.eyJzdWIiOiIxMjMifQ.SIG_SECRET_8"
            ],
            "env": {
                "API_TOKEN": "ENV_SECRET_1",
                "SAFE_LOOKING": "ENV_SECRET_2"
            },
            "headers": {
                "Authorization": "Bearer HDR_SECRET_1"
            },
            "oauth": {
                "clientId": "cid-123",
                "clientSecret": "OAUTH_SECRET_1",
                "callbackPort": 4567
            },
            "headersHelper": "/bin/secret-helper"
        });
        let (transport, cfg, fields) = redact_server_config(raw.as_object().unwrap()).unwrap();
        assert_eq!(transport, "stdio");
        let serialized = serde_json::to_string(&cfg).unwrap();
        for secret in [
            "TOP_SECRET_1",
            "TOP_SECRET_2",
            "TOP_SECRET_3",
            "TOP_SECRET_4",
            "TOP_SECRET_5",
            "TOP_SECRET_6",
            "TOP_SECRET_7",
            "SIG_SECRET_8",
            "ENV_SECRET_1",
            "ENV_SECRET_2",
            "HDR_SECRET_1",
            "OAUTH_SECRET_1",
            "/bin/secret-helper",
            "u:p@",
        ] {
            assert!(
                !serialized.contains(secret),
                "leaked secret {secret} in {serialized}"
            );
        }
        assert_eq!(cfg["args"][0], "--port");
        assert_eq!(cfg["args"][1], "8080");
        assert_eq!(cfg["args"][2], "--api-key");
        assert_eq!(cfg["args"][3], REDACTED);
        assert_eq!(cfg["args"][4], "--token=[REDACTED]");
        assert_eq!(cfg["args"][6], "Authorization: [REDACTED]");
        assert_eq!(cfg["args"][8], "DB_PASS=[REDACTED]");
        assert_eq!(cfg["args"][9], "CUSTOM_ENV=[REDACTED]");
        assert_eq!(cfg["env"]["API_TOKEN"], REDACTED);
        assert_eq!(cfg["env"]["SAFE_LOOKING"], REDACTED);
        assert_eq!(cfg["headers"]["Authorization"], REDACTED);
        assert_eq!(cfg["oauth"]["callbackPort"], 4567);
        assert_eq!(cfg["oauth"]["clientSecret"], REDACTED);
        assert_eq!(cfg["headersHelper"], REDACTED);
        assert!(fields.contains(&"args".to_owned()));
        assert!(fields.contains(&"env".to_owned()));
        assert!(fields.contains(&"headers".to_owned()));
        assert!(fields.contains(&"oauth".to_owned()));
        assert!(fields.contains(&"headersHelper".to_owned()));
    }
}
