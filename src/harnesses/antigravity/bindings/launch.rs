use crate::core::Binding;

pub(super) const LAUNCH: Binding = Binding::new(
    "launch.interactive",
    "Launch the native interactive interface",
    &Target::Call(launch),
)
.bind(Contract {
    path: "cli launch",
    args: || {
        vec![
        flag("inline").help("Disable the alternate screen for this process"),
        crate::harnesses::terminal::status_arg(),
            option("model", "MODEL")
                .help("Select the model ID or alias for the current CLI session (see `cli model list`)"),
            option("resume", "ID").help(
                "Resume by UUID in a new client (see `cli conversations list`, conflicts with --continue). Wait for the previous writer to exit or turns can be lost.",
            ),
            flag("continue").help("Continue the most recent conversation after the previous writer exits (conflicts with --resume)"),
            option("prompt-interactive", "PROMPT")
                .allow_hyphen_values(true)
                .help("Run an initial prompt interactively and continue the session"),
            option("project", "PROJECT")
                .help("Select a local or remote project by ID or name for the current CLI session"),
            option("mode", "MODE")
                .value_parser(["auto", "plan", "accept-edits"])
                .help("Set the agent execution mode for the session (auto, plan, or accept-edits)"),
            option("effort", "LEVEL")
                .value_parser(["none", "low", "medium", "high", "xhigh", "max"])
                .help("Set the reasoning effort for the current CLI session (none, low, medium, high, xhigh, or max)"),
            flag("sandbox").help("Run in a sandbox with terminal restrictions enabled"),
            option("log-file", "PATH").help("Write the native CLI log to this file"),
            clap::Arg::new("native")
                .last(true)
                .num_args(0..)
                .allow_hyphen_values(true)
                .help("Native `agy` flags passed verbatim after `--` (must start with `-`; use typed options for modeled flags and `--flag=value` for value flags)"),
        ]
    },
    effect: Effect::Launch,
    response: Response::Native("TUI"),
});

pub const BINDINGS: &[Binding] = &[
    Binding::new(
        "launch.acp",
        "Hand off stdin and stdout to the native ACP server",
        &Target::Call(|_| {
            Ok(Output::Exec(
                super::super::interfaces::acp::agy_acp_command("agy"),
            ))
        }),
    )
    .bind(Contract {
        path: "cli acp",
        args: Vec::new,
        effect: Effect::Launch,
        response: Response::Native("ACP stdio"),
    }),
    LAUNCH,
    Binding::new(
        "account.usage",
        "Read account quota windows and reset times",
        &Target::Call(usage),
    )
    .bind(Contract::read(
        "cli usage",
        Vec::new,
        Shape::Object(&[
            (
                "limits",
                Shape::Array(&Shape::Object(&[
                    ("group", Shape::String),
                    ("window", Shape::String),
                    ("remaining", Shape::String),
                    ("remaining_percent", Shape::Nullable(&Shape::Integer)),
                    ("reset_at", Shape::Nullable(&Shape::String)),
                ])),
            ),
            ("output", Shape::String),
        ]),
    )),
    Binding::new(
        "session.remote-control.status",
        "Read the separate headless Remote Control daemon status",
        &Target::Call(remote_status),
    )
    .bind(Contract::read(
        "cli remote-control status",
        Vec::new,
        Shape::Object(&[("daemon_status", Shape::String), ("output", Shape::String)]),
    )),
    LAUNCH.input("launch.inline", "inline", "Disable the alternate screen for this process"),
    LAUNCH.input("launch.status-socket", "status-socket", "Report session status"),
    LAUNCH.input(
        "launch.model",
        "model",
        "Select the model for the current CLI session",
    ),
    LAUNCH.input(
        "launch.mode",
        "mode",
        "Set the agent execution mode for the session",
    ),
    LAUNCH.input(
        "launch.effort",
        "effort",
        "Set the reasoning effort for the current CLI session",
    ),
    LAUNCH.input(
        "launch.sandbox",
        "sandbox",
        "Run in a sandbox with terminal restrictions enabled",
    ),
    LAUNCH.input(
        "launch.log-file",
        "log-file",
        "Write the CLI log to an explicit path",
    ),
    LAUNCH.input(
        "session.continue",
        "continue",
        "Continue the most recent conversation",
    ),
    LAUNCH.input(
        "launch.prompt-interactive",
        "prompt-interactive",
        "Run an initial prompt interactively and continue the session",
    ),
    LAUNCH.input(
        "session.project.select",
        "project",
        "Select a local or remote project by ID or name for the current CLI session",
    ),
];

use crate::core::{Output, Result, Target, contract::*};
use serde_json::json;
use std::process::Command;

fn launch(m: &crate::core::Inputs) -> Result<Output> {
    if m.enabled("continue") && m.text("resume").is_some() {
        return Err("cannot combine --resume and --continue".into());
    }
    let mut cmd = Command::new("agy");
    for key in ["model", "resume", "mode", "effort", "log-file", "project"] {
        if let Some(value) = m.text(key) {
            if value.trim().is_empty()
                || value.starts_with('-')
                || value.chars().any(char::is_control)
            {
                return Err(format!("invalid --{key}").into());
            }
            cmd.arg(format!("--{key}={value}"));
        }
    }
    if m.enabled("continue") {
        cmd.arg("--continue");
    }
    if let Some(prompt) = m.text("prompt-interactive") {
        if prompt.trim().is_empty() || prompt.contains('\0') {
            return Err("invalid --prompt-interactive".into());
        }
        cmd.arg(format!("--prompt-interactive={prompt}"));
    }
    if m.enabled("sandbox") {
        cmd.arg("--sandbox");
    }
    if let Some(settings) = crate::harnesses::terminal::settings("antigravity", m)? {
        cmd.arg(format!("--settings={settings}"));
    }
    for value in m.many("native").into_iter().flatten() {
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
                    | "log-file"
                    | "remote-control"
                    | "resume"
                    | "conversation"
                    | "continue"
                    | "c"
                    | "r"
                    | "print"
                    | "prompt"
                    | "p"
                    | "prompt-interactive"
                    | "i"
                    | "project"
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

fn remote_status(_: &crate::core::Inputs) -> Result<Output> {
    let output = crate::core::process::capture("agy", &["remote-control", "status"])?;
    let status = output
        .lines()
        .find_map(|line| line.strip_prefix("Daemon status: "))
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .ok_or("missing AGY daemon status")?;
    Ok(Output::Json(
        json!({"daemon_status":status, "output":output}),
    ))
}

fn usage(_: &crate::core::Inputs) -> Result<Output> {
    let raw = crate::core::process::capture("agy", &["usage"])?;
    let mut rows = Vec::new();
    for line in raw.lines().filter(|l| !l.is_empty()) {
        let fields: Vec<_> = line.split('\t').collect();
        let [group, window, remaining, reset] = fields.as_slice() else {
            return Err("invalid agy usage row".into());
        };
        if group.is_empty() || window.is_empty() {
            return Err("invalid agy quota".into());
        }
        let remaining_percent = if let Some(num) = remaining.strip_suffix('%') {
            if !num.bytes().all(|b| b.is_ascii_digit()) {
                return Err("invalid agy quota".into());
            }
            let percent = num.parse::<u8>()?;
            if percent > 100 {
                return Err("invalid agy quota".into());
            }
            Some(percent)
        } else if matches!(*remaining, "disabled" | "quota info unavailable")
            || (!remaining.is_empty()
                && remaining.bytes().all(|b| b.is_ascii_digit())
                && remaining.parse::<u64>().is_ok())
        {
            None
        } else {
            return Err("invalid agy quota".into());
        };
        rows.push(json!({
            "group": group,
            "window": window,
            "remaining": remaining,
            "remaining_percent": remaining_percent,
            "reset_at": (!reset.is_empty()).then_some(reset),
        }));
    }
    Ok(Output::Json(json!({"limits": rows, "output": raw})))
}
