//! Shared helpers for stateless, session-scoped temporary `SessionStart` and `UserPromptSubmit`
//! hooks (`0.179.0`).
//!
//! Temporary hooks populate Codex's in-memory `sessionFlags` layer (`-c hooks.<Event>=...` for CLI
//! launches, or `thread/start` `config.hooks` for a single daemon thread) without writing to
//! `<project>/.codex/` or `<CODEX_HOME>/config.toml`. When `--trust-hooks` is explicitly requested,
//! exact per-hook `currentHash` values are queried from a local disposable dry `codex app-server`
//! (`hooks/list`) and applied via native inline session-only `hooks.state`.

use crate::core::Result;
use crate::core::contract::{ArgContractExt, flag};
use crate::harnesses::codex::interfaces::app_server::{
    AppServerClient, Config as AppServerConfig, codex_stdio_command,
};
use clap::{Arg, ArgAction, ArgMatches};
use serde_json::{Map, Value, json};
use std::fmt::Write as _;
use std::path::Path;

pub const DEFAULT_TIMEOUT_SEC: u64 = 10;
const SESSION_FLAGS_SOURCE: &str = "sessionFlags";
const SESSION_FLAGS_SOURCE_PATH: &str = "/<session-flags>/config.toml";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TempHookEvent {
    SessionStart,
    UserPromptSubmit,
}

impl TempHookEvent {
    pub fn parse(raw: &str) -> Result<Self> {
        match raw {
            "SessionStart" => Ok(Self::SessionStart),
            "UserPromptSubmit" => Ok(Self::UserPromptSubmit),
            other => Err(format!(
                "unsupported temporary hook event '{other}': expected SessionStart or UserPromptSubmit"
            )
            .into()),
        }
    }

    pub const fn toml_name(self) -> &'static str {
        match self {
            Self::SessionStart => "SessionStart",
            Self::UserPromptSubmit => "UserPromptSubmit",
        }
    }

    pub const fn protocol_name(self) -> &'static str {
        match self {
            Self::SessionStart => "sessionStart",
            Self::UserPromptSubmit => "userPromptSubmit",
        }
    }

    pub const fn config_key_path(self) -> &'static str {
        match self {
            Self::SessionStart => "hooks.SessionStart",
            Self::UserPromptSubmit => "hooks.UserPromptSubmit",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TempHookSpec {
    pub event: TempHookEvent,
    pub command: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct TempHooksConfig {
    pub hooks: Vec<TempHookSpec>,
    pub trust_hooks: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResolvedHook {
    pub event: TempHookEvent,
    pub key: String,
    pub command: String,
    pub source: String,
    pub source_path: String,
    pub current_hash: String,
    pub enabled: bool,
    pub trust_status: String,
}

impl ResolvedHook {
    pub fn to_json(&self) -> Value {
        json!({
            "event": self.event.toml_name(),
            "key": self.key,
            "command": self.command,
            "source": self.source,
            "source_path": self.source_path,
            "current_hash": self.current_hash,
            "enabled": self.enabled,
            "trust_status": self.trust_status,
        })
    }
}

pub fn on_argument() -> Arg {
    Arg::new("on")
        .long("on")
        .num_args(2)
        .value_names(["EVENT", "COMMAND"])
        .action(ArgAction::Append)
        .help("Attach a temporary SessionStart or UserPromptSubmit command hook for this session only (repeatable)")
}

pub fn trust_hooks_argument() -> Arg {
    flag("trust-hooks")
        .requires_arg("on")
        .help("Explicitly resolve and apply session-only trusted_hash for requested --on hooks via inline hooks.state")
}

pub fn parse_temp_hooks(matches: &ArgMatches) -> Result<TempHooksConfig> {
    let mut hooks = Vec::new();
    for mut pair in matches
        .get_occurrences::<String>("on")
        .into_iter()
        .flatten()
    {
        let raw_event = pair.next().ok_or("missing EVENT for --on")?;
        let raw_command = pair.next().ok_or("missing COMMAND for --on")?;
        let event = TempHookEvent::parse(raw_event)?;
        if raw_command.trim().is_empty() {
            return Err("expected non-empty COMMAND for --on".into());
        }
        if raw_command.chars().any(char::is_control) {
            return Err("expected --on COMMAND without control characters".into());
        }
        hooks.push(TempHookSpec {
            event,
            command: raw_command.clone(),
        });
    }
    let trust_hooks = matches.get_flag("trust-hooks");
    if trust_hooks && hooks.is_empty() {
        return Err("--trust-hooks requires at least one --on EVENT COMMAND".into());
    }
    Ok(TempHooksConfig { hooks, trust_hooks })
}

pub fn toml_basic_string(value: &str) -> String {
    let mut out = String::with_capacity(value.len() + 2);
    out.push('"');
    for ch in value.chars() {
        match ch {
            '\\' => out.push_str("\\\\"),
            '"' => out.push_str("\\\""),
            '\u{0008}' => out.push_str("\\b"),
            '\t' => out.push_str("\\t"),
            '\n' => out.push_str("\\n"),
            '\u{000C}' => out.push_str("\\f"),
            '\r' => out.push_str("\\r"),
            c if (c as u32) < 0x20 || c == '\u{007F}' => {
                let _ = write!(out, "\\u{:04x}", c as u32);
            }
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

pub fn build_cli_hook_flags(hooks: &[TempHookSpec]) -> Vec<String> {
    let mut args = Vec::new();
    for event in [TempHookEvent::SessionStart, TempHookEvent::UserPromptSubmit] {
        let entries: Vec<String> = hooks
            .iter()
            .filter(|h| h.event == event)
            .map(|h| {
                format!(
                    "{{hooks=[{{type=\"command\",command={},timeout={DEFAULT_TIMEOUT_SEC}}}]}}",
                    toml_basic_string(&h.command)
                )
            })
            .collect();
        if !entries.is_empty() {
            args.push("-c".to_owned());
            args.push(format!(
                "{}=[{}]",
                event.config_key_path(),
                entries.join(",")
            ));
        }
    }
    args
}

pub fn build_cli_trust_state_flag(resolved: &[ResolvedHook]) -> Vec<String> {
    if resolved.is_empty() {
        return Vec::new();
    }
    let entries: Vec<String> = resolved
        .iter()
        .map(|h| {
            format!(
                "{}={{trusted_hash={}}}",
                toml_basic_string(&h.key),
                toml_basic_string(&h.current_hash)
            )
        })
        .collect();
    vec![
        "-c".to_owned(),
        format!("hooks.state={{{}}}", entries.join(",")),
    ]
}

pub fn build_thread_start_hooks_config(
    hooks: &[TempHookSpec],
    resolved: Option<&[ResolvedHook]>,
) -> Value {
    let mut hooks_map = Map::new();
    for event in [TempHookEvent::SessionStart, TempHookEvent::UserPromptSubmit] {
        let groups: Vec<Value> = hooks
            .iter()
            .filter(|h| h.event == event)
            .map(|h| {
                json!({
                    "hooks": [{
                        "type": "command",
                        "command": h.command,
                        "timeout": DEFAULT_TIMEOUT_SEC,
                    }]
                })
            })
            .collect();
        if !groups.is_empty() {
            hooks_map.insert(event.toml_name().to_owned(), Value::Array(groups));
        }
    }
    if let Some(items) = resolved {
        let mut state_map = Map::new();
        for item in items {
            state_map.insert(
                item.key.clone(),
                json!({ "trusted_hash": item.current_hash }),
            );
        }
        hooks_map.insert("state".to_owned(), Value::Object(state_map));
    }
    json!({ "hooks": Value::Object(hooks_map) })
}

pub fn resolve_session_flags_trust(
    cwd: &Path,
    codex_home: Option<&Path>,
    hook_flags: &[String],
    extra_cli_flags: &[String],
    hooks: &[TempHookSpec],
) -> Result<Vec<ResolvedHook>> {
    if hooks.is_empty() {
        return Ok(Vec::new());
    }
    let cwd_str = cwd
        .to_str()
        .ok_or("expected UTF-8 working directory for temporary hook verification")?;
    let mut cmd = codex_stdio_command(super::super::NAME);
    cmd.current_dir(cwd);
    if let Some(home) = codex_home {
        cmd.env("CODEX_HOME", home);
    }
    cmd.args(extra_cli_flags);
    cmd.args(hook_flags);

    let mut client = AppServerClient::connect(cmd, AppServerConfig::default())?;
    let list_res = client.request_raw("hooks/list", Some(json!({ "cwds": [cwd_str] })));
    let shutdown_res = client.shutdown();
    let list_raw = list_res?;
    shutdown_res?;

    extract_and_match_session_flags_hooks(&list_raw, cwd, hooks, false)
}

#[derive(Debug, Clone)]
struct RawListedHook {
    key: String,
    event_name: String,
    handler_type: String,
    command: String,
    source: String,
    source_path: String,
    display_order: i64,
    enabled: bool,
    current_hash: String,
    trust_status: String,
}

fn parse_raw_listed_hook(value: &Value) -> Option<RawListedHook> {
    let obj = value.as_object()?;
    let handler_type = obj.get("handlerType")?.as_str()?.to_owned();
    let command = obj
        .get("command")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_owned();
    Some(RawListedHook {
        key: obj.get("key")?.as_str()?.to_owned(),
        event_name: obj.get("eventName")?.as_str()?.to_owned(),
        handler_type,
        command,
        source: obj.get("source")?.as_str()?.to_owned(),
        source_path: obj.get("sourcePath")?.as_str()?.to_owned(),
        display_order: obj.get("displayOrder")?.as_i64()?,
        enabled: obj.get("enabled")?.as_bool()?,
        current_hash: obj.get("currentHash")?.as_str()?.to_owned(),
        trust_status: obj.get("trustStatus")?.as_str()?.to_owned(),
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

pub fn extract_and_match_session_flags_hooks(
    raw: &Value,
    expected_cwd: &Path,
    requested: &[TempHookSpec],
    expect_trusted: bool,
) -> Result<Vec<ResolvedHook>> {
    let expected_cwd_str = expected_cwd
        .to_str()
        .ok_or("expected UTF-8 project working directory")?;
    let obj = raw
        .as_object()
        .ok_or("hooks/list response must be a JSON object")?;
    let data = obj
        .get("data")
        .and_then(Value::as_array)
        .ok_or("hooks/list response missing data array")?;

    let entry = data
        .iter()
        .find(|item| {
            item.get("cwd")
                .and_then(Value::as_str)
                .is_some_and(|cwd| paths_match(cwd, expected_cwd_str))
        })
        .ok_or("hooks/list response did not include the target working directory")?;

    let mut diagnostics = Vec::new();
    if let Some(warnings) = entry.get("warnings").and_then(Value::as_array) {
        for w in warnings {
            if let Some(text) = w.as_str() {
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

    let raw_hooks = entry
        .get("hooks")
        .and_then(Value::as_array)
        .ok_or("hooks/list entry missing hooks array")?;

    let mut session_hooks: Vec<RawListedHook> = raw_hooks
        .iter()
        .filter_map(parse_raw_listed_hook)
        .filter(|h| {
            h.source == SESSION_FLAGS_SOURCE && h.source_path == SESSION_FLAGS_SOURCE_PATH
        })
        .collect();
    session_hooks.sort_by_key(|h| h.display_order);

    for event in [TempHookEvent::SessionStart, TempHookEvent::UserPromptSubmit] {
        let req_count = requested.iter().filter(|h| h.event == event).count();
        let listed_count = session_hooks
            .iter()
            .filter(|h| h.event_name == event.protocol_name())
            .count();
        if listed_count != req_count {
            let detail = if diagnostics.is_empty() {
                String::new()
            } else {
                format!(" ({})", diagnostics.join("; "))
            };
            return Err(format!(
                "expected {req_count} sessionFlags {} hook(s) in hooks/list, found {listed_count}{detail}",
                event.toml_name()
            )
            .into());
        }
    }

    let mut used = vec![false; session_hooks.len()];
    let mut resolved = Vec::with_capacity(requested.len());

    for req in requested {
        let Some((idx, matched)) = session_hooks.iter().enumerate().find(|(idx, h)| {
            !used[*idx]
                && h.handler_type == "command"
                && h.event_name == req.event.protocol_name()
                && h.command == req.command
        }) else {
            let detail = if diagnostics.is_empty() {
                String::new()
            } else {
                format!(" ({})", diagnostics.join("; "))
            };
            return Err(format!(
                "requested temporary {} hook `{}` was not reported in sessionFlags hooks/list{detail}",
                req.event.toml_name(),
                req.command
            )
            .into());
        };
        used[idx] = true;

        if !matched.enabled {
            return Err(format!(
                "temporary hook `{}` ({}) is disabled in target configuration",
                matched.key,
                req.event.toml_name()
            )
            .into());
        }
        if matched.key.is_empty() || matched.current_hash.is_empty() {
            return Err(format!(
                "temporary hook `{}` missing key or currentHash in hooks/list",
                req.command
            )
            .into());
        }
        if expect_trusted && matched.trust_status != "trusted" {
            return Err(format!(
                "temporary hook `{}` was not confirmed trusted (trustStatus={})",
                matched.key, matched.trust_status
            )
            .into());
        }

        resolved.push(ResolvedHook {
            event: req.event,
            key: matched.key.clone(),
            command: matched.command.clone(),
            source: matched.source.clone(),
            source_path: matched.source_path.clone(),
            current_hash: matched.current_hash.clone(),
            enabled: matched.enabled,
            trust_status: matched.trust_status.clone(),
        });
    }

    Ok(resolved)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(argv: &[&str]) -> Result<TempHooksConfig> {
        let cmd = clap::Command::new("test")
            .arg(on_argument())
            .arg(trust_hooks_argument());
        let m = cmd.try_get_matches_from(std::iter::once("test").chain(argv.iter().copied()))?;
        parse_temp_hooks(&m)
    }

    #[test]
    fn parses_composable_hooks_and_rejects_invalid_inputs() {
        let empty = parse(&[]).unwrap();
        assert!(empty.hooks.is_empty());
        assert!(!empty.trust_hooks);

        let multi = parse(&[
            "--on",
            "SessionStart",
            "echo s1",
            "--on",
            "UserPromptSubmit",
            "echo u1",
            "--on",
            "SessionStart",
            "echo s2",
            "--trust-hooks",
        ])
        .unwrap();
        assert!(multi.trust_hooks);
        assert_eq!(multi.hooks.len(), 3);
        assert_eq!(multi.hooks[0].event, TempHookEvent::SessionStart);
        assert_eq!(multi.hooks[0].command, "echo s1");
        assert_eq!(multi.hooks[1].event, TempHookEvent::UserPromptSubmit);
        assert_eq!(multi.hooks[1].command, "echo u1");
        assert_eq!(multi.hooks[2].event, TempHookEvent::SessionStart);
        assert_eq!(multi.hooks[2].command, "echo s2");

        for bad in [
            vec!["--trust-hooks"],
            vec!["--on", "PreToolUse", "echo no"],
            vec!["--on", "sessionStart", "echo no"],
            vec!["--on", "SessionStart", "   "],
            vec!["--on", "UserPromptSubmit", "bad\ncmd"],
        ] {
            assert!(parse(&bad).is_err(), "{bad:?}");
        }
    }

    #[test]
    fn builds_toml_cli_flags_and_thread_start_json() {
        let hooks = vec![
            TempHookSpec {
                event: TempHookEvent::SessionStart,
                command: r#"py "a""#.to_owned(),
            },
            TempHookSpec {
                event: TempHookEvent::UserPromptSubmit,
                command: "py u1".to_owned(),
            },
        ];
        let cli_flags = build_cli_hook_flags(&hooks);
        assert_eq!(
            cli_flags,
            vec![
                "-c",
                r#"hooks.SessionStart=[{hooks=[{type="command",command="py \"a\"",timeout=10}]}]"#,
                "-c",
                r#"hooks.UserPromptSubmit=[{hooks=[{type="command",command="py u1",timeout=10}]}]"#,
            ]
        );

        let resolved = vec![ResolvedHook {
            event: TempHookEvent::SessionStart,
            key: "/<session-flags>/config.toml:session_start:0:0".to_owned(),
            command: r#"py "a""#.to_owned(),
            source: SESSION_FLAGS_SOURCE.to_owned(),
            source_path: SESSION_FLAGS_SOURCE_PATH.to_owned(),
            current_hash: "sha256:abc".to_owned(),
            enabled: true,
            trust_status: "untrusted".to_owned(),
        }];
        let state_flags = build_cli_trust_state_flag(&resolved);
        assert_eq!(
            state_flags,
            vec![
                "-c",
                r#"hooks.state={"/<session-flags>/config.toml:session_start:0:0"={trusted_hash="sha256:abc"}}"#,
            ]
        );

        let cfg = build_thread_start_hooks_config(&hooks, Some(&resolved));
        assert_eq!(
            cfg,
            json!({
                "hooks": {
                    "SessionStart": [{"hooks": [{"type": "command", "command": "py \"a\"", "timeout": 10}]}],
                    "UserPromptSubmit": [{"hooks": [{"type": "command", "command": "py u1", "timeout": 10}]}],
                    "state": {
                        "/<session-flags>/config.toml:session_start:0:0": {
                            "trusted_hash": "sha256:abc"
                        }
                    }
                }
            })
        );
    }

    #[test]
    fn matches_only_exact_session_flags_hooks_and_ignores_unrelated_layers() {
        let dir = std::env::temp_dir().canonicalize().unwrap();
        let raw = json!({
            "data": [{
                "cwd": dir.to_str().unwrap(),
                "hooks": [
                    {
                        "key": "/tmp/user/config.toml:session_start:0:0",
                        "eventName": "sessionStart",
                        "handlerType": "command",
                        "command": "echo s1",
                        "source": "user",
                        "sourcePath": "/tmp/user/config.toml",
                        "displayOrder": 0,
                        "enabled": true,
                        "currentHash": "sha256:wrong-user-hash",
                        "trustStatus": "untrusted"
                    },
                    {
                        "key": "/tmp/proj/.codex/hooks.json:user_prompt_submit:0:0",
                        "eventName": "userPromptSubmit",
                        "handlerType": "command",
                        "command": "echo unrelated",
                        "source": "project",
                        "sourcePath": "/tmp/proj/.codex/hooks.json",
                        "displayOrder": 1,
                        "enabled": true,
                        "currentHash": "sha256:wrong-project-hash",
                        "trustStatus": "untrusted"
                    },
                    {
                        "key": "/<session-flags>/config.toml:session_start:0:0",
                        "eventName": "sessionStart",
                        "handlerType": "command",
                        "command": "echo s1",
                        "source": "sessionFlags",
                        "sourcePath": "/<session-flags>/config.toml",
                        "displayOrder": 2,
                        "enabled": true,
                        "currentHash": "sha256:real-ss-hash",
                        "trustStatus": "untrusted"
                    }
                ],
                "warnings": [],
                "errors": []
            }]
        });

        let requested = vec![TempHookSpec {
            event: TempHookEvent::SessionStart,
            command: "echo s1".to_owned(),
        }];
        let matched = extract_and_match_session_flags_hooks(&raw, &dir, &requested, false).unwrap();
        assert_eq!(matched.len(), 1);
        assert_eq!(
            matched[0].key,
            "/<session-flags>/config.toml:session_start:0:0"
        );
        assert_eq!(matched[0].current_hash, "sha256:real-ss-hash");

        // Reject if expect_trusted is true but status is untrusted.
        assert!(extract_and_match_session_flags_hooks(&raw, &dir, &requested, true).is_err());

        // Reject if requested command does not match sessionFlags command.
        let wrong_cmd = vec![TempHookSpec {
            event: TempHookEvent::SessionStart,
            command: "echo other".to_owned(),
        }];
        assert!(extract_and_match_session_flags_hooks(&raw, &dir, &wrong_cmd, false).is_err());
    }
}
