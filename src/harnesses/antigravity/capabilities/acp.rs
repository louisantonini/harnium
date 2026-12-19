use crate::core::Operation;

const fn stdio(handler: fn(&ArgMatches) -> Result<Output>) -> Implementation {
    Implementation {
        id: "acp",
        interface: "ACP stdio",
        custom: false,
        target: Target::Library(handler),
        tested: None,
    }
    .tested_on(
        "1.5.31",
        "tests/antigravity_account.py",
        "authenticated disposable workspace, ACP stdio",
    )
}

pub const INVENTORY: &[Operation] = &[
    Operation::new(
        "acp.session.new",
        "Create an ACP session in a disposable connection. Empty sessions may not persist",
        "agy acp · session/new",
        &[stdio(create)],
    )
    .bind(Contract {
        path: "session new",
        args: project_args,
        effect: Effect::Edit,
        response: Response::Json(Shape::Object(&[("session_id", Shape::String)])),
    }),
    Operation::new(
        "acp.session.list",
        "List one page of stored sessions matching the exact project directory",
        "agy acp · session/list",
        &[stdio(list)],
    )
    .bind(Contract {
        path: "session list",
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
    Operation::new(
        "acp.session.load",
        "Load a session by ID and replay conversation updates",
        "agy acp · session/load · session/update",
        &[stdio(load)],
    )
    .bind(Contract {
        path: "session load",
        args: session_args,
        effect: Effect::Attach,
        response: Response::Json(Shape::Object(&[
            ("session_id", Shape::String),
            ("agent_text", Shape::String),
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
    Operation::discovered(
        "acp.session.resume",
        "Resume a session by ID without replaying history",
        "agy acp · initialize.agentCapabilities.sessionCapabilities.resume",
    ),
    Operation::new(
        "acp.session.fork",
        "Fork a session by ID",
        "agy acp · initialize.agentCapabilities.sessionCapabilities.fork",
        &[stdio(fork)],
    )
    .bind(Contract {
        path: "session fork",
        args: session_args,
        effect: Effect::Edit,
        response: Response::Json(Shape::Object(&[
            ("session_id", Shape::String),
            ("parent_id", Shape::String),
        ])),
    }),
    Operation::discovered(
        "acp.session.close",
        "Close the ACP session",
        "agy acp · session/close",
    ),
    Operation::new(
        "acp.session.mode",
        "Select the mode for the active ACP session",
        "agy acp · session/set_mode · session/update.current_mode_update",
        &[stdio(mode)],
    )
    .bind(Contract {
        path: "session mode",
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
    Operation::new(
        "acp.turn.prompt",
        "Submit a prompt and receive the turn stop reason",
        "agy acp · session/prompt",
        &[stdio(prompt)],
    )
    .bind(Contract {
        path: "turn start",
        args: || {
            let mut a = project_args();
            a.extend([
                option("session", "ID"),
                option("text", "TEXT").required(true),
            ]);
            a
        },
        effect: Effect::Submit,
        response: Response::Json(Shape::Object(&[
            ("session_id", Shape::String),
            ("stop_reason", Shape::String),
            ("text", Shape::String),
        ])),
    }),
    Operation::discovered(
        "acp.turn.text",
        "Receive assistant text chunks",
        "agy acp · session/update.agent_message_chunk",
    ),
    Operation::discovered(
        "acp.usage",
        "Observe session usage updates",
        "agy acp · session/update.usage_update",
    ),
    Operation::discovered(
        "acp.system-prompt.append",
        "Append session instructions through the Antigravity extension",
        "agy acp · initialize.agentCapabilities._meta.antigravity.systemPrompt.append",
    ),
];

use super::super::{
    acp_options_runtime::{AcpOptionsRuntime, ReadbackRequest, SetModeGuard},
    acp_runtime::AcpSessionRuntime,
    interfaces::acp::{Config, agy_acp_command},
};
use super::{
    acp_fork::{AcpForkWrapper, SessionForkRequest},
    acp_session::{
        SessionLoadRequest, SessionNewRequest, SessionResumeRequest, SessionUpdateKind,
        WorkspaceFilter,
    },
    acp_turn::{PromptRequest, TurnOutcome},
};
use crate::core::{Implementation, Output, Result, Target, contract::*};
use clap::{Arg, ArgMatches};
use serde_json::json;
use std::{collections::HashSet, path::Path, process::Command, time::Duration};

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
        let (ws, cmd, _dir) = workspace(m)?;
        let config = Config {
            timeout: if m.try_contains_id("text").unwrap_or(false) {
                Duration::from_secs(120)
            } else {
                Duration::from_secs(15)
            },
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
    Ok(Output::Json(json!({
        "session_id": loaded.session_id, "chunks": chunks,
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
fn prompt(m: &ArgMatches) -> Result<Output> {
    let text = arg(m, "text")?;
    let mut c = Connection::open(m)?;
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
    let turn = c.runtime.prompt(&PromptRequest::text(&id, text)?)?;
    let stop = match &turn.outcome {
        Some(TurnOutcome::Completed(v)) => v.stop_reason.as_str(),
        Some(TurnOutcome::Cancelled { .. }) => "cancelled",
        _ => return Err("ACP turn has no successful terminal result".into()),
    };
    Ok(Output::Json(
        json!({"session_id":id,"text":turn.live.agent_text,"stop_reason":stop}),
    ))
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
