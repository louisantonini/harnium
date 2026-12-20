use crate::core::Binding;

pub const INVENTORY: &[Binding] = &[
    Binding::new(
        "launch.acp",
        "Hand off stdin and stdout to the native ACP server",
        "agy --help · acp",
        &Implementation::native(Target::Global(|_| {
            Ok(Output::Exec(
                super::super::interfaces::acp::agy_acp_command("agy"),
            ))
        }))
        .tested_on(
            "1.5.31",
            "tests/antigravity.py",
            "ACP initialize over native pipes",
        ),
    )
    .bind(Contract {
        path: "cli acp",
        args: Vec::new,
        effect: Effect::Launch,
        response: Response::Native("ACP stdio"),
    }),
    Binding::new(
        "launch.interactive",
        "Launch the native interactive interface",
        "agy --help",
        &Implementation::native(Target::Library(launch)).tested_on(
            "1.5.31",
            "tests/antigravity.py",
            "isolated PTY startup",
        ),
    )
    .bind(Contract {
        path: "cli launch",
        args: || {
            vec![
                option("model", "MODEL"),
                option("resume", "ID"),
                option("mode", "MODE").value_parser(["auto", "plan", "accept-edits"]),
                option("effort", "LEVEL")
                    .value_parser(["none", "low", "medium", "high", "xhigh", "max"]),
                flag("sandbox"),
                clap::Arg::new("native")
                    .last(true)
                    .num_args(0..)
                    .allow_hyphen_values(true),
            ]
        },
        effect: Effect::Launch,
        response: Response::Native("TUI"),
    }),
    Binding::new(
        "account.usage",
        "Read account quota windows and reset times",
        "agy usage",
        &Implementation::native(Target::Global(usage)).tested_on(
            "1.5.31",
            "tests/antigravity_account.py",
            "authenticated CLI usage output",
        ),
    )
    .bind(Contract::read(
        "cli usage",
        Vec::new,
        Shape::Object(&[(
            "limits",
            Shape::Array(&Shape::Object(&[
                ("group", Shape::String),
                ("window", Shape::String),
                ("remaining_percent", Shape::Integer),
                ("reset_at", Shape::Nullable(&Shape::String)),
            ])),
        )]),
    )),
    Binding::discovered(
        "cli",
        "launch.prompt-interactive",
        "Run an initial prompt interactively and continue the session",
        "agy --help · --prompt-interactive, -i",
    ),
    Binding::new(
        "launch.model",
        "Select the model for the current CLI session",
        "agy --help · --model",
        &Implementation::native(Target::Library(launch)),
    )
    .parameter("cli launch", "model"),
    Binding::new(
        "launch.effort",
        "Set the reasoning effort for the current CLI session",
        "agy --help · --effort",
        &Implementation::native(Target::Library(launch)),
    )
    .parameter("cli launch", "effort"),
    Binding::discovered(
        "cli",
        "launch.agent",
        "Select the agent for the current CLI session",
        "agy --help · --agent",
    ),
    Binding::discovered(
        "cli",
        "launch.mode",
        "Set the agent execution mode for the session",
        "agy --help · --mode",
    ),
    Binding::discovered(
        "cli",
        "launch.add-dir",
        "Add a directory to the workspace",
        "agy --help · --add-dir",
    ),
    Binding::discovered(
        "cli",
        "launch.dangerously-skip-permissions",
        "Auto-approve all tool permission requests without prompting",
        "agy --help · --dangerously-skip-permissions",
    ),
    Binding::new(
        "launch.sandbox",
        "Run in a sandbox with terminal restrictions enabled",
        "agy --help · --sandbox",
        &Implementation::native(Target::Library(launch)),
    )
    .parameter("cli launch", "sandbox"),
    Binding::discovered(
        "cli",
        "launch.settings",
        "Apply ephemeral session-only settings from inline JSON or a file path",
        "agy --help · --settings",
    ),
    Binding::discovered(
        "cli",
        "launch.log-file",
        "Override the CLI log file path",
        "agy --help · --log-file",
    ),
];

use crate::core::{Implementation, Output, Result, Target, contract::*};
use serde_json::json;
use std::process::Command;

pub(super) fn launch(m: &clap::ArgMatches) -> Result<Output> {
    let mut cmd = Command::new("agy");
    for key in ["model", "resume", "mode", "effort"] {
        if let Some(value) = m.get_one::<String>(key) {
            if value.trim().is_empty()
                || value.starts_with('-')
                || value.chars().any(char::is_control)
            {
                return Err(format!("invalid --{key}").into());
            }
            cmd.arg(format!("--{key}={value}"));
        }
    }
    if m.get_flag("sandbox") {
        cmd.arg("--sandbox");
    }
    for value in m.get_many::<String>("native").into_iter().flatten() {
        let key = value
            .split('=')
            .next()
            .unwrap_or_default()
            .trim_start_matches('-');
        if !value.starts_with('-')
            || matches!(
                key,
                "model"
                    | "mode"
                    | "effort"
                    | "sandbox"
                    | "no-sandbox"
                    | "resume"
                    | "conversation"
                    | "continue"
                    | "c"
                    | "r"
                    | "print"
                    | "prompt"
                    | "p"
                    | "help"
                    | "version"
                    | ""
            )
        {
            return Err("use typed launch controls and --flag=value for other native flags".into());
        }
        cmd.arg(value);
    }
    Ok(Output::Exec(cmd))
}

fn usage(_: &[String]) -> Result<Output> {
    let raw = crate::transports::process::capture("agy", &["usage"])?;
    let mut rows = Vec::new();
    for line in raw.lines().filter(|l| !l.is_empty()) {
        let fields: Vec<_> = line.split('\t').collect();
        let [group, window, remaining, reset] = fields.as_slice() else {
            return Err("invalid agy usage row".into());
        };
        let percent = remaining
            .strip_suffix('%')
            .ok_or("missing percent")?
            .parse::<u8>()?;
        if percent > 100 || group.is_empty() || window.is_empty() {
            return Err("invalid agy quota".into());
        }
        rows.push(json!({"group":group,"window":window,"remaining_percent":percent,"reset_at":(!reset.is_empty()).then_some(reset)}));
    }
    if rows.is_empty() {
        return Err("no agy quota windows".into());
    }
    Ok(Output::Json(json!({"limits":rows})))
}
