//! Ephemeral `thread/start` binding with optional thread-scoped temporary hooks on an existing
//! local Codex App Server daemon socket (`0.179.0`).

use super::events::{DAEMON_SHAPE, daemon_info_json};
use super::temp_hooks::{
    self, TempHooksConfig, build_cli_hook_flags, build_thread_start_hooks_config,
    extract_and_match_session_flags_hooks, on_argument, parse_temp_hooks,
    resolve_session_flags_trust, trust_hooks_argument,
};
use crate::core::{Binding, Implementation, Output, Result, Target, contract::*};
use crate::harnesses::codex::interfaces::daemon::DaemonClient;
use clap::{Arg, ArgMatches};
use serde_json::{Map, Value, json};
use std::path::{Path, PathBuf};

pub const SELECTOR: &str = "thread/start";

const HOOK_SHAPE: Shape = Shape::Object(&[
    ("event", Shape::String),
    ("key", Shape::String),
    ("command", Shape::String),
    ("source", Shape::String),
    ("source_path", Shape::String),
    ("current_hash", Shape::String),
    ("enabled", Shape::Boolean),
    ("trust_status", Shape::String),
]);

const THREAD_SHAPE: Shape = Shape::Object(&[
    ("id", Shape::String),
    ("ephemeral", Shape::Boolean),
]);

pub const RESPONSE_SHAPE: Shape = Shape::Object(&[
    ("thread_id", Shape::String),
    ("project", Shape::String),
    ("ephemeral", Shape::Boolean),
    ("hooks", Shape::Array(&HOOK_SHAPE)),
    ("response", Shape::Object(&[("thread", THREAD_SHAPE)])),
    ("daemon", DAEMON_SHAPE),
]);

pub fn arguments() -> Vec<Arg> {
    vec![
        option("socket", "PATH").required(true),
        option("project", "DIR").required(true),
        option("model", "MODEL"),
        on_argument(),
        trust_hooks_argument(),
    ]
}

pub const SESSION_START: Binding = Binding::new(
    "session.thread.start",
    "Start a new ephemeral thread on an existing daemon with optional thread-scoped temporary hooks",
    "app-server client->server thread/start · app-server-protocol/src/protocol/common.rs#ClientRequest::ThreadStart · exec/src/cli.rs#Cli::ephemeral · tui/src/slash_command.rs#SlashCommand::New",
    &Implementation {
        id: "daemon",
        mechanism: crate::core::Mechanism::UnixSocket,
        custom: false,
        target: Target::Socket(SELECTOR),
    },
)
.bind(Contract {
    path: "app-server session start",
    args: arguments,
    effect: Effect::Edit,
    response: Response::Json(RESPONSE_SHAPE),
});

pub const BINDINGS: &[Binding] = &[
    SESSION_START,
    SESSION_START
        .input(
            "session.thread.start.on",
            "on",
            "Attach a temporary SessionStart or UserPromptSubmit command hook scoped exclusively to this thread via thread/start config (repeatable)",
            "harnctl derived recipe over ThreadStartParams.config and hooks/list",
        )
        .derived(),
    SESSION_START
        .input(
            "session.thread.start.trust_hooks",
            "trust-hooks",
            "Resolve real currentHash via disposable dry app-server and supply session-only hooks.state in thread/start config (requires --on)",
            "harnctl derived recipe over dry hooks/list and ThreadStartParams.config.hooks.state",
        )
        .derived(),
];

pub fn handles(selector: &str) -> bool {
    selector == SELECTOR
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SessionStartRequest {
    pub project: PathBuf,
    pub model: Option<String>,
    pub temp_hooks: TempHooksConfig,
}

fn parse_project_dir(raw: &str) -> Result<PathBuf> {
    if raw.trim().is_empty() || raw.chars().any(char::is_control) {
        return Err("expected valid --project directory".into());
    }
    let canonical = Path::new(raw)
        .canonicalize()
        .map_err(|_| format!("--project directory `{raw}` does not exist or cannot be resolved"))?;
    if !canonical.is_dir() {
        return Err("expected --project to be a directory".into());
    }
    if canonical.to_str().is_none() {
        return Err("expected UTF-8 --project path".into());
    }
    Ok(canonical)
}

fn validate_model(value: &str) -> Result<()> {
    if value.is_empty()
        || value.starts_with('-')
        || value.chars().any(|c| c.is_control() || c.is_whitespace())
    {
        return Err("invalid --model".into());
    }
    Ok(())
}

pub fn parse_request(matches: &ArgMatches) -> Result<SessionStartRequest> {
    let socket = matches
        .get_one::<String>("socket")
        .map(String::as_str)
        .unwrap_or("");
    if socket.trim().is_empty() {
        return Err("--socket must be a non-empty path".into());
    }
    let raw_project = matches
        .get_one::<String>("project")
        .ok_or("missing --project DIR")?;
    let project = parse_project_dir(raw_project)?;
    let model = matches.get_one::<String>("model").cloned();
    if let Some(m) = model.as_deref() {
        validate_model(m)?;
    }
    let temp_hooks = parse_temp_hooks(matches)?;
    Ok(SessionStartRequest {
        project,
        model,
        temp_hooks,
    })
}

pub fn validate_args(selector: &str, matches: &ArgMatches) -> Result<()> {
    if selector != SELECTOR {
        return Err(format!("unsupported daemon session start selector `{selector}`").into());
    }
    let _ = parse_request(matches)?;
    Ok(())
}

fn same_project(expected_canonical: &Path, recorded_cwd: &str) -> bool {
    if recorded_cwd.is_empty() {
        return false;
    }
    let recorded = Path::new(recorded_cwd);
    if !recorded.is_absolute() {
        return false;
    }
    let resolved = recorded
        .canonicalize()
        .unwrap_or_else(|_| recorded.to_path_buf());
    resolved == expected_canonical
}

fn parse_thread_start_response(raw: &Value, expected_project: &Path) -> Result<String> {
    let obj = raw
        .as_object()
        .ok_or("thread/start result must be a JSON object")?;
    if let Some(cwd_val) = obj.get("cwd") {
        let cwd = cwd_val
            .as_str()
            .ok_or("thread/start `cwd` must be a string")?;
        if !same_project(expected_project, cwd) {
            return Err("thread/start `cwd` does not match requested --project".into());
        }
    }
    let thread = obj
        .get("thread")
        .and_then(Value::as_object)
        .ok_or("thread/start result missing `thread` object")?;
    let thread_id = thread
        .get("id")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .ok_or("thread/start `thread` missing non-empty string `id`")?
        .to_owned();
    if thread.get("ephemeral").and_then(Value::as_bool) != Some(true) {
        return Err("thread/start did not confirm ephemeral=true".into());
    }
    if let Some(cwd_val) = thread.get("cwd") {
        let cwd = cwd_val
            .as_str()
            .ok_or("thread/start `thread.cwd` must be a string")?;
        if !same_project(expected_project, cwd) {
            return Err("thread/start `thread.cwd` does not match requested --project".into());
        }
    }
    Ok(thread_id)
}

pub fn execute(client: &mut DaemonClient, selector: &str, matches: &ArgMatches) -> Result<Output> {
    if selector != SELECTOR {
        return Err(format!("unsupported daemon session start selector `{selector}`").into());
    }
    let req = parse_request(matches)?;
    let project_str = req
        .project
        .to_str()
        .ok_or("expected UTF-8 --project path")?;

    let resolved_for_trust = if req.temp_hooks.trust_hooks {
        let daemon_home = client.initialize_response().codex_home.trim();
        if daemon_home.is_empty() {
            return Err("daemon initialize response missing codexHome".into());
        }
        let hook_flags = build_cli_hook_flags(&req.temp_hooks.hooks);
        Some(resolve_session_flags_trust(
            &req.project,
            Some(Path::new(daemon_home)),
            &hook_flags,
            &[],
            &req.temp_hooks.hooks,
        )?)
    } else {
        None
    };

    let mut params = Map::new();
    params.insert("cwd".into(), Value::String(project_str.to_owned()));
    params.insert("ephemeral".into(), Value::Bool(true));
    if let Some(model) = &req.model {
        params.insert("model".into(), Value::String(model.clone()));
    }
    if !req.temp_hooks.hooks.is_empty() {
        params.insert(
            "config".into(),
            build_thread_start_hooks_config(&req.temp_hooks.hooks, resolved_for_trust.as_deref()),
        );
    }

    let raw_start = client.request_raw(SELECTOR, Some(Value::Object(params)))?;
    let thread_id = parse_thread_start_response(&raw_start, &req.project)?;

    let confirmed_hooks: Vec<Value> = if req.temp_hooks.hooks.is_empty() {
        Vec::new()
    } else {
        let list_raw = client.request_raw("hooks/list", Some(json!({ "threadId": thread_id })))?;
        let matched = extract_and_match_session_flags_hooks(
            &list_raw,
            &req.project,
            &req.temp_hooks.hooks,
            req.temp_hooks.trust_hooks,
        )?;
        matched.iter().map(temp_hooks::ResolvedHook::to_json).collect()
    };

    Ok(Output::Json(json!({
        "thread_id": thread_id,
        "project": project_str,
        "ephemeral": true,
        "hooks": confirmed_hooks,
        "response": raw_start,
        "daemon": daemon_info_json(client),
    })))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(argv: &[&str]) -> Result<ArgMatches> {
        Ok(SESSION_START.contract.unwrap().parser().try_get_matches_from(
            std::iter::once("app-server session start").chain(argv.iter().copied()),
        )?)
    }

    #[test]
    fn validates_required_flags_and_hook_inputs() {
        let tmp = std::env::temp_dir().canonicalize().unwrap();
        let tmp_str = tmp.to_str().unwrap();

        assert!(parse(&[]).is_err());
        assert!(parse(&["--socket", "/tmp/d.sock"]).is_err());
        assert!(parse(&["--project", tmp_str]).is_err());

        let m_no_hooks = parse(&["--socket", "/tmp/d.sock", "--project", tmp_str]).unwrap();
        let req = parse_request(&m_no_hooks).unwrap();
        assert_eq!(req.project, tmp);
        assert!(req.temp_hooks.hooks.is_empty());
        assert!(!req.temp_hooks.trust_hooks);

        let m_hooks = parse(&[
            "--socket",
            "/tmp/d.sock",
            "--project",
            tmp_str,
            "--model",
            "gpt-5.4",
            "--on",
            "SessionStart",
            "echo s1",
            "--on",
            "UserPromptSubmit",
            "echo u1",
            "--trust-hooks",
        ])
        .unwrap();
        let req = parse_request(&m_hooks).unwrap();
        assert_eq!(req.model.as_deref(), Some("gpt-5.4"));
        assert_eq!(req.temp_hooks.hooks.len(), 2);
        assert!(req.temp_hooks.trust_hooks);

        // --trust-hooks without --on is rejected
        assert!(
            parse(&[
                "--socket",
                "/tmp/d.sock",
                "--project",
                tmp_str,
                "--trust-hooks"
            ])
            .is_err()
        );

        // non-existent project is rejected
        let missing = parse(&[
            "--socket",
            "/tmp/d.sock",
            "--project",
            "/nonexistent/harnctl-session-start-proj",
        ])
        .unwrap();
        assert!(parse_request(&missing).is_err());
    }

    #[test]
    fn response_parser_requires_ephemeral_true_and_non_empty_id() {
        let proj = std::env::temp_dir().canonicalize().unwrap();
        let proj_str = proj.to_str().unwrap();
        assert_eq!(
            parse_thread_start_response(
                &json!({
                    "thread": { "id": "thr-1", "ephemeral": true, "cwd": proj_str },
                    "cwd": proj_str
                }),
                &proj
            )
            .unwrap(),
            "thr-1"
        );
        assert!(
            parse_thread_start_response(
                &json!({
                    "thread": { "id": "thr-1", "ephemeral": false }
                }),
                &proj
            )
            .is_err()
        );
        assert!(
            parse_thread_start_response(
                &json!({
                    "thread": { "id": "", "ephemeral": true }
                }),
                &proj
            )
            .is_err()
        );
        assert!(
            parse_thread_start_response(
                &json!({
                    "thread": { "id": "thr-1", "ephemeral": true, "cwd": "/nonexistent/other" }
                }),
                &proj
            )
            .is_err()
        );
        assert!(
            parse_thread_start_response(
                &json!({
                    "thread": { "id": "thr-1", "ephemeral": true },
                    "cwd": "/nonexistent/other"
                }),
                &proj
            )
            .is_err()
        );
    }
}
