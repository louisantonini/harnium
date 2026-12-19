use crate::core::Operation;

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
    Operation::new(
        "acp.session.resume",
        "Resume a session by ID without replaying history",
        "agy acp · initialize.agentCapabilities.sessionCapabilities.resume",
        &[stdio(prompt)],
    )
    .parameter("session"),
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
        "acp.session.model",
        "Select the model for the active ACP session on this connection with exact model validation and same-connection readback (connection-local; does not persist across new connections or change other sessions)",
        "agy acp · session/set_config_option · session/set_model",
        &[stdio_unverified(model)],
    )
    .bind(Contract {
        path: "session model",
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
    Operation::new(
        "acp.turn.prompt",
        "Submit a prompt and receive the turn stop reason (cancels own in-flight prompt via session/cancel on local SIGINT)",
        "agy acp · session/prompt · session/cancel",
        &[stdio(prompt)],
    )
    .bind(Contract {
        path: "turn start",
        args: || {
            let mut a = project_args();
            a.extend([
                option("session", "ID"),
                option("text", "TEXT").required(true),
                option("append-system-prompt", "INSTRUCTIONS").conflicts_with("session"),
                flag("include-context"),
                option("cancel-grace-ms", "MS"),
            ]);
            for op in INVENTORY {
                if let Some(name) = op.parameter {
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
    Operation::new(
        "acp.turn.cancel",
        "Cancel an in-flight prompt on our own ACP connection via local SIGINT (session/cancel)",
        "agy acp · session/cancel",
        &[stdio_unverified(prompt)],
    )
    .parameter("cancel-grace-ms"),
    Operation::new(
        "acp.turn.text",
        "Submit a prompt and stream assistant text chunks as NDJSON before completion",
        "agy acp · session/prompt · session/update.agent_message_chunk",
        &[stdio_scoped(
            stream_text,
            "authenticated disposable workspace, ACP stdio (newly submitted prompt stream)",
        )],
    )
    .bind(Contract {
        path: "turn stream",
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
    Operation::new(
        "acp.usage",
        "Observe session usage updates",
        "agy acp · session/update.usage_update",
        &[stdio(prompt)],
    )
    .parameter("include-context"),
    Operation::new(
        "acp.system-prompt.append",
        "Append session instructions through the Antigravity extension",
        "agy acp · initialize.agentCapabilities._meta.antigravity.systemPrompt.append",
        &[stdio(prompt)],
    )
    .parameter("append-system-prompt"),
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
    let cancel_config = match m.get_one::<String>("cancel-grace-ms") {
        Some(raw) => {
            let ms = raw
                .trim()
                .parse::<u64>()
                .map_err(|_| "invalid --cancel-grace-ms (expected positive integer milliseconds)")?;
            CancelConfig::from_grace_ms(ms)?
        }
        None => CancelConfig::default(),
    };
    let mut c = Connection::open(m)?;
    let id = if m.contains_id("session") {
        let id = arg(m, "session")?;
        c.require_session(id)?;
        c.runtime
            .session_resume(&SessionResumeRequest::new(id, c.ws.path()))?;
        id.to_owned()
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
        c.runtime.session_new(&request)?.session_id
    };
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
        "cancel_sent": report.cancel_sent,
        "cancel_confirmed": report.cancel_confirmed,
    })))
}
fn parse_optional_usize(m: &ArgMatches, k: &str) -> Result<Option<usize>> {
    match m.get_one::<String>(k) {
        None => Ok(None),
        Some(raw) => Ok(Some(
            raw.parse::<usize>()
                .map_err(|_| format!("invalid --{k}: expected non-negative integer"))?,
        )),
    }
}
fn parse_optional_u64(m: &ArgMatches, k: &str) -> Result<Option<u64>> {
    match m.get_one::<String>(k) {
        None => Ok(None),
        Some(raw) => Ok(Some(
            raw.parse::<u64>()
                .map_err(|_| format!("invalid --{k}: expected non-negative integer"))?,
        )),
    }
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
        AcpOptionsRuntime::load_session(
            &mut c.runtime,
            &SessionLoadRequest::new(id, c.ws.path()),
        )?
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
    fn session_model_contract_is_typed_and_truthfully_unverified() {
        let op = INVENTORY
            .iter()
            .find(|op| op.name == "acp.session.model")
            .expect("acp.session.model registered in INVENTORY");
        assert!(op.implemented());
        assert_eq!(op.implementations.len(), 1);
        assert_eq!(op.implementations[0].id, "acp");
        assert!(
            op.implementations[0].tested.is_none(),
            "synthetic-only model selection must not claim live verified evidence"
        );

        let spec = op.contract.expect("acp.session.model has contract");
        assert_eq!(spec.path, "session model");
        assert!(matches!(spec.effect, Effect::Edit));
        assert!(matches!(spec.response, Response::Json(_)));

        let parser = spec.parser();
        parser.clone().debug_assert();

        let matched = parser
            .clone()
            .try_get_matches_from([
                "model",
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
                "model",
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
                    "model",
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
