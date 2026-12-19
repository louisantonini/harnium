mod capabilities {
    pub mod acp;
    #[allow(dead_code)]
    pub mod acp_fork;
    #[allow(dead_code)]
    pub mod acp_options;
    #[allow(dead_code)]
    pub mod acp_permission;
    #[allow(dead_code)]
    pub mod acp_session;
    #[allow(dead_code)]
    pub mod acp_turn;
    pub mod extensions;
    pub mod instances;
    pub mod launch;
    pub mod session;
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
use capabilities::{acp, extensions, launch, session};
use serde_json::json;

pub const NAME: &str = "antigravity";
pub const TARGET: &str = interfaces::acp::TARGET_ANTIGRAVITY_REVISION;
pub const HELP: &str = "Antigravity CLI 1.5.31 (agy). ACP commands start a disposable stdio server. Session targets are scoped to a canonical project directory. A saved session ID does not identify a running TUI.";
const GROUPS: &[(&str, &[Operation])] = &[
    ("adapter", &[coverage::CAPABILITIES]),
    ("instance", &[capabilities::instances::DISCOVER]),
    ("launch", launch::INVENTORY),
    ("session", session::INVENTORY),
    ("extensions", extensions::INVENTORY),
    ("acp", acp::INVENTORY),
];
pub fn operations() -> impl Iterator<Item = &'static Operation> {
    GROUPS.iter().flat_map(|(_, ops)| ops.iter())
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
            (Output::Exec(_), Response::Native(_)) => Ok(output),
            _ => Err("unexpected Antigravity response".into()),
        }
    })();
    let outcome = match &result {
        Err(_) => "unknown",
        Ok(Output::Exec(_)) => "handoff_requested",
        Ok(_) if matches!(spec.effect, Effect::Read | Effect::Observe) => "observed",
        Ok(_) => "confirmed",
    };
    let meta =
        json!({"harness":NAME,"capability":op.name,"implementation":route.id,"outcome":outcome});
    if let Some(mut out) = trace {
        out.write_all(format!("{meta}\n").as_bytes())?;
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
    for op in operations() {
        assert!(ids.insert(op.name), "duplicate {}", op.name);
        assert!(!op.source.is_empty() && !op.usage.is_empty());
        assert_eq!(op.implemented(), op.contract.is_some());
        if let Some(spec) = op.contract {
            assert!(paths.insert(spec.path));
            spec.parser().debug_assert();
        }
    }
}
