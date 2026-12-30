#[path = "launch_effort.rs"]
mod effort;
#[path = "launch_policy.rs"]
mod policy;
#[path = "launch_resume.rs"]
mod resume;

use super::temp_hooks::{
    build_cli_hook_flags, build_cli_trust_state_flag, on_argument, parse_temp_hooks,
    resolve_session_flags_trust,
};
use crate::core::{Binding, Output, Result, Target, contract::*};
use clap::Arg;
#[cfg(test)]
use serde_json::{Value, json};
use std::path::Path;
use std::process::Command;

const CODEX_SUBCOMMANDS: &[&str] = &[
    "agents",
    "exec",
    "e",
    "review",
    "login",
    "logout",
    "mcp",
    "plugin",
    "app-server",
    "remote-control",
    "app",
    "completion",
    "update",
    "doctor",
    "sandbox",
    "debug",
    "resume",
    "queue",
    "archive",
    "delete",
    "migrate-rollouts",
    "migrate-nfs-db",
    "unarchive",
    "fork",
    "exec-server",
    "features",
    "help",
    "git-credential",
    "execpolicy",
    "responses-api-proxy",
    "tcp-tunnel",
];

const INTERNAL_ARG1_FLAGS: &[&str] = &[
    "--codex-run-as-sandbox-launcher",
    "--codex-run-as-apply-patch",
    "--codex-run-as-exec-helper",
    "--codex-run-as-fs-helper",
];

fn arguments() -> Vec<Arg> {
    let mut args = vec![
        flag("no-alt-screen").help("Run without the alternate screen"),
        option("status-fields", "FIELDS")
            .help("Comma-separated Codex footer keys (letters, digits, hyphens and underscores). Preserve configured layouts."),
        option("session-context", "HARNCTL")
            .help("Add a SessionStart hook to inject HARNCTL_SESSION_CONTEXT via an absolute harnctl path. Trust is separate."),
        Arg::new("session-socket")
            .long("session-socket")
            .num_args(2)
            .value_names(["SOCKET", "HARNCTL"])
            .help("Report the session ID via absolute socket and harnctl paths. With --session-context, a separate context_emitted event reports whether the hook wrote its response. Trust is separate."),
        option("model", "MODEL").help("Select the model for the interactive session via `-m`/`--model`"),
        effort::argument(),
    ];
    args.extend(resume::arguments());
    args.extend(policy::arguments());
    args.push(on_argument());
    args.push(flag("trust-hooks").help("Trust all supplied temporary hooks for this launch only. Requires --on, --session-context or --session-socket."));
    args.push(
        Arg::new("native")
            .last(true)
            .num_args(0..)
            .allow_hyphen_values(true)
            .value_name("CODEX_ARGS")
            .help("Native `codex` CLI arguments forwarded verbatim after `--` (subcommands and conflicting overrides rejected)"),
    );
    args
}

pub const LAUNCH: Binding = Binding::new(
    "launch.interactive",
    "Launch the interactive Codex TUI session with an optional initial prompt",
    &Target::Call(|matches| Ok(Output::Exec(launch(matches)?))),
)
.bind(Contract {
    path: "cli launch",
    args: arguments,
    effect: Effect::Launch,
    response: Response::Native("Codex streams and exit status"),
});

pub const CONTROLS: &[Binding] = &[
    LAUNCH.input("launch.control.no_alt_screen", "no-alt-screen", "Run without the alternate screen"),
    LAUNCH.input("launch.control.status_fields", "status-fields", "Choose fields for the default status line"),
    LAUNCH.input("launch.control.session_context", "session-context", "Inject instructions on SessionStart"),
    LAUNCH.input("launch.control.session_socket", "session-socket", "Report the SessionStart conversation ID"),
    LAUNCH.input(
        "launch.control.model", "model",
        "Select the model for the session or turn via `-m`/`--model`",
    ),
    LAUNCH.input(
        "launch.control.effort", "effort",
        "Select initial reasoning effort via `-c model_reasoning_effort=<LEVEL>`",
    ),
    LAUNCH.input(
        "launch.control.resume", "resume",
        "Resume a saved interactive session by explicit UUID via `codex resume <SESSION_ID>`",
    ),
    LAUNCH.input(
        "launch.control.fork", "fork",
        "Fork a saved interactive session by explicit UUID via `codex fork <SESSION_ID>`",
    ),
    LAUNCH.input(
        "launch.control.sandbox", "sandbox",
        "Select the shell command sandbox policy (`read-only`, `workspace-write`, `danger-full-access`) via `-s`/`--sandbox` (incompatible with `--cloud`, `--approve-for-me`, and bypass)",
    ),
    LAUNCH.input(
        "launch.control.approval_policy", "approval-policy",
        "Configure when human approval is required (`on-request`, `never`) via `-a`/`--ask-for-approval` (interactive TUI only; conflicts with `--cloud`, `--approve-for-me`, and bypass)",
    ),
    LAUNCH.input(
        "launch.control.on",
        "on",
        "Attach a temporary SessionStart or UserPromptSubmit command hook for this session only via sessionFlags (repeatable)",
    ),
    LAUNCH.input(
        "launch.control.trust_hooks",
        "trust-hooks",
        "Resolve real currentHash via disposable dry app-server and supply session-only hooks.state for requested --on hooks",
    ),
];

#[cfg(test)]
fn parse(args: &[String]) -> Result<crate::core::Inputs> {
    Ok(LAUNCH.contract.unwrap().parser().try_get_matches_from(
        std::iter::once("cli launch").chain(args.iter().map(String::as_str)),
    ).map(crate::core::Inputs::from)?)
}

#[cfg(test)]
fn annotate(receipt: &mut Value, matches: &crate::core::Inputs) -> Result<()> {
    receipt["controls"] = json!(LAUNCH.controls(CONTROLS.iter(), matches));
    Ok(())
}

fn takes_value(flag: &str) -> bool {
    matches!(
        flag,
        "-c" | "--config"
            | "--enable"
            | "--disable"
            | "--remote"
            | "--remote-auth-token-env"
            | "--env"
            | "-i"
            | "--image"
            | "-m"
            | "--model"
            | "--local-provider"
            | "-p"
            | "--profile"
            | "-s"
            | "--sandbox"
            | "-C"
            | "--cd"
            | "--add-dir"
            | "-a"
            | "--ask-for-approval"
    )
}

fn config_override_targets_model(raw: &str) -> bool {
    raw.split_once('=')
        .is_some_and(|(key, _)| key.trim() == "model")
}

fn config_override_value<'a>(
    arg: &'a str,
    flag: &str,
    inline_val: Option<&'a str>,
    next_val: Option<&'a str>,
) -> Option<&'a str> {
    if matches!(flag, "-c" | "--config") {
        inline_val.or(next_val)
    } else if arg.starts_with("-c") && !arg.starts_with("--") {
        Some(arg[2..].strip_prefix('=').unwrap_or(&arg[2..]))
    } else {
        None
    }
}

fn config_override_conflicts_with_temp_hooks(raw: &str) -> bool {
    raw.split_once('=').is_some_and(|(key, _)| {
        let trimmed = key.trim();
        trimmed == "hooks" || trimmed.starts_with("hooks.") || trimmed == "bypass_hook_trust"
    })
}

fn launch(matches: &crate::core::Inputs) -> Result<Command> {
    let mut cmd = Command::new(super::super::NAME);
    let forwarded: Vec<_> = matches
        .many("native")
        .into_iter()
        .flatten()
        .map(String::as_str)
        .collect();

    let model = matches.text("model");
    if let Some(value) = model {
        super::validate_model(value)?;
    }
    let effort = effort::parse(matches);
    let session = resume::parse_target(matches)?;
    let policy = policy::parse(matches);
    let temp_hooks = parse_temp_hooks(&crate::harnesses::terminal::session_hooks(matches)?)?;

    let mut i = 0;
    let mut saw_positional = false;
    let mut in_image_list = false;
    let mut dry_cwd: Option<&str> = None;
    let mut extra_cli_flags: Vec<String> = Vec::new();
    while i < forwarded.len() {
        let arg = forwarded[i];
        if arg == "--" {
            break;
        }
        if INTERNAL_ARG1_FLAGS.contains(&arg) {
            return Err(
                format!("internal flag '{arg}' is not supported by interactive launch").into(),
            );
        }
        if arg.starts_with('-') && arg != "-" {
            in_image_list = false;
            let (flag, inline_val) = match arg.split_once('=') {
                Some((f, v)) => (f, Some(v)),
                None => (arg, None),
            };
            if let Some(target) = session {
                resume::check_flag_conflict(target, flag)?;
            }
            policy::check_flag_conflict(
                policy,
                arg,
                flag,
                inline_val,
                forwarded.get(i + 1).copied(),
            )?;
            if matches!(flag, "-C" | "--cd") {
                dry_cwd = inline_val.or_else(|| forwarded.get(i + 1).copied());
            } else if arg.starts_with("-C") && !arg.starts_with("--") {
                dry_cwd = Some(arg[2..].strip_prefix('=').unwrap_or(&arg[2..]));
            }
            if !temp_hooks.hooks.is_empty() {
                if matches!(
                    flag,
                    "--remote" | "--remote-auth-token-env" | "--cloud" | "--env"
                ) {
                    return Err(format!(
                        "unsupported option '{flag}' cannot be combined with temporary --on hooks"
                    )
                    .into());
                }
                if flag == "--dangerously-bypass-hook-trust" {
                    return Err(
                        "--dangerously-bypass-hook-trust cannot be combined with temporary --on hooks"
                            .into(),
                    );
                }
                if let Some(kv) = config_override_value(
                    arg,
                    flag,
                    inline_val,
                    forwarded.get(i + 1).copied(),
                ) {
                    if config_override_conflicts_with_temp_hooks(kv) {
                        return Err(
                            "cannot override hooks or bypass_hook_trust via -c/--config when --on is set"
                                .into(),
                        );
                    }
                    extra_cli_flags.extend(["-c".to_owned(), kv.to_owned()]);
                }
                if matches!(flag, "--enable" | "--disable")
                    && let Some(val) = inline_val.or_else(|| forwarded.get(i + 1).copied())
                {
                    extra_cli_flags.extend([flag.to_owned(), val.to_owned()]);
                }
                if flag == "--strict-config" {
                    extra_cli_flags.push("--strict-config".to_owned());
                }
            }
            if model.is_some() {
                if flag == "--model"
                    || flag == "-m"
                    || (arg.starts_with("-m") && !arg.starts_with("--"))
                {
                    return Err("cannot override --model".into());
                }
                if matches!(flag, "-c" | "--config") {
                    let val = inline_val.or_else(|| forwarded.get(i + 1).copied());
                    if val.is_some_and(config_override_targets_model) {
                        return Err("cannot override --model via config override".into());
                    }
                } else if arg.starts_with("-c") && !arg.starts_with("--") {
                    let rest = arg[2..].strip_prefix('=').unwrap_or(&arg[2..]);
                    if config_override_targets_model(rest) {
                        return Err("cannot override --model via config override".into());
                    }
                }
            }
            if effort.is_some() {
                effort::check_native_conflict(
                    arg,
                    flag,
                    inline_val,
                    forwarded.get(i + 1).copied(),
                )?;
            }
            if inline_val.is_none() && takes_value(flag) {
                if matches!(flag, "-i" | "--image") {
                    in_image_list = true;
                }
                i += 2;
                continue;
            }
            i += 1;
            continue;
        }
        if in_image_list {
            i += 1;
            continue;
        }
        if !saw_positional {
            saw_positional = true;
            if CODEX_SUBCOMMANDS.contains(&arg) {
                return Err(
                    format!("subcommand '{arg}' is not supported by interactive launch").into(),
                );
            }
        }
        i += 1;
    }

    if let Some(target) = session {
        resume::apply(&mut cmd, target);
    }
    if let Some(value) = model {
        cmd.args(super::model_args(value));
    }
    if let Some(level) = effort {
        effort::apply(&mut cmd, level);
    }
    policy::apply(&mut cmd, policy);
    if matches.enabled("no-alt-screen") {
        cmd.arg("--no-alt-screen");
    }
    if let Some(fields) = matches.text("status-fields") {
        let keys: Vec<_> = fields.split(',').collect();
        if keys.iter().any(|k| k.is_empty() || !k.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))) {
            return Err("invalid --status-fields key".into());
        }
        let cwd = match dry_cwd {
            Some(dir) => Path::new(dir).canonicalize()?,
            None => std::env::current_dir()?,
        };
        if crate::harnesses::terminal::default_footer(&cwd)
            && !forwarded.iter().any(|arg| arg.contains("status_line"))
        {
            cmd.arg("-c").arg(format!("tui.status_line={}", serde_json::to_string(&keys)?));
        }
    }
    if !temp_hooks.hooks.is_empty() {
        let hook_flags = build_cli_hook_flags(&temp_hooks.hooks);
        cmd.args(&hook_flags);
        if temp_hooks.trust_hooks {
            let cwd = match dry_cwd {
                Some(dir) => {
                    if dir.trim().is_empty() || dir.chars().any(char::is_control) {
                        return Err("invalid -C/--cd directory".into());
                    }
                    Path::new(dir).canonicalize()?
                }
                None => std::env::current_dir()?.canonicalize()?,
            };
            let resolved = resolve_session_flags_trust(
                &cwd,
                None,
                &hook_flags,
                &extra_cli_flags,
                &temp_hooks.hooks,
            )?;
            cmd.args(build_cli_trust_state_flag(&resolved));
        }
    }
    cmd.args(forwarded);
    Ok(cmd)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn args(s: &str) -> Vec<String> {
        s.split_whitespace().map(str::to_owned).collect()
    }

    fn launch(args: &[String]) -> Result<Command> {
        super::launch(&parse(args)?)
    }

    fn annotate(receipt: &mut Value, args: &[String]) -> Result<()> {
        super::annotate(receipt, &parse(args)?)
    }

    #[test]
    fn forwards_native_arguments_without_shell_expansion() {
        let a = ["--", "--no-daemon", "one $two 'three'"].map(str::to_owned);
        let cmd = launch(&a).unwrap();
        assert_eq!(cmd.get_program().to_str().unwrap(), "codex");
        assert_eq!(
            cmd.get_args()
                .map(|arg| arg.to_str().unwrap())
                .collect::<Vec<_>>(),
            &a[1..]
        );
        assert_eq!(launch(&[]).unwrap().get_args().count(), 0);
    }

    #[test]
    fn alternate_screen_is_native_by_default() {
        assert!(launch(&args("--inline")).is_err());
        let command = launch(&args("--no-alt-screen")).unwrap();
        assert_eq!(command.get_args().collect::<Vec<_>>(), ["--no-alt-screen"]);
    }

    #[test]
    fn model_composes_with_native_passthrough() {
        let cmd = launch(&[
            "--model".into(),
            "gpt-5".into(),
            "--".into(),
            "--no-daemon".into(),
            "--no-alt-screen".into(),
            "-c".into(),
            "model_reasoning_effort=high".into(),
            "explain $var".into(),
        ])
        .unwrap();
        assert_eq!(
            cmd.get_args()
                .map(|arg| arg.to_str().unwrap())
                .collect::<Vec<_>>(),
            [
                "--model",
                "gpt-5",
                "--no-daemon",
                "--no-alt-screen",
                "-c",
                "model_reasoning_effort=high",
                "explain $var",
            ]
        );
    }

    #[test]
    fn prompt_after_nested_double_dash_is_not_rejected_as_subcommand() {
        let cmd = launch(&args("-- -- resume")).unwrap();
        assert_eq!(
            cmd.get_args()
                .map(|arg| arg.to_str().unwrap())
                .collect::<Vec<_>>(),
            ["--", "resume"]
        );
    }

    #[test]
    fn config_value_containing_flag_text_is_not_misclassified() {
        let cmd = launch(&args("--model gpt-5 -- -c note=--model")).unwrap();
        assert_eq!(
            cmd.get_args()
                .map(|arg| arg.to_str().unwrap())
                .collect::<Vec<_>>(),
            ["--model", "gpt-5", "-c", "note=--model"]
        );
    }

    #[test]
    fn rejects_invalid_model_and_conflicting_overrides_before_launch() {
        for raw in [
            "--model",
            "--model a --model b",
            "--no-daemon",
            "--model gpt-5 -- --model o3",
            "--model gpt-5 -- --model=o3",
            "--model gpt-5 -- -m o3",
            "--model gpt-5 -- -m=o3",
            "--model gpt-5 -- -mo3",
            "--model gpt-5 -- -c model=o3",
            "--model gpt-5 -- --config model=o3",
            "--model gpt-5 -- --config=model=o3",
            "--model gpt-5 -- -cmodel=o3",
            "--model gpt-5 -- -c=model=o3",
        ] {
            assert!(launch(&args(raw)).is_err(), "{raw}");
        }
        for bad_model in ["", " ", "gpt 5", "gpt\n5", "gpt\x1b5", "-gpt"] {
            assert!(
                launch(&["--model".into(), bad_model.into()]).is_err(),
                "{bad_model:?}"
            );
        }
        assert!(
            launch(&[
                "--model".into(),
                "gpt-5".into(),
                "--".into(),
                "-c".into(),
                "model = o3".into(),
            ])
            .is_err()
        );
    }

    #[test]
    fn rejects_subcommands_and_internal_dispatch_in_interactive_launch() {
        for raw in [
            "-- resume",
            "-- resume --last",
            "-- --no-daemon resume",
            "-- -C /tmp resume",
            "-- fork",
            "-- fork --last",
            "-- exec hi",
            "-- e hi",
            "-- login",
            "-- app-server",
            "-- --codex-run-as-apply-patch",
            "-- --codex-run-as-sandbox-launcher",
        ] {
            assert!(launch(&args(raw)).is_err(), "{raw}");
        }
    }

    #[test]
    fn annotate_records_explicit_controls() {
        let mut receipt = json!({});
        annotate(&mut receipt, &args("-- --no-daemon")).unwrap();
        assert_eq!(receipt["controls"], json!([]));

        annotate(&mut receipt, &args("--model gpt-5 -- --no-daemon")).unwrap();
        assert_eq!(receipt["controls"], json!(["launch.control.model"]));

        let id = "019e72f4-e09a-70f2-b2c2-a153a57b8cc0";
        annotate(&mut receipt, &args(&format!("--resume {id}"))).unwrap();
        assert_eq!(receipt["controls"], json!(["launch.control.resume"]));

        annotate(&mut receipt, &args(&format!("--model gpt-5 --fork {id}"))).unwrap();
        assert_eq!(
            receipt["controls"],
            json!(["launch.control.model", "launch.control.fork"])
        );
    }

    #[test]
    fn resume_and_fork_compose_with_model_and_native_passthrough() {
        let id = "019e72f4-e09a-70f2-b2c2-a153a57b8cc0";
        let resumed = launch(&[
            "--resume".into(),
            id.into(),
            "--model".into(),
            "gpt-5".into(),
            "--".into(),
            "--no-daemon".into(),
            "-c".into(),
            "note=--last".into(),
            "--".into(),
            "--last".into(),
        ])
        .unwrap();
        assert_eq!(
            resumed
                .get_args()
                .map(|arg| arg.to_str().unwrap())
                .collect::<Vec<_>>(),
            [
                "resume",
                id,
                "--model",
                "gpt-5",
                "--no-daemon",
                "-c",
                "note=--last",
                "--",
                "--last",
            ]
        );

        let forked = launch(&[
            "--fork".into(),
            id.into(),
            "--".into(),
            "--worktree".into(),
            "--no-daemon".into(),
            "follow up $var".into(),
        ])
        .unwrap();
        assert_eq!(
            forked
                .get_args()
                .map(|arg| arg.to_str().unwrap())
                .collect::<Vec<_>>(),
            ["fork", id, "--worktree", "--no-daemon", "follow up $var"]
        );
    }

    #[test]
    fn rejects_invalid_and_conflicting_resume_or_fork_arguments() {
        let id = "019e72f4-e09a-70f2-b2c2-a153a57b8cc0";
        let id2 = "019e72f4-e09a-70f2-b2c2-a153a57b8cc1";
        for raw in [
            "--resume".to_owned(),
            "--fork".to_owned(),
            "--resume not-a-uuid".to_owned(),
            "--fork not-a-uuid".to_owned(),
            format!("--resume {id} --fork {id2}"),
            format!("--resume {id} --resume {id2}"),
            format!("--fork {id} --fork {id2}"),
            format!("--resume {id} -- --last"),
            format!("--fork {id} -- --last"),
            format!("--resume {id} -- --all"),
            format!("--fork {id} -- --all"),
            format!("--resume {id} -- --include-non-interactive"),
            format!("--fork {id} -- --include-non-interactive"),
            format!("--resume {id} -- --worktree"),
            format!("--fork {id} -- --cloud"),
            format!("--fork {id} -- --env env_1"),
            format!("--fork {id} -- --env=env_1"),
            format!("--resume {id} -- resume"),
            format!("--fork {id} -- fork"),
            format!("--resume {id} -- --resume"),
            format!("--fork {id} -- --fork"),
            format!("--resume {id} --model gpt-5 -- -m o3"),
        ] {
            assert!(launch(&args(&raw)).is_err(), "{raw}");
        }
    }

    #[test]
    fn effort_composes_with_model_resume_fork_and_native_passthrough() {
        let id = "019e72f4-e09a-70f2-b2c2-a153a57b8cc0";
        let cmd = launch(&[
            "--model".into(),
            "gpt-5.4".into(),
            "--effort".into(),
            "high".into(),
            "--".into(),
            "--no-daemon".into(),
            "-c".into(),
            "model_reasoning_summary=concise".into(),
            "explain $var".into(),
        ])
        .unwrap();
        assert_eq!(
            cmd.get_args()
                .map(|arg| arg.to_str().unwrap())
                .collect::<Vec<_>>(),
            [
                "--model",
                "gpt-5.4",
                "-c",
                "model_reasoning_effort=high",
                "--no-daemon",
                "-c",
                "model_reasoning_summary=concise",
                "explain $var",
            ]
        );

        let resumed = launch(&args(&format!("--resume {id} --effort low -- --no-daemon"))).unwrap();
        assert_eq!(
            resumed
                .get_args()
                .map(|arg| arg.to_str().unwrap())
                .collect::<Vec<_>>(),
            [
                "resume",
                id,
                "-c",
                "model_reasoning_effort=low",
                "--no-daemon",
            ]
        );

        let mut receipt = json!({});
        annotate(&mut receipt, &args("--model gpt-5.4 --effort xhigh")).unwrap();
        assert_eq!(
            receipt["controls"],
            json!(["launch.control.model", "launch.control.effort"])
        );
    }

    #[test]
    fn rejects_invalid_and_conflicting_effort_arguments() {
        for raw in [
            "--effort",
            "--effort invalid",
            "--effort HIGH",
            "--effort low --effort high",
            "--effort high -- --effort low",
            "--effort high -- --effort=low",
            "--effort high -- -c model_reasoning_effort=low",
            "--effort high -- --config model_reasoning_effort=low",
            "--effort high -- --config=model_reasoning_effort=low",
            "--effort high -- -cmodel_reasoning_effort=low",
            "--effort high -- -c=model_reasoning_effort=low",
        ] {
            assert!(launch(&args(raw)).is_err(), "{raw}");
        }
        assert!(
            launch(&[
                "--effort".into(),
                "high".into(),
                "--".into(),
                "-c".into(),
                "model_reasoning_effort = low".into(),
            ])
            .is_err()
        );
    }

    #[test]
    fn sandbox_and_approval_policy_compose_with_session_model_and_passthrough() {
        let id = "019e72f4-e09a-70f2-b2c2-a153a57b8cc0";
        let cmd = launch(&[
            "--resume".into(),
            id.into(),
            "--model".into(),
            "gpt-5".into(),
            "--sandbox".into(),
            "read-only".into(),
            "--approval-policy".into(),
            "on-request".into(),
            "--".into(),
            "--no-daemon".into(),
            "-c".into(),
            "note=--sandbox".into(),
            "--".into(),
            "--sandbox".into(),
        ])
        .unwrap();
        assert_eq!(
            cmd.get_args()
                .map(|arg| arg.to_str().unwrap())
                .collect::<Vec<_>>(),
            [
                "resume",
                id,
                "--model",
                "gpt-5",
                "--sandbox",
                "read-only",
                "--ask-for-approval",
                "on-request",
                "--no-daemon",
                "-c",
                "note=--sandbox",
                "--",
                "--sandbox",
            ]
        );

        let mut receipt = json!({});
        annotate(
            &mut receipt,
            &args("--sandbox workspace-write --approval-policy never"),
        )
        .unwrap();
        assert_eq!(
            receipt["controls"],
            json!(["launch.control.sandbox", "launch.control.approval_policy"])
        );
    }

    #[test]
    fn rejects_invalid_and_conflicting_sandbox_or_approval_policy_arguments() {
        for raw in [
            "--sandbox",
            "--sandbox invalid",
            "--sandbox read-only --sandbox workspace-write",
            "--approval-policy",
            "--approval-policy untrusted",
            "--approval-policy on-request --approval-policy never",
            "--dangerously-bypass-approvals-and-sandbox",
            "--yolo",
            "--approve-for-me",
            "--sandbox read-only -- --sandbox workspace-write",
            "--sandbox read-only -- --sandbox=workspace-write",
            "--sandbox read-only -- -s workspace-write",
            "--sandbox read-only -- -s=workspace-write",
            "--sandbox read-only -- -sworkspace-write",
            "--sandbox read-only -- -c sandbox_mode=workspace-write",
            "--sandbox read-only -- --config=sandbox_mode=workspace-write",
            "--sandbox read-only -- -csandbox_mode=workspace-write",
            "--sandbox read-only -- --approve-for-me",
            "--sandbox read-only -- --not-so-yolo",
            "--sandbox read-only -- --dangerously-bypass-approvals-and-sandbox",
            "--sandbox read-only -- --yolo",
            "--sandbox read-only -- --cloud",
            "--sandbox read-only -- --env env_1",
            "--approval-policy on-request -- --ask-for-approval never",
            "--approval-policy on-request -- --ask-for-approval=never",
            "--approval-policy on-request -- -a never",
            "--approval-policy on-request -- -a=never",
            "--approval-policy on-request -- -anever",
            "--approval-policy on-request -- -c approval_policy=never",
            "--approval-policy on-request -- --config=approval_policy=never",
            "--approval-policy on-request -- -capproval_policy=never",
            "--approval-policy on-request -- --approve-for-me",
            "--approval-policy on-request -- --not-so-yolo",
            "--approval-policy on-request -- --dangerously-bypass-approvals-and-sandbox",
            "--approval-policy on-request -- --yolo",
            "--approval-policy on-request -- --cloud",
            "--approval-policy on-request -- --env=env_1",
        ] {
            assert!(launch(&args(raw)).is_err(), "{raw}");
        }
    }

    #[test]
    fn temp_hooks_compose_with_launch_and_reject_unsupported_combinations() {
        let cmd = launch(&[
            "--model".into(),
            "gpt-5.4".into(),
            "--on".into(),
            "SessionStart".into(),
            "echo s1".into(),
            "--on".into(),
            "UserPromptSubmit".into(),
            "echo u1".into(),
            "--".into(),
            "--no-daemon".into(),
            "explain $var".into(),
        ])
        .unwrap();
        assert_eq!(
            cmd.get_args()
                .map(|arg| arg.to_str().unwrap())
                .collect::<Vec<_>>(),
            [
                "--model",
                "gpt-5.4",
                "-c",
                r#"hooks.SessionStart=[{hooks=[{type="command",command="echo s1",timeout=10}]}]"#,
                "-c",
                r#"hooks.UserPromptSubmit=[{hooks=[{type="command",command="echo u1",timeout=10}]}]"#,
                "--no-daemon",
                "explain $var",
            ]
        );

        let prompt_remote = launch(&[
            "--on".into(),
            "SessionStart".into(),
            "echo s1".into(),
            "--".into(),
            "--".into(),
            "--remote".into(),
        ])
        .unwrap();
        assert_eq!(
            prompt_remote
                .get_args()
                .map(|arg| arg.to_str().unwrap())
                .collect::<Vec<_>>(),
            [
                "-c",
                r#"hooks.SessionStart=[{hooks=[{type="command",command="echo s1",timeout=10}]}]"#,
                "--",
                "--remote",
            ]
        );

        let mut receipt = json!({});
        annotate(
            &mut receipt,
            &args("--model gpt-5.4 --on SessionStart s1 -- --no-daemon"),
        )
        .unwrap();
        assert_eq!(
            receipt["controls"],
            json!(["launch.control.model", "launch.control.on"])
        );

        for bad in [
            "--trust-hooks",
            "--on PreToolUse s1",
            "--on SessionStart s1 -- --remote ws://127.0.0.1:9999",
            "--on SessionStart s1 -- --remote=ws://127.0.0.1:9999",
            "--on SessionStart s1 -- --remote-auth-token-env TOK",
            "--on SessionStart s1 -- --cloud",
            "--on SessionStart s1 -- --env env_1",
            "--on SessionStart s1 -- --dangerously-bypass-hook-trust",
            "--on SessionStart s1 -- -c hooks.SessionStart=[]",
            "--on SessionStart s1 -- --config=hooks.state={}",
            "--on SessionStart s1 -- -cbypass_hook_trust=true",
        ] {
            assert!(launch(&args(bad)).is_err(), "{bad}");
        }
    }
}
