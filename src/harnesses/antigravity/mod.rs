mod bindings {
    pub mod acp;
    #[allow(dead_code)]
    pub mod acp_cancel;
    #[allow(dead_code)]
    pub mod acp_fork;
    #[allow(dead_code)]
    pub mod acp_options;
    #[allow(dead_code)]
    pub mod acp_permission;
    pub mod acp_permission_prompt;
    #[allow(dead_code)]
    pub mod acp_session;
    pub mod acp_stream;
    #[allow(dead_code)]
    pub mod acp_turn;
    pub mod conversation;
    pub mod extensions;
    pub mod hooks;
    pub mod instances;
    pub mod launch;
    pub mod models;
    pub mod print;
    pub mod session;
    pub mod skills;
    pub mod subagents;

    pub(super) fn valid_id(id: &str) -> bool {
        id.len() == 36
            && id.bytes().enumerate().all(|(i, b)| {
                if matches!(i, 8 | 13 | 18 | 23) {
                    b == b'-'
                } else {
                    b.is_ascii_hexdigit()
                }
            })
    }
}
#[allow(dead_code)]
pub mod acp_options_runtime;
#[allow(dead_code)]
pub mod acp_permission_client;
#[allow(dead_code)]
pub mod acp_runtime;
pub mod interfaces;

mod discovery;
use crate::core::{
    Binding, Output, Result, Target,
    contract::{Effect, Response},
    process::capture,
};
use bindings::{acp, extensions, launch, models, print, session};
use serde_json::json;

pub const NAME: &str = "antigravity";
pub const TARGET: &str = interfaces::acp::TARGET_ANTIGRAVITY_REVISION;
pub const HELP: &str = "Antigravity CLI (agy). ACP commands start a disposable stdio server. Session targets are scoped to a canonical project directory. A saved session ID does not identify a running TUI.";
use crate::core::{Interface, Revision};
pub const INTERFACES: &[Interface] = &[
    Interface::new("discovery", Revision::Unchecked, &[&[discovery::DISCOVERY]]),
    Interface::new(
        "cli",
        Revision::ExactCli(TARGET),
        &[
            launch::BINDINGS,
            print::BINDINGS,
            session::BINDINGS,
            extensions::BINDINGS,
            models::BINDINGS,
        ],
    )
    .about("Launch AGY, run prompts, list models and plugins"),
    Interface::new(
        "extensions",
        Revision::ExactCli(TARGET),
        &[&[bindings::skills::DISCOVER]],
    )
    .about("Discover workspace skills known to Antigravity"),
    Interface::new(
        "hooks",
        Revision::ExactCli(TARGET),
        &[bindings::subagents::HOOKS],
    )
    .about("Filter AGY hook payloads into subagent events"),
    Interface::new(
        "hook-config",
        Revision::ExactCli(TARGET),
        &[bindings::hooks::BINDINGS],
    )
    .about("Create workspace hook configuration files"),
    Interface::new(
        "conversation",
        Revision::ExactCli(TARGET),
        &[
            bindings::conversation::BINDINGS,
            bindings::subagents::BINDINGS,
        ],
    )
    .about("Read scoped parent and subagent transcripts and mailboxes"),
    Interface::new(
        "process",
        Revision::ExactCli(TARGET),
        &[&[
            bindings::instances::DISCOVER,
            bindings::instances::TERMINATE,
        ]],
    )
    .about("List and terminate local Antigravity processes"),
    Interface::new(
        "acp",
        Revision::ExactCli(TARGET),
        &[acp::BINDINGS, bindings::acp_permission_prompt::BINDINGS],
    )
    .about("Run ACP sessions, turns, steering and approvals"),
];

fn installed() -> Result<String> {
    Ok(capture("agy", &["--version"])?.trim().to_owned())
}
pub fn execute(
    interface: &Interface,
    op: &Binding,
    args: &[String],
    trace: Option<Box<dyn std::io::Write>>,
    matches: Option<&clap::ArgMatches>,
) -> Result<Output> {
    let route = op.implementation;
    let spec = op.contract.ok_or("missing contract")?;
    let result: Result<Output> = (|| {
        interface
            .revision
            .check_cli(installed, "unsupported Antigravity revision")?;
        let output = match route.target {
            Target::Global(f) => f(args)?,
            Target::Library(f) => f(matches.ok_or("missing arguments")?)?,
            _ => return Err("unsupported target".into()),
        };
        match (&output, spec.response) {
            (Output::Json(v), Response::Json(shape)) if shape.accepts(v) => Ok(output),
            (Output::Streamed, Response::Stream(_)) => Ok(output),
            (Output::Exec(_), Response::Native(_)) => Ok(output),
            _ => Err("unexpected Antigravity response".into()),
        }
    })();
    let outcome = match &result {
        Err(_) => "unknown",
        Ok(Output::Exec(_)) => "handoff_requested",
        Ok(Output::Streamed) => "streamed",
        Ok(_) if matches!(spec.effect, Effect::Read | Effect::Observe) => "observed",
        Ok(_) => "confirmed",
    };
    let mut meta = json!({"harness":NAME,"namespace":interface.name,"binding":op.name,"implementation":route.id,"outcome":outcome});
    if result.is_ok()
        && let Some(m) = matches
    {
        let controls = op.controls(interface.bindings(), m);
        if !controls.is_empty()
            || interface
                .bindings()
                .any(|entry| entry.parent == Some(spec.path))
        {
            meta["controls"] = json!(controls);
        }
    }
    if let Some(mut out) = trace {
        out.write_all(format!("{meta}\n").as_bytes())?;
    }
    Ok(match result? {
        Output::Json(v) => Output::Json(json!({"meta":meta,"result":v})),
        other => other,
    })
}
