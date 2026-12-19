mod capabilities;
mod coverage;
mod interfaces;

use crate::core::{Implementation, Operation, Output, Result, Target};
use interfaces::native::capture as native;

pub const NAME: &str = "codex";
pub const TARGET: &str = "0.179.0";
pub const HELP: &str = "Target revision: Codex CLI 0.179.0.\nUse launch for an interactive session or exec for a non-interactive request. Use instance list to find local processes. Live control requires an explicit App Server socket. See capabilities for route requirements and verification scope.";

pub const GROUPS: &[(&str, &[Operation])] = &[
    ("adapter", &[coverage::CAPABILITIES]),
    ("launch", &[capabilities::launch::LAUNCH]),
    ("launch", capabilities::launch::CONTROLS),
    ("launch", &[capabilities::exec::EXEC]),
    ("launch", capabilities::exec::CONTROLS),
    ("launch", capabilities::launch::INVENTORY),
    ("protocol", capabilities::protocol::INVENTORY),
    ("protocol", capabilities::account::INVENTORY),
    ("protocol", capabilities::models::INVENTORY),
    ("protocol", capabilities::collaboration_modes::INVENTORY),
    ("protocol", capabilities::rate_limits::INVENTORY),
    ("protocol", capabilities::mcp::INVENTORY),
    ("protocol", capabilities::skills::INVENTORY),
    ("protocol", capabilities::turn::INVENTORY),
    ("protocol", capabilities::turn_start::OPERATIONS),
    ("protocol", capabilities::status::OPERATIONS),
    ("protocol", capabilities::events::OPERATIONS),
    ("protocol", capabilities::decisions::INVENTORY),
    ("protocol", capabilities::permissions::OPERATIONS),
    ("protocol", capabilities::user_input::INVENTORY),
    ("hooks", capabilities::hooks::INVENTORY),
    ("session", capabilities::session_read::INVENTORY),
    ("session", capabilities::history::INVENTORY),
    ("session", capabilities::daemon::OPERATIONS),
    ("session", capabilities::token_usage::OPERATIONS),
    ("session", capabilities::compact::OPERATIONS),
    ("session", capabilities::background_terminals::OPERATIONS),
    ("session", capabilities::switch_model::OPERATIONS),
    ("session", capabilities::session::INVENTORY),
    ("instance", capabilities::instances::OPERATIONS),
    ("interactive", capabilities::interactive::INVENTORY),
    ("subagents", capabilities::subagents::INVENTORY),
];

pub(crate) fn parameter_command(op: &Operation) -> Option<&'static str> {
    op.parameter?;
    if op.name.starts_with("launch.exec.") {
        Some("exec")
    } else {
        Some("launch")
    }
}

pub fn operations() -> impl Iterator<Item = &'static Operation> {
    // The shared CLI binds every exposed parameter in operations() to `launch`.
    // Keep non-launch parameters (such as `exec` instructions) in GROUPS for coverage/tracing,
    // while excluding them from operations() so `launch --help` only sees launch inputs.
    GROUPS.iter().flat_map(|(_, ops)| {
        ops.iter()
            .filter(|op| op.parameter.is_none() || parameter_command(op) == Some("launch"))
    })
}

pub fn parse_version(raw: &str) -> Result<String> {
    let mut parts = raw.split_whitespace();
    let version = match (parts.next(), parts.next(), parts.next()) {
        (Some("codex-cli" | "codex"), Some(version), None) | (Some(version), None, None)
            if version.as_bytes()[0].is_ascii_digit() =>
        {
            version
        }
        _ => return Err("Codex returned an unrecognized version".into()),
    };
    Ok(version.to_owned())
}

pub fn installed() -> Result<String> {
    parse_version(&native(&["--version"])?)
}

#[allow(dead_code)]
pub fn require_target_version(installed: &str) -> Result<()> {
    if installed == TARGET {
        Ok(())
    } else {
        Err(format!("unsupported Codex revision {installed} (expected {TARGET})").into())
    }
}

#[derive(Default)]
struct Access<'a> {
    installed: Option<&'a str>,
    socket: Option<bool>,
}

impl Access<'_> {
    fn eligible(&self, route: &Implementation) -> (Option<bool>, Option<&'static str>) {
        match route.target {
            Target::Global(_) => (Some(true), None),
            Target::Library(_) => match self.installed {
                Some(v) if v == TARGET => (Some(true), None),
                Some(_) => (Some(false), Some("unsupported Codex revision")),
                None => (None, Some("installed Codex revision unknown")),
            },
            Target::Socket(_) => match (self.installed, self.socket) {
                (Some(v), _) if v != TARGET => (Some(false), Some("unsupported Codex revision")),
                (_, Some(true)) => (Some(true), None),
                (_, Some(false)) => (Some(false), Some("unavailable daemon socket")),
                _ => (
                    None,
                    Some("requires an explicit local daemon --socket PATH"),
                ),
            },
            Target::Session { .. } => {
                if self.installed.is_some_and(|v| v != TARGET) {
                    (Some(false), Some("unsupported Codex revision"))
                } else {
                    (None, Some("requires an implemented Codex runtime target"))
                }
            }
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
    let mut version = None;
    let mut daemon_client = None;
    let selected = op.select(|route| {
        let mut access = Access::default();
        match route.target {
            Target::Global(_) => {}
            Target::Socket(selector) => {
                let parsed = matches.ok_or("missing daemon options")?;
                if capabilities::turn::handles(selector) {
                    capabilities::turn::validate_args(selector, parsed)?;
                } else if capabilities::turn_start::handles(selector) {
                    capabilities::turn_start::validate_args(selector, parsed)?;
                } else if capabilities::compact::handles(selector) {
                    capabilities::compact::validate_args(selector, parsed)?;
                } else if capabilities::user_input::handles(selector) {
                    capabilities::user_input::validate_args(selector, parsed)?;
                } else if capabilities::decisions::handles(selector) {
                    capabilities::decisions::validate_args(selector, parsed)?;
                } else if capabilities::permissions::handles(selector) {
                    capabilities::permissions::validate_args(selector, parsed)?;
                } else if capabilities::status::handles(selector) {
                    capabilities::status::validate_args(selector, parsed)?;
                } else if capabilities::events::handles(selector) {
                    capabilities::events::validate_args(selector, parsed)?;
                } else if capabilities::token_usage::handles(selector) {
                    capabilities::token_usage::validate_args(selector, parsed)?;
                } else if capabilities::subagents::activity::handles(selector) {
                    capabilities::subagents::activity::validate_args(selector, parsed)?;
                } else if capabilities::background_terminals::handles(selector) {
                    capabilities::background_terminals::validate_args(selector, parsed)?;
                } else if capabilities::switch_model::handles(selector) {
                    capabilities::switch_model::validate_args(selector, parsed)?;
                } else {
                    capabilities::daemon::parse_query(parsed)?;
                }
                let home = capabilities::daemon::home_target(parsed)?;
                let discovered = home
                    .as_ref()
                    .map(|dir| dir.join("app-server-control/app-server-control.sock"));
                let socket = match &discovered {
                    Some(path) => path.to_str().ok_or("non-UTF8 Codex home")?,
                    None => parsed
                        .get_one::<String>("socket")
                        .ok_or("expected --socket PATH")?,
                };
                if version.is_none() {
                    version = Some(installed()?);
                }
                access.installed = version.as_deref();
                if access.installed == Some(TARGET) {
                    let mut config = interfaces::daemon::Config::default();
                    if capabilities::events::handles(selector)
                        || capabilities::token_usage::handles(selector)
                        || capabilities::subagents::activity::handles(selector)
                        || capabilities::user_input::handles(selector)
                        || capabilities::decisions::handles(selector)
                        || capabilities::permissions::handles(selector)
                    {
                        config.server_request_policy =
                            interfaces::daemon::ServerRequestPolicy::PassiveAbort;
                    }
                    if capabilities::background_terminals::handles(selector)
                        || capabilities::switch_model::handles(selector)
                    {
                        config.experimental_api = true;
                    }
                    let client = interfaces::daemon::DaemonClient::connect(socket, config)?;
                    if let Some(home) = home
                        && std::path::Path::new(&client.initialize_response().codex_home)
                            .canonicalize()?
                            != home
                    {
                        return Err("daemon identity does not match --codex-home".into());
                    }
                    daemon_client = Some(client);
                    access.socket = Some(true);
                }
            }
            Target::Library(_) | Target::Session { .. } => {
                if version.is_none() {
                    version = Some(installed()?);
                }
                access.installed = version.as_deref();
            }
        }
        let (ok, reason) = access.eligible(route);
        ok.ok_or_else(|| reason.unwrap_or("eligibility unknown").into())
    })?;
    let outcome = match selected.target {
        Target::Global(handle) => handle(args),
        Target::Library(handle) => handle(matches.ok_or("missing library options")?),
        Target::Socket(selector) => {
            let mut client = daemon_client.ok_or("missing daemon connection")?;
            let parsed = matches.ok_or("missing daemon options")?;
            let result = if capabilities::turn::handles(selector) {
                capabilities::turn::execute(&mut client, selector, parsed)
            } else if capabilities::turn_start::handles(selector) {
                capabilities::turn_start::execute(&mut client, selector, parsed)
            } else if capabilities::compact::handles(selector) {
                capabilities::compact::execute(&mut client, selector, parsed)
            } else if capabilities::user_input::handles(selector) {
                capabilities::user_input::execute(&mut client, selector, parsed)
            } else if capabilities::decisions::handles(selector) {
                capabilities::decisions::execute(&mut client, selector, parsed)
            } else if capabilities::permissions::handles(selector) {
                capabilities::permissions::execute(&mut client, selector, parsed)
            } else if capabilities::status::handles(selector) {
                capabilities::status::execute(&mut client, selector, parsed)
            } else if capabilities::events::handles(selector) {
                capabilities::events::execute(&mut client, selector, parsed)
            } else if capabilities::token_usage::handles(selector) {
                capabilities::token_usage::execute(&mut client, selector, parsed)
            } else if capabilities::subagents::activity::handles(selector) {
                capabilities::subagents::activity::execute(&mut client, selector, parsed)
            } else if capabilities::background_terminals::handles(selector) {
                capabilities::background_terminals::execute(&mut client, selector, parsed)
            } else if capabilities::switch_model::handles(selector) {
                capabilities::switch_model::execute(&mut client, selector, parsed)
            } else {
                capabilities::daemon::execute(&mut client, selector, parsed)
            };
            client.close();
            result
        }
        Target::Session { .. } => Err("runtime target is not implemented for codex".into()),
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
            _ => "observed",
        },
        Ok(Output::Exec(_)) => "handoff_requested",
        Err(_) => "unknown",
    };
    let meta = serde_json::json!({"harness":NAME,"capability":op.name,"implementation":selected.id,"outcome":status});
    if let Some(mut trace) = trace {
        let mut receipt = meta.clone();
        if op.name == capabilities::launch::LAUNCH.name && outcome.is_ok() {
            capabilities::launch::annotate(&mut receipt, args)?;
        } else if op.name == capabilities::exec::EXEC.name && outcome.is_ok() {
            capabilities::exec::annotate(&mut receipt, args)?;
        }
        // Concurrent clients can append to the same trace. Keep the newline with the JSON.
        trace.write_all(format!("{receipt}\n").as_bytes())?;
    }
    Ok(match outcome? {
        Output::Json(value) => Output::Json(serde_json::json!({"meta":meta,"result":value})),
        native => native,
    })
}
