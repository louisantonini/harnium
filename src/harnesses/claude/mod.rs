mod bindings;
mod discovery;
mod interfaces;
use crate::core::{Binding, Implementation, Output, Result, Target};
use bindings::{launch, session};
use interfaces::{inspector, native::capture as native};

pub const NAME: &str = "claude";
const TARGET: &str = env!("CLAUDE_REVISION");
pub const HELP: &str = launch::HELP;
pub const PRINT_SUPERVISOR: crate::core::supervisor::SupervisorSpec =
    crate::core::supervisor::SupervisorSpec {
        internal_arg: "__internal-claude-print-supervisor",
        program: NAME,
    };

use crate::core::{Interface, Revision};
const RUNTIME_REVISION: Revision = Revision::ExactCli(TARGET);
pub const INTERFACES: &[Interface] = &[
    Interface::new("discovery", Revision::Unchecked, &[&[discovery::DISCOVERY]]),
    Interface::new(
        "cli",
        Revision::Unchecked,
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
        Revision::ExactCli(TARGET),
        &[
            &[bindings::conversation::quota::BINDING],
            bindings::query::STREAM,
        ],
    )
    .about("Emit stream-json control requests and read quota usage"),
    Interface::new(
        "runtime",
        RUNTIME_REVISION,
        &[
            bindings::conversation::BINDINGS,
            bindings::approval::BINDINGS,
            bindings::steer::BINDINGS,
        ],
    )
    .about("Inspect and steer live sessions, approvals and turns"),
    Interface::new(
        "registry",
        Revision::Unchecked,
        &[&[
            bindings::discover::DISCOVER,
            bindings::discover::PEER_FEATURES,
        ]],
    )
    .about("Discover registered sessions and advertised peer features"),
    Interface::new(
        "process",
        Revision::ExactCli(TARGET),
        &[&[bindings::discover::TERMINATE]],
    )
    .about("Terminate idle interactive Claude processes"),
    Interface::new("config", Revision::Unchecked, &[bindings::mcp::BINDINGS])
        .about("Read redacted local MCP server configuration"),
    Interface::new(
        "sdk",
        Revision::Package(interfaces::sdk::REVISION),
        &[session::BINDINGS, bindings::query::SDK],
    )
    .about("Run SDK queries and read persisted session transcripts"),
    Interface::new(
        "transcript",
        Revision::ExactCli(TARGET),
        &[bindings::transcript::BINDINGS],
    )
    .about("Read persisted message lineage, transcripts and turn settings"),
];

pub fn installed() -> Result<String> {
    Ok(native(&["--version"])?
        .split_whitespace()
        .next()
        .ok_or("Claude returned no version")?
        .to_owned())
}

fn resolve(args: &[String]) -> Result<(Option<serde_json::Value>, Option<&str>)> {
    let (row, rest) = match args {
        [flag, id, tail @ ..] if flag == "--instance" => {
            (Some(session::one(std::slice::from_ref(id), true)?), tail)
        }
        _ => (None, args),
    };
    let path = match rest {
        [] => None,
        [flag, path] if flag == "--socket" => Some(path.as_str()),
        _ => return Err("expected --instance ID or --socket PATH".into()),
    };
    if path.is_some()
        && row
            .as_ref()
            .is_some_and(|r| r["pid"].as_u64().is_none() || r["state"] == "stopped")
    {
        return Err("instance has no live process".into());
    }
    Ok((row, path))
}

#[derive(Default)]
struct Access<'a> {
    row: Option<&'a serde_json::Value>,
    socket: Option<bool>,
    sdk: Option<bool>,
}
impl Access<'_> {
    fn eligible(&self, route: &Implementation) -> (Option<bool>, Option<&'static str>) {
        match route.target {
            Target::Global(_) => (Some(true), None),
            Target::Library(_) => match self.sdk {
                None => (
                    None,
                    Some("supply --sdk PACKAGE_DIR to verify SDK availability"),
                ),
                Some(true) => (Some(true), None),
                Some(false) => (Some(false), Some("Node or pinned SDK unavailable")),
            },
            Target::Session { accepts, .. } => match self.row {
                None => (None, Some("requires an instance ID")),
                Some(row) if accepts(row) => (Some(true), None),
                _ => (Some(false), Some("unsupported instance state")),
            },
            Target::Socket(_) => match self.socket {
                Some(true) => (Some(true), None),
                Some(false) => (Some(false), Some("unavailable inspector")),
                _ => (None, Some("requires a compatible private socket")),
            },
        }
    }
}

#[cfg(test)]
pub fn dispatch(op: &Binding, args: &[String]) -> Result<Output> {
    execute(
        INTERFACES
            .iter()
            .find(|i| i.name == op.namespace())
            .unwrap(),
        op,
        args,
        None,
        None,
    )
}

pub fn execute(
    interface: &Interface,
    op: &Binding,
    args: &[String],
    trace: Option<Box<dyn std::io::Write>>,
    matches: Option<&clap::ArgMatches>,
) -> Result<Output> {
    interface
        .revision
        .check_cli(installed, "unsupported Claude revision")?;
    let mut selectors = Vec::new();
    if let Some(parsed) = matches {
        for key in ["instance", "socket", "sdk"] {
            if let Ok(Some(value)) = parsed.try_get_one::<String>(key) {
                selectors.extend([format!("--{key}"), value.to_owned()]);
            }
        }
    }
    let target_args = if matches.is_some() {
        selectors.as_slice()
    } else {
        args
    };
    let outcome = match op.implementation.target {
        Target::Session {
            handle,
            include_stopped,
            accepts,
        } => {
            let row = session::one(args, include_stopped)?;
            if !accepts(&row) {
                return Err("unsupported instance state".into());
            }
            handle(args, row)
        }
        Target::Library(handle) => {
            let options = matches.ok_or("missing SDK options")?;
            let dir = options
                .get_one::<String>("sdk")
                .ok_or("missing SDK directory")?;
            if !interfaces::sdk::available(dir) {
                return Err("Node or pinned SDK unavailable".into());
            }
            handle(options)
        }
        Target::Global(handle) => handle(args),
        Target::Socket(selector) => {
            let (target, path) = resolve(target_args)?;
            let path = path.ok_or("expected --socket PATH")?;
            if bindings::conversation::subagent::handles(op) {
                bindings::conversation::subagent::validate_request(
                    matches.ok_or("missing options")?,
                    target.as_ref(),
                )?;
            }
            let pid = target.as_ref().and_then(|r| r["pid"].as_u64());
            let mut connection = inspector::connect(path, pid)?;
            if op.name == bindings::conversation::interrupt::CANCEL.name {
                bindings::conversation::interrupt::execute(
                    &mut connection,
                    selector,
                    matches.ok_or("missing options")?,
                )
            } else if bindings::steer::handles(op) {
                bindings::steer::execute(
                    &mut connection,
                    op,
                    selector,
                    matches.ok_or("missing options")?,
                )
            } else if bindings::approval::handles(op) {
                bindings::approval::execute(
                    &mut connection,
                    op,
                    selector,
                    matches.ok_or("missing options")?,
                )
            } else if bindings::conversation::question::handles(op) {
                bindings::conversation::question::execute(
                    &mut connection,
                    op,
                    selector,
                    matches.ok_or("missing options")?,
                )
            } else if bindings::conversation::model::handles(op) {
                bindings::conversation::model::execute(
                    &mut connection,
                    op,
                    selector,
                    matches.ok_or("missing options")?,
                )
            } else if bindings::conversation::runtime::handles(op) {
                bindings::conversation::runtime::execute(&mut connection, op, selector)
            } else if bindings::conversation::subagent::handles(op) {
                bindings::conversation::subagent::execute(
                    &mut connection,
                    op,
                    selector,
                    matches.ok_or("missing options")?,
                    target.as_ref(),
                )
            } else if bindings::conversation::agent_details::handles(op) {
                bindings::conversation::agent_details::execute(
                    &mut connection,
                    op,
                    selector,
                    matches.ok_or("missing options")?,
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
                    matches.ok_or("missing options")?,
                )
            } else {
                connection.read(selector).map(Output::Json)
            }
        }
    };
    let outcome = outcome.and_then(|value| {
        use crate::core::contract::Response;
        match (op.contract.map(|c| c.response), &value) {
            (Some(Response::Json(shape)), Output::Json(result)) if shape.accepts(result) => {
                Ok(value)
            }
            (Some(Response::Stream(_)), Output::Streamed)
            | (Some(Response::Native(_)), Output::Exec(_))
            | (None, _) => Ok(value),
            _ => Err(format!("{} returned an unexpected response shape", op.name).into()),
        }
    });
    let status = match &outcome {
        Ok(Output::Streamed) => "streamed",
        Ok(Output::Json(_)) => match op.contract.map(|c| c.effect) {
            Some(crate::core::contract::Effect::Edit | crate::core::contract::Effect::Stop) => {
                "confirmed"
            }
            Some(crate::core::contract::Effect::Submit) => "dispatched",
            Some(crate::core::contract::Effect::Queue) => "queued",
            _ => "observed",
        },
        Ok(Output::Exec(_)) => "handoff_requested",
        Err(_) => "unknown",
    };
    let meta = serde_json::json!({"harness":NAME,"namespace":interface.name,"binding":op.name,"implementation":op.implementation.id,"outcome":status});
    if let Some(mut trace) = trace {
        let mut receipt = meta.clone();
        if op.command() == launch::LAUNCH.command() && outcome.is_ok() {
            launch::annotate(&mut receipt, matches.ok_or("missing arguments")?);
        } else if outcome.is_ok()
            && interface
                .bindings()
                .any(|b| b.parameter.is_some() && b.command() == op.command())
        {
            receipt["controls"] = serde_json::json!(
                op.controls(interface.bindings(), matches.ok_or("missing arguments")?,)
            );
        }
        // Concurrent clients can append to the same trace. Keep the newline with the JSON.
        trace.write_all(format!("{receipt}\n").as_bytes())?;
    }
    Ok(match outcome? {
        Output::Json(value) => Output::Json(serde_json::json!({"meta":meta,"result":value})),
        native => native,
    })
}
