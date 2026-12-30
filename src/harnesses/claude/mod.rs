pub use bindings::transcript::history;
pub(super) use bindings::transcript::message_file;
mod bindings;
mod interfaces;
use crate::core::{Binding, Result, Target};
use bindings::{launch, session};
use interfaces::native::capture as native;

pub const NAME: &str = "claude";
pub(super) const REQUIREMENT: &str = env!("CLAUDE_REQUIREMENT");
pub const HELP: &str = launch::HELP;
pub const PRINT_SUPERVISOR: crate::core::supervisor::SupervisorSpec =
    crate::core::supervisor::SupervisorSpec {
        internal_arg: "__internal-claude-print-supervisor",
        program: NAME,
    };

use crate::core::Interface;
pub const INTERFACES: &[Interface] = &[
    Interface::new(
        "cli",
        &[
            &[
                bindings::agents::BINDING,
                session::LOGS,
                session::ATTACH,
                session::STOP,
                launch::LAUNCH,
            ],
            bindings::agents::CONTROLS,
            launch::CONTROLS,
            bindings::print::BINDINGS,
            bindings::print::CONTROLS,
            bindings::plugins::BINDINGS,
            bindings::settings::BINDINGS,
            bindings::administration::BINDINGS,
        ],
    )
    .about("Launch sessions, run prompts, manage plugins and settings"),
    Interface::new(
        "stream-json",
        &[
            &[bindings::quota::BINDING],
            bindings::query::STREAM,
        ],
    )
    .about("Emit stream-json control requests and read quota usage"),
    Interface::new(
        "registry",
        &[&[
            bindings::discover::DISCOVER,
            bindings::discover::PEER_FEATURES,
        ]],
    )
    .about("Discover registered sessions and advertised peer features"),
    Interface::new("process", &[&[bindings::discover::TERMINATE]])
        .about("Terminate idle interactive Claude processes"),
    Interface::new("config", &[bindings::mcp::BINDINGS])
        .about("Read redacted local MCP server configuration"),
    Interface::new("sdk", &[session::BINDINGS, bindings::query::SDK])
        .about("Run SDK queries and read persisted session transcripts"),
    Interface::new("transcript", &[bindings::transcript::BINDINGS])
        .about("Read persisted message lineage, transcripts and turn settings"),
];

pub fn installed() -> Result<String> {
    let raw = native(&["--version"])?;
    let line = raw.trim();
    if line.is_empty() {
        return Err("Claude returned no version".into());
    }
    let version = line.strip_suffix(" (Claude Code)").unwrap_or(line).trim_end();
    if line.contains(['\n', '\r']) || version.contains(char::is_whitespace) {
        return Err("Claude returned an unrecognized version".into());
    }
    Ok(version.to_owned())
}

pub use bindings::launch::annotate;

pub(super) fn execute(
    op: &Binding,
    inputs: &crate::core::Inputs,
    streams: &mut crate::core::Streams<'_>,
) -> Result<super::Execution> {
    let local_history = op.namespace() == "transcript"
        && matches!(op.name, "session.index" | "session.text");
    if op.namespace() != "sdk" && !local_history {
        let version = installed()?;
        crate::compatibility::check(REQUIREMENT, &version, "unsupported Claude revision")?;
    }
    let output = match *op.target {
        Target::Session { handle, include_stopped, accepts } => {
            let id = inputs.text("ID").ok_or("expected one session id")?;
            let row = session::one(id, include_stopped)?;
            if !accepts(&row) {
                return Err("unsupported instance state".into());
            }
            handle(id, row)
        }
        Target::Call(handle) => {
            if op.namespace() == "sdk" {
                let dir = inputs.text("sdk").ok_or("missing SDK directory")?;
                if !interfaces::sdk::available(dir) {
                    return Err("Node or pinned SDK unavailable".into());
                }
            }
            handle(inputs)
        }
        Target::WithStreams(handle) => handle(inputs, streams),
        Target::Socket(_) => unreachable!("no Claude socket bindings"),
    };
    Ok(super::Execution { result: output })
}
