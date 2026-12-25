pub(super) use bindings::transcript::message_file;
mod bindings;
mod interfaces;
use crate::core::{Binding, Output, Result, Target};
use bindings::{launch, session};
use interfaces::{inspector, native::capture as native};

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
            &[bindings::conversation::quota::BINDING],
            bindings::query::STREAM,
        ],
    )
    .about("Emit stream-json control requests and read quota usage"),
    Interface::new(
        "runtime",
        &[
            bindings::conversation::BINDINGS,
            bindings::approval::BINDINGS,
            bindings::steer::BINDINGS,
        ],
    )
    .about("Inspect and steer live sessions, approvals and turns"),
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
    Ok(native(&["--version"])?
        .split_whitespace()
        .next()
        .ok_or("Claude returned no version")?
        .to_owned())
}

fn resolve(inputs: &crate::core::Inputs) -> Result<(Option<serde_json::Value>, &str)> {
    let row = inputs.text("instance").map(|id| session::one(id, true)).transpose()?;
    let path = inputs.text("socket").ok_or("expected --socket PATH")?;
    if row.as_ref().is_some_and(|r| r["pid"].as_u64().is_none() || r["state"] == "stopped") {
        return Err("instance has no live process".into());
    }
    Ok((row, path))
}

pub use bindings::launch::annotate;

pub(super) fn execute(
    op: &Binding,
    inputs: &crate::core::Inputs,
    streams: &mut crate::core::Streams<'_>,
) -> Result<super::Execution> {
    let observed_version = if op.namespace() == "sdk" {
        None
    } else {
        let version = installed()?;
        crate::compatibility::check(REQUIREMENT, &version, "unsupported Claude revision")?;
        Some(version)
    };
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
            if op.command() == launch::LAUNCH.command() {
                launch::launch_with_version(inputs, observed_version.as_deref()).map(Output::Exec)
            } else {
                handle(inputs)
            }
        }
        Target::WithStreams(handle) => handle(inputs, streams),
        Target::Socket(selector) => {
            let (target, path) = resolve(inputs)?;
            if bindings::conversation::subagent::handles(op) {
                bindings::conversation::subagent::validate_request(
                    inputs,
                    target.as_ref(),
                )?;
            }
            let pid = target.as_ref().and_then(|r| r["pid"].as_u64());
            let mut connection = inspector::connect(path, pid)?;
            if op.name == bindings::conversation::interrupt::CANCEL.name {
                bindings::conversation::interrupt::execute(
                    &mut connection,
                    selector,
                    inputs,
                )
            } else if bindings::steer::handles(op) {
                bindings::steer::execute(
                    &mut connection,
                    op,
                    selector,
                    inputs,
                )
            } else if bindings::approval::handles(op) {
                bindings::approval::execute(
                    &mut connection,
                    op,
                    selector,
                    inputs,
                )
            } else if bindings::conversation::question::handles(op) {
                bindings::conversation::question::execute(
                    &mut connection,
                    op,
                    selector,
                    inputs,
                )
            } else if bindings::conversation::model::handles(op) {
                bindings::conversation::model::execute(
                    &mut connection,
                    op,
                    selector,
                    inputs,
                )
            } else if bindings::conversation::runtime::handles(op) {
                bindings::conversation::runtime::execute(&mut connection, op, selector)
            } else if bindings::conversation::subagent::handles(op) {
                bindings::conversation::subagent::execute(
                    &mut connection,
                    op,
                    selector,
                    inputs,
                    target.as_ref(),
                )
            } else if bindings::conversation::agent_details::handles(op) {
                bindings::conversation::agent_details::execute(
                    &mut connection,
                    op,
                    selector,
                    inputs,
                )
            } else if bindings::conversation::account_usage::handles(op) {
                bindings::conversation::account_usage::execute(&mut connection, selector)
            } else if bindings::conversation::context::handles(op) {
                bindings::conversation::context::execute(&mut connection, selector)
            } else if bindings::conversation::permission_mode::handles(op) {
                bindings::conversation::permission_mode::execute(&mut connection, selector)
            } else if let Some(contract) = op.contract
                && !matches!(contract.effect, crate::core::contract::Effect::Read)
            {
                bindings::conversation::control::execute(
                    &mut connection,
                    op,
                    selector,
                    inputs,
                    streams,
                )
            } else {
                connection.read(selector).map(Output::Json)
            }
        }
    };
    Ok(super::Execution { result: output })
}
