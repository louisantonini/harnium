pub mod operations;
use crate::core::{Implementation, Operation, Output, Result, Target, contract::*};
use clap::{Arg, ArgAction};
use serde_json::{Value, json};
use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use std::process::Command;

fn arguments() -> Vec<Arg> {
    vec![
        option("model", "MODEL"),
        option("effort", "LEVEL").value_parser(["low", "medium", "high", "xhigh", "max"]),
        option("resume", "SESSION_ID"),
        flag("fork-session").requires("resume"),
        option("session-id", "UUID").requires("fork-session"),
        option("inspect-socket", "PATH"),
        option("on", "EVENT")
            .num_args(2)
            .value_names(["EVENT", "EXECUTABLE"])
            .action(ArgAction::Append),
        Arg::new("native")
            .last(true)
            .num_args(0..)
            .allow_hyphen_values(true)
            .value_name("CLAUDE_ARGS"),
    ]
}

pub const LAUNCH: Operation = Operation::new(
    "launch",
    "Launch Claude with composable session controls",
    "claude --help · --settings and --bg",
    &[
        Implementation::native(Target::Global(|args| Ok(Output::Exec(launch(args)?)))).tested_on(
            "2.1.332",
            "tests/claude.py",
            "native launch and hook delivery",
        ),
    ],
)
.bind(Contract {
    path: "launch",
    args: arguments,
    effect: Effect::Launch,
    response: Response::Native("Claude streams and exit status"),
});

macro_rules! control {
    ($id:literal,$name:literal,$effect:literal,$test:literal) => {
        Operation::new(
            $id,
            $effect,
            concat!("claude --help · --", $name),
            &[
                Implementation::native(Target::Global(|args| Ok(Output::Exec(launch(args)?))))
                    .tested_on("2.1.332", $test, "print mode with local Messages endpoint"),
            ],
        )
        .parameter($name)
    };
}
pub const CONTROLS: &[Operation] = &[
    control!(
        "cli.model",
        "model",
        "Select the initial model",
        "tests/settings.py"
    ),
    control!(
        "cli.effort",
        "effort",
        "Set initial effort",
        "tests/settings.py"
    ),
    control!(
        "cli.resume",
        "resume",
        "Resume by explicit session ID",
        "tests/session.py"
    ),
    control!(
        "cli.fork",
        "fork-session",
        "Resume under a new session identity",
        "tests/session.py"
    ),
    Operation::discovered(
        "cli.continue",
        "Resume the most recent conversation",
        "claude --help · --continue",
    ),
    Operation::discovered(
        "cli.from-pr",
        "Resume by pull request",
        "claude --help · --from-pr",
    ),
];
pub const HELP: &str = "--on handlers receive native hook JSON on stdin. --inspect-socket grants full debugger access. Use an unused path in a private directory.";

fn uuid(s: &str) -> bool {
    s.len() == 36
        && s.bytes().enumerate().all(|(i, b)| {
            if matches!(i, 8 | 13 | 18 | 23) {
                b == b'-'
            } else {
                b.is_ascii_hexdigit()
            }
        })
}

fn launch(args: &[String]) -> Result<Command> {
    let matches =
        LAUNCH.contract.unwrap().parser().try_get_matches_from(
            std::iter::once("launch").chain(args.iter().map(String::as_str)),
        )?;
    let mut cmd = Command::new(super::NAME);
    let forwarded: Vec<_> = matches
        .get_many::<String>("native")
        .into_iter()
        .flatten()
        .map(String::as_str)
        .collect();
    let flags = forwarded
        .iter()
        .copied()
        .take_while(|a| *a != "--")
        .map(|a| a.split('=').next().unwrap())
        .collect::<Vec<_>>();
    for name in ["model", "effort", "resume"] {
        if let Some(value) = matches.get_one::<String>(name) {
            if value.is_empty() || value.chars().any(|c| c.is_control() || c.is_whitespace()) {
                return Err(format!("invalid --{name}").into());
            }
            if flags.contains(&format!("--{name}").as_str()) {
                return Err(format!("cannot override --{name}").into());
            }
            if name == "resume" {
                if !uuid(value) {
                    return Err("expected session UUID".into());
                }
                if flags.iter().any(|f| {
                    matches!(
                        *f,
                        "--continue"
                            | "--from-pr"
                            | "--fork-session"
                            | "--session-id"
                            | "--teleport"
                    ) || f
                        .strip_prefix('-')
                        .is_some_and(|s| !s.starts_with('-') && s.contains(['c', 'r']))
                }) {
                    return Err("conflicting session options".into());
                }
            }
            cmd.arg(format!("--{name}")).arg(value);
        }
    }
    if matches.get_flag("fork-session") {
        cmd.arg("--fork-session");
    }
    if let Some(id) = matches.get_one::<String>("session-id") {
        if !uuid(id)
            || matches
                .get_one::<String>("resume")
                .is_some_and(|s| s.eq_ignore_ascii_case(id))
        {
            return Err("expected a distinct session UUID".into());
        }
        cmd.args(["--session-id", id]);
    }
    if let Some(path) = matches.get_one::<String>("inspect-socket") {
        cmd.env(
            "BUN_INSPECT",
            super::conversation::inspector::endpoint(path)?,
        )
        .env("HARNCTL_CLAUDE_REVISION", super::TARGET);
    }
    let mut hooks = std::collections::BTreeMap::<String, Vec<Value>>::new();
    for pair in matches
        .get_occurrences::<String>("on")
        .into_iter()
        .flatten()
    {
        let mut pair = pair;
        let event = pair.next().unwrap();
        let path = Path::new(pair.next().unwrap()).canonicalize()?;
        if event.is_empty() || !event.bytes().all(|b| b.is_ascii_alphanumeric()) {
            return Err("invalid hook event".into());
        }
        if !path.is_file() || path.metadata()?.permissions().mode() & 0o111 == 0 {
            return Err("handler must be executable".into());
        }
        let path = path.to_str().ok_or("handler path must be UTF-8")?;
        let command = format!("'{}'", path.replace('\'', "'\\''"));
        hooks
            .entry(event.clone())
            .or_default()
            .push(json!({"type":"command","command":command}));
    }
    if !hooks.is_empty() {
        if forwarded
            .iter()
            .any(|a| *a == "--settings" || a.starts_with("--settings="))
        {
            return Err("cannot combine --on with an explicit --settings override".into());
        }
        let hooks: serde_json::Map<_, _> = hooks
            .into_iter()
            .map(|(event, handlers)| (event, json!([{"hooks":handlers}])))
            .collect();
        cmd.arg("--settings")
            .arg(json!({"hooks":hooks}).to_string());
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

    #[test]
    fn forwards_native_arguments_without_shell_expansion() {
        let a = ["--", "--append-system-prompt", "one $two 'three'"].map(str::to_owned);
        let cmd = launch(&a).unwrap();
        assert_eq!(
            cmd.get_args()
                .map(|arg| arg.to_str().unwrap())
                .collect::<Vec<_>>(),
            &a[1..]
        );
        assert_eq!(launch(&[]).unwrap().get_args().count(), 0);
    }

    #[test]
    fn repeated_handlers_are_preserved() {
        let cmd = launch(&args("--on Stop /bin/echo --on Stop /bin/echo")).unwrap();
        let settings: Value =
            serde_json::from_str(cmd.get_args().nth(1).unwrap().to_str().unwrap()).unwrap();
        assert_eq!(
            settings["hooks"]["Stop"][0]["hooks"]
                .as_array()
                .unwrap()
                .len(),
            2
        )
    }

    #[test]
    fn invalid_launch_arguments_fail_before_launch() {
        for raw in [
            "--on Stop",
            "--on Stop /",
            "--bg",
            "--on Stop /bin/echo -- --settings={}",
        ] {
            assert!(launch(&args(raw)).is_err());
        }
    }
}
