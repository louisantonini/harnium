#[path = "acp_child.rs"]
pub(super) mod acp_child;
#[path = "commands.rs"]
mod commands;
mod questions;
mod steer;
use super::acp_options::ModelSelectionMethod;
use crate::core::Binding;

const fn stdio(handler: fn(&ArgMatches) -> Result<Output>) -> Implementation {
    Implementation {
        id: "acp",
        mechanism: crate::core::Mechanism::Stdio,
        custom: false,
        target: Target::Library(handler),
    }
}

const STREAM_SHAPE: Shape =
    Shape::Object(&[("event", Shape::String), ("session_id", Shape::String)]);

const TURN_START: Binding = Binding::new(
        "acp.turn.prompt",
        "Submit a prompt and receive the turn stop reason (cancels own in-flight prompt via session/cancel on local SIGINT)",
        "agy acp · session/prompt · session/cancel",
        &stdio(prompt),
    )
    .bind(Contract {
        path: "acp turn start",
        args: || {
            let mut a = project_args();
            a.extend([
                option("session", "ID"),
                option("text", "TEXT").required(true),
                option("model", "FAMILY"),
                option("effort", "LEVEL"),
                option("mode", "MODE"),
                option("append-system-prompt", "INSTRUCTIONS").conflicts_with("session"),
                Arg::new("context").long("context").num_args(2).value_names(["URI", "TEXT"])
                    .action(clap::ArgAction::Append).help("Embed the supplied text under this resource URI (repeatable)"),
                flag("include-context"),
                option("cancel-grace-ms", "MS"),
            ]);
            a.extend(child_target_args());
            a
        },
        effect: Effect::Submit,
        response: Response::Json(Shape::Object(&[
            ("session_id", Shape::String),
            ("stop_reason", Shape::String),
            (
                "context",
                Shape::Nullable(&Shape::Object(&[
                    ("used", Shape::Integer),
                    ("size", Shape::Integer),
                ])),
            ),
            ("text", Shape::String),
            ("cancel_sent", Shape::Boolean),
            ("cancel_confirmed", Shape::Boolean),
        ])),
    });

const TURN_EVENTS: Binding = Binding::new(
    "acp.turn.events",
    "Submit a prompt and emit session, turn and usage events without message content",
    "agy acp · session/new · session/resume · session/prompt · session/update",
    &stdio(events),
)
.bind(Contract {
    path: "acp turn events",
    args: || {
        let mut args = project_args();
        args.extend([
            option("session", "ID"),
            option("text", "TEXT").required(true),
            flag("tools").help("Include tool IDs, kinds and statuses"),
            flag("close").help("Request and confirm session/close after the turn"),
        ]);
        args
    },
    effect: Effect::Submit,
    response: Response::Stream(STREAM_SHAPE),
});

pub const BINDINGS: &[Binding] = &[
    commands::BINDING,
    steer::BINDING,
    Binding::new(
        "acp.session.new",
        "Create an ACP session in a disposable connection. Empty sessions may not persist",
        "agy acp · session/new",
        &stdio(create),
    )
    .bind(Contract {
        path: "acp session new",
        args: project_args,
        effect: Effect::Edit,
        response: Response::Json(Shape::Object(&[("session_id", Shape::String)])),
    }),
    Binding::new(
        "acp.session.list",
        "List one page of stored sessions matching the exact project directory",
        "agy acp · session/list",
        &stdio(list),
    )
    .bind(Contract {
        path: "acp session list",
        args: || {
            let mut a = project_args();
            a.push(option("cursor", "CURSOR"));
            a
        },
        effect: Effect::Read,
        response: Response::Json(Shape::Object(&[(
            "sessions",
            Shape::Array(&Shape::Object(&[
                ("id", Shape::String),
                ("cwd", Shape::String),
            ])),
        )])),
    }),
    Binding::new(
        "acp.session.load",
        "Replay stored updates by ID. Replay fails if the notification buffer overflows. Use session list for discovery.",
        "agy acp · session/load · session/update",
        &stdio(load),
    )
    .bind(Contract {
        path: "acp session load",
        args: child_session_args,
        effect: Effect::Attach,
        response: Response::Json(Shape::Object(&[
            ("session_id", Shape::String),
            ("agent_text", Shape::String),
            (
                "tools",
                Shape::Array(&Shape::Object(&[
                    ("event", Shape::String),
                    ("tool_call_id", Shape::String),
                    ("name", Shape::Nullable(&Shape::String)),
                    ("kind", Shape::Nullable(&Shape::String)),
                    ("status", Shape::Nullable(&Shape::String)),
                ])),
            ),
            ("user_text", Shape::String),
            (
                "chunks",
                Shape::Array(&Shape::Object(&[
                    ("role", Shape::String),
                    ("text", Shape::String),
                ])),
            ),
        ])),
    }),
    TURN_START.input(
        "acp.session.resume",
        "session",
        "Resume saved state on a new connection without replay. Other clients can overwrite intervening turns.",
        "agy acp · initialize.agentCapabilities.sessionCapabilities.resume",
    ),
    Binding::new(
        "acp.session.fork",
        "Fork a session by ID",
        "agy acp · initialize.agentCapabilities.sessionCapabilities.fork",
        &stdio(fork),
    )
    .bind(Contract {
        path: "acp session fork",
        args: child_session_args,
        effect: Effect::Edit,
        response: Response::Json(Shape::Object(&[
            ("session_id", Shape::String),
            ("parent_id", Shape::String),
        ])),
    }),
    TURN_EVENTS,
    TURN_EVENTS.input(
        "acp.session.close",
        "close",
        "Close the ACP session on this connection after the prompt finishes",
        "agy acp · session/close",
    ),
    Binding::new(
        "acp.session.mode",
        "Select the mode for the active ACP session",
        "agy acp · session/set_mode · session/update.current_mode_update",
        &stdio(mode),
    )
    .bind(Contract {
        path: "acp session mode",
        args: || {
            let mut a = session_args();
            a.extend([
                option("expect", "CURRENT").required(true),
                option("mode", "MODE").required(true),
            ]);
            a
        },
        effect: Effect::Edit,
        response: Response::Json(Shape::Object(&[
            ("session_id", Shape::String),
            ("mode", Shape::String),
        ])),
    }),
    Binding::new(
        "acp.session.model",
        "Set the ACP model configuration option with same-connection readback",
        "agy acp · session/set_config_option (configId=model)",
        &stdio(|m| model(m, ModelSelectionMethod::model_config())),
    )
    .bind(model_contract("acp session model")),
    Binding::new(
        "acp.session.set-model",
        "Select an advertised models entry with same-connection readback",
        "agy acp · session/set_model",
        &stdio(|m| model(m, ModelSelectionMethod::SetModel)),
    )
    .bind(model_contract("acp session set-model")),
    TURN_START.input(
        "acp.turn.model",
        "model",
        "Select the ACP model family before effort on this connection",
        "agy acp · session/set_config_option (configId=model) before session/prompt",
    )
    .derived(),
    TURN_START.input(
        "acp.session.mode.config-option",
        "mode",
        "Set the mode configuration option before submitting the prompt",
        "agy acp · session/set_config_option (configId=mode)",
    ),
    TURN_START,
    TURN_START.input(
        "acp.turn.cancel",
        "cancel-grace-ms",
        "Cancel an in-flight prompt on our own ACP connection via local SIGINT (session/cancel)",
        "agy acp · session/cancel",
    ),
    Binding::new(
        "acp.turn.text",
        "Submit a prompt and stream assistant text chunks as NDJSON before completion",
        "agy acp · session/prompt · session/update.agent_message_chunk",
        &stdio(stream_text),
    )
    .bind(Contract {
        path: "acp turn stream",
        args: || {
            let mut a = project_args();
            a.extend([
                option("session", "ID"),
                option("text", "TEXT").required(true),
                option("max-chunks", "COUNT"),
                option("max-bytes", "BYTES"),
                option("timeout-ms", "MS"),
            ]);
            a
        },
        effect: Effect::Submit,
        response: Response::Stream(STREAM_SHAPE),
    }),
    TURN_START.input(
        "acp.usage",
        "include-context",
        "Observe session usage updates",
        "agy acp · session/update.usage_update",
    ),
    TURN_START.input(
        "acp.system-prompt.append",
        "append-system-prompt",
        "Append session instructions through the Antigravity extension",
        "agy acp · initialize.agentCapabilities._meta.antigravity.systemPrompt.append",
    ),
    TURN_START.input(
        "acp.session.thought-level",
        "effort",
        "Select an advertised reasoning level before submitting the prompt on this connection",
        "agy acp · session/set_config_option · thought_level",
    ),
    TURN_START.input(
        "acp.turn.prompt.embedded-context",
        "context",
        "Attach text resources to this prompt when the server advertises embeddedContext. Resource content can remain available after resume.",
        "agy acp · initialize.agentCapabilities.promptCapabilities.embeddedContext · session/prompt",
    ),
    TURN_EVENTS.input(
        "acp.turn.tool-calls",
        "tools",
        "Observe tool creation and status updates during a submitted turn",
        "agy acp · session/update.tool_call · session/update.tool_call_update",
    ),
    Binding::new(
        "acp.elicitation.question",
        "Submit a prompt and answer one ACP string-valued form via a request-bound stdin reply",
        "agy acp · elicitation/create · cli/acp/server/elicitation.go",
        &stdio(questions::run),
    )
    .bind(Contract {
        path: "acp question prompt",
        args: questions::args,
        effect: Effect::Intercept,
        response: Response::Stream(STREAM_SHAPE),
    }),
];

use super::super::{
    acp_options_runtime::{
        AcpOptionsRuntime, ModelReadbackVerification, ReadbackRequest, SetModeGuard, SetModelGuard,
    },
    acp_runtime::AcpSessionRuntime,
    interfaces::acp::{Config, agy_acp_command},
};
use super::{
    acp_cancel::{CancelConfig, prompt_with_sigint_cancel},
    acp_fork::{AcpForkWrapper, SessionForkRequest},
    acp_session::{
        SessionCapability, SessionLoadRequest, SessionNewRequest, SessionResumeRequest,
        SessionUpdateKind, WorkspaceFilter,
    },
    acp_stream::{StreamLimits, stream_prompt_text},
    acp_turn::{ContentBlock, PromptRequest, TurnOutcome},
};
use crate::core::{Implementation, Output, Result, Target, contract::*};
use clap::{Arg, ArgMatches};
use serde_json::json;
use std::{collections::HashSet, io::Write, path::Path, process::Command, time::Duration};

fn project_args() -> Vec<Arg> {
    vec![option("project", "DIR").required(true)]
}
fn session_args() -> Vec<Arg> {
    let mut a = project_args();
    a.push(option("session", "ID").required(true));
    a
}
fn child_target_args() -> Vec<Arg> {
    vec![option("parent", "ID")
        .help("Direct parent conversation UUID when targeting a completed child")]
}
fn child_session_args() -> Vec<Arg> {
    let mut a = session_args();
    a.extend(child_target_args());
    a
}
fn arg<'a>(m: &'a ArgMatches, k: &str) -> Result<&'a str> {
    m.get_one::<String>(k)
        .map(String::as_str)
        .filter(|v| !v.trim().is_empty())
        .ok_or_else(|| format!("missing --{k}").into())
}
fn workspace(m: &ArgMatches) -> Result<(WorkspaceFilter, Command)> {
    workspace_command(arg(m, "project")?)
}

// AGY substitutes its process cwd for sessions whose stored workspace is missing.
// Use an empty, system-owned directory that cannot match the caller's project.
pub(super) fn workspace_command(project: &str) -> Result<(WorkspaceFilter, Command)> {
    let (ws, _, command) = workspace_command_with_neutral(project, false)?;
    Ok((ws, command))
}

fn workspace_command_with_neutral(
    project: &str,
    strict_path: bool,
) -> Result<(WorkspaceFilter, WorkspaceFilter, Command)> {
    use std::os::unix::fs::MetadataExt;
    let path = if strict_path {
        acp_child::validate_safe_dir_arg(project, "project")?
    } else {
        Path::new(project).canonicalize()?
    };
    let project_meta = path.metadata()?;
    if !project_meta.is_dir() {
        return Err("project is not a directory".into());
    }
    let neutral = Path::new("/var/empty").canonicalize()?;
    let metadata = neutral.metadata()?;
    if metadata.uid() != 0 || metadata.mode() & 0o022 != 0 || neutral.read_dir()?.next().is_some() {
        return Err("expected a protected, empty /var/empty for ACP".into());
    }
    if project_meta.dev() == metadata.dev() && project_meta.ino() == metadata.ino() {
        return Err("the ACP fallback directory cannot be a project".into());
    }
    let mut command = agy_acp_command("agy");
    command.current_dir(&neutral);
    Ok((
        WorkspaceFilter::exact(path.to_str().ok_or("non-UTF8 project")?)?,
        WorkspaceFilter::exact(neutral.to_str().ok_or("non-UTF8 neutral")?)?,
        command,
    ))
}

fn verify_acp_target(
    m: &ArgMatches,
    session_id: Option<&str>,
) -> Result<(WorkspaceFilter, Command, Option<String>)> {
    let target = acp_child::parse_child_target(m)?;
    let (ws, neutral, mut cmd) =
        workspace_command_with_neutral(arg(m, "project")?, target.is_some())?;
    let verified_root = match target.as_ref() {
        Some(child_target) => {
            let id = session_id.ok_or("--parent requires --session")?;
            cmd.env("HOME", &child_target.home);
            Some(acp_child::verify_child_target(
                &ws,
                id,
                child_target,
                &neutral,
            )?)
        }
        None => None,
    };
    Ok((ws, cmd, verified_root))
}

struct Connection {
    ws: WorkspaceFilter,
    runtime: AcpSessionRuntime,
}
impl Connection {
    fn open(m: &ArgMatches) -> Result<Self> {
        let timeout = if m.try_contains_id("text").unwrap_or(false) {
            Duration::from_secs(120)
        } else {
            Duration::from_secs(15)
        };
        Self::open_with_timeout(m, timeout)
    }
    fn open_with_timeout(m: &ArgMatches, timeout: Duration) -> Result<Self> {
        let (ws, cmd) = workspace(m)?;
        Self::open_with(ws, cmd, timeout)
    }
    fn open_with(ws: WorkspaceFilter, cmd: Command, timeout: Duration) -> Result<Self> {
        let config = Config {
            timeout,
            ..Config::default()
        };
        Ok(Self {
            ws,
            runtime: AcpSessionRuntime::connect(cmd, config)?,
        })
    }
    fn open_for_target(
        m: &ArgMatches,
        session_id: Option<&str>,
        timeout: Duration,
    ) -> Result<(Self, Option<String>)> {
        let (ws, cmd, verified_root) = verify_acp_target(m, session_id)?;
        Ok((Self::open_with(ws, cmd, timeout)?, verified_root))
    }
    fn require_session(&mut self, id: &str) -> Result<()> {
        let mut seen = HashSet::new();
        let mut cursor = None;
        for _ in 0..32 {
            let page = self.runtime.session_list_for_workspace(&self.ws, cursor)?;
            if page.sessions.iter().any(|s| s.session_id == id) {
                return Ok(());
            }
            match page.next_cursor {
                None => return Err("session not found in requested project".into()),
                Some(next) if seen.insert(next.clone()) => cursor = Some(next),
                _ => return Err("repeated ACP session cursor".into()),
            }
        }
        Err("session search exceeded page limit".into())
    }
}
fn list(m: &ArgMatches) -> Result<Output> {
    let mut c = Connection::open(m)?;
    let page = c
        .runtime
        .session_list_for_workspace(&c.ws, m.get_one::<String>("cursor").cloned())?;
    let sessions = page
        .sessions
        .iter()
        .map(|s| json!({"id":s.session_id,"cwd":s.cwd,"title":s.title,"updated_at":s.updated_at}))
        .collect::<Vec<_>>();
    Ok(Output::Json(
        json!({"project":page.workspace,"sessions":sessions,"next_cursor":page.next_cursor}),
    ))
}
fn create(m: &ArgMatches) -> Result<Output> {
    let mut c = Connection::open(m)?;
    let created = c
        .runtime
        .session_new(&SessionNewRequest::new(c.ws.path()))?;
    Ok(Output::Json(
        json!({"session_id":created.session_id,"project":c.ws.path(),"model":created.models.map(|v|v.current_model_id),"mode":created.modes.map(|v|v.current_mode_id)}),
    ))
}
fn tool_event(raw: &serde_json::Value, id: &str) -> serde_json::Value {
    // Keep tool identity and state. Arguments, titles, output and file locations can contain private text.
    json!({
        "event": raw["sessionUpdate"].as_str(),
        "tool_call_id": id,
        "name": raw["name"].as_str(),
        "kind": raw["kind"].as_str(),
        "status": raw["status"].as_str(),
    })
}

fn load(m: &ArgMatches) -> Result<Output> {
    let id = arg(m, "session")?;
    let (mut c, verified_root) =
        Connection::open_for_target(m, Some(id), Duration::from_secs(15))?;
    c.require_session(verified_root.as_deref().unwrap_or(id))?;
    let loaded = c
        .runtime
        .session_load(&SessionLoadRequest::new(id, c.ws.path()))?;
    let chunks = loaded
        .replayed_updates
        .iter()
        .filter_map(|item| {
            let (role, content) = match &item.update {
                SessionUpdateKind::AgentMessageChunk { content } => ("assistant", content),
                SessionUpdateKind::UserMessageChunk { content } => ("user", content),
                _ => return None,
            };
            Some(json!({"role": role, "text": content.as_text()?}))
        })
        .collect::<Vec<_>>();
    let tools = loaded
        .replayed_updates
        .iter()
        .filter_map(|item| match &item.update {
            SessionUpdateKind::ToolCall { tool_call_id, raw }
            | SessionUpdateKind::ToolCallUpdate { tool_call_id, raw } => {
                Some(tool_event(raw, tool_call_id))
            }
            _ => None,
        })
        .collect::<Vec<_>>();
    Ok(Output::Json(json!({
        "session_id": loaded.session_id, "chunks": chunks, "tools": tools,
        "agent_text": loaded.agent_text, "user_text": loaded.user_text,
        "updates": loaded.replayed_updates.len()
    })))
}
fn fork(m: &ArgMatches) -> Result<Output> {
    let id = arg(m, "session")?;
    let (ws, cmd, verified_root) = verify_acp_target(m, Some(id))?;
    let mut server = AcpForkWrapper::connect(cmd, Config::default())?;
    let child = match verified_root.as_deref() {
        Some(root_id) => server.fork_verified_child_in_workspace(
            &SessionForkRequest::new(id, ws.path()),
            &ws,
            root_id,
        )?,
        None => server.fork_verified_in_workspace(&SessionForkRequest::new(id, ws.path()), &ws)?,
    };
    Ok(Output::Json(
        json!({"session_id":child.child_session_id(),"parent_id":child.parent_session_id(),"project":ws.path()}),
    ))
}
fn configure(
    c: &mut Connection,
    id: &str,
    mut options: Vec<super::acp_session::SessionConfigOption>,
    m: &ArgMatches,
) -> Result<serde_json::Value> {
    use super::acp_session::SessionConfigOption;
    let mut applied = json!({});
    // Model changes can replace both the allowed levels and the default effort.
    for (input, key) in [
        ("model", "model"),
        ("effort", "thought_level"),
        ("mode", "mode"),
    ] {
        if !m.contains_id(input) {
            continue;
        }
        let value = arg(m, input)?;
        let mut matching = options.iter().filter(|o| o.id == key);
        let option = matching
            .next()
            .ok_or_else(|| format!("ACP did not advertise {key}"))?;
        if matching.next().is_some()
            || !option
                .options
                .as_ref()
                .and_then(|v| v.as_array())
                .is_some_and(|choices| choices.iter().any(|entry| entry["value"] == value))
        {
            return Err(format!("unavailable or ambiguous ACP --{input} value").into());
        }
        let reply = c.runtime.client_mut().request(
            "session/set_config_option",
            Some(json!({"sessionId":id,"configId":key,"value":value})),
        )?;
        options = reply["configOptions"]
            .as_array()
            .ok_or("missing ACP config readback")?
            .iter()
            .map(SessionConfigOption::from_json)
            .collect::<std::result::Result<_, _>>()?;
        applied[key] = json!(value);
        for (k, v) in applied.as_object().unwrap() {
            let mut matching = options.iter().filter(|o| &o.id == k);
            if matching.next().and_then(|o| o.current_value.as_ref()) != Some(v)
                || matching.next().is_some()
            {
                return Err(format!("ACP did not confirm {k}").into());
            }
        }
    }
    Ok(applied)
}

fn prompt(m: &ArgMatches) -> Result<Output> {
    let text = arg(m, "text")?;
    let cancel_config = match m.get_one::<String>("cancel-grace-ms") {
        Some(raw) => {
            let ms = raw.trim().parse::<u64>().map_err(
                |_| "invalid --cancel-grace-ms (expected positive integer milliseconds)",
            )?;
            CancelConfig::from_grace_ms(ms)?
        }
        None => CancelConfig::default(),
    };
    let mut blocks = Vec::new();
    for mut pair in m.get_occurrences::<String>("context").into_iter().flatten() {
        let uri = pair.next().ok_or("missing context URI")?;
        let text = pair.next().ok_or("missing context text")?;
        let resource = ContentBlock::resource_text(uri, text);
        resource.validate_for_prompt()?;
        blocks.push(resource);
    }
    let session_id = if m.contains_id("session") {
        Some(arg(m, "session")?)
    } else {
        None
    };
    let (mut c, verified_root) =
        Connection::open_for_target(m, session_id, Duration::from_secs(120))?;
    if !blocks.is_empty()
        && c.runtime
            .initialize_result()
            .raw
            .pointer("/agentCapabilities/promptCapabilities/embeddedContext")
            .and_then(serde_json::Value::as_bool)
            != Some(true)
    {
        return Err("server does not support embedded context in prompts".into());
    }
    blocks.push(ContentBlock::text(text));
    let (id, options) = if let Some(id) = session_id {
        c.require_session(verified_root.as_deref().unwrap_or(id))?;
        let resumed = c
            .runtime
            .session_resume(&SessionResumeRequest::new(id, c.ws.path()))?;
        (id.to_owned(), resumed.config_options)
    } else {
        let mut request = SessionNewRequest::new(c.ws.path());
        if m.contains_id("append-system-prompt") {
            let instructions = arg(m, "append-system-prompt")?;
            if c.runtime
                .initialize_result()
                .raw
                .pointer("/agentCapabilities/_meta/antigravity/systemPrompt/append")
                .and_then(|v| v.as_bool())
                != Some(true)
            {
                return Err("server does not support appended system instructions".into());
            }
            request = request.with_meta(serde_json::Map::from_iter([(
                "antigravity".to_owned(),
                json!({"systemPrompt":{"append": instructions}}),
            )]));
        }
        let created = c.runtime.session_new(&request)?;
        (created.session_id, created.config_options)
    };
    let settings = configure(&mut c, &id, options.unwrap_or_default(), m)?;
    let request = PromptRequest::new(&id, blocks)?;
    let report = prompt_with_sigint_cancel(&mut c.runtime, &request, cancel_config)?;
    let stop = match &report.turn.outcome {
        Some(TurnOutcome::Completed(v)) => v.stop_reason.as_str(),
        Some(TurnOutcome::Cancelled { .. }) => "cancelled",
        _ => return Err("ACP turn has no successful terminal result".into()),
    };
    let context = report
        .turn
        .live
        .usage_updates
        .last()
        .filter(|_| m.get_flag("include-context"))
        .and_then(|u| Some(json!({"used": u.used?, "size": u.size?})));
    Ok(Output::Json(json!({
        "session_id": id,
        "text": report.turn.live.agent_text,
        "stop_reason": stop,
        "context": context,
        "settings":settings,
        "cancel_sent": report.cancel_sent,
        "cancel_confirmed": report.cancel_confirmed,
    })))
}
fn parse_optional_usize(m: &ArgMatches, k: &str) -> Result<Option<usize>> {
    match m.get_one::<String>(k) {
        None => Ok(None),
        Some(raw) => {
            Ok(Some(raw.parse::<usize>().map_err(|_| {
                format!("invalid --{k}: expected non-negative integer")
            })?))
        }
    }
}
fn parse_optional_u64(m: &ArgMatches, k: &str) -> Result<Option<u64>> {
    match m.get_one::<String>(k) {
        None => Ok(None),
        Some(raw) => {
            Ok(Some(raw.parse::<u64>().map_err(|_| {
                format!("invalid --{k}: expected non-negative integer")
            })?))
        }
    }
}
fn events(m: &ArgMatches) -> Result<Output> {
    use super::super::interfaces::acp::{StreamControl, StreamRequestOutcome};
    use super::{
        acp_session::SessionCloseRequest,
        acp_turn::{PromptResponse, SessionUpdate},
    };
    let text = arg(m, "text")?;
    let mut c = Connection::open(m)?;
    let close = m.get_flag("close");
    if close && !c.runtime.capabilities().supports(SessionCapability::Close) {
        return Err("session close unsupported".into());
    }
    let (id, started) = if m.contains_id("session") {
        let id = arg(m, "session")?;
        c.require_session(id)?;
        c.runtime
            .session_resume(&SessionResumeRequest::new(id, c.ws.path()))?;
        (id.to_owned(), "session_resumed")
    } else {
        (
            c.runtime
                .session_new(&SessionNewRequest::new(c.ws.path()))?
                .session_id,
            "session_created",
        )
    };
    let emit = |mut event: serde_json::Value| -> Result<()> {
        event["session_id"] = json!(id);
        let mut out = std::io::stdout().lock();
        writeln!(
            out,
            "{}",
            json!({"meta":{"harness":super::super::NAME,"namespace":"acp","binding":"acp.turn.events","implementation":"acp","outcome":"observed"},"result":event})
        )?;
        out.flush()?;
        Ok(())
    };
    emit(json!({"event":started}))?;
    let request = PromptRequest::text(&id, text)?;
    let tools = m.get_flag("tools");
    let mut failure = None;
    let mut active = false;
    let mut observe = |update: super::super::interfaces::acp::SessionUpdate| -> Result<()> {
        if update.session_id.as_deref() != Some(&id) {
            return Ok(());
        }
        let event = match SessionUpdate::from_json(&update.update)? {
            SessionUpdate::AgentMessageChunk(_) | SessionUpdate::AgentThoughtChunk(_) => None,
            SessionUpdate::ToolCall {
                tool_call_id, raw, ..
            }
            | SessionUpdate::ToolCallUpdate {
                tool_call_id, raw, ..
            } => tools.then(|| tool_event(&raw, &tool_call_id)),
            SessionUpdate::UsageUpdate(v) => {
                if let (Some(used), Some(size)) = (v.used, v.size) {
                    emit(json!({"event": "context", "used": used, "size": size}))?;
                }
                return Ok(());
            }
            _ => return Ok(()),
        };
        if !active {
            emit(json!({"event":"turn_active"}))?;
            active = true;
        }
        if let Some(v) = event {
            emit(v)?;
        }
        Ok(())
    };
    let outcome = c.runtime.client_mut().request_streaming(
        "session/prompt",
        Some(request.to_params_json()),
        Duration::from_secs(120),
        |notification| {
            if let Some(update) = notification.as_session_update()
                && let Err(e) = observe(update)
            {
                failure = Some(e);
                return StreamControl::Stop;
            }
            StreamControl::Continue
        },
    )?;
    if let Some(e) = failure {
        return Err(e);
    }
    let StreamRequestOutcome::Completed(result) = outcome else {
        return Err("event stream incomplete".into());
    };
    if result.get("sessionId").is_some_and(|v| v != &id) {
        return Err("unexpected ACP session".into());
    }
    let response = PromptResponse::from_json(&result)?;
    emit(json!({"event":"turn_completed","stop_reason":response.stop_reason.as_str()}))?;
    if close {
        c.runtime.session_close(&SessionCloseRequest::new(&id))?;
        emit(json!({"event":"session_closed"}))?;
    }
    Ok(Output::Streamed)
}

fn stream_text(m: &ArgMatches) -> Result<Output> {
    let text = arg(m, "text")?;
    let mut limits = StreamLimits::default();
    if let Some(max_chunks) = parse_optional_usize(m, "max-chunks")? {
        limits.max_chunks = Some(max_chunks);
    }
    if let Some(max_bytes) = parse_optional_usize(m, "max-bytes")? {
        limits.max_text_bytes = max_bytes;
    }
    if let Some(timeout_ms) = parse_optional_u64(m, "timeout-ms")? {
        limits.timeout = Duration::from_millis(timeout_ms);
    }
    limits.validate()?;

    let mut c = Connection::open_with_timeout(m, limits.timeout)?;
    let id = if m.contains_id("session") {
        let id = arg(m, "session")?;
        c.require_session(id)?;
        c.runtime
            .session_resume(&SessionResumeRequest::new(id, c.ws.path()))?;
        id.to_owned()
    } else {
        c.runtime
            .session_new(&SessionNewRequest::new(c.ws.path()))?
            .session_id
    };
    let req = PromptRequest::text(&id, text)?;
    stream_prompt_text(c.runtime.client_mut(), &req, limits, |event| {
        let item = event.to_json();
        if !STREAM_SHAPE.accepts(&item) {
            return Err("unexpected ACP stream event".into());
        }
        let record = json!({
            "meta": {
                "harness": super::super::NAME,
                "namespace":"acp","binding": "acp.turn.text",
                "implementation": "acp",
                "outcome": "observed"
            },
            "result": item
        });
        let mut out = std::io::stdout().lock();
        writeln!(out, "{record}").map_err(|err| err.to_string())?;
        out.flush().map_err(|err| err.to_string())?;
        Ok(())
    })?;
    Ok(Output::Streamed)
}
fn mode(m: &ArgMatches) -> Result<Output> {
    let id = arg(m, "session")?;
    let target = arg(m, "mode")?;
    let guard = SetModeGuard::expect_current(arg(m, "expect")?);
    let mut c = Connection::open(m)?;
    c.require_session(id)?;
    let (_, mut options) = AcpOptionsRuntime::resume_session(
        &mut c.runtime,
        &SessionResumeRequest::new(id, c.ws.path()),
    )?;
    let report = options.set_mode_with_readback(
        &mut c.runtime,
        target,
        &guard,
        &ReadbackRequest::resume(id, c.ws.path()),
    )?;
    if !report.is_verified() || report.current_mode_id.as_deref() != Some(target) {
        return Err("mode change not confirmed by ACP".into());
    }
    Ok(Output::Json(json!({"session_id":id,"mode":target})))
}
const fn model_contract(path: &'static str) -> Contract {
    Contract {
        path,
        args: || {
            let mut a = session_args();
            a.extend([
                option("expect", "CURRENT"),
                option("model", "MODEL").required(true),
            ]);
            a
        },
        effect: Effect::Edit,
        response: Response::Json(Shape::Object(&[
            ("session_id", Shape::String),
            ("model", Shape::String),
            ("method", Shape::String),
            ("verified", Shape::Boolean),
        ])),
    }
}
fn model(m: &ArgMatches, method: ModelSelectionMethod) -> Result<Output> {
    let id = arg(m, "session")?;
    let target = arg(m, "model")?;
    let mut guard = SetModelGuard::new(method);
    if m.contains_id("expect") {
        guard = guard.with_expected_current(arg(m, "expect")?);
    }
    let mut c = Connection::open(m)?;
    c.require_session(id)?;
    let mut options = if c.runtime.capabilities().supports(SessionCapability::Resume) {
        AcpOptionsRuntime::resume_session(
            &mut c.runtime,
            &SessionResumeRequest::new(id, c.ws.path()),
        )?
        .1
    } else if c.runtime.capabilities().supports(SessionCapability::Load) {
        AcpOptionsRuntime::load_session(&mut c.runtime, &SessionLoadRequest::new(id, c.ws.path()))?
            .1
    } else {
        return Err("ACP server advertises neither session/resume nor session/load".into());
    };
    let report =
        options.set_model_with_available_readback(&mut c.runtime, target, &guard, c.ws.path())?;
    if !report.is_verified() {
        return Err("model change not confirmed by ACP".into());
    }
    let readback = match &report.readback {
        ModelReadbackVerification::Confirmed { source_method, .. } => *source_method,
        ModelReadbackVerification::Unavailable { .. } => "unavailable",
        _ => "unconfirmed",
    };
    Ok(Output::Json(json!({
        "session_id": id,
        "model": target,
        "method": report.method.rpc_method(),
        "verified": true,
        "readback": readback,
    })))
}

#[cfg(test)]
mod tests {
    use super::BINDINGS;
    use crate::core::contract::{Effect, Response};

    #[test]
    fn session_model_contract_is_typed_and_scoped() {
        let op = BINDINGS
            .iter()
            .find(|op| op.name == "acp.session.model")
            .expect("acp.session.model registered in BINDINGS");
        assert_eq!(op.implementation.id, "acp");
        let spec = op.contract.expect("acp.session.model has contract");
        assert_eq!(spec.path, "acp session model");
        assert!(matches!(spec.effect, Effect::Edit));
        assert!(matches!(spec.response, Response::Json(_)));

        let parser = spec.parser();
        parser.clone().debug_assert();

        let matched = parser
            .clone()
            .try_get_matches_from([
                "acp session model",
                "--project",
                "/tmp/proj",
                "--session",
                "ag-sess-1",
                "--model",
                "gemini-2.5-pro",
            ])
            .expect("required args accepted without --expect");
        assert_eq!(
            matched.get_one::<String>("model").map(String::as_str),
            Some("gemini-2.5-pro")
        );
        assert!(matched.get_one::<String>("expect").is_none());

        let guarded = parser
            .clone()
            .try_get_matches_from([
                "acp session model",
                "--project",
                "/tmp/proj",
                "--session",
                "ag-sess-1",
                "--expect",
                "gemini-2.5-flash",
                "--model",
                "gemini-2.5-pro",
            ])
            .expect("optional --expect accepted");
        assert_eq!(
            guarded.get_one::<String>("expect").map(String::as_str),
            Some("gemini-2.5-flash")
        );

        assert!(
            parser
                .try_get_matches_from([
                    "acp session model",
                    "--project",
                    "/tmp/proj",
                    "--session",
                    "ag-sess-1",
                ])
                .is_err(),
            "--model must be required"
        );
    }

    #[test]
    fn only_load_prompt_and_fork_accept_parent_and_reject_brain() {
        let parent_id = "11111111-1111-4111-8111-111111111111";
        let child_id = "22222222-2222-4222-8222-222222222222";
        for (name, extra) in [
            ("acp.session.load", vec![]),
            ("acp.session.fork", vec![]),
            ("acp.turn.prompt", vec!["--text", "hi"]),
        ] {
            let parser = BINDINGS
                .iter()
                .find(|op| op.name == name)
                .unwrap()
                .contract
                .unwrap()
                .parser();
            parser.clone().debug_assert();
            let mut argv = vec![
                name,
                "--project",
                "/tmp/proj",
                "--session",
                child_id,
                "--parent",
                parent_id,
            ];
            argv.extend(extra.iter().copied());
            assert!(
                parser.clone().try_get_matches_from(argv).is_ok(),
                "{name} must accept --parent"
            );

            let mut with_brain = vec![
                name,
                "--project",
                "/tmp/proj",
                "--session",
                child_id,
                "--parent",
                parent_id,
                "--brain",
                "/tmp/brain",
            ];
            with_brain.extend(extra);
            assert!(
                parser.try_get_matches_from(with_brain).is_err(),
                "{name} must reject --brain override"
            );
        }

        for (name, extra) in [
            ("acp.session.mode", vec!["--expect", "default", "--mode", "plan"]),
            ("acp.session.model", vec!["--model", "gemini-4-hydrogen"]),
            ("acp.session.set-model", vec!["--model", "gemini-4-hydrogen-low"]),
            ("acp.turn.events", vec!["--text", "hi"]),
            ("acp.turn.text", vec!["--text", "hi"]),
            ("acp.turn.steer", vec!["--text", "hi", "--steer", "now"]),
            ("acp.elicitation.question", vec!["--text", "hi", "--timeout-ms", "1000"]),
        ] {
            let parser = BINDINGS
                .iter()
                .find(|op| op.name == name)
                .unwrap()
                .contract
                .unwrap()
                .parser();
            let mut argv = vec![
                name,
                "--project",
                "/tmp/proj",
                "--session",
                child_id,
                "--parent",
                parent_id,
            ];
            argv.extend(extra.iter().copied());
            assert!(
                parser.clone().try_get_matches_from(argv).is_err(),
                "{name} must not accept --parent"
            );

            let mut with_brain = vec![
                name,
                "--project",
                "/tmp/proj",
                "--session",
                child_id,
                "--brain",
                "/tmp/brain",
            ];
            with_brain.extend(extra);
            assert!(
                parser.try_get_matches_from(with_brain).is_err(),
                "{name} must not accept --brain"
            );
        }
    }
}
