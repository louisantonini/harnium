#[macro_use]
mod interfaces;
mod capabilities;
mod coverage;
use crate::core::{Implementation, Operation, Output, Result, Target};
use capabilities::{launch, session};
use interfaces::{inspector, native::capture as native};

pub const NAME: &str = "claude";
const TARGET: &str = "2.1.332";
pub const HELP: &str = launch::HELP;

pub const GROUPS: &[(&str, &[Operation])] = &[
    ("adapter", &[coverage::CAPABILITIES]),
    (
        "session",
        &[
            session::LIST,
            session::INSPECT,
            session::LOGS,
            session::ATTACH,
            session::STOP,
            capabilities::discover::DISCOVER,
        ],
    ),
    ("launch", &[launch::LAUNCH]),
    ("launch", launch::CONTROLS),
    ("launch", capabilities::print::OPERATIONS),
    ("conversation", capabilities::conversation::OPERATIONS),
    ("conversation", capabilities::approval::OPERATIONS),
    ("conversation", capabilities::steer::OPERATIONS),
    ("hooks", capabilities::hooks::OPERATIONS),
    ("plugins", capabilities::plugins::INVENTORY),
    ("settings", capabilities::settings::INVENTORY),
    ("mcp", capabilities::mcp::INVENTORY),
    ("session", capabilities::session::INVENTORY),
    ("conversation", capabilities::conversation::INVENTORY),
    ("launch", capabilities::launch::INVENTORY),
    ("interactive", capabilities::interactive::INVENTORY),
    ("administration", capabilities::administration::INVENTORY),
];

pub fn operations() -> impl Iterator<Item = &'static Operation> {
    GROUPS.iter().flat_map(|(_, ops)| ops.iter())
}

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
    installed: Option<&'a str>,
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
            Target::Socket(_) => match (self.installed, self.socket) {
                (Some(v), _) if v != TARGET => (Some(false), Some("unsupported Claude revision")),
                (_, Some(true)) => (Some(true), None),
                (_, Some(false)) => (Some(false), Some("unavailable inspector")),
                _ => (None, Some("requires a compatible private socket")),
            },
        }
    }
}

#[cfg(test)]
pub fn dispatch(op: &Operation, args: &[String]) -> Result<Output> {
    execute(op, args, None, None)
}

pub fn execute(
    op: &Operation,
    args: &[String],
    trace: Option<Box<dyn std::io::Write>>,
    matches: Option<&clap::ArgMatches>,
) -> Result<Output> {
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
    let mut rows = [None, None];
    let mut version = None;
    let mut connection = None;
    let selected = op.require(|route| {
        let mut access = Access::default();
        match route.target {
            Target::Session {
                include_stopped, ..
            } => {
                let row = &mut rows[usize::from(include_stopped)];
                if row.is_none() {
                    *row = Some(session::one(args, include_stopped)?);
                }
                access.row = row.as_ref();
            }
            Target::Socket(_) => {
                let (target, path) = resolve(target_args)?;
                let path = path.ok_or("expected --socket PATH")?;
                let pid = target.as_ref().and_then(|r| r["pid"].as_u64());
                if version.is_none() {
                    version = Some(installed()?);
                }
                access.installed = version.as_deref();
                if access.installed == Some(TARGET) {
                    connection = Some(inspector::connect(path, pid)?);
                }
                access.socket = Some(true);
            }
            Target::Library(_) => {
                let dir = matches
                    .and_then(|m| m.get_one::<String>("sdk"))
                    .ok_or("missing SDK directory")?;
                access.sdk = Some(interfaces::sdk::available(dir));
            }
            Target::Global(_) => {}
        }
        let (ok, reason) = access.eligible(route);
        ok.ok_or_else(|| reason.unwrap_or("eligibility unknown").into())
    })?;
    let outcome = match selected.target {
        Target::Session {
            handle,
            include_stopped,
            ..
        } => handle(
            args,
            rows[usize::from(include_stopped)]
                .take()
                .ok_or("missing session")?,
        ),
        Target::Library(handle) => handle(matches.ok_or("missing SDK options")?),
        Target::Global(handle) if op.name == coverage::CAPABILITIES.name => handle(target_args),
        Target::Global(handle) => handle(args),
        Target::Socket(selector) => {
            let mut connection = connection.ok_or("missing inspector")?;
            if op.name == capabilities::conversation::interrupt::CANCEL.name {
                capabilities::conversation::interrupt::execute(
                    &mut connection,
                    selector,
                    matches.ok_or("missing options")?,
                )
            } else if capabilities::steer::handles(op) {
                capabilities::steer::execute(
                    &mut connection,
                    op,
                    selector,
                    matches.ok_or("missing options")?,
                )
            } else if capabilities::approval::handles(op) {
                capabilities::approval::execute(
                    &mut connection,
                    op,
                    selector,
                    matches.ok_or("missing options")?,
                )
            } else if capabilities::conversation::question::handles(op) {
                capabilities::conversation::question::execute(
                    &mut connection,
                    op,
                    selector,
                    matches.ok_or("missing options")?,
                )
            } else if capabilities::conversation::model::handles(op) {
                capabilities::conversation::model::execute(
                    &mut connection,
                    op,
                    selector,
                    matches.ok_or("missing options")?,
                )
            } else if capabilities::conversation::runtime::handles(op) {
                capabilities::conversation::runtime::execute(&mut connection, op, selector)
            } else if capabilities::conversation::agent_details::handles(op) {
                capabilities::conversation::agent_details::execute(
                    &mut connection,
                    op,
                    selector,
                    matches.ok_or("missing options")?,
                )
            } else if capabilities::conversation::account_usage::handles(op) {
                capabilities::conversation::account_usage::execute(&mut connection, selector)
            } else if capabilities::conversation::context::handles(op) {
                capabilities::conversation::context::execute(&mut connection, selector)
            } else if capabilities::conversation::permission_mode::handles(op) {
                capabilities::conversation::permission_mode::execute(&mut connection, selector)
            } else if let Some(contract) = op.contract
                && !matches!(contract.effect, crate::core::contract::Effect::Read)
            {
                capabilities::conversation::control::execute(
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
    let meta = serde_json::json!({"harness":NAME,"capability":op.name,"implementation":selected.id,"outcome":status});
    if let Some(mut trace) = trace {
        let mut receipt = meta.clone();
        if op.name == launch::LAUNCH.name && outcome.is_ok() {
            launch::annotate(&mut receipt, args)?;
        }
        // Concurrent clients can append to the same trace. Keep the newline with the JSON.
        trace.write_all(format!("{receipt}\n").as_bytes())?;
    }
    Ok(match outcome? {
        Output::Json(value) => Output::Json(serde_json::json!({"meta":meta,"result":value})),
        native => native,
    })
}
