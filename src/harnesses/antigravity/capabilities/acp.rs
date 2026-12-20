mod questions;
use crate::core::Binding;

const fn stdio(handler: fn(&ArgMatches) -> Result<Output>) -> Implementation {
    stdio_scoped(handler, "authenticated disposable workspace, ACP stdio")
}

const fn stdio_scoped(
    handler: fn(&ArgMatches) -> Result<Output>,
    scope: &'static str,
) -> Implementation {
    stdio_unverified(handler).tested_on("1.5.31", "tests/antigravity_account.py", scope)
}

const fn stdio_unverified(handler: fn(&ArgMatches) -> Result<Output>) -> Implementation {
    Implementation {
        id: "acp",
        interface: "ACP stdio",
        custom: false,
        target: Target::Library(handler),
        tested: None,
    }
}

const STREAM_SHAPE: Shape =
    Shape::Object(&[("event", Shape::String), ("session_id", Shape::String)]);

pub const INVENTORY: &[Binding] = &[
    Binding::discovered("acp",
        "acp.session.mode.config-option",
        "Set ACP session mode via session/set_config_option (configId=mode)",
        "agy acp · session/set_config_option (configId=mode)",
    ),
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
        "Load a session by ID and replay conversation updates",
        "agy acp · session/load · session/update",
        &stdio(load),
    )
    .bind(Contract {
        path: "acp session load",
        args: session_args,
        effect: Effect::Attach,
        response: Response::Json(Shape::Object(&[
            ("session_id", Shape::String),
            ("agent_text", Shape::String),
            ("tools", Shape::Array(&Shape::Object(&[
                ("event", Shape::String), ("tool_call_id", Shape::String),
                ("name", Shape::Nullable(&Shape::String)), ("kind", Shape::Nullable(&Shape::String)),
                ("status", Shape::Nullable(&Shape::String)),
            ]))),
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
    Binding::new(
        "acp.session.resume",
        "Resume a session by ID without replaying history",
        "agy acp · initialize.agentCapabilities.sessionCapabilities.resume",
        &stdio(prompt),
    )
    .parameter("acp turn start", "session"),
    Binding::new(
        "acp.session.fork",
        "Fork a session by ID",
        "agy acp · initialize.agentCapabilities.sessionCapabilities.fork",
        &stdio(fork),
    )
    .bind(Contract {
        path: "acp session fork",
        args: session_args,
        effect: Effect::Edit,
        response: Response::Json(Shape::Object(&[
            ("session_id", Shape::String),
            ("parent_id", Shape::String),
        ])),
    }),
    Binding::new(
        "acp.turn.events",
        "Submit a prompt and emit session, turn and usage events without message content",
        "agy acp · session/new · session/resume · session/prompt · session/update",
        &live_events(),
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
    }),
    Binding::new(
        "acp.session.close",
        "Close the ACP session on this connection after the prompt finishes",
        "agy acp · session/close",
        &live_events(),
    )
    .parameter("acp turn events", "close"),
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
        "Select the model for the active ACP session on this connection with exact model validation and same-connection readback (connection-local; does not persist across new connections or change other sessions)",
        "agy acp · session/set_config_option · session/set_model",
        &stdio_scoped(model, "Authenticated ACP model change and same-connection resume readback"),
    )
    .bind(Contract {
        path: "acp session model",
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
    }),
    Binding::new(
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
                option("model", "FAMILY").help("ACP model family ID, applied before effort on this connection"),
                option("effort", "LEVEL"),
                option("mode", "MODE").help("ACP session permission mode for this connection"),
                option("append-system-prompt", "INSTRUCTIONS").conflicts_with("session"),
                flag("include-context"),
                option("cancel-grace-ms", "MS"),
            ]);
            for op in INVENTORY {
                if let Some(name) = op.parameter
                    && op.parent == Some("acp turn start")
                {
                    let input = a
                        .iter_mut()
                        .find(|arg| arg.get_id() == name)
                        .expect("turn input");
                    *input = input.clone().help(op.usage);
                }
            }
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
    }),
    Binding::new(
        "acp.turn.cancel",
        "Cancel an in-flight prompt on our own ACP connection via local SIGINT (session/cancel)",
        "agy acp · session/cancel",
        &stdio_unverified(prompt).tested_on("1.5.31","tests/antigravity_control.py","SIGINT during an owned ACP turn, cancellation acknowledged by AGY"),
    )
    .parameter("acp turn start", "cancel-grace-ms"),
    Binding::new(
        "acp.turn.text",
        "Submit a prompt and stream assistant text chunks as NDJSON before completion",
        "agy acp · session/prompt · session/update.agent_message_chunk",
        &stdio_scoped(
            stream_text,
            "authenticated disposable workspace, ACP stdio (newly submitted prompt stream)",
        ),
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
    Binding::new(
        "acp.usage",
        "Observe session usage updates",
        "agy acp · session/update.usage_update",
        &stdio(prompt),
    )
    .parameter("acp turn start", "include-context"),
    Binding::new(
        "acp.system-prompt.append",
        "Append session instructions through the Antigravity extension",
        "agy acp · initialize.agentCapabilities._meta.antigravity.systemPrompt.append",
        &stdio(prompt),
    )
    .parameter("acp turn start", "append-system-prompt"),
    Binding::discovered("cli",
        "acp.launch.login",
        "Authenticate interactively in terminal via ACP login flow and exit",
        "agy help acp · --login",
    ),
    Binding::discovered("cli",
        "acp.launch.process-per-session",
        "Serve each ACP session from an isolated worker process",
        "agy help acp · --process-per-session; cli/acp/router/router.go#SpawnWorkerProcesses",
    ),
    Binding::discovered("cli",
        "acp.launch.ide-mcp-port",
        "Attach host IDE tools MCP server to the ACP server on a TCP port (requires nc in PATH)",
        "agy help acp · --ide-mcp-port / --ide_mcp_port",
    ),
    Binding::discovered("cli",
        "acp.launch.include-default-customizations",
        "Toggle loading built-in default customizations in the ACP server",
        "agy help acp · --include-default-customizations",
    ),
    Binding::discovered("cli",
        "acp.launch.disable-telemetry",
        "Disable telemetry emission in the ACP server",
        "agy help acp · --disable-telemetry / --disable_telemetry",
    ),
    Binding::discovered("cli",
        "acp.launch.app-data-dir",
        "Override the application data directory and CLI subdirectory for the ACP server",
        "agy help acp · --app-data-dir / --app_data_dir · --cli_dir_name",
    ),
    Binding::discovered("cli",
        "acp.launch.gemini-dir",
        "Override the .gemini customization and state directory path for the ACP server",
        "agy help acp · --gemini-dir / --gemini_dir",
    ),
    Binding::discovered("acp",
        "acp.auth.authenticate",
        "Authenticate the ACP server using an advertised authMethods ID (oauth-personal, gemini-api-key, agent-platform)",
        "agy acp · initialize.authMethods · authenticate",
    ),
    Binding::discovered("acp",
        "acp.auth.logout",
        "Sign out of the ACP server, cancel active sessions, and clear saved credentials",
        "agy acp · initialize.agentCapabilities.auth.logout · logout",
    ),
    Binding::new(
        "acp.session.thought-level",
        "Select an advertised reasoning level before submitting the prompt on this connection",
        "agy acp · session/set_config_option · thought_level",
        &stdio_scoped(prompt, "ACP thought_level readback and effective model in a SessionStart hook"),
    )
    .parameter("acp turn start", "effort"),
    Binding::discovered("acp",
        "acp.session.additional-directories",
        "Attach additional workspace directories to an ACP session on session/new, session/fork, session/prompt, or agy acp --add-dir",
        "agy acp · initialize.agentCapabilities.sessionCapabilities.additionalDirectories · agy help acp · --add-dir",
    ),
    Binding::discovered("acp",
        "acp.session.mcp",
        "Attach per-session stdio or Streamable HTTP MCP servers on session/new or session/fork",
        "agy acp · initialize.agentCapabilities.mcpCapabilities.http · mcpServers",
    ),
    Binding::discovered("acp",
        "acp.session.fork-at-message",
        "Fork an ACP session from a specific messageId step rather than the latest turn",
        "agy acp · session/fork · _meta.jetbrains.air.fork.messageId",
    ),
    Binding::discovered("acp",
        "acp.turn.steer",
        "Steer an active in-flight turn by submitting another session/prompt on the same session",
        "agy acp · session/prompt · cli/acp/server/prompt.go#promptTurn",
    ),
    Binding::discovered("acp",
        "acp.turn.prompt.image",
        "Submit inline image content blocks in ACP session/prompt",
        "agy acp · initialize.agentCapabilities.promptCapabilities.image · session/prompt",
    ),
    Binding::discovered("acp",
        "acp.turn.prompt.audio",
        "Submit inline audio content blocks in ACP session/prompt",
        "agy acp · initialize.agentCapabilities.promptCapabilities.audio · session/prompt",
    ),
    Binding::discovered("acp",
        "acp.turn.prompt.embedded-context",
        "Attach embedded resource context in ACP session/prompt",
        "agy acp · initialize.agentCapabilities.promptCapabilities.embeddedContext · session/prompt",
    ),
    Binding::discovered("acp",
        "acp.turn.thought",
        "Observe streamed assistant reasoning chunks via ACP session/update (agent_thought_chunk)",
        "agy acp · session/update.agent_thought_chunk",
    ),
    Binding::new(
        "acp.turn.tool-calls",
        "Observe tool creation and status updates during a submitted turn",
        "agy acp · session/update.tool_call · session/update.tool_call_update",
        &live_events(),
    )
    .parameter("acp turn events", "tools"),
    Binding::discovered("acp",
        "acp.turn.auto-review",
        "Observe auto-approval and escalation trigger metadata on tool_call and session/request_permission",
        "agy acp · initialize.agentCapabilities._meta.antigravity.autoReview",
    ),
    Binding::discovered("acp",
        "acp.turn.usage-command",
        "Query session token usage and account quota via the /usage prompt command over ACP",
        "agy acp · session/prompt · /usage · cli/acp/server/usage_command.go",
    ),
    Binding::discovered("acp",
        "acp.session.available-commands",
        "Observe per-session advertised slash commands and skills via session/update (available_commands_update)",
        "agy acp · session/update.available_commands_update",
    ),
    Binding::discovered("acp",
        "acp.session.info-update",
        "Observe session title and metadata updates via session/update (session_info_update)",
        "agy acp · session/update.session_info_update",
    ),
    Binding::new(
        "acp.elicitation.question",
        "Submit a prompt and answer one ACP string-valued form via a request-bound stdin reply",
        "agy acp · elicitation/create · cli/acp/server/elicitation.go",
        &stdio_unverified(questions::run).tested_on("1.5.31","tests/antigravity_questions.py","Authenticated ACP single-select question and model confirmation"),
    )
    .bind(Contract {
        path: "acp question prompt",
        args: questions::args,
        effect: Effect::Intercept,
        response: Response::Stream(STREAM_SHAPE),
    }),
    Binding::discovered("cli",
        "acp.launch.cli-dir-name",
        "Select the settings and log subdirectory under the ACP data directory",
        "agy help acp · --cli_dir_name",
    ),
    Binding::discovered("acp",
        "acp.session.config-option-updates",
        "Observe changes to session configuration options",
        "agy acp · session/update.config_option_update · server.(*Server).sendConfigOptionUpdate",
    ),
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
    acp_turn::{PromptRequest, TurnOutcome},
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
fn arg<'a>(m: &'a ArgMatches, k: &str) -> Result<&'a str> {
    m.get_one::<String>(k)
        .map(String::as_str)
        .filter(|v| !v.trim().is_empty())
        .ok_or_else(|| format!("missing --{k}").into())
}
// AGY substitutes its process cwd for sessions whose stored workspace is missing.
struct NeutralDir(std::path::PathBuf);
impl NeutralDir {
    fn create() -> Result<Self> {
        use std::os::unix::fs::DirBuilderExt;
        let stamp = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)?
            .as_nanos();
        let dir = std::env::temp_dir().join(format!("harnctl-acp-{}-{stamp}", std::process::id()));
        std::fs::DirBuilder::new().mode(0o700).create(&dir)?;
        Ok(Self(dir))
    }
}
impl Drop for NeutralDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir(&self.0);
    }
}
fn workspace(m: &ArgMatches) -> Result<(WorkspaceFilter, Command, NeutralDir)> {
    let path = Path::new(arg(m, "project")?).canonicalize()?;
    if !path.is_dir() {
        return Err("project is not a directory".into());
    }
    let mut command = agy_acp_command("agy");
    let dir = NeutralDir::create()?;
    command.current_dir(&dir.0);
    Ok((
        WorkspaceFilter::exact(path.to_str().ok_or("non-UTF8 project")?)?,
        command,
        dir,
    ))
}

struct Connection {
    ws: WorkspaceFilter,
    runtime: AcpSessionRuntime,
    _dir: NeutralDir,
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
        let (ws, cmd, _dir) = workspace(m)?;
        let config = Config {
            timeout,
            ..Config::default()
        };
        Ok(Self {
            ws,
            runtime: AcpSessionRuntime::connect(cmd, config)?,
            _dir,
        })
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
    let mut c = Connection::open(m)?;
    c.require_session(id)?;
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
    let (ws, cmd, _dir) = workspace(m)?;
    let mut server = AcpForkWrapper::connect(cmd, Config::default())?;
    let child = server.fork_verified_in_workspace(&SessionForkRequest::new(id, ws.path()), &ws)?;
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
    let mut c = Connection::open(m)?;
    let (id, options) = if m.contains_id("session") {
        let id = arg(m, "session")?;
        c.require_session(id)?;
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
    let report = prompt_with_sigint_cancel(
        &mut c.runtime,
        &PromptRequest::text(&id, text)?,
        cancel_config,
    )?;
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
const fn live_events() -> Implementation {
    stdio_unverified(events).tested_on(
        "1.5.31",
        "tests/antigravity_events.py",
        "Caller-owned ACP session, active tool status and usage, terminal stop and explicit close",
    )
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
            json!({"meta":{"harness":super::super::NAME,"capability":"acp.turn.events","implementation":"acp","outcome":"observed"},"result":event})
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
                "capability": "acp.turn.text",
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
fn model(m: &ArgMatches) -> Result<Output> {
    let id = arg(m, "session")?;
    let target = arg(m, "model")?;
    let mut guard = SetModelGuard::new();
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
    use super::INVENTORY;
    use crate::core::contract::{Effect, Response};

    #[test]
    fn session_model_contract_is_typed_and_scoped() {
        let op = INVENTORY
            .iter()
            .find(|op| op.name == "acp.session.model")
            .expect("acp.session.model registered in INVENTORY");
        assert!(op.implemented());
        assert!(op.implemented());
        assert_eq!(op.implementation.unwrap().id, "acp");
        assert_eq!(
            op.implementation.unwrap().tested.as_ref().unwrap().test,
            "tests/antigravity_account.py"
        );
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
}
