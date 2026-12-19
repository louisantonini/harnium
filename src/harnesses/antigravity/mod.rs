mod capabilities {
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
    pub mod cli;
    pub mod config;
    pub mod extensions;
    pub mod hooks;
    pub mod instances;
    pub mod interactive;
    pub mod launch;
    pub mod models;
    pub mod print;
    pub mod session;
    pub mod subagents;
}
#[allow(dead_code)]
pub mod acp_options_runtime;
#[allow(dead_code)]
pub mod acp_permission_client;
#[allow(dead_code)]
pub mod acp_runtime;
pub mod interfaces;

mod coverage;
use crate::core::{
    Operation, Output, Result, Target,
    contract::{Effect, Response},
};
use crate::transports::process::capture;
use capabilities::{acp, extensions, launch, models, print, session};
use serde_json::json;

pub const NAME: &str = "antigravity";
pub const TARGET: &str = interfaces::acp::TARGET_ANTIGRAVITY_REVISION;
pub const HELP: &str = "Antigravity CLI 1.5.31 (agy). ACP commands start a disposable stdio server. Session targets are scoped to a canonical project directory. A saved session ID does not identify a running TUI.";
const GROUPS: &[(&str, &[Operation])] = &[
    ("adapter", &[coverage::CAPABILITIES]),
    ("hooks", capabilities::hooks::INVENTORY),
    ("instance", &[capabilities::instances::DISCOVER]),
    ("subagents", capabilities::subagents::INVENTORY),
    ("launch", launch::INVENTORY),
    ("print", print::INVENTORY),
    ("session", session::INVENTORY),
    ("interactive", capabilities::interactive::INVENTORY),
    ("config", capabilities::config::INVENTORY),
    ("cli", capabilities::cli::INVENTORY),
    ("extensions", extensions::INVENTORY),
    ("models", models::INVENTORY),
    ("acp", acp::INVENTORY),
    ("permission", capabilities::acp_permission_prompt::INVENTORY),
];
pub(crate) fn parameter_command(group: &str, op: &Operation) -> Option<&'static str> {
    op.parameter?;
    match group {
        "hooks" => Some("hooks create"),
        "acp" if matches!(op.name, "acp.session.close" | "acp.turn.tool-calls") => {
            Some("turn events")
        }
        "acp" => Some("turn start"),
        "launch" | "session" => Some("launch"),
        _ => None,
    }
}
fn command_controls(command_path: &str, matches: &clap::ArgMatches) -> Vec<&'static str> {
    GROUPS
        .iter()
        .flat_map(|(group, ops)| ops.iter().map(move |op| (*group, op)))
        .filter_map(|(group, op)| {
            let input = op.parameter?;
            (parameter_command(group, op) == Some(command_path)
                && matches.value_source(input) == Some(clap::parser::ValueSource::CommandLine))
            .then_some(op.name)
        })
        .collect()
}
pub fn operations() -> impl Iterator<Item = &'static Operation> {
    // The shared CLI binds every exposed parameter to `launch`.
    // Keep non-launch parameters (such as ACP turn controls) in GROUPS for coverage/tracing,
    // but exclude them from operations() so `launch --help` only sees launch inputs.
    GROUPS.iter().flat_map(|(group, ops)| {
        ops.iter().filter(move |op| {
            op.parameter.is_none() || parameter_command(group, op) == Some("launch")
        })
    })
}
fn installed() -> Result<String> {
    Ok(capture("agy", &["--version"])?.trim().to_owned())
}
pub fn execute(
    op: &Operation,
    args: &[String],
    trace: Option<Box<dyn std::io::Write>>,
    matches: Option<&clap::ArgMatches>,
) -> Result<Output> {
    let route = op.select(|_| Ok(true))?;
    let spec = op.contract.ok_or("missing contract")?;
    let result: Result<Output> = (|| {
        if op.name != "capabilities" && installed()? != TARGET {
            return Err(format!("expected Antigravity CLI {TARGET}").into());
        }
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
    let mut meta =
        json!({"harness":NAME,"capability":op.name,"implementation":route.id,"outcome":outcome});
    if matches!(op.name, "hooks.register.config" | "acp.turn.events")
        && let Some(m) = matches
    {
        meta["controls"] = json!(command_controls(spec.path, m));
    }
    if op.name == "acp.turn.prompt"
        && let Some(m) = matches
    {
        let mut controls = command_controls(spec.path, m);
        for (input, operation) in [("model", "acp.session.model"), ("mode", "acp.session.mode")] {
            if m.contains_id(input) {
                controls.push(operation);
            }
        }
        meta["controls"] = json!(controls);
    }
    if let Some(mut out) = trace {
        let mut receipt = meta.clone();
        if op.name == "launch.interactive"
            && result.is_ok()
            && let Some(m) = matches
        {
            receipt["controls"] = json!(command_controls(spec.path, m));
        }
        out.write_all(format!("{receipt}\n").as_bytes())?;
    }
    Ok(match result? {
        Output::Json(v) => Output::Json(json!({"meta":meta,"result":v})),
        other => other,
    })
}

#[test]
fn unique_inventory_and_command_paths() {
    let mut ids = std::collections::HashSet::new();
    let mut paths = std::collections::HashSet::new();
    let mut inputs_by_command: std::collections::HashMap<
        &'static str,
        std::collections::HashSet<String>,
    > = std::collections::HashMap::new();
    for (_, ops) in GROUPS {
        for op in *ops {
            if let Some(spec) = op.contract {
                assert!(paths.insert(spec.path), "duplicate path {}", spec.path);
                spec.parser().debug_assert();
                inputs_by_command.insert(
                    spec.path,
                    spec.parser()
                        .get_arguments()
                        .map(|arg| arg.get_id().as_str().to_owned())
                        .collect(),
                );
            }
        }
    }
    for (group, ops) in GROUPS {
        for op in *ops {
            assert!(ids.insert(op.name), "duplicate {}", op.name);
            assert!(!op.source.is_empty() && !op.usage.is_empty());
            assert_eq!(
                op.implemented(),
                op.contract.is_some() ^ op.parameter.is_some(),
                "invalid contract/parameter binding for {}",
                op.name
            );
            if let Some(parameter) = op.parameter {
                let command = parameter_command(group, op)
                    .unwrap_or_else(|| panic!("unbound parameter {} in group {group}", op.name));
                let inputs = inputs_by_command
                    .get(command)
                    .unwrap_or_else(|| panic!("unknown command {command} for {}", op.name));
                assert!(
                    inputs.contains(parameter),
                    "missing command `{command}` parameter `{parameter}` for {}",
                    op.name
                );
            }
        }
    }
    // Mirror src/cli/mod.rs launch parser augmentation to guarantee `launch --help` never panics.
    let mut launch_parser = operations()
        .find(|op| op.name == "launch.interactive")
        .and_then(|op| op.contract)
        .expect("launch.interactive contract")
        .parser();
    for control in operations().filter(|item| item.parameter.is_some()) {
        launch_parser =
            launch_parser.mut_arg(control.parameter.unwrap(), |arg| arg.help(control.usage));
    }
    launch_parser.debug_assert();
}
