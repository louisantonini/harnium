pub(super) use bindings::subagents::message_file;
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

use crate::core::{
    Binding, Result, Target,
    process::capture,
};
use bindings::{acp, extensions, launch, models, print, session};

pub const NAME: &str = "antigravity";
pub const TARGET: &str = interfaces::acp::ANTIGRAVITY_REQUIREMENT;
pub const HELP: &str = "Antigravity CLI (agy). ACP commands start a disposable stdio server. Session targets are scoped to a canonical project directory. A saved session ID does not identify a running TUI.";
use crate::core::Interface;
pub const INTERFACES: &[Interface] = &[
    Interface::new(
        "cli",
        &[
            launch::BINDINGS,
            print::BINDINGS,
            session::BINDINGS,
            extensions::BINDINGS,
            models::BINDINGS,
        ],
    )
    .about("Launch AGY, run prompts, list models and plugins"),
    Interface::new("extensions", &[&[bindings::skills::DISCOVER]])
        .about("Discover workspace skills known to Antigravity"),
    Interface::new("hooks", &[bindings::subagents::HOOKS])
        .about("Filter AGY hook payloads into subagent events"),
    Interface::new("hook-config", &[bindings::hooks::BINDINGS])
        .about("Create workspace hook configuration files"),
    Interface::new(
        "conversation",
        &[
            bindings::conversation::BINDINGS,
            bindings::subagents::BINDINGS,
        ],
    )
    .about("Read scoped parent and subagent transcripts and mailboxes"),
    Interface::new(
        "process",
        &[&[
            bindings::instances::DISCOVER,
            bindings::instances::TERMINATE,
        ]],
    )
    .about("List and terminate local Antigravity processes"),
    Interface::new(
        "acp",
        &[acp::BINDINGS, bindings::acp_permission_prompt::BINDINGS],
    )
    .about("Run ACP sessions, turns, steering and approvals"),
];

pub(super) fn installed() -> Result<String> {
    Ok(capture("agy", &["--version"])?.trim().to_owned())
}
pub(super) fn execute(
    op: &Binding,
    inputs: &crate::core::Inputs,
    streams: &mut crate::core::Streams<'_>,
) -> Result<super::Execution> {
    let version = installed().and_then(|v| {
        crate::compatibility::check(TARGET, &v, "unsupported Antigravity version").map_err(Into::into)
    });
    if let Err(error) = version {
        return Ok(super::Execution { result: Err(error) });
    }
    let output = match *op.target {
        Target::Call(f) => f(inputs),
        Target::WithStreams(f) => f(inputs, streams),
        _ => Err("unsupported target".into()),
    };
    Ok(super::Execution { result: output })
}
