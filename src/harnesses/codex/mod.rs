mod bindings;
mod discovery;
mod interfaces;

use crate::core::{Binding, Output, Result, Target};
use interfaces::native::capture_version;

pub const NAME: &str = "codex";
pub const TARGET: &str = env!("CODEX_REVISION");
pub const HELP: &str = "Use cli launch for an interactive session or cli exec for a non-interactive request. Use process instance list to find local processes. Live control requires an explicit App Server socket. See bindings for interface requirements and availability.";
pub const EXEC_SUPERVISOR: crate::core::supervisor::SupervisorSpec =
    crate::core::supervisor::SupervisorSpec {
        internal_arg: "__internal-codex-exec-supervisor",
        program: NAME,
    };

use crate::core::{Interface, Revision};
pub const INTERFACES: &[Interface] = &[
    Interface::new("discovery", Revision::Unchecked, &[&[discovery::DISCOVERY]]),
    Interface::new(
        "cli",
        Revision::Unchecked,
        &[
            &[bindings::launch::LAUNCH],
            bindings::launch::CONTROLS,
            &[bindings::exec::EXEC],
            bindings::exec::CONTROLS,
        ],
    )
    .about("Launch interactive sessions or run non-interactive requests"),
    Interface::new(
        "app-server",
        Revision::ExactCli(TARGET),
        &[
            bindings::account::BINDINGS,
            bindings::models::BINDINGS,
            bindings::collaboration_modes::BINDINGS,
            bindings::rate_limits::BINDINGS,
            bindings::mcp::BINDINGS,
            bindings::skills::BINDINGS,
            bindings::skill_settings::BINDINGS,
            bindings::context::BINDINGS,
            bindings::config_reload::BINDINGS,
            bindings::turn::BINDINGS,
            bindings::turn_start::BINDINGS,
            bindings::status::BINDINGS,
            bindings::events::BINDINGS,
            bindings::decisions::BINDINGS,
            bindings::permissions::BINDINGS,
            bindings::user_input::BINDINGS,
            bindings::hooks::BINDINGS,
            bindings::session_read::BINDINGS,
            bindings::session_fork::BINDINGS,
            bindings::session_start::BINDINGS,
            bindings::history::BINDINGS,
            bindings::daemon::BINDINGS,
            bindings::token_usage::BINDINGS,
            bindings::compact::BINDINGS,
            bindings::background_terminals::BINDINGS,
            bindings::switch_model::BINDINGS,
            bindings::subagents::BINDINGS,
        ],
    )
    .about("Manage threads, turns, skills, models and approvals"),
    Interface::new(
        "process",
        Revision::ExactCli(TARGET),
        &[
            bindings::instances::BINDINGS,
            bindings::thread_writer::BINDINGS,
        ],
    )
    .about("Find Codex processes and thread writers"),
    Interface::new(
        "rollout",
        Revision::ExactCli(TARGET),
        &[bindings::rollout::BINDINGS],
    )
    .about("Read persisted rollout events and thread identities"),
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
    parse_version(&capture_version()?)
}

pub fn execute(
    interface: &Interface,
    op: &Binding,
    args: &[String],
    trace: Option<Box<dyn std::io::Write>>,
    matches: Option<&clap::ArgMatches>,
) -> Result<Output> {
    if !matches!(op.implementation.target, Target::Socket(_)) {
        interface
            .revision
            .check_cli(installed, "unsupported Codex revision")?;
    }
    let outcome = match op.implementation.target {
        Target::Global(handle) => handle(args),
        Target::Library(handle) => handle(matches.ok_or("missing library options")?),
        Target::Socket(selector) => {
            let parsed = matches.ok_or("missing daemon options")?;
            let context = bindings::context::handles(selector)
                .then(|| bindings::context::parse(selector, parsed))
                .transpose()?;
            if bindings::turn::handles(selector) {
                bindings::turn::validate_args(selector, parsed)?;
            } else if bindings::turn_start::handles(selector) {
                bindings::turn_start::validate_args(selector, parsed)?;
            } else if bindings::session_start::handles(selector) {
                bindings::session_start::validate_args(selector, parsed)?;
            } else if bindings::session_fork::handles(selector) {
                bindings::session_fork::validate_args(selector, parsed)?;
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
            } else if bindings::skill_settings::handles(selector) {
                bindings::skill_settings::validate_args(selector, parsed)?;
            } else if bindings::config_reload::handles(selector) {
                bindings::config_reload::validate_args(selector, parsed)?;
            } else if context.is_none() {
                bindings::daemon::parse_query(parsed)?;
                if selector == bindings::daemon::QUEUE {
                    bindings::status::parse_thread_id(parsed)?;
                }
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
            interface
                .revision
                .check_cli(installed, "unsupported Codex revision")?;
            let mut config = interfaces::daemon::Config::default();
            if selector == bindings::daemon::QUEUE
                || context.is_some()
                || bindings::events::handles(selector)
                || bindings::token_usage::handles(selector)
                || bindings::subagents::activity::handles(selector)
                || bindings::user_input::handles(selector)
                || bindings::decisions::handles(selector)
                || bindings::permissions::handles(selector)
            {
                config.server_request_policy =
                    interfaces::daemon::ServerRequestPolicy::PassiveAbort;
            }
            if selector == bindings::daemon::QUEUE
                || bindings::background_terminals::handles(selector)
                || context.is_some()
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
            let result = if let Some(request) = context {
                bindings::context::execute(&mut client, selector, request)
            } else if bindings::turn::handles(selector) {
                bindings::turn::execute(&mut client, selector, parsed)
            } else if bindings::turn_start::handles(selector) {
                bindings::turn_start::execute(&mut client, selector, parsed)
            } else if bindings::session_start::handles(selector) {
                bindings::session_start::execute(&mut client, selector, parsed)
            } else if bindings::session_fork::handles(selector) {
                bindings::session_fork::execute(&mut client, selector, parsed)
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
            } else if bindings::skill_settings::handles(selector) {
                bindings::skill_settings::execute(&mut client, selector, parsed)
            } else if bindings::config_reload::handles(selector) {
                bindings::config_reload::execute(&mut client, selector, parsed)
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
        Ok(Output::Json(v))
            if op.name == "protocol.turn.settings.update" && v["status"] == "targetUnavailable" =>
        {
            "observed"
        }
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
    match outcome {
        Ok(Output::Json(value)) => Ok(Output::Json(serde_json::json!({"meta":meta,"result":value}))),
        Ok(native) => Ok(native),
        Err(err) => {
            if let Some(failure) = err.downcast_ref::<bindings::exec::ExecFailure>()
                && op.contract.is_some_and(|c| {
                    matches!(
                        c.response,
                        crate::core::contract::Response::Json(shape) if shape.accepts(&failure.result)
                    )
                })
            {
                let envelope = serde_json::json!({"meta": meta, "result": failure.result});
                if let Ok(text) = serde_json::to_string_pretty(&envelope) {
                    use std::io::Write;
                    let mut out = std::io::stdout().lock();
                    let _ = writeln!(out, "{text}");
                    let _ = out.flush();
                }
            }
            Err(err)
        }
    }
}
