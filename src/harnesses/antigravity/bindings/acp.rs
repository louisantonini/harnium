#[path = "acp_child.rs"]
pub(super) mod acp_child;
#[path = "commands.rs"]
mod commands;
mod questions;
pub(super) mod redact;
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

pub(super) const SESSION_MODELS_SHAPE: Shape = Shape::Object(&[
    ("currentModelId", Shape::String),
    (
        "availableModels",
        Shape::Array(&Shape::Object(&[
            ("modelId", Shape::String),
            ("name", Shape::String),
        ])),
    ),
]);
pub(super) const SESSION_MODES_SHAPE: Shape = Shape::Object(&[
    ("currentModeId", Shape::String),
    (
        "availableModes",
        Shape::Array(&Shape::Object(&[
            ("id", Shape::String),
            ("name", Shape::String),
        ])),
    ),
]);
pub(super) const SESSION_CONFIG_OPTIONS_SHAPE: Shape = Shape::Array(&Shape::Object(&[
    ("id", Shape::String),
    ("name", Shape::String),
]));
const RESUME_STATE_SHAPE: Shape = Shape::Object(&[
    ("session_id", Shape::String),
    ("echoed_session_id", Shape::Nullable(&Shape::String)),
    ("project", Shape::String),
    ("model", Shape::Nullable(&Shape::String)),
    ("mode", Shape::Nullable(&Shape::String)),
    ("models", Shape::Nullable(&SESSION_MODELS_SHAPE)),
    ("modes", Shape::Nullable(&SESSION_MODES_SHAPE)),
    (
        "config_options",
        Shape::Nullable(&SESSION_CONFIG_OPTIONS_SHAPE),
    ),
    ("meta", Shape::Nullable(&Shape::Object(&[]))),
    ("extra", Shape::Nullable(&Shape::Object(&[]))),
]);

const LOAD_STATE_SHAPE: Shape = Shape::Object(&[
    ("session_id", Shape::String),
    ("project", Shape::String),
    ("parent_id", Shape::Nullable(&Shape::String)),
    ("root_id", Shape::Nullable(&Shape::String)),
    ("agent_text", Shape::String),
    (
        "tools",
        Shape::Array(&Shape::Object(&[
            ("seq", Shape::Integer),
            ("event", Shape::String),
            ("tool_call_id", Shape::String),
            ("name", Shape::Nullable(&Shape::String)),
            ("kind", Shape::Nullable(&Shape::String)),
            ("status", Shape::Nullable(&Shape::String)),
            ("redacted", Shape::Boolean),
            ("redacted_fields", Shape::Array(&Shape::String)),
        ])),
    ),
    ("user_text", Shape::String),
    (
        "chunks",
        Shape::Array(&Shape::Object(&[
            ("seq", Shape::Integer),
            ("role", Shape::String),
            ("text", Shape::String),
            ("message_id", Shape::Nullable(&Shape::String)),
        ])),
    ),
    (
        "replayed_updates",
        Shape::Array(&Shape::Object(&[
            ("seq", Shape::Integer),
            ("session_id", Shape::String),
            ("session_update", Shape::String),
            ("message_id", Shape::Nullable(&Shape::String)),
            ("meta", Shape::Nullable(&Shape::Any)),
            ("redacted", Shape::Boolean),
            ("redacted_fields", Shape::Array(&Shape::String)),
            ("update", Shape::Any),
        ])),
    ),
    ("updates", Shape::Integer),
    ("ignored_other_notifications", Shape::Integer),
    ("response", Shape::Any),
    (
        "limits",
        Shape::Object(&[
            ("max_updates", Shape::Integer),
            ("max_notifications", Shape::Integer),
            ("max_interleaved_messages", Shape::Integer),
            ("max_line_bytes", Shape::Integer),
        ]),
    ),
    ("truncated", Shape::Boolean),
]);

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
                option("session", "ID")
                    .conflicts_with("load-session")
                    .help("Resume an existing session by ID without replaying history (see `acp session list`; creates new if neither --session nor --load-session is set)"),
                option("load-session", "ID")
                    .conflicts_with("session")
                    .help("Load an existing session by ID with history replay before prompting (conflicts with --session)"),
                prompt_text_arg(),
            ]);
            a.extend(turn_option_args());
            a.extend([
                option("append-system-prompt", "INSTRUCTIONS")
                    .help("Append session instructions on session/new, session/resume, or session/load (requires server append capability)"),
                Arg::new("context").long("context").num_args(2).value_names(["URI", "TEXT"])
                    .action(clap::ArgAction::Append).help("Embed the supplied text under this resource URI (repeatable; requires embeddedContext capability)"),
                flag("include-context")
                    .help("Include token usage and context window updates in the turn result"),
                option("cancel-grace-ms", "MS")
                    .help("Grace period in milliseconds (1 to 60000, default 5000) to confirm session/cancel on local SIGINT"),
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
            ("usage_updates", Shape::Nullable(&Shape::Array(&Shape::Any))),
            ("text", Shape::String),
            ("cancel_sent", Shape::Boolean),
            ("cancel_confirmed", Shape::Boolean),
            ("client_cancel_requested", Shape::Boolean),
            ("usage", Shape::Nullable(&Shape::Any)),
            ("response_meta", Shape::Nullable(&Shape::Any)),
            ("rpc_error", Shape::Nullable(&Shape::Any)),
            ("settings", Shape::Object(&[])),
            (
                "session_state",
                Shape::Object(&[
                    ("models", Shape::Nullable(&Shape::Any)),
                    ("modes", Shape::Nullable(&Shape::Any)),
                    ("config_options", Shape::Nullable(&Shape::Any)),
                    ("meta", Shape::Nullable(&Shape::Any)),
                ]),
            ),
            ("updates", Shape::Integer),
            ("turn_updates", Shape::Array(&Shape::Any)),
            ("tool_calls", Shape::Array(&Shape::Any)),
            ("omitted", Shape::Object(&[])),
            ("resume", Shape::Nullable(&RESUME_STATE_SHAPE)),
            ("load", Shape::Nullable(&LOAD_STATE_SHAPE)),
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
            optional_session_arg(),
            prompt_text_arg(),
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
        response: Response::Json(Shape::Object(&[
            ("session_id", Shape::String),
            ("project", Shape::String),
            ("model", Shape::Nullable(&Shape::String)),
            ("mode", Shape::Nullable(&Shape::String)),
            ("models", Shape::Nullable(&SESSION_MODELS_SHAPE)),
            ("modes", Shape::Nullable(&SESSION_MODES_SHAPE)),
            (
                "config_options",
                Shape::Nullable(&SESSION_CONFIG_OPTIONS_SHAPE),
            ),
            ("meta", Shape::Nullable(&Shape::Object(&[]))),
            ("extra", Shape::Nullable(&Shape::Object(&[]))),
        ])),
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
            a.push(
                option("cursor", "CURSOR")
                    .help("Pagination cursor from `next_cursor` in a prior `acp session list` response"),
            );
            a
        },
        effect: Effect::Read,
        response: Response::Json(Shape::Object(&[
            ("project", Shape::String),
            (
                "sessions",
                Shape::Array(&Shape::Object(&[
                    ("id", Shape::String),
                    ("cwd", Shape::String),
                    ("title", Shape::Nullable(&Shape::String)),
                    ("updated_at", Shape::Nullable(&Shape::String)),
                    ("meta", Shape::Nullable(&Shape::Any)),
                ])),
            ),
            ("excluded_count", Shape::Integer),
            ("next_cursor", Shape::Nullable(&Shape::String)),
            ("meta", Shape::Nullable(&Shape::Any)),
        ])),
    }),
    Binding::new(
        "acp.session.load",
        "Replay stored updates by ID in native order with explicit redaction markers and response metadata (supports persisted partial snapshots of verified running children with --parent). Fails closed if replay limits are exceeded. Use session list for discovery.",
        "agy acp · session/load · session/update",
        &stdio(load),
    )
    .bind(Contract {
        path: "acp session load",
        args: load_session_args,
        effect: Effect::Attach,
        response: Response::Json(LOAD_STATE_SHAPE),
    }),
    TURN_START.input(
        "acp.session.resume",
        "session",
        "Resume saved state on a new connection without replay. Other clients can overwrite intervening turns.",
        "agy acp · initialize.agentCapabilities.sessionCapabilities.resume",
    ),
    Binding::new(
        "acp.session.fork",
        "Fork a session by ID (supports persisted partial snapshots of verified running children with --parent)",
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
            ("project", Shape::String),
            ("model", Shape::Nullable(&Shape::String)),
            ("mode", Shape::Nullable(&Shape::String)),
            ("models", Shape::Nullable(&SESSION_MODELS_SHAPE)),
            ("modes", Shape::Nullable(&SESSION_MODES_SHAPE)),
            (
                "config_options",
                Shape::Nullable(&SESSION_CONFIG_OPTIONS_SHAPE),
            ),
            ("meta", Shape::Nullable(&Shape::Object(&[]))),
            ("extra", Shape::Nullable(&Shape::Object(&[]))),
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
                option("expect", "CURRENT")
                    .required(true)
                    .help("Expected current mode ID guard checked before switching"),
                option("mode", "MODE")
                    .required(true)
                    .help("Target mode ID advertised in session modes (see `acp session new` or `acp session commands`)"),
            ]);
            a
        },
        effect: Effect::Edit,
        response: Response::Json(Shape::Object(&[
            ("session_id", Shape::String),
            ("mode", Shape::String),
            ("models", Shape::Nullable(&SESSION_MODELS_SHAPE)),
            ("modes", Shape::Nullable(&SESSION_MODES_SHAPE)),
            (
                "config_options",
                Shape::Nullable(&SESSION_CONFIG_OPTIONS_SHAPE),
            ),
            ("meta", Shape::Nullable(&Shape::Object(&[]))),
            ("readback_meta", Shape::Nullable(&Shape::Object(&[]))),
        ])),
    }),
    Binding::new(
        "acp.session.model",
        "Set the ACP model configuration option with same-connection readback",
        "agy acp · session/set_config_option (configId=model)",
        &stdio(|m| model(m, ModelSelectionMethod::model_config())),
    )
    .bind(model_contract::<false>("acp session model")),
    Binding::new(
        "acp.session.set-model",
        "Select an advertised models entry with same-connection readback",
        "agy acp · session/set_model",
        &stdio(|m| model(m, ModelSelectionMethod::SetModel)),
    )
    .bind(model_contract::<true>("acp session set-model")),
    TURN_START.input(
        "acp.turn.model",
        "model",
        "Select the ACP model family before effort on this connection",
        "agy acp · session/set_config_option (configId=model) before session/prompt",
    ),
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
                optional_session_arg(),
                prompt_text_arg(),
                option("max-chunks", "COUNT")
                    .help("Positive integer cap on streamed assistant text chunks (stops early when reached)"),
                option("max-bytes", "BYTES")
                    .help("Positive integer cap on streamed assistant UTF-8 bytes (default 16777216)"),
                option("timeout-ms", "MS")
                    .help("Positive wall-clock stream timeout in milliseconds, 1 to 600000 (default 120000)"),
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
        "Append session instructions on session/new, session/resume, or session/load through the Antigravity extension",
        "agy acp · initialize.agentCapabilities._meta.antigravity.systemPrompt.append · session/new · session/resume · session/load",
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
    interfaces::acp::{Config, DEFAULT_MAX_INTERLEAVED_MESSAGES, agy_acp_command},
};
use super::{
    acp_cancel::{CancelConfig, prompt_with_sigint_cancel},
    acp_fork::{AcpForkWrapper, SessionForkRequest},
    acp_session::{
        DEFAULT_MAX_REPLAY_UPDATES, SessionCapability, SessionLoadRequest, SessionNewRequest,
        SessionResumeRequest, SessionUpdateKind, WorkspaceFilter,
    },
    acp_stream::{StreamLimits, stream_prompt_text},
    acp_turn::{
        ContentBlock, DEFAULT_MAX_UPDATES_PER_PHASE, PromptRequest, TerminalFailure, TurnOutcome,
    },
};
use crate::core::{Implementation, Output, Result, Target, contract::*};
use clap::{Arg, ArgMatches};
use serde_json::json;
use std::{collections::HashSet, io::Write, path::Path, process::Command, time::Duration};

pub(super) fn project_args() -> Vec<Arg> {
    vec![
        option("project", "DIR")
            .required(true)
            .help("Project workspace directory scoped by exact canonical cwd (must not be /var/empty)"),
    ]
}
pub(super) fn optional_session_arg() -> Arg {
    option("session", "ID").help(
        "Resume an existing ACP session by ID without replaying history (creates a new session if omitted; see `acp session list`)",
    )
}
pub(super) fn prompt_text_arg() -> Arg {
    option("text", "TEXT")
        .required(true)
        .help("Non-empty prompt text to submit via ACP session/prompt")
}
pub(super) fn turn_option_args() -> Vec<Arg> {
    vec![
        option("model", "FAMILY")
            .help("Select the ACP model family config option before effort on this connection"),
        option("effort", "LEVEL")
            .help("Select an advertised thought_level reasoning level before submitting the prompt"),
        option("mode", "MODE")
            .help("Set the ACP mode config option before submitting the prompt"),
    ]
}
fn session_args() -> Vec<Arg> {
    let mut a = project_args();
    a.push(
        option("session", "ID")
            .required(true)
            .help("Existing ACP session ID in this project (see `acp session list`)"),
    );
    a
}
fn child_target_args() -> Vec<Arg> {
    vec![option("parent", "ID")
        .help("Direct parent conversation UUID when targeting a completed child (requires --session or --load-session)")]
}
fn child_snapshot_target_args() -> Vec<Arg> {
    vec![option("parent", "ID")
        .help("Direct parent conversation UUID when targeting a child (supports persisted partial snapshots of running children)")]
}
fn child_session_args() -> Vec<Arg> {
    let mut a = project_args();
    a.push(
        option("session", "ID")
            .required(true)
            .help("Target ACP session ID (see `acp session list`, or child conversation UUID when --parent is set)"),
    );
    a.extend(child_snapshot_target_args());
    a
}
fn load_session_args() -> Vec<Arg> {
    let mut a = child_session_args();
    a.push(
        option("max-updates", "COUNT")
            .help("Maximum replayed session/update notifications to retain, 1 to 65536 (default 65536; fails closed if exceeded)"),
    );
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
    access: acp_child::ChildAccess,
) -> Result<(WorkspaceFilter, Command, Option<String>)> {
    let target = acp_child::parse_child_target(m, session_id)?;
    let (ws, neutral, mut cmd) =
        workspace_command_with_neutral(arg(m, "project")?, target.is_some())?;
    let verified_root = match target.as_ref() {
        Some(child_target) => {
            let id = session_id.ok_or("--parent requires --session or --load-session")?;
            cmd.env("HOME", &child_target.home);
            Some(acp_child::verify_child_target_with_access(
                &ws,
                id,
                child_target,
                &neutral,
                access,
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
        Self::open_with_config(
            m,
            Config {
                timeout,
                ..Config::default()
            },
        )
    }
    fn open_with_config(m: &ArgMatches, config: Config) -> Result<Self> {
        let (ws, cmd) = workspace(m)?;
        Self::open_with(ws, cmd, config)
    }
    fn open_with(ws: WorkspaceFilter, cmd: Command, config: Config) -> Result<Self> {
        Ok(Self {
            ws,
            runtime: AcpSessionRuntime::connect(cmd, config)?,
        })
    }
    fn open_for_target_with_config(
        m: &ArgMatches,
        session_id: Option<&str>,
        config: Config,
        access: acp_child::ChildAccess,
    ) -> Result<(Self, Option<String>)> {
        let (ws, cmd, verified_root) = verify_acp_target(m, session_id, access)?;
        Ok((Self::open_with(ws, cmd, config)?, verified_root))
    }
    fn require_session(&mut self, id: &str) -> Result<()> {
        const MAX_SESSION_LIST_PAGES: usize = 32;
        let mut seen = HashSet::new();
        let mut cursor = None;
        for _ in 0..MAX_SESSION_LIST_PAGES {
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
        Err(format!("session search exceeded {MAX_SESSION_LIST_PAGES}-page limit").into())
    }
}

/// Authorize a root conversation ID against an exact project directory using local ACP
/// `session/list` membership under the authoritative `home` profile without loading or resuming.
pub(super) fn verify_root_session_in_project(
    project: &str,
    home: &Path,
    session_id: &str,
) -> Result<String> {
    let (ws, _, mut cmd) = workspace_command_with_neutral(project, true)?;
    let canonical_project = ws.path().to_owned();
    cmd.env("HOME", home);
    let mut conn = Connection::open_with(
        ws,
        cmd,
        Config {
            timeout: Duration::from_secs(15),
            ..Config::default()
        },
    )?;
    conn.require_session(session_id)?;
    let _ = conn.runtime.shutdown();
    Ok(canonical_project)
}
fn list(m: &ArgMatches) -> Result<Output> {
    let mut c = Connection::open(m)?;
    let page = c
        .runtime
        .session_list_for_workspace(&c.ws, m.get_one::<String>("cursor").cloned())?;
    let sessions = page
        .sessions
        .iter()
        .map(|s| {
            json!({
                "id": s.session_id,
                "cwd": s.cwd,
                "title": s.title,
                "updated_at": s.updated_at,
                "meta": s.meta,
            })
        })
        .collect::<Vec<_>>();
    Ok(Output::Json(json!({
        "project": page.workspace,
        "sessions": sessions,
        "excluded_count": page.excluded_count,
        "next_cursor": page.next_cursor,
        "meta": page.meta,
    })))
}
fn create(m: &ArgMatches) -> Result<Output> {
    let mut c = Connection::open(m)?;
    let created = c
        .runtime
        .session_new(&SessionNewRequest::new(c.ws.path()))?;
    let mut out = serde_json::Map::new();
    out.insert("session_id".into(), json!(created.session_id));
    out.insert("project".into(), json!(c.ws.path()));
    super::acp_session::insert_session_response_fields(
        &mut out,
        &created.raw,
        created.models.as_ref(),
        created.modes.as_ref(),
    );
    Ok(Output::Json(redact::sanitize_json(&serde_json::Value::Object(out)).0))
}
fn content_block_type(block: &super::acp_turn::ContentBlock) -> &str {
    match block {
        super::acp_turn::ContentBlock::Text { .. } => "text",
        super::acp_turn::ContentBlock::Image { .. } => "image",
        super::acp_turn::ContentBlock::ResourceLink { .. } => "resource_link",
        super::acp_turn::ContentBlock::Resource { .. } => "resource",
        super::acp_turn::ContentBlock::Other { block_type, .. } => block_type.as_str(),
    }
}

pub(self) struct LiveTurnUpdateCollector {
    pub(self) turn_updates: Vec<serde_json::Value>,
    pub(self) tool_calls: Vec<serde_json::Value>,
    pub(self) thought_chunks_omitted: usize,
    pub(self) thought_bytes_omitted: usize,
    pub(self) max_updates: Option<usize>,
    pub(self) updates_truncated: bool,
}

impl LiveTurnUpdateCollector {
    pub(self) fn new(max_updates: Option<usize>) -> Self {
        Self {
            turn_updates: Vec::new(),
            tool_calls: Vec::new(),
            thought_chunks_omitted: 0,
            thought_bytes_omitted: 0,
            max_updates,
            updates_truncated: false,
        }
    }

    pub(self) fn push(
        &mut self,
        seq: usize,
        update: &super::acp_turn::SessionUpdate,
        phase: Option<&str>,
    ) {
        use super::acp_turn::SessionUpdate;
        let thought_bytes = match update {
            SessionUpdate::AgentThoughtChunk(block) => {
                let bytes = block.as_text().map_or(0, str::len);
                self.thought_chunks_omitted += 1;
                self.thought_bytes_omitted = self.thought_bytes_omitted.saturating_add(bytes);
                Some(bytes)
            }
            _ => None,
        };
        if self
            .max_updates
            .is_some_and(|max| self.turn_updates.len() >= max)
        {
            self.updates_truncated = true;
            return;
        }
        let mut entry = match update {
            SessionUpdate::AgentMessageChunk(block) => json!({
                "seq": seq,
                "session_update": "agent_message_chunk",
                "content": redact::sanitize_json(&block.to_json()).0,
            }),
            SessionUpdate::UserMessageChunk(block) => json!({
                "seq": seq,
                "session_update": "user_message_chunk",
                "content": redact::sanitize_json(&block.to_json()).0,
            }),
            SessionUpdate::AgentThoughtChunk(block) => json!({
                "seq": seq,
                "session_update": "agent_thought_chunk",
                "redacted": true,
                "redacted_reason": "hidden_reasoning",
                "redacted_fields": ["content"],
                "content_type": content_block_type(block),
                "text_bytes": thought_bytes.unwrap_or(0),
            }),
            SessionUpdate::CurrentModeUpdate { current_mode_id } => json!({
                "seq": seq,
                "session_update": "current_mode_update",
                "current_mode_id": current_mode_id,
            }),
            SessionUpdate::UsageUpdate(u) => {
                let (safe, redacted_fields) = redact::sanitize_json(&u.raw);
                json!({
                    "seq": seq,
                    "session_update": "usage_update",
                    "used": u.used,
                    "size": u.size,
                    "cost": safe.get("cost").cloned().unwrap_or(serde_json::Value::Null),
                    "meta": safe.get("_meta").cloned().unwrap_or(serde_json::Value::Null),
                    "redacted": !redacted_fields.is_empty(),
                    "redacted_fields": redacted_fields,
                    "update": safe,
                })
            }
            SessionUpdate::ToolCall {
                tool_call_id, raw, ..
            }
            | SessionUpdate::ToolCallUpdate {
                tool_call_id, raw, ..
            } => {
                let mut tc = tool_event(raw, tool_call_id, Some(seq));
                tc["session_update"] = tc["event"].clone();
                if let Some(p) = phase {
                    tc["phase"] = json!(p);
                }
                self.tool_calls.push(tc.clone());
                self.turn_updates.push(tc);
                return;
            }
            SessionUpdate::Other { kind, raw } => {
                let (safe, redacted_fields) = redact::sanitize_update(raw, kind);
                json!({
                    "seq": seq,
                    "session_update": kind,
                    "redacted": !redacted_fields.is_empty(),
                    "redacted_fields": redacted_fields,
                    "update": safe,
                })
            }
        };
        if let Some(p) = phase {
            entry["phase"] = json!(p);
        }
        self.turn_updates.push(entry);
    }

    pub(self) fn omitted_json(&self) -> serde_json::Value {
        json!({
            "agent_thought_chunk": {
                "omitted": self.thought_chunks_omitted > 0,
                "count": self.thought_chunks_omitted,
                "bytes": self.thought_bytes_omitted,
                "reason": "hidden_reasoning",
            }
        })
    }
}

fn tool_event(raw: &serde_json::Value, id: &str, seq: Option<usize>) -> serde_json::Value {
    // Keep tool identity and state. Arguments, titles, output and file locations can contain private text.
    let (_, redacted_fields) = redact::redact_tool_fields(raw);
    let mut obj = json!({
        "event": raw["sessionUpdate"].as_str(),
        "tool_call_id": id,
        "name": raw["name"].as_str(),
        "kind": raw["kind"].as_str(),
        "status": raw["status"].as_str(),
        "redacted": !redacted_fields.is_empty(),
        "redacted_fields": redacted_fields,
    });
    if let Some(seq) = seq {
        obj["seq"] = json!(seq);
    }
    obj
}

fn replayed_update_json(
    seq: usize,
    item: &super::acp_session::SessionUpdate,
) -> serde_json::Value {
    match &item.update {
        SessionUpdateKind::AgentThoughtChunk { content } => {
            let content_type = match content {
                super::acp_session::ContentBlock::Text { .. } => "text",
                super::acp_session::ContentBlock::Other { block_type, .. } => block_type.as_str(),
            };
            let mut safe = serde_json::Map::new();
            safe.insert("sessionUpdate".into(), json!("agent_thought_chunk"));
            if let Some(mid) = &item.message_id {
                safe.insert("messageId".into(), json!(mid));
            }
            safe.insert(
                "content".into(),
                json!({"type": content_type, "redacted": true}),
            );
            let mut redacted_fields = vec!["content".to_owned()];
            if let Some(obj) = item.raw_update.as_object() {
                let mut extras = obj
                    .keys()
                    .filter(|k| !matches!(k.as_str(), "sessionUpdate" | "messageId" | "content"))
                    .cloned()
                    .collect::<Vec<_>>();
                extras.sort();
                redacted_fields.extend(extras);
            }
            let safe_meta = redact::sanitize_meta(item.meta.as_ref(), &mut redacted_fields);
            redact::normalize_redacted_fields(&mut redacted_fields);
            json!({
                "seq": seq,
                "session_id": item.session_id,
                "session_update": "agent_thought_chunk",
                "message_id": item.message_id,
                "meta": safe_meta,
                "redacted": true,
                "redacted_fields": redacted_fields,
                "redacted_reason": "hidden_reasoning",
                "update": serde_json::Value::Object(safe),
            })
        }
        SessionUpdateKind::ToolCall { raw, .. } | SessionUpdateKind::ToolCallUpdate { raw, .. } => {
            let (safe, mut redacted_fields) = redact::redact_tool_fields(raw);
            let safe_meta = redact::sanitize_meta(item.meta.as_ref(), &mut redacted_fields);
            redact::normalize_redacted_fields(&mut redacted_fields);
            let session_update = raw["sessionUpdate"].as_str().unwrap_or(match &item.update {
                SessionUpdateKind::ToolCall { .. } => "tool_call",
                _ => "tool_call_update",
            });
            json!({
                "seq": seq,
                "session_id": item.session_id,
                "session_update": session_update,
                "message_id": item.message_id,
                "meta": safe_meta,
                "redacted": !redacted_fields.is_empty(),
                "redacted_fields": redacted_fields,
                "update": serde_json::Value::Object(safe),
            })
        }
        _ => {
            let session_update = item
                .raw_update
                .get("sessionUpdate")
                .and_then(serde_json::Value::as_str)
                .unwrap_or("unknown");
            let (safe_update, mut redacted_fields) =
                redact::sanitize_update(&item.raw_update, session_update);
            let safe_meta = redact::sanitize_meta(item.meta.as_ref(), &mut redacted_fields);
            redact::normalize_redacted_fields(&mut redacted_fields);
            json!({
                "seq": seq,
                "session_id": item.session_id,
                "session_update": session_update,
                "message_id": item.message_id,
                "meta": safe_meta,
                "redacted": !redacted_fields.is_empty(),
                "redacted_fields": redacted_fields,
                "update": safe_update,
            })
        }
    }
}

fn loaded_session_json(
    loaded: &super::acp_session::LoadedSession,
    project: &str,
    parent_id: Option<String>,
    root_id: Option<String>,
    cfg: &Config,
) -> serde_json::Value {
    let limits = json!({
        "max_updates": loaded.max_updates,
        "max_notifications": cfg.max_notifications,
        "max_interleaved_messages": cfg.max_interleaved_messages,
        "max_line_bytes": cfg.max_line_bytes,
    });
    let mut agent_text = String::new();
    let mut user_text = String::new();
    let chunks = loaded
        .replayed_updates
        .iter()
        .enumerate()
        .filter_map(|(seq, item)| {
            if item.raw_update.get("thought") == Some(&serde_json::Value::Bool(true))
                || item.raw_update.pointer("/content/thought")
                    == Some(&serde_json::Value::Bool(true))
            {
                return None;
            }
            let (role, content) = match &item.update {
                SessionUpdateKind::AgentMessageChunk { content } => ("assistant", content),
                SessionUpdateKind::UserMessageChunk { content } => ("user", content),
                _ => return None,
            };
            let text = content.as_text()?;
            if role == "assistant" {
                agent_text.push_str(text);
            } else {
                user_text.push_str(text);
            }
            Some(json!({
                "seq": seq,
                "role": role,
                "text": text,
                "message_id": item.message_id,
            }))
        })
        .collect::<Vec<_>>();
    let tools = loaded
        .replayed_updates
        .iter()
        .enumerate()
        .filter_map(|(seq, item)| match &item.update {
            SessionUpdateKind::ToolCall { tool_call_id, raw }
            | SessionUpdateKind::ToolCallUpdate { tool_call_id, raw } => {
                Some(tool_event(raw, tool_call_id, Some(seq)))
            }
            _ => None,
        })
        .collect::<Vec<_>>();
    let replayed_updates = loaded
        .replayed_updates
        .iter()
        .enumerate()
        .map(|(seq, item)| replayed_update_json(seq, item))
        .collect::<Vec<_>>();
    let (safe_response, _) = redact::sanitize_json(&loaded.response.raw);
    json!({
        "session_id": loaded.session_id,
        "project": project,
        "parent_id": parent_id,
        "root_id": root_id,
        "chunks": chunks,
        "tools": tools,
        "replayed_updates": replayed_updates,
        "agent_text": agent_text,
        "user_text": user_text,
        "updates": loaded.replayed_updates.len(),
        "ignored_other_notifications": loaded.ignored_other_notifications,
        "response": safe_response,
        "limits": limits,
        "truncated": false,
    })
}

fn load(m: &ArgMatches) -> Result<Output> {
    let id = arg(m, "session")?;
    let max_updates = match parse_optional_usize(m, "max-updates")? {
        Some(0) => return Err("invalid --max-updates: must be at least 1".into()),
        Some(n) if n > DEFAULT_MAX_REPLAY_UPDATES => {
            return Err(format!(
                "invalid --max-updates: exceeds maximum of {DEFAULT_MAX_REPLAY_UPDATES}"
            )
            .into());
        }
        Some(n) => n,
        None => DEFAULT_MAX_REPLAY_UPDATES,
    };
    let parent_id = m.get_one::<String>("parent").cloned();
    let load_config = Config {
        timeout: Duration::from_secs(15),
        max_notifications: max_updates,
        max_interleaved_messages: max_updates.saturating_add(256),
        ..Config::default()
    };
    let (mut c, verified_root) = Connection::open_for_target_with_config(
        m,
        Some(id),
        load_config,
        acp_child::ChildAccess::Snapshot,
    )?;
    c.require_session(verified_root.as_deref().unwrap_or(id))?;
    let loaded = c
        .runtime
        .session_load_with_limit(&SessionLoadRequest::new(id, c.ws.path()), max_updates)?;
    Ok(Output::Json(loaded_session_json(
        &loaded,
        c.ws.path(),
        parent_id,
        verified_root,
        c.runtime.client().config(),
    )))
}
fn fork(m: &ArgMatches) -> Result<Output> {
    let id = arg(m, "session")?;
    let (ws, cmd, verified_root) =
        verify_acp_target(m, Some(id), acp_child::ChildAccess::Snapshot)?;
    let mut server = AcpForkWrapper::connect(cmd, Config::default())?;
    let child = match verified_root.as_deref() {
        Some(root_id) => server.fork_verified_child_in_workspace(
            &SessionForkRequest::new(id, ws.path()),
            &ws,
            root_id,
        )?,
        None => server.fork_verified_in_workspace(&SessionForkRequest::new(id, ws.path()), &ws)?,
    };
    let mut out = serde_json::Map::new();
    out.insert("session_id".into(), json!(child.child_session_id()));
    out.insert("parent_id".into(), json!(child.parent_session_id()));
    out.insert("project".into(), json!(ws.path()));
    super::acp_session::insert_session_response_fields(
        &mut out,
        &child.response.raw,
        child.response.models.as_ref(),
        child.response.modes.as_ref(),
    );
    Ok(Output::Json(redact::sanitize_json(&serde_json::Value::Object(out)).0))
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

fn append_system_prompt_meta(
    runtime: &AcpSessionRuntime,
    instructions: Option<&str>,
) -> Result<Option<serde_json::Map<String, serde_json::Value>>> {
    let Some(instructions) = instructions else {
        return Ok(None);
    };
    if runtime
        .initialize_result()
        .raw
        .pointer("/agentCapabilities/_meta/antigravity/systemPrompt/append")
        .and_then(serde_json::Value::as_bool)
        != Some(true)
    {
        return Err("server does not support appended system instructions".into());
    }
    Ok(Some(serde_json::Map::from_iter([(
        "antigravity".to_owned(),
        json!({"systemPrompt": {"append": instructions}}),
    )])))
}

enum TurnSessionSelector<'a> {
    New,
    Resume(&'a str),
    Load(&'a str),
}

fn prompt(m: &ArgMatches) -> Result<Output> {
    let text = arg(m, "text")?;
    let append_instructions = if m.contains_id("append-system-prompt") {
        Some(arg(m, "append-system-prompt")?)
    } else {
        None
    };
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
    let selector = match (m.contains_id("session"), m.contains_id("load-session")) {
        (true, true) => return Err("--session and --load-session conflict".into()),
        (true, false) => TurnSessionSelector::Resume(arg(m, "session")?),
        (false, true) => TurnSessionSelector::Load(arg(m, "load-session")?),
        (false, false) => TurnSessionSelector::New,
    };
    let target_session_id = match selector {
        TurnSessionSelector::New => None,
        TurnSessionSelector::Resume(id) | TurnSessionSelector::Load(id) => Some(id),
    };
    let parent_id = m.get_one::<String>("parent").cloned();
    let prompt_config = Config {
        timeout: Duration::from_secs(120),
        max_notifications: DEFAULT_MAX_UPDATES_PER_PHASE,
        max_interleaved_messages: DEFAULT_MAX_UPDATES_PER_PHASE
            .saturating_add(DEFAULT_MAX_INTERLEAVED_MESSAGES),
        ..Config::default()
    };
    let (mut c, verified_root) = Connection::open_for_target_with_config(
        m,
        target_session_id,
        prompt_config,
        acp_child::ChildAccess::Completed,
    )?;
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
    let append_meta = append_system_prompt_meta(&c.runtime, append_instructions)?;
    blocks.push(ContentBlock::text(text));
    let (id, options, session_state, resume_state, load_state) = match selector {
        TurnSessionSelector::Resume(id) => {
            c.require_session(verified_root.as_deref().unwrap_or(id))?;
            let mut request = SessionResumeRequest::new(id, c.ws.path());
            if let Some(meta) = append_meta {
                request = request.with_meta(meta);
            }
            let resumed = c.runtime.session_resume(&request)?;
            let state = json!({
                "models": resumed.raw.get("models"),
                "modes": resumed.raw.get("modes"),
                "config_options": resumed.raw.get("configOptions"),
                "meta": resumed.meta,
            });
            let mut resume = serde_json::Map::new();
            resume.insert("session_id".into(), json!(id));
            resume.insert("echoed_session_id".into(), json!(resumed.session_id));
            resume.insert("project".into(), json!(c.ws.path()));
            super::acp_session::insert_session_response_fields(
                &mut resume,
                &resumed.raw,
                resumed.models.as_ref(),
                resumed.modes.as_ref(),
            );
            (
                id.to_owned(),
                resumed.config_options,
                state,
                Some(redact::sanitize_json(&serde_json::Value::Object(resume)).0),
                None,
            )
        }
        TurnSessionSelector::Load(id) => {
            c.require_session(verified_root.as_deref().unwrap_or(id))?;
            let mut request = SessionLoadRequest::new(id, c.ws.path());
            if let Some(meta) = append_meta {
                request = request.with_meta(meta);
            }
            let loaded = c
                .runtime
                .session_load_with_limit(&request, DEFAULT_MAX_REPLAY_UPDATES)?;
            let state = json!({
                "models": loaded.response.raw.get("models"),
                "modes": loaded.response.raw.get("modes"),
                "config_options": loaded.response.raw.get("configOptions"),
                "meta": loaded.response.meta,
            });
            let load_json = loaded_session_json(
                &loaded,
                c.ws.path(),
                parent_id,
                verified_root,
                c.runtime.client().config(),
            );
            (
                id.to_owned(),
                loaded.response.config_options,
                state,
                None,
                Some(load_json),
            )
        }
        TurnSessionSelector::New => {
            let mut request = SessionNewRequest::new(c.ws.path());
            if let Some(meta) = append_meta {
                request = request.with_meta(meta);
            }
            let created = c.runtime.session_new(&request)?;
            let state = json!({
                "models": created.raw.get("models"),
                "modes": created.raw.get("modes"),
                "config_options": created.raw.get("configOptions"),
                "meta": created.meta,
            });
            (created.session_id, created.config_options, state, None, None)
        }
    };
    let settings = configure(&mut c, &id, options.unwrap_or_default(), m)?;
    let request = PromptRequest::new(&id, blocks)?;
    let report = prompt_with_sigint_cancel(&mut c.runtime, &request, cancel_config)?;
    let (stop, usage, response_meta, rpc_error) = match &report.turn.outcome {
        Some(TurnOutcome::Completed(v)) => (
            v.stop_reason.as_str(),
            v.usage.as_ref().map(|u| u.raw.clone()),
            v.meta.clone(),
            None,
        ),
        Some(TurnOutcome::Cancelled {
            response,
            rpc_error,
            ..
        }) => (
            "cancelled",
            response
                .as_ref()
                .and_then(|r| r.usage.as_ref())
                .map(|u| u.raw.clone()),
            response.as_ref().and_then(|r| r.meta.clone()),
            rpc_error
                .as_ref()
                .map(|e| json!({"code": e.code, "message": e.message, "data": e.data})),
        ),
        Some(TurnOutcome::Failed(TerminalFailure::RpcError(err))) => {
            return match &err.data {
                Some(data) => {
                    Err(format!("ACP session/prompt failed ({err}; data: {data})").into())
                }
                None => Err(format!("ACP session/prompt failed ({err})").into()),
            };
        }
        Some(TurnOutcome::Failed(TerminalFailure::UnexpectedEof { request_id })) => {
            return Err(format!(
                "ACP session/prompt terminated with unexpected EOF (request {request_id})"
            )
            .into());
        }
        Some(TurnOutcome::Failed(TerminalFailure::ProtocolViolation(reason))) => {
            return Err(format!("ACP session/prompt protocol violation: {reason}").into());
        }
        None => return Err("ACP turn has no successful terminal result".into()),
    };
    let include_context = m.get_flag("include-context");
    let context = report
        .turn
        .live
        .usage_updates
        .last()
        .filter(|_| include_context)
        .and_then(|u| {
            let mut ctx = json!({"used": u.used?, "size": u.size?});
            if let Some(cost) = u.raw.get("cost") {
                ctx["cost"] = cost.clone();
            }
            if let Some(meta) = u.raw.get("_meta") {
                ctx["meta"] = meta.clone();
            }
            Some(ctx)
        });
    let usage_updates = include_context.then(|| {
        report
            .turn
            .live
            .usage_updates
            .iter()
            .map(|u| redact::sanitize_json(&u.raw).0)
            .collect::<Vec<_>>()
    });
    let mut collector = LiveTurnUpdateCollector::new(None);
    for (seq, update) in report.turn.live.updates.iter().enumerate() {
        collector.push(seq, update, None);
    }
    Ok(Output::Json(json!({
        "session_id": id,
        "text": report.turn.live.agent_text,
        "stop_reason": stop,
        "context": context.map(|v| redact::sanitize_json(&v).0),
        "usage_updates": usage_updates,
        "usage": usage.map(|v| redact::sanitize_json(&v).0),
        "response_meta": response_meta.map(|m| redact::sanitize_json(&serde_json::Value::Object(m)).0),
        "rpc_error": rpc_error.map(|v| redact::sanitize_json(&v).0),
        "settings": settings,
        "session_state": redact::sanitize_json(&session_state).0,
        "updates": report.turn.live.updates.len(),
        "turn_updates": collector.turn_updates,
        "tool_calls": collector.tool_calls,
        "omitted": collector.omitted_json(),
        "cancel_sent": report.cancel_sent,
        "cancel_confirmed": report.cancel_confirmed,
        "client_cancel_requested": report.turn.cancel_requested,
        "resume": resume_state,
        "load": load_state,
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
    let mut c = Connection::open_with_config(
        m,
        Config {
            timeout: Duration::from_secs(120),
            max_interleaved_messages: DEFAULT_MAX_UPDATES_PER_PHASE
                .saturating_add(DEFAULT_MAX_INTERLEAVED_MESSAGES),
            ..Config::default()
        },
    )?;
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
    let mut update_seq = 0usize;
    let mut observe = |update: super::super::interfaces::acp::SessionUpdate| -> Result<()> {
        if update.session_id.as_deref() != Some(&id) {
            return Ok(());
        }
        let seq = update_seq;
        update_seq += 1;
        let parsed = SessionUpdate::from_json(&update.update)?;
        if !active {
            emit(json!({"event":"turn_active"}))?;
            active = true;
        }
        let event = match parsed {
            SessionUpdate::AgentMessageChunk(_) => None,
            SessionUpdate::AgentThoughtChunk(_) => {
                let mut redacted_fields = vec!["content".to_owned()];
                if let Some(obj) = update.update.as_object() {
                    let mut extras = obj
                        .keys()
                        .filter(|k| {
                            !matches!(k.as_str(), "sessionUpdate" | "messageId" | "content")
                        })
                        .cloned()
                        .collect::<Vec<_>>();
                    extras.sort();
                    redacted_fields.extend(extras);
                }
                redact::normalize_redacted_fields(&mut redacted_fields);
                Some(json!({
                    "event": "agent_thought_chunk",
                    "seq": seq,
                    "redacted": true,
                    "redacted_fields": redacted_fields,
                    "redacted_reason": "hidden_reasoning",
                }))
            }
            SessionUpdate::UserMessageChunk(_) => {
                let mut redacted_fields = vec!["content".to_owned()];
                if let Some(obj) = update.update.as_object() {
                    let mut extras = obj
                        .keys()
                        .filter(|k| {
                            !matches!(k.as_str(), "sessionUpdate" | "messageId" | "content")
                        })
                        .cloned()
                        .collect::<Vec<_>>();
                    extras.sort();
                    redacted_fields.extend(extras);
                }
                redact::normalize_redacted_fields(&mut redacted_fields);
                Some(json!({
                    "event": "user_message_chunk",
                    "seq": seq,
                    "redacted": true,
                    "redacted_fields": redacted_fields,
                }))
            }
            SessionUpdate::ToolCall {
                tool_call_id, raw, ..
            }
            | SessionUpdate::ToolCallUpdate {
                tool_call_id, raw, ..
            } => tools.then(|| tool_event(&raw, &tool_call_id, Some(seq))),
            SessionUpdate::UsageUpdate(v) => {
                let mut payload = if let (Some(used), Some(size)) = (v.used, v.size) {
                    json!({"event": "context", "seq": seq, "used": used, "size": size})
                } else {
                    json!({"event": "usage_update", "seq": seq, "used": v.used, "size": v.size})
                };
                if let Some(cost) = v.raw.get("cost") {
                    payload["cost"] = redact::sanitize_json(cost).0;
                }
                if let Some(meta) = v.raw.get("_meta") {
                    payload["meta"] = redact::sanitize_json(meta).0;
                }
                Some(payload)
            }
            SessionUpdate::CurrentModeUpdate { current_mode_id } => Some(json!({
                "event": "current_mode_update",
                "seq": seq,
                "current_mode_id": current_mode_id,
            })),
            SessionUpdate::Other { kind, raw } => {
                let (safe, redacted_fields) = redact::sanitize_update(&raw, &kind);
                Some(json!({
                    "event": kind,
                    "seq": seq,
                    "redacted": !redacted_fields.is_empty(),
                    "redacted_fields": redacted_fields,
                    "update": safe,
                }))
            }
        };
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
    let mut completed = json!({"event":"turn_completed","stop_reason":response.stop_reason.as_str()});
    if let Some(usage) = response.usage {
        completed["usage"] = redact::sanitize_json(&usage.raw).0;
    }
    if let Some(meta) = response.meta {
        completed["meta"] = redact::sanitize_json(&serde_json::Value::Object(meta)).0;
    }
    emit(completed)?;
    if close {
        let closed = c.runtime.session_close(&SessionCloseRequest::new(&id))?;
        let mut ev = json!({"event":"session_closed"});
        if let Some(meta) = closed.meta {
            ev["meta"] = redact::sanitize_json(&serde_json::Value::Object(meta)).0;
        }
        emit(ev)?;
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

    let mut c = Connection::open_with_config(
        m,
        Config {
            timeout: limits.timeout,
            max_interleaved_messages: DEFAULT_MAX_UPDATES_PER_PHASE
                .saturating_add(DEFAULT_MAX_INTERLEAVED_MESSAGES),
            ..Config::default()
        },
    )?;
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
        let item = redact::sanitize_json(&event.to_json()).0;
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
fn options_state_fields(options: &AcpOptionsRuntime) -> (serde_json::Value, serde_json::Value, serde_json::Value) {
    let models = options
        .models()
        .map(super::acp_options::SessionModelState::to_json)
        .unwrap_or(serde_json::Value::Null);
    let modes = options
        .modes()
        .map(super::acp_options::SessionModeState::to_json)
        .unwrap_or(serde_json::Value::Null);
    let config_options = options
        .config_options()
        .map(|opts| {
            serde_json::Value::Array(
                opts.iter()
                    .map(super::acp_options::SessionConfigOption::to_json)
                    .collect(),
            )
        })
        .unwrap_or(serde_json::Value::Null);
    (models, modes, config_options)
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
    let (models, modes, config_options) = options_state_fields(&options);
    let out = json!({
        "session_id": id,
        "mode": target,
        "models": models,
        "modes": modes,
        "config_options": config_options,
        "meta": options.last_set_meta().cloned(),
        "readback_meta": options.last_readback_meta().cloned(),
    });
    Ok(Output::Json(redact::sanitize_json(&out).0))
}
fn model_args<const SET_MODEL: bool>() -> Vec<Arg> {
    let mut a = session_args();
    let model_help = if SET_MODEL {
        "Target model ID advertised in `models.availableModels` for session/set_model"
    } else {
        "Target model ID advertised in `configId=model` (see `acp session new` or `acp session commands`)"
    };
    a.extend([
        option("expect", "CURRENT")
            .help("Optional expected current model ID guard checked before switching"),
        option("model", "MODEL").required(true).help(model_help),
    ]);
    a
}
const fn model_contract<const SET_MODEL: bool>(path: &'static str) -> Contract {
    Contract {
        path,
        args: model_args::<SET_MODEL>,
        effect: Effect::Edit,
        response: Response::Json(Shape::Object(&[
            ("session_id", Shape::String),
            ("model", Shape::String),
            ("method", Shape::String),
            ("verified", Shape::Boolean),
            ("readback", Shape::String),
            ("thought_level", Shape::Nullable(&Shape::String)),
            ("models", Shape::Nullable(&SESSION_MODELS_SHAPE)),
            ("modes", Shape::Nullable(&SESSION_MODES_SHAPE)),
            (
                "config_options",
                Shape::Nullable(&SESSION_CONFIG_OPTIONS_SHAPE),
            ),
            ("meta", Shape::Nullable(&Shape::Object(&[]))),
            ("readback_meta", Shape::Nullable(&Shape::Object(&[]))),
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
    let thought_level = options
        .thought_level_option()
        .and_then(|view| view.current_level);
    let (models, modes, config_options) = options_state_fields(&options);
    let out = json!({
        "session_id": id,
        "model": target,
        "method": report.method.rpc_method(),
        "verified": true,
        "readback": readback,
        "thought_level": thought_level,
        "models": models,
        "modes": modes,
        "config_options": config_options,
        "meta": options.last_set_meta().cloned(),
        "readback_meta": options.last_readback_meta().cloned(),
    });
    Ok(Output::Json(redact::sanitize_json(&out).0))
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

    #[test]
    fn contracts_declare_all_emitted_fields() {
        let shape_keys = |name: &str| -> Vec<&'static str> {
            let b = BINDINGS.iter().find(|op| op.name == name).unwrap();
            let Response::Json(crate::core::contract::Shape::Object(fields)) =
                b.contract.unwrap().response
            else {
                panic!("expected Json(Object) for {name}");
            };
            fields.iter().map(|(k, _)| *k).collect()
        };

        let prompt_keys = shape_keys("acp.turn.prompt");
        for k in ["usage_updates", "settings", "session_state", "usage", "response_meta", "rpc_error", "updates", "turn_updates", "tool_calls", "omitted", "resume", "load"] {
            assert!(prompt_keys.contains(&k), "acp.turn.prompt missing {k}");
        }
        let load_keys = shape_keys("acp.session.load");
        for k in ["session_id", "project", "parent_id", "root_id", "agent_text", "tools", "user_text", "chunks", "replayed_updates", "updates", "ignored_other_notifications", "response", "limits", "truncated"] {
            assert!(load_keys.contains(&k), "acp.session.load missing {k}");
        }
        let new_keys = shape_keys("acp.session.new");
        for k in ["session_id", "project", "model", "mode", "models", "modes", "config_options", "meta", "extra"] {
            assert!(new_keys.contains(&k), "acp.session.new missing {k}");
        }
        let list_keys = shape_keys("acp.session.list");
        for k in ["project", "sessions", "excluded_count", "next_cursor", "meta"] {
            assert!(list_keys.contains(&k), "acp.session.list missing {k}");
        }
        let fork_keys = shape_keys("acp.session.fork");
        for k in ["session_id", "parent_id", "project", "model", "mode", "models", "modes", "config_options", "meta", "extra"] {
            assert!(fork_keys.contains(&k), "acp.session.fork missing {k}");
        }
        let steer_keys = shape_keys("acp.turn.steer");
        for k in ["usage", "steer_usage", "response_meta", "steer_response_meta", "settings", "session_state", "usage_updates", "updates", "pre_steer_text", "post_steer_text", "concurrent_text", "post_initial_reply_text", "steer_boundary", "turn_updates", "tool_calls", "omitted", "truncated", "truncation_reason"] {
            assert!(steer_keys.contains(&k), "acp.turn.steer missing {k}");
        }
        let mode_keys = shape_keys("acp.session.mode");
        for k in ["session_id", "mode", "models", "modes", "config_options", "meta", "readback_meta"] {
            assert!(mode_keys.contains(&k), "acp.session.mode missing {k}");
        }
        for name in ["acp.session.model", "acp.session.set-model"] {
            let keys = shape_keys(name);
            for k in ["session_id", "model", "method", "verified", "readback", "thought_level", "models", "modes", "config_options", "meta", "readback_meta"] {
                assert!(keys.contains(&k), "{name} missing {k}");
            }
        }
    }

    #[test]
    fn turn_start_supports_append_on_new_resume_load_and_conflicts_selectors() {
        let append_bindings = BINDINGS
            .iter()
            .filter(|op| op.name == "acp.system-prompt.append")
            .count();
        assert_eq!(append_bindings, 1, "acp.system-prompt.append must not be duplicated");

        let parser = BINDINGS
            .iter()
            .find(|op| op.name == "acp.turn.prompt")
            .unwrap()
            .contract
            .unwrap()
            .parser();
        parser.clone().debug_assert();

        let sid = "11111111-1111-4111-8111-111111111111";
        let pid = "22222222-2222-4222-8222-222222222222";
        for argv in [
            vec!["acp turn start", "--project", "/tmp/proj", "--text", "hi", "--append-system-prompt", "be concise"],
            vec!["acp turn start", "--project", "/tmp/proj", "--session", sid, "--text", "hi", "--append-system-prompt", "be concise"],
            vec!["acp turn start", "--project", "/tmp/proj", "--load-session", sid, "--text", "hi", "--append-system-prompt", "be concise"],
            vec!["acp turn start", "--project", "/tmp/proj", "--load-session", sid, "--parent", pid, "--text", "hi", "--append-system-prompt", "be concise"],
        ] {
            assert!(
                parser.clone().try_get_matches_from(&argv).is_ok(),
                "expected acceptance for {argv:?}"
            );
        }

        for bad in [
            vec!["acp turn start", "--project", "/tmp/proj", "--session", sid, "--load-session", pid, "--text", "hi"],
            vec!["acp turn start", "--project", "/tmp/proj", "--load-session", sid, "--parent", pid, "--brain", "/tmp/brain", "--text", "hi"],
        ] {
            assert!(
                parser.clone().try_get_matches_from(&bad).is_err(),
                "expected rejection for {bad:?}"
            );
        }
    }

    #[test]
    fn parent_help_distinguishes_snapshot_commands_from_turn_start() {
        let render_help = |name: &str| -> String {
            let b = BINDINGS.iter().find(|op| op.name == name).unwrap();
            let mut cmd = b.contract.unwrap().parser();
            let mut buf = Vec::new();
            cmd.write_long_help(&mut buf).unwrap();
            String::from_utf8(buf).unwrap()
        };

        for name in ["acp.session.load", "acp.session.fork"] {
            let help = render_help(name);
            assert!(
                help.contains("partial snapshots of running children"),
                "{name} help missing partial snapshot note: {help}"
            );
        }
        let turn_help = render_help("acp.turn.prompt");
        assert!(
            turn_help.contains("when targeting a completed child"),
            "acp.turn.prompt help must keep completed child restriction: {turn_help}"
        );
        assert!(
            !turn_help.contains("partial snapshots"),
            "acp.turn.prompt help must not advertise partial snapshots: {turn_help}"
        );
    }
}
