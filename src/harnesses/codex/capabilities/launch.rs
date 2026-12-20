#[path = "launch_effort.rs"]
mod effort;
#[path = "launch_policy.rs"]
mod policy;
#[path = "launch_resume.rs"]
mod resume;

use crate::core::{Binding, Implementation, Output, Result, Target, contract::*};
use clap::Arg;
use serde_json::{Value, json};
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
    let mut args = vec![option("model", "MODEL"), effort::argument()];
    args.extend(resume::arguments());
    args.extend(policy::arguments());
    args.push(
        Arg::new("native")
            .last(true)
            .num_args(0..)
            .allow_hyphen_values(true)
            .value_name("CODEX_ARGS"),
    );
    args
}

pub const LAUNCH: Binding = Binding::new(
    "launch.interactive",
    "Launch the interactive Codex TUI session with an optional initial prompt",
    "cli/src/main.rs#MultitoolCli::interactive, tui/src/cli.rs#Cli",
    &Implementation::native(Target::Global(|args| Ok(Output::Exec(launch(args)?)))),
)
.bind(Contract {
    path: "cli launch",
    args: arguments,
    effect: Effect::Launch,
    response: Response::Native("Codex streams and exit status"),
});

pub const CONTROLS: &[Binding] = &[
    Binding::new(
        "launch.control.model",
        "Select the model for the session or turn via `-m`/`--model`",
        "utils/cli/src/shared_options.rs#SharedCliOptions::model",
        &Implementation::native(Target::Global(|args| Ok(Output::Exec(launch(args)?)))),
    )
    .parameter("cli launch", "model"),
    Binding::new(
        "launch.control.effort",
        "Select initial reasoning effort via `-c model_reasoning_effort=<LEVEL>`",
        "utils/cli/src/config_override.rs#CliConfigOverrides::raw_overrides, protocol/src/openai_models.rs#ReasoningEffort",
        &Implementation::native(Target::Global(|args| Ok(Output::Exec(launch(args)?)))),
    )
    .parameter("cli launch", "effort"),
    Binding::new(
        "launch.control.resume",
        "Resume a saved interactive session by explicit UUID via `codex resume <SESSION_ID>`",
        "cli/src/main.rs#Subcommand::Resume, cli/src/main.rs#ResumeCommand",
        &Implementation::native(Target::Global(|args| Ok(Output::Exec(launch(args)?)))),
    )
    .parameter("cli launch", "resume"),
    Binding::new(
        "launch.control.fork",
        "Fork a saved interactive session by explicit UUID via `codex fork <SESSION_ID>`",
        "cli/src/main.rs#Subcommand::Fork, cli/src/main.rs#ForkCommand",
        &Implementation::native(Target::Global(|args| Ok(Output::Exec(launch(args)?)))),
    )
    .parameter("cli launch", "fork"),
    Binding::new(
        "launch.control.sandbox",
        "Select the shell command sandbox policy (`read-only`, `workspace-write`, `danger-full-access`) via `-s`/`--sandbox` (incompatible with `--cloud`, `--approve-for-me`, and bypass)",
        "utils/cli/src/shared_options.rs#SharedCliOptions::sandbox_mode",
        &Implementation::native(Target::Global(|args| Ok(Output::Exec(launch(args)?)))),
    )
    .parameter("cli launch", "sandbox"),
    Binding::new(
        "launch.control.approval_policy",
        "Configure when human approval is required (`on-request`, `never`) via `-a`/`--ask-for-approval` (interactive TUI only; conflicts with `--cloud`, `--approve-for-me`, and bypass)",
        "tui/src/cli.rs#Cli::approval_policy",
        &Implementation::native(Target::Global(|args| Ok(Output::Exec(launch(args)?)))),
    )
    .parameter("cli launch", "approval-policy"),
];

fn parse(args: &[String]) -> Result<clap::ArgMatches> {
    Ok(LAUNCH.contract.unwrap().parser().try_get_matches_from(
        std::iter::once("cli launch").chain(args.iter().map(String::as_str)),
    )?)
}

pub fn annotate(receipt: &mut Value, args: &[String]) -> Result<()> {
    let matches = parse(args)?;
    receipt["controls"] = json!(
        CONTROLS
            .iter()
            .filter(|op| op.parameter.is_some_and(
                |p| matches.value_source(p) == Some(clap::parser::ValueSource::CommandLine)
            ))
            .map(|op| op.name)
            .collect::<Vec<_>>()
    );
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

fn launch(args: &[String]) -> Result<Command> {
    let matches = parse(args)?;
    let mut cmd = Command::new(super::super::NAME);
    let forwarded: Vec<_> = matches
        .get_many::<String>("native")
        .into_iter()
        .flatten()
        .map(String::as_str)
        .collect();

    let model = matches.get_one::<String>("model");
    if let Some(value) = model
        && (value.is_empty()
            || value.starts_with('-')
            || value.chars().any(|c| c.is_control() || c.is_whitespace()))
    {
        return Err("invalid --model".into());
    }
    let effort = effort::parse(&matches);
    let session = resume::parse_target(&matches)?;
    let policy = policy::parse(&matches);

    let mut i = 0;
    let mut saw_positional = false;
    let mut in_image_list = false;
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
        cmd.args(["--model", value]);
    }
    if let Some(level) = effort {
        effort::apply(&mut cmd, level);
    }
    policy::apply(&mut cmd, policy);
    cmd.args(forwarded);
    Ok(cmd)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn args(s: &str) -> Vec<String> {
        s.split_whitespace().map(str::to_owned).collect()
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
}
