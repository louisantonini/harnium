mod bindings;
mod discovery;
mod interfaces;

use crate::core::{Binding, Implementation, Output, Result, Target};
use interfaces::native::capture as native;

pub const NAME: &str = "codex";
pub const TARGET: &str = "0.179.0";
pub const HELP: &str = "Target revision: Codex CLI 0.179.0.\nUse cli launch for an interactive session or cli exec for a non-interactive request. Use process instance list to find local processes. Live control requires an explicit App Server socket. See bindings for interface requirements and availability.";

use crate::core::Interface;
pub const INTERFACES: &[Interface] = &[
    Interface::new("adapter", &[&[discovery::DISCOVERY]]),
    Interface::new(
        "cli",
        &[
            &[bindings::launch::LAUNCH],
            bindings::launch::CONTROLS,
            &[bindings::exec::EXEC],
            bindings::exec::CONTROLS,
        ],
    ),
    Interface::new(
        "app-server",
        &[
            bindings::account::BINDINGS,
            bindings::models::BINDINGS,
            bindings::collaboration_modes::BINDINGS,
            bindings::rate_limits::BINDINGS,
            bindings::mcp::BINDINGS,
            bindings::skills::BINDINGS,
            bindings::turn::BINDINGS,
            bindings::turn_start::BINDINGS,
            bindings::status::BINDINGS,
            bindings::events::BINDINGS,
            bindings::decisions::BINDINGS,
            bindings::permissions::BINDINGS,
            bindings::user_input::BINDINGS,
            bindings::hooks::BINDINGS,
            bindings::session_read::BINDINGS,
            bindings::history::BINDINGS,
            bindings::daemon::BINDINGS,
            bindings::token_usage::BINDINGS,
            bindings::compact::BINDINGS,
            bindings::background_terminals::BINDINGS,
            bindings::switch_model::BINDINGS,
            bindings::subagents::BINDINGS,
        ],
    ),
    Interface::new("process", &[bindings::instances::BINDINGS]),
];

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

pub fn execute(
    interface: &Interface,
    op: &Binding,
    args: &[String],
    trace: Option<Box<dyn std::io::Write>>,
    matches: Option<&clap::ArgMatches>,
) -> Result<Output> {
    let outcome = match op.implementation.target {
        Target::Global(handle) => handle(args),
        Target::Library(handle) => {
            require_target_version(&installed()?)?;
            handle(matches.ok_or("missing library options")?)
        }
        Target::Socket(selector) => {
            let parsed = matches.ok_or("missing daemon options")?;
            if bindings::turn::handles(selector) {
                bindings::turn::validate_args(selector, parsed)?;
            } else if bindings::turn_start::handles(selector) {
                bindings::turn_start::validate_args(selector, parsed)?;
            } else if bindings::compact::handles(selector) {
                bindings::compact::validate_args(selector, parsed)?;
            } else if bindings::user_input::handles(selector) {
                bindings::user_input::validate_args(selector, parsed)?;
            } else if bindings::decisions::handles(selector) {
                bindings::decisions::validate_args(selector, parsed)?;
            } else if bindings::permissions::handles(selector) {
                bindings::permissions::validate_args(selector, parsed)?;
            } else if bindings::status::handles(selector) {
                bindings::status::validate_args(selector, parsed)?;
            } else if bindings::events::handles(selector) {
                bindings::events::validate_args(selector, parsed)?;
            } else if bindings::token_usage::handles(selector) {
                bindings::token_usage::validate_args(selector, parsed)?;
            } else if bindings::subagents::activity::handles(selector) {
                bindings::subagents::activity::validate_args(selector, parsed)?;
            } else if bindings::background_terminals::handles(selector) {
                bindings::background_terminals::validate_args(selector, parsed)?;
            } else if bindings::switch_model::handles(selector) {
                bindings::switch_model::validate_args(selector, parsed)?;
            } else {
                bindings::daemon::parse_query(parsed)?;
            }
            let home = bindings::daemon::home_target(parsed)?;
            let discovered = home
                .as_ref()
                .map(|dir| dir.join("app-server-control/app-server-control.sock"));
            let socket = match &discovered {
                Some(path) => path.to_str().ok_or("non-UTF8 Codex home")?,
                None => parsed
                    .get_one::<String>("socket")
                    .ok_or("expected --socket PATH")?,
            };
            require_target_version(&installed()?)?;
            let mut config = interfaces::daemon::Config::default();
            if bindings::events::handles(selector)
                || bindings::token_usage::handles(selector)
                || bindings::subagents::activity::handles(selector)
                || bindings::user_input::handles(selector)
                || bindings::decisions::handles(selector)
                || bindings::permissions::handles(selector)
            {
                config.server_request_policy =
                    interfaces::daemon::ServerRequestPolicy::PassiveAbort;
            }
            if bindings::background_terminals::handles(selector)
                || bindings::switch_model::handles(selector)
            {
                config.experimental_api = true;
            }
            let mut client = interfaces::daemon::DaemonClient::connect(socket, config)?;
            if let Some(home) = home
                && std::path::Path::new(&client.initialize_response().codex_home).canonicalize()?
                    != home
            {
                return Err("daemon identity does not match --codex-home".into());
            }
            let result = if bindings::turn::handles(selector) {
                bindings::turn::execute(&mut client, selector, parsed)
            } else if bindings::turn_start::handles(selector) {
                bindings::turn_start::execute(&mut client, selector, parsed)
            } else if bindings::compact::handles(selector) {
                bindings::compact::execute(&mut client, selector, parsed)
            } else if bindings::user_input::handles(selector) {
                bindings::user_input::execute(&mut client, selector, parsed)
            } else if bindings::decisions::handles(selector) {
                bindings::decisions::execute(&mut client, selector, parsed)
            } else if bindings::permissions::handles(selector) {
                bindings::permissions::execute(&mut client, selector, parsed)
            } else if bindings::status::handles(selector) {
                bindings::status::execute(&mut client, selector, parsed)
            } else if bindings::events::handles(selector) {
                bindings::events::execute(&mut client, selector, parsed)
            } else if bindings::token_usage::handles(selector) {
                bindings::token_usage::execute(&mut client, selector, parsed)
            } else if bindings::subagents::activity::handles(selector) {
                bindings::subagents::activity::execute(&mut client, selector, parsed)
            } else if bindings::background_terminals::handles(selector) {
                bindings::background_terminals::execute(&mut client, selector, parsed)
            } else if bindings::switch_model::handles(selector) {
                bindings::switch_model::execute(&mut client, selector, parsed)
            } else {
                bindings::daemon::execute(&mut client, selector, parsed)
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
    let meta = serde_json::json!({"harness":NAME,"namespace":interface.name,"binding":op.name,"implementation":op.implementation.id,"outcome":status});
    if let Some(mut trace) = trace {
        let mut receipt = meta.clone();
        if outcome.is_ok()
            && let Some(m) = matches
        {
            let controls = op.controls(interface.bindings(), m);
            if !controls.is_empty()
                || interface
                    .bindings()
                    .any(|entry| entry.parent == op.command())
            {
                receipt["controls"] = serde_json::json!(controls);
            }
        }
        // Concurrent clients can append to the same trace. Keep the newline with the JSON.
        trace.write_all(format!("{receipt}\n").as_bytes())?;
    }
    Ok(match outcome? {
        Output::Json(value) => Output::Json(serde_json::json!({"meta":meta,"result":value})),
        native => native,
    })
}
