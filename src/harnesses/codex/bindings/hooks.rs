#[path = "hook_agents.rs"]
mod hook_agents;
#[path = "hook_compact.rs"]
pub mod hook_compact;
#[path = "hook_control.rs"]
mod hook_control;

use crate::core::contract::*;
use crate::core::{Binding, Implementation, Output, Result, Target};
use crate::harnesses::codex::interfaces::app_server::{
    AppServerClient, Config, codex_stdio_command,
};
use clap::{Arg, ArgMatches};
use serde_json::{Map, Value, json};
use std::path::{Path, PathBuf};
use std::process::Command;

pub(super) const DEFAULT_TIMEOUT_SEC: u64 = 10;
const MAX_TIMEOUT_SEC: u64 = 3600;

pub(super) const HOOK_REGISTRATION_RESPONSE: Shape = Shape::Object(&[
    ("event", Shape::String),
    ("key", Shape::String),
    ("command", Shape::String),
    ("matcher", Shape::Nullable(&Shape::String)),
    ("timeoutSec", Shape::Integer),
    ("sourcePath", Shape::String),
    ("configVersion", Shape::String),
    ("currentHash", Shape::String),
    ("enabled", Shape::Boolean),
    ("trustStatus", Shape::String),
]);

const APP_SERVER_SESSION_START: &Implementation = &Implementation {
    id: "app-server",
    mechanism: crate::core::Mechanism::Stdio,
    custom: false,
    target: Target::Library(register_session_start),
};

const APP_SERVER_USER_PROMPT_SUBMIT: &Implementation = &Implementation {
    id: "app-server",
    mechanism: crate::core::Mechanism::Stdio,
    custom: false,
    target: Target::Library(register_user_prompt_submit),
};

pub(super) fn hook_registration_args(supports_matcher: bool) -> Vec<Arg> {
    let mut args = vec![
        option("codex-home", "DIR")
            .required(true)
            .help("Target CODEX_HOME directory; writes user-wide [hooks] entry to <CODEX_HOME>/config.toml (applies to all projects sharing this CODEX_HOME)"),
        option("command", "CMD")
            .required(true)
            .help("Command handler string executed when this hook event fires"),
    ];
    if supports_matcher {
        args.push(option("matcher", "REGEX").help("Optional regex matcher for event filtering"));
    }
    args.extend([
        option("timeout", "SECONDS").help("Optional hook timeout in seconds"),
        option("project", "DIR")
            .help("Working directory for disposable App Server cwd and config/read + hooks/list verification only (does NOT scope the hook to this project; default: current directory)"),
        option("expected-version", "VERSION")
            .help("Optional optimistic-concurrency version token from config/read for <CODEX_HOME>/config.toml"),
        flag("trust")
            .help("Optional: approve hooks.state.<key>.trusted_hash in <CODEX_HOME>/config.toml (without --trust, hook is registered untrusted)"),
    ]);
    args
}

pub(super) fn matcher_hook_args() -> Vec<Arg> {
    hook_registration_args(true)
}

pub(super) fn session_start_args() -> Vec<Arg> {
    hook_registration_args(true)
}

fn user_prompt_submit_args() -> Vec<Arg> {
    hook_registration_args(false)
}

pub const BINDINGS: &[Binding] = &[
    Binding::new(
        "hooks.session_start.inject_context",
        "Register and confirm a user-wide SessionStart command hook in <CODEX_HOME>/config.toml (applies across all projects sharing CODEX_HOME; --project sets App Server cwd/verification only; optional --trust approves hooks.state.<key>.trusted_hash) via disposable stdio App Server.",
        "hooks/src/events/session_start.rs#run; hooks/src/engine/mcp_runner.rs#run_mcp_tool",
        APP_SERVER_SESSION_START,
    )
    .derived()
    .bind(Contract {
        path: "app-server hooks session-start",
        args: matcher_hook_args,
        effect: Effect::Edit,
        response: Response::Json(HOOK_REGISTRATION_RESPONSE),
    }),
    hook_control::SESSION_END_OBSERVE,
    Binding::new(
        "hooks.user_prompt_submit.inject_context",
        "Register and confirm a user-wide UserPromptSubmit command hook in <CODEX_HOME>/config.toml (applies across all projects sharing CODEX_HOME; --project sets App Server cwd/verification only; optional --trust approves hooks.state.<key>.trusted_hash) via disposable stdio App Server.",
        "hooks/src/events/user_prompt_submit.rs#parse_completed; core/src/hook_runtime.rs#inspect_pending_input",
        APP_SERVER_USER_PROMPT_SUBMIT,
    )
    .derived()
    .bind(Contract {
        path: "app-server hooks user-prompt-submit",
        args: user_prompt_submit_args,
        effect: Effect::Edit,
        response: Response::Json(HOOK_REGISTRATION_RESPONSE),
    }),
    hook_control::PRE_TOOL_USE_VETO,
    hook_compact::PRE_COMPACT_VETO,
    hook_agents::SUBAGENT_START_OBSERVE,
    hook_agents::SUBAGENT_STOP_OBSERVE,
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum HookEvent {
    SessionStart,
    UserPromptSubmit,
    PreToolUse,
    SessionEnd,
    PreCompact,
    SubagentStart,
    SubagentStop,
}

impl HookEvent {
    const fn toml_name(self) -> &'static str {
        match self {
            Self::SessionStart => "SessionStart",
            Self::UserPromptSubmit => "UserPromptSubmit",
            Self::PreToolUse => "PreToolUse",
            Self::SessionEnd => "SessionEnd",
            Self::PreCompact => "PreCompact",
            Self::SubagentStart => "SubagentStart",
            Self::SubagentStop => "SubagentStop",
        }
    }

    const fn protocol_name(self) -> &'static str {
        match self {
            Self::SessionStart => "sessionStart",
            Self::UserPromptSubmit => "userPromptSubmit",
            Self::PreToolUse => "preToolUse",
            Self::SessionEnd => "sessionEnd",
            Self::PreCompact => "preCompact",
            Self::SubagentStart => "subagentStart",
            Self::SubagentStop => "subagentStop",
        }
    }

    const fn config_key_path(self) -> &'static str {
        match self {
            Self::SessionStart => "hooks.SessionStart",
            Self::UserPromptSubmit => "hooks.UserPromptSubmit",
            Self::PreToolUse => "hooks.PreToolUse",
            Self::SessionEnd => "hooks.SessionEnd",
            Self::PreCompact => "hooks.PreCompact",
            Self::SubagentStart => "hooks.SubagentStart",
            Self::SubagentStop => "hooks.SubagentStop",
        }
    }

    const fn supports_matcher(self) -> bool {
        !matches!(self, Self::UserPromptSubmit)
    }

    const fn default_timeout_sec(self) -> u64 {
        match self {
            Self::SessionEnd => 1,
            _ => DEFAULT_TIMEOUT_SEC,
        }
    }

    const fn max_timeout_sec(self) -> u64 {
        match self {
            Self::SessionEnd => 3,
            _ => MAX_TIMEOUT_SEC,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct RegistrationSpec {
    pub(super) event: HookEvent,
    pub(super) codex_home: PathBuf,
    pub(super) command: String,
    pub(super) matcher: Option<String>,
    pub(super) timeout_sec: u64,
    pub(super) project: PathBuf,
    pub(super) expected_version: Option<String>,
    pub(super) trust: bool,
}

impl RegistrationSpec {
    pub(super) fn from_matches(event: HookEvent, args: &ArgMatches) -> Result<Self> {
        let codex_home = parse_required_dir(args, "codex-home")?;
        let command = parse_command(args)?;
        let matcher = if event.supports_matcher() {
            parse_optional_matcher(args)?
        } else {
            None
        };
        let timeout_sec =
            parse_timeout(args, event.default_timeout_sec(), event.max_timeout_sec())?;
        let project = parse_project(args)?;
        let expected_version = parse_optional_expected_version(args)?;
        let trust = args.get_flag("trust");
        Ok(Self {
            event,
            codex_home,
            command,
            matcher,
            timeout_sec,
            project,
            expected_version,
            trust,
        })
    }
}

fn parse_required_dir(args: &ArgMatches, name: &str) -> Result<PathBuf> {
    let raw = args
        .get_one::<String>(name)
        .ok_or_else(|| format!("missing --{name}"))?;
    if raw.trim().is_empty() || raw.chars().any(char::is_control) {
        return Err(format!("expected valid --{name} directory").into());
    }
    let canonical = Path::new(raw)
        .canonicalize()
        .map_err(|_| format!("--{name} directory does not exist or cannot be resolved"))?;
    if !canonical.is_dir() {
        return Err(format!("expected --{name} to be a directory").into());
    }
    if canonical.to_str().is_none() {
        return Err(format!("expected UTF-8 --{name} path").into());
    }
    Ok(canonical)
}

fn parse_optional_expected_version(args: &ArgMatches) -> Result<Option<String>> {
    match args.get_one::<String>("expected-version") {
        Some(raw) => {
            if raw.trim().is_empty() || raw.chars().any(char::is_control) {
                return Err(
                    "expected non-empty --expected-version without control characters".into(),
                );
            }
            Ok(Some(raw.clone()))
        }
        None => Ok(None),
    }
}

fn parse_command(args: &ArgMatches) -> Result<String> {
    let raw = args
        .get_one::<String>("command")
        .ok_or("missing --command")?;
    if raw.trim().is_empty() {
        return Err("expected non-empty --command".into());
    }
    if raw.chars().any(char::is_control) {
        return Err("expected --command without control characters".into());
    }
    Ok(raw.clone())
}

fn parse_optional_matcher(args: &ArgMatches) -> Result<Option<String>> {
    match args.get_one::<String>("matcher") {
        Some(raw) => {
            if raw.trim().is_empty() {
                return Err("expected non-empty --matcher".into());
            }
            if raw.chars().any(char::is_control) {
                return Err("expected --matcher without control characters".into());
            }
            Ok(Some(raw.clone()))
        }
        None => Ok(None),
    }
}

fn parse_timeout(args: &ArgMatches, default_sec: u64, max_sec: u64) -> Result<u64> {
    match args.get_one::<String>("timeout") {
        Some(raw) => {
            let parsed: u64 = raw
                .parse()
                .map_err(|_| "expected positive integer for --timeout")?;
            if parsed == 0 || parsed > max_sec {
                return Err(format!("expected --timeout between 1 and {max_sec} seconds").into());
            }
            Ok(parsed)
        }
        None => Ok(default_sec),
    }
}

fn parse_project(args: &ArgMatches) -> Result<PathBuf> {
    let path = match args.get_one::<String>("project") {
        Some(raw) => {
            if raw.trim().is_empty() || raw.chars().any(char::is_control) {
                return Err("expected valid --project directory".into());
            }
            PathBuf::from(raw)
        }
        None => std::env::current_dir()?,
    };
    let canonical = path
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

pub(super) fn register_event(event: HookEvent, args: &ArgMatches) -> Result<Output> {
    let spec = RegistrationSpec::from_matches(event, args)?;
    run_registration(&spec)
}

pub(super) fn register_hook_event(event: HookEvent, args: &ArgMatches) -> Result<Output> {
    register_event(event, args)
}

pub fn register_session_start(args: &ArgMatches) -> Result<Output> {
    register_event(HookEvent::SessionStart, args)
}

pub fn register_user_prompt_submit(args: &ArgMatches) -> Result<Output> {
    register_event(HookEvent::UserPromptSubmit, args)
}

pub(super) fn run_registration(spec: &RegistrationSpec) -> Result<Output> {
    let mut cmd = codex_stdio_command(super::super::NAME);
    cmd.current_dir(&spec.project);
    cmd.env("CODEX_HOME", &spec.codex_home);
    let result = register_with_command(cmd, Config::default(), spec)?;
    Ok(Output::Json(result))
}

fn register_with_command(
    command: Command,
    config: Config,
    spec: &RegistrationSpec,
) -> Result<Value> {
    let mut client = AppServerClient::connect(command, config)?;
    let outcome = register_with_client(&mut client, spec);
    let shutdown = client.shutdown();
    let value = outcome?;
    shutdown?;
    Ok(value)
}

pub(super) struct UserConfigSnapshot {
    pub(super) file_path: Option<String>,
    pub(super) version: Option<String>,
    pub(super) existing_groups: Vec<Value>,
    pub(super) hooks_explicitly_disabled: bool,
}

pub(super) fn extract_user_config_snapshot(
    raw: &Value,
    event: HookEvent,
) -> Result<UserConfigSnapshot> {
    let obj = raw
        .as_object()
        .ok_or("config/read response must be a JSON object")?;
    let hooks_explicitly_disabled = obj
        .get("config")
        .and_then(|c| c.get("features"))
        .and_then(|f| f.get("hooks"))
        .and_then(Value::as_bool)
        == Some(false);
    let layers = obj
        .get("layers")
        .and_then(Value::as_array)
        .ok_or("config/read response missing layers array")?;

    let user_layer = layers.iter().find(|layer| {
        let Some(name) = layer.get("name").and_then(Value::as_object) else {
            return false;
        };
        name.get("type").and_then(Value::as_str) == Some("user")
            && name.get("profile").is_none_or(Value::is_null)
    });

    let Some(layer) = user_layer else {
        return Ok(UserConfigSnapshot {
            file_path: None,
            version: None,
            existing_groups: Vec::new(),
            hooks_explicitly_disabled,
        });
    };

    let file_path = layer
        .get("name")
        .and_then(|n| n.get("file"))
        .and_then(Value::as_str)
        .map(ToOwned::to_owned);
    let version = layer
        .get("version")
        .and_then(Value::as_str)
        .filter(|v| !v.is_empty())
        .map(ToOwned::to_owned);

    let existing_groups = match layer
        .get("config")
        .and_then(|c| c.get("hooks"))
        .and_then(|h| h.get(event.toml_name()))
    {
        None | Some(Value::Null) => Vec::new(),
        Some(Value::Array(groups)) => groups.clone(),
        Some(_) => {
            return Err(format!(
                "existing user config hooks.{} is not an array",
                event.toml_name()
            )
            .into());
        }
    };

    Ok(UserConfigSnapshot {
        file_path,
        version,
        existing_groups,
        hooks_explicitly_disabled,
    })
}

fn build_matcher_group(spec: &RegistrationSpec) -> Value {
    let mut handler = Map::new();
    handler.insert("type".into(), Value::String("command".into()));
    handler.insert("command".into(), Value::String(spec.command.clone()));
    handler.insert("timeout".into(), Value::from(spec.timeout_sec));

    let mut group = Map::new();
    if let Some(matcher) = &spec.matcher {
        group.insert("matcher".into(), Value::String(matcher.clone()));
    }
    group.insert("hooks".into(), Value::Array(vec![Value::Object(handler)]));
    Value::Object(group)
}

pub(super) fn hook_state_key_path(hook_key: &str, field: &str) -> String {
    let escaped = hook_key.replace('\\', "\\\\").replace('"', "\\\"");
    format!(r#"hooks.state."{escaped}".{field}"#)
}

struct WriteReceipt {
    file_path: String,
    version: String,
}

fn parse_write_receipt(raw: &Value) -> Result<WriteReceipt> {
    let obj = raw
        .as_object()
        .ok_or("config/batchWrite response must be a JSON object")?;
    let file_path = obj
        .get("filePath")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .ok_or("config/batchWrite response missing filePath")?
        .to_owned();
    let version = obj
        .get("version")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .ok_or("config/batchWrite response missing version")?
        .to_owned();
    Ok(WriteReceipt { file_path, version })
}

#[derive(Debug, Clone)]
pub(super) struct ListedHook {
    pub(super) key: String,
    pub(super) event_name: String,
    pub(super) command: String,
    pub(super) matcher: Option<String>,
    pub(super) timeout_sec: i64,
    pub(super) source_path: String,
    pub(super) display_order: i64,
    pub(super) enabled: bool,
    pub(super) current_hash: String,
    pub(super) trust_status: String,
}

pub(super) fn parse_listed_hook(value: &Value) -> Option<ListedHook> {
    let obj = value.as_object()?;
    if obj.get("handlerType").and_then(Value::as_str) != Some("command") {
        return None;
    }
    let key = obj.get("key")?.as_str()?.to_owned();
    let event_name = obj.get("eventName")?.as_str()?.to_owned();
    let command = obj.get("command")?.as_str()?.to_owned();
    let matcher = match obj.get("matcher") {
        None | Some(Value::Null) => None,
        Some(Value::String(s)) => Some(s.clone()),
        Some(_) => return None,
    };
    let timeout_sec = obj.get("timeoutSec")?.as_i64()?;
    let source_path = obj.get("sourcePath")?.as_str()?.to_owned();
    let display_order = obj.get("displayOrder")?.as_i64()?;
    let enabled = obj.get("enabled")?.as_bool()?;
    let current_hash = obj.get("currentHash")?.as_str()?.to_owned();
    let trust_status = obj.get("trustStatus")?.as_str()?.to_owned();
    Some(ListedHook {
        key,
        event_name,
        command,
        matcher,
        timeout_sec,
        source_path,
        display_order,
        enabled,
        current_hash,
        trust_status,
    })
}

fn paths_match(a: &str, b: &str) -> bool {
    if a == b {
        return true;
    }
    match (Path::new(a).canonicalize(), Path::new(b).canonicalize()) {
        (Ok(ca), Ok(cb)) => ca == cb,
        _ => false,
    }
}

fn extract_hooks_for_project(
    raw: &Value,
    project: &Path,
) -> Result<(Vec<ListedHook>, Vec<String>)> {
    let obj = raw
        .as_object()
        .ok_or("hooks/list response must be a JSON object")?;
    let data = obj
        .get("data")
        .and_then(Value::as_array)
        .ok_or("hooks/list response missing data array")?;
    let project_str = project.to_str().ok_or("expected UTF-8 --project path")?;

    let entry = data
        .iter()
        .find(|item| {
            item.get("cwd")
                .and_then(Value::as_str)
                .is_some_and(|cwd| paths_match(cwd, project_str))
        })
        .ok_or("hooks/list response did not include the requested project directory")?;

    let mut diagnostics = Vec::new();
    if let Some(warnings) = entry.get("warnings").and_then(Value::as_array) {
        for warning in warnings {
            if let Some(text) = warning.as_str() {
                diagnostics.push(text.to_owned());
            }
        }
    }
    if let Some(errors) = entry.get("errors").and_then(Value::as_array) {
        for err in errors {
            if let Some(msg) = err.get("message").and_then(Value::as_str) {
                diagnostics.push(msg.to_owned());
            }
        }
    }

    let hooks = entry
        .get("hooks")
        .and_then(Value::as_array)
        .ok_or("hooks/list entry missing hooks array")?
        .iter()
        .filter_map(parse_listed_hook)
        .collect();

    Ok((hooks, diagnostics))
}

pub(super) fn find_registered_hook(
    hooks: &[ListedHook],
    spec: &RegistrationSpec,
    written_file: &str,
) -> Option<ListedHook> {
    hooks
        .iter()
        .filter(|h| {
            h.event_name == spec.event.protocol_name()
                && h.command == spec.command
                && h.matcher == spec.matcher
                && paths_match(&h.source_path, written_file)
        })
        .max_by_key(|h| h.display_order)
        .cloned()
}

fn register_with_client(client: &mut AppServerClient, spec: &RegistrationSpec) -> Result<Value> {
    let project_str = spec
        .project
        .to_str()
        .ok_or("expected UTF-8 --project path")?;
    let initialized_home = Path::new(&client.initialize_response().codex_home)
        .canonicalize()
        .map_err(|_| "App Server reported an unresolvable codexHome")?;
    if initialized_home != spec.codex_home {
        return Err("App Server codexHome does not match explicit --codex-home target".into());
    }
    let target_config = spec.codex_home.join("config.toml");
    let target_config_str = target_config
        .to_str()
        .ok_or("expected UTF-8 target config.toml path")?
        .to_owned();

    // 1. Read current user config layer to preserve existing hooks and lock expectedVersion.
    let read_raw = client.request_raw(
        "config/read",
        Some(json!({
            "includeLayers": true,
            "cwd": project_str,
        })),
    )?;
    let snapshot = extract_user_config_snapshot(&read_raw, spec.event)?;
    if snapshot.hooks_explicitly_disabled {
        return Err(
            "hooks feature is explicitly disabled in target config; refusing to overwrite [features].hooks"
                .into(),
        );
    }
    if let Some(layer_file) = &snapshot.file_path
        && !paths_match(layer_file, &target_config_str)
    {
        return Err(
            "App Server user config layer path does not match explicit --codex-home/config.toml"
                .into(),
        );
    }
    if let Some(expected) = &spec.expected_version
        && snapshot.version.as_deref() != Some(expected.as_str())
    {
        return Err(format!(
            "stale config version: expected {expected}, found {}",
            snapshot.version.as_deref().unwrap_or("<none>")
        )
        .into());
    }

    // 2. Append the new matcher group only (avoiding broad config replacement).
    let mut updated_groups = snapshot.existing_groups;
    updated_groups.push(build_matcher_group(spec));

    let mut write_params = Map::new();
    write_params.insert(
        "edits".into(),
        json!([
            {
                "keyPath": spec.event.config_key_path(),
                "value": updated_groups,
                "mergeStrategy": "replace"
            }
        ]),
    );
    write_params.insert("filePath".into(), Value::String(target_config_str.clone()));
    let write_expected_version = spec.expected_version.clone().or(snapshot.version);
    if let Some(version) = write_expected_version {
        write_params.insert("expectedVersion".into(), Value::String(version));
    }

    let write_raw = client.request_raw("config/batchWrite", Some(Value::Object(write_params)))?;
    let mut receipt = parse_write_receipt(&write_raw)?;
    if !paths_match(&receipt.file_path, &target_config_str) {
        return Err(
            "config/batchWrite wrote outside explicit --codex-home/config.toml target".into(),
        );
    }

    // 3. Discover the newly registered hook via hooks/list to obtain Codex's key and currentHash.
    let list_raw = client.request_raw("hooks/list", Some(json!({ "cwds": [project_str] })))?;
    let (listed, diagnostics) = extract_hooks_for_project(&list_raw, &spec.project)?;
    let registered = find_registered_hook(&listed, spec, &receipt.file_path).ok_or_else(|| {
        if diagnostics.is_empty() {
            format!(
                "registered {} hook was not reported by hooks/list",
                spec.event.toml_name()
            )
        } else {
            format!(
                "registered {} hook was not reported by hooks/list ({})",
                spec.event.toml_name(),
                diagnostics.join("; ")
            )
        }
    })?;

    // 4. Approve trusted_hash ONLY when --trust is explicitly requested.
    if spec.trust {
        let trust_raw = client.request_raw(
            "config/batchWrite",
            Some(json!({
                "edits": [
                    {
                        "keyPath": hook_state_key_path(&registered.key, "trusted_hash"),
                        "value": registered.current_hash,
                        "mergeStrategy": "replace"
                    }
                ],
                "filePath": receipt.file_path,
                "expectedVersion": receipt.version,
            })),
        )?;
        receipt = parse_write_receipt(&trust_raw)?;
    }

    // 5. Confirm final state by readback via hooks/list.
    let confirm_raw = client.request_raw("hooks/list", Some(json!({ "cwds": [project_str] })))?;
    let (confirmed_hooks, confirm_diags) = extract_hooks_for_project(&confirm_raw, &spec.project)?;
    let confirmed = confirmed_hooks
        .into_iter()
        .find(|h| h.key == registered.key)
        .ok_or_else(|| {
            if confirm_diags.is_empty() {
                format!("hook {} disappeared during readback", registered.key)
            } else {
                format!(
                    "hook {} disappeared during readback ({})",
                    registered.key,
                    confirm_diags.join("; ")
                )
            }
        })?;

    if confirmed.command != spec.command
        || confirmed.matcher != spec.matcher
        || confirmed.event_name != spec.event.protocol_name()
    {
        return Err(format!("hook {} readback did not match registration", confirmed.key).into());
    }
    if spec.trust && (!confirmed.enabled || confirmed.trust_status != "trusted") {
        return Err(format!(
            "hook {} was not confirmed as enabled and trusted (enabled={}, trustStatus={})",
            confirmed.key, confirmed.enabled, confirmed.trust_status
        )
        .into());
    }

    Ok(json!({
        "event": spec.event.toml_name(),
        "key": confirmed.key,
        "command": confirmed.command,
        "matcher": confirmed.matcher,
        "timeoutSec": confirmed.timeout_sec,
        "sourcePath": confirmed.source_path,
        "configVersion": receipt.version,
        "currentHash": confirmed.current_hash,
        "enabled": confirmed.enabled,
        "trustStatus": confirmed.trust_status,
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse_session_start(argv: &[&str]) -> Result<RegistrationSpec> {
        let op = BINDINGS
            .iter()
            .find(|o| o.name == "hooks.session_start.inject_context")
            .unwrap();
        let matches = op.contract.unwrap().parser().try_get_matches_from(
            std::iter::once("app-server hooks session-start").chain(argv.iter().copied()),
        )?;
        RegistrationSpec::from_matches(HookEvent::SessionStart, &matches)
    }

    fn parse_user_prompt_submit(argv: &[&str]) -> Result<RegistrationSpec> {
        let op = BINDINGS
            .iter()
            .find(|o| o.name == "hooks.user_prompt_submit.inject_context")
            .unwrap();
        let matches = op.contract.unwrap().parser().try_get_matches_from(
            std::iter::once("app-server hooks user-prompt-submit").chain(argv.iter().copied()),
        )?;
        RegistrationSpec::from_matches(HookEvent::UserPromptSubmit, &matches)
    }

    #[test]
    fn rejects_invalid_registration_inputs() {
        let tmp = std::env::temp_dir();
        let tmp_str = tmp.to_str().unwrap();
        assert!(parse_session_start(&[]).is_err());
        assert!(parse_session_start(&["--command", "echo hi"]).is_err());
        assert!(
            parse_session_start(&[
                "--codex-home",
                "/nonexistent/codex/home",
                "--command",
                "echo hi"
            ])
            .is_err()
        );
        assert!(parse_session_start(&["--codex-home", tmp_str, "--command", "   "]).is_err());
        assert!(parse_session_start(&["--codex-home", tmp_str, "--command", "echo\nhi"]).is_err());
        assert!(
            parse_session_start(&[
                "--codex-home",
                tmp_str,
                "--command",
                "echo hi",
                "--matcher",
                "  "
            ])
            .is_err()
        );
        assert!(
            parse_session_start(&[
                "--codex-home",
                tmp_str,
                "--command",
                "echo hi",
                "--timeout",
                "0"
            ])
            .is_err()
        );
        assert!(
            parse_session_start(&[
                "--codex-home",
                tmp_str,
                "--command",
                "echo hi",
                "--timeout",
                "3601"
            ])
            .is_err()
        );
        assert!(
            parse_session_start(&[
                "--codex-home",
                tmp_str,
                "--command",
                "echo hi",
                "--timeout",
                "abc"
            ])
            .is_err()
        );
        assert!(
            parse_session_start(&[
                "--codex-home",
                tmp_str,
                "--command",
                "echo hi",
                "--expected-version",
                "   "
            ])
            .is_err()
        );
        assert!(
            parse_session_start(&[
                "--codex-home",
                tmp_str,
                "--command",
                "echo hi",
                "--project",
                "/nonexistent/codex/dir"
            ])
            .is_err()
        );
        assert!(parse_user_prompt_submit(&["--codex-home", tmp_str, "--command", ""]).is_err());
        assert!(
            parse_user_prompt_submit(&[
                "--codex-home",
                tmp_str,
                "--command",
                "echo hi",
                "--matcher",
                "^startup$"
            ])
            .is_err()
        );
    }

    #[test]
    fn parses_valid_registration_inputs_with_opt_in_trust() {
        let tmp = std::env::temp_dir();
        let tmp_str = tmp.to_str().unwrap();
        let ss = parse_session_start(&[
            "--codex-home",
            tmp_str,
            "--command",
            "python3 hook.py",
            "--matcher",
            "^startup$",
            "--timeout",
            "15",
            "--project",
            tmp_str,
            "--expected-version",
            "v1",
        ])
        .unwrap();
        assert_eq!(ss.event, HookEvent::SessionStart);
        assert_eq!(ss.command, "python3 hook.py");
        assert_eq!(ss.matcher.as_deref(), Some("^startup$"));
        assert_eq!(ss.timeout_sec, 15);
        assert_eq!(ss.expected_version.as_deref(), Some("v1"));
        assert!(!ss.trust);

        let ups = parse_user_prompt_submit(&[
            "--codex-home",
            tmp_str,
            "--command",
            "python3 prompt.py",
            "--project",
            tmp_str,
            "--trust",
        ])
        .unwrap();
        assert_eq!(ups.event, HookEvent::UserPromptSubmit);
        assert_eq!(ups.command, "python3 prompt.py");
        assert_eq!(ups.matcher, None);
        assert_eq!(ups.timeout_sec, DEFAULT_TIMEOUT_SEC);
        assert!(ups.trust);
    }

    #[test]
    fn escapes_hook_key_in_state_key_path() {
        assert_eq!(
            hook_state_key_path(r#"user:config.toml:SessionStart:0:0"#, "trusted_hash"),
            r#"hooks.state."user:config.toml:SessionStart:0:0".trusted_hash"#
        );
        assert_eq!(
            hook_state_key_path(r#"plugin."quoted"\path"#, "trusted_hash"),
            r#"hooks.state."plugin.\"quoted\"\\path".trusted_hash"#
        );
    }

    #[test]
    fn extracts_existing_user_layer_and_preserves_groups() {
        let raw = json!({
            "config": {},
            "origins": {},
            "layers": [
                {
                    "name": { "type": "user", "file": "/tmp/codex/config.toml", "profile": null },
                    "version": "v1",
                    "config": {
                        "hooks": {
                            "SessionStart": [
                                { "matcher": "^resume$", "hooks": [{ "type": "command", "command": "echo existing" }] }
                            ]
                        }
                    },
                    "disabledReason": null
                }
            ]
        });
        let snap = extract_user_config_snapshot(&raw, HookEvent::SessionStart).unwrap();
        assert_eq!(snap.file_path.as_deref(), Some("/tmp/codex/config.toml"));
        assert_eq!(snap.version.as_deref(), Some("v1"));
        assert_eq!(snap.existing_groups.len(), 1);
    }

    #[test]
    fn all_seven_app_server_hook_bindings_expose_user_wide_scope_and_project_meaning() {
        assert_eq!(BINDINGS.len(), 7);
        for binding in BINDINGS {
            let usage = binding.usage;
            assert!(
                usage.contains("<CODEX_HOME>/config.toml") && usage.contains("user-wide"),
                "{}: usage missing user-wide <CODEX_HOME>/config.toml: {usage}",
                binding.name
            );
            assert!(
                usage.contains("--project"),
                "{}: usage missing --project explanation: {usage}",
                binding.name
            );
            assert!(
                usage.contains("--trust"),
                "{}: usage missing optional --trust explanation: {usage}",
                binding.name
            );

            let mut parser = binding.contract.unwrap().parser();
            parser.build();
            let find_help = |name: &str| {
                parser
                    .get_arguments()
                    .find(|a| a.get_id().as_str() == name)
                    .and_then(|a| a.get_help().map(ToString::to_string))
                    .unwrap_or_else(|| panic!("missing {name} help on {}", binding.name))
            };
            let codex_home_desc = find_help("codex-home");
            assert!(
                codex_home_desc.contains("user-wide")
                    && codex_home_desc.contains("<CODEX_HOME>/config.toml"),
                "{}: codex-home description: {codex_home_desc}",
                binding.name
            );
            let project_desc = find_help("project");
            assert!(
                project_desc.contains("does NOT scope"),
                "{}: project description: {project_desc}",
                binding.name
            );
            let trust_desc = find_help("trust");
            assert!(
                trust_desc.contains("Optional") && trust_desc.contains("trusted_hash"),
                "{}: trust description: {trust_desc}",
                binding.name
            );
            assert!(!find_help("command").is_empty());
            assert!(!find_help("timeout").is_empty());
            assert!(!find_help("expected-version").is_empty());
            if binding.name == "hooks.user_prompt_submit.inject_context" {
                assert!(
                    parser
                        .get_arguments()
                        .all(|a| a.get_id().as_str() != "matcher")
                );
            } else {
                assert!(!find_help("matcher").is_empty());
            }
        }
    }
}
