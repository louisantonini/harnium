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
        option("session-id", "UUID")
            .requires("fork-session")
            .help("Set a distinct ID for the fork"),
        option("append-system-prompt", "TEXT"),
        option("inspect-socket", "PATH")
            .help("Expose the Bun debugger on an unused private socket"),
        option("on", "EVENT")
            .help("Register an executable for a native hook")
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
    control!(
        "cli.system-prompt.append",
        "append-system-prompt",
        "Append instructions to the default system prompt",
        "tests/context.py"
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

pub(crate) fn uuid(s: &str) -> bool {
    s.len() == 36
        && s.bytes().enumerate().all(|(i, b)| {
            if matches!(i, 8 | 13 | 18 | 23) {
                b == b'-'
            } else {
                b.is_ascii_hexdigit()
            }
        })
}

fn parse(args: &[String]) -> Result<clap::ArgMatches> {
    Ok(LAUNCH
        .contract
        .unwrap()
        .parser()
        .try_get_matches_from(std::iter::once("launch").chain(args.iter().map(String::as_str)))?)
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
    receipt["hooks"] = json!(
        matches
            .get_occurrences::<String>("on")
            .into_iter()
            .flatten()
            .filter_map(|mut pair| pair.next())
            .collect::<Vec<_>>()
    );
    Ok(())
}

fn launch(args: &[String]) -> Result<Command> {
    let matches = parse(args)?;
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
    if let Some(prompt) = matches.get_one::<String>("append-system-prompt") {
        if prompt.trim().is_empty()
            || prompt
                .chars()
                .any(|c| c.is_control() && !matches!(c, '\n' | '\r' | '\t'))
        {
            return Err("invalid --append-system-prompt".into());
        }
        if flags.contains(&"--append-system-prompt") {
            return Err("cannot override --append-system-prompt".into());
        }
        if flags.iter().any(|f| {
            matches!(
                *f,
                "--append-system-prompt-file" | "--system-prompt" | "--system-prompt-file"
            )
        }) {
            return Err("conflicting system prompt options".into());
        }
        cmd.args(["--append-system-prompt", prompt]);
    }
    if let Some(path) = matches.get_one::<String>("inspect-socket") {
        cmd.env("BUN_INSPECT", super::inspector::endpoint(path)?)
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

#[rustfmt::skip]
pub const INVENTORY:&[Operation]=&[
    Operation::discovered(
        "cli.print",
        "Run a prompt noninteractively and exit with the formatted result",
        "claude --help · --print --input-format --output-format --json-schema --max-budget-usd --no-session-persistence",
    ),
    Operation::discovered(
        "cli.print.stream",
        "Stream prompt events and partial responses in print mode",
        "claude --help · --include-hook-events --include-partial-messages --forward-subagent-text --replay-user-messages",
    ),
    Operation::discovered(
        "cli.teleport",
        "Resume a teleport session locally",
        "claude --help · --teleport · /teleport /tp",
    ),
    Operation::discovered(
        "cli.cloud.create",
        "Start a cloud session from a description and optional environment",
        "claude --help · --cloud --environment",
    ),
    Operation::discovered(
        "cli.cloud.attach",
        "Attach to a cloud session by ID or URL",
        "claude --help · --cloud",
    ),
    Operation::discovered(
        "cli.desktop",
        "Open the session in Claude Desktop",
        "claude --help · --desktop · /desktop /app",
    ),
    Operation::discovered(
        "cli.worktree",
        "Create a Git worktree for a session, optionally with tmux",
        "claude --help · --worktree --tmux",
    ),
    Operation::discovered(
        "cli.agent",
        "Select the primary session agent",
        "claude --help · --agent",
    ),
    Operation::discovered(
        "cli.agent.define",
        "Supply custom agent definitions at launch",
        "claude --help · --agents",
    ),
    Operation::discovered(
        "cli.fallback-model",
        "Set fallback models for print mode",
        "claude --help · --fallback-model",
    ),
    Operation::discovered(
        "cli.system-prompt",
        "Replace the session system prompt",
        "claude --help · --system-prompt",
    ),
    Operation::discovered(
        "cli.system-prompt.snapshot",
        "Control recording of the session system prompt",
        "claude --help · --system-prompt-snapshot",
    ),
    Operation::discovered(
        "cli.system-prompt.dynamic",
        "Move dynamic instructions into the first user message",
        "claude --help · --exclude-dynamic-system-prompt-sections",
    ),
    Operation::discovered(
        "cli.autocompact",
        "Select an automatic or explicit compaction window",
        "claude --help · --autocompact",
    ),
    Operation::discovered(
        "cli.permission-prompts",
        "Choose who answers permission prompts in print mode",
        "claude --help · --permission-prompts",
    ),
    Operation::discovered(
        "cli.add-dir",
        "Grant access to additional directories at launch",
        "claude --help · --add-dir",
    ),
    Operation::discovered(
        "cli.tools",
        "Select available built-in tools",
        "claude --help · --tools",
    ),
    Operation::discovered(
        "cli.tools.allow",
        "Supply tool allow rules",
        "claude --help · --allowedTools",
    ),
    Operation::discovered(
        "cli.tools.deny",
        "Supply tool deny rules",
        "claude --help · --disallowedTools",
    ),
    Operation::discovered(
        "cli.brief",
        "Enable the SendUserMessage tool at launch",
        "claude --help · --brief",
    ),
    Operation::discovered(
        "cli.bare",
        "Start in minimal mode",
        "claude --help · --bare",
    ),
    Operation::discovered(
        "cli.safe-mode",
        "Start with customizations disabled subject to managed policy",
        "claude --help · --safe-mode",
    ),
    Operation::discovered(
        "cli.restricted",
        "Restrict code execution tools and settings sources",
        "claude --help · --restricted",
    ),
    Operation::discovered(
        "cli.disable-slash-commands",
        "Disable skills and commands",
        "claude --help · --disable-slash-commands",
    ),
    Operation::discovered(
        "cli.file",
        "Download specified files at startup",
        "claude --help · --file",
    ),
    Operation::discovered(
        "cli.chrome",
        "Control the Chrome integration at startup",
        "claude --help · --chrome --no-chrome",
    ),
    Operation::discovered(
        "cli.ide",
        "Connect to an IDE at startup",
        "claude --help · --ide",
    ),
    Operation::discovered(
        "cli.debug",
        "Enable diagnostic logging with optional filtering and file output",
        "claude --help · --debug --debug-file --verbose",
    ),
    Operation::discovered(
        "cli.prompt-suggestions",
        "Configure predicted prompts after each turn",
        "claude --help · --prompt-suggestions",
    ),
];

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
            "--append-system-prompt",
            "--append-system-prompt one --append-system-prompt two",
            "--append-system-prompt one -- --append-system-prompt two",
            "--append-system-prompt one -- --append-system-prompt=two",
            "--append-system-prompt one -- --append-system-prompt-file /tmp/p",
            "--append-system-prompt one -- --system-prompt two",
            "--append-system-prompt one -- --system-prompt=two",
            "--append-system-prompt one -- --system-prompt-file /tmp/p",
        ] {
            assert!(launch(&args(raw)).is_err(), "{raw}");
        }
        for blank in ["", "   \n\t ", "bad\x00text", "bad\x1btext"] {
            assert!(
                launch(&["--append-system-prompt".into(), blank.into()]).is_err(),
                "{blank:?}"
            );
        }
    }

    #[test]
    fn append_system_prompt_preserves_text_and_composes() {
        let cmd = launch(&[
            "--model".into(),
            "sonnet".into(),
            "--append-system-prompt".into(),
            "line one\n\tline $two".into(),
            "--".into(),
            "-p".into(),
            "hello".into(),
        ])
        .unwrap();
        assert_eq!(
            cmd.get_args()
                .map(|arg| arg.to_str().unwrap())
                .collect::<Vec<_>>(),
            [
                "--model",
                "sonnet",
                "--append-system-prompt",
                "line one\n\tline $two",
                "-p",
                "hello",
            ]
        );
    }
}
