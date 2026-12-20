use crate::core::{Implementation, Operation, Output, Result, Target, contract::*};
use clap::{Arg, ArgAction};
use serde_json::{Value, json};
use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use std::process::Command;

const PERMISSION_MODES: [&str; 6] = [
    "default",
    "manual",
    "acceptEdits",
    "plan",
    "auto",
    "dontAsk",
];

fn arguments() -> Vec<Arg> {
    vec![
        option("prompt", "TEXT").help("Start the interactive session with an initial prompt"),
        option("model", "MODEL"),
        option("effort", "LEVEL").value_parser(["low", "medium", "high", "xhigh", "max"]),
        option("resume", "SESSION_ID"),
        flag("fork-session").requires("resume"),
        option("session-id", "UUID")
            .requires("fork-session")
            .help("Set a distinct ID for the fork"),
        option("system-prompt", "TEXT")
            .conflicts_with_all([
                "system-prompt-file",
                "append-system-prompt",
                "append-system-prompt-file",
            ])
            .help("Replace the session system prompt"),
        option("system-prompt-file", "PATH")
            .conflicts_with_all([
                "system-prompt",
                "append-system-prompt",
                "append-system-prompt-file",
            ])
            .help("Replace the session system prompt from a file"),
        option("append-system-prompt", "TEXT")
            .conflicts_with_all([
                "system-prompt",
                "system-prompt-file",
                "append-system-prompt-file",
            ])
            .help("Append instructions to the default system prompt"),
        option("append-system-prompt-file", "PATH")
            .conflicts_with_all([
                "system-prompt",
                "system-prompt-file",
                "append-system-prompt",
            ])
            .help("Append instructions from a file to the default system prompt"),
        option("tools", "TOOLS"),
        option("disallowed-tools", "RULES"),
        option("permission-mode", "MODE")
            .value_parser(PERMISSION_MODES)
            .help("Set the initial permission mode without bypass"),
        option("setting-sources", "SOURCES")
            .help("Comma-separated setting sources to load (user, project, local; empty for none)"),
        option("settings", "FILE").help("Load additional session settings from a JSON file"),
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
    path: "cli launch",
    args: arguments,
    effect: Effect::Launch,
    response: Response::Native("Claude streams and exit status"),
});

macro_rules! control {
    ($id:literal,$name:literal,$effect:literal,$test:literal) => {
        control!(
            $id,
            $name,
            $effect,
            concat!("claude --help · --", $name),
            $test,
            "print mode with local Messages endpoint"
        )
    };
    ($id:literal,$name:literal,$effect:literal,$source:expr,$test:literal) => {
        control!(
            $id,
            $name,
            $effect,
            $source,
            $test,
            "print mode with local Messages endpoint"
        )
    };
    ($id:literal,$name:literal,$effect:literal,$source:expr,$test:literal,$scope:literal) => {
        Operation::new(
            $id,
            $effect,
            $source,
            &[
                Implementation::native(Target::Global(|args| Ok(Output::Exec(launch(args)?))))
                    .tested_on("2.1.332", $test, $scope),
            ],
        )
        .parameter("cli launch", $name)
    };
}
pub const CONTROLS: &[Operation] = &[
    control!(
        "cli.prompt",
        "prompt",
        "Start an interactive session with an initial prompt",
        "claude --help · [prompt]",
        "tests/claude_prompt.py",
        "interactive PTY launch with local Messages endpoint"
    ),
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
        "cli.system-prompt",
        "system-prompt",
        "Replace the session system prompt",
        "claude --help · --system-prompt --system-prompt-file",
        "tests/context.py"
    ),
    control!(
        "cli.system-prompt.append",
        "append-system-prompt",
        "Append instructions to the default system prompt",
        "claude --help · --append-system-prompt --append-system-prompt-file",
        "tests/context.py"
    ),
    control!(
        "cli.tools",
        "tools",
        "Select available built-in tools",
        "tests/tools.py"
    ),
    control!(
        "cli.tools.deny",
        "disallowed-tools",
        "Supply tool deny rules",
        "tests/tools.py"
    ),
    control!(
        "cli.permissions",
        "permission-mode",
        "Set the initial permission mode without bypass",
        "claude --help · --permission-mode",
        "tests/claude_permission_mode.py",
        "initial permission mode without bypass in isolated interactive TUI"
    ),
    control!(
        "cli.settings.sources",
        "setting-sources",
        "Choose settings sources",
        "claude --help · --setting-sources",
        "tests/claude_config.py",
        "explicit setting sources in print mode with local Messages endpoint"
    ),
    control!(
        "cli.settings",
        "settings",
        "Supply session settings from a JSON file",
        "claude --help · --settings",
        "tests/claude_config.py",
        "JSON settings file in print mode with local Messages endpoint"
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

fn valid_tool_name(name: &str, allow_pattern_chars: bool) -> bool {
    name.as_bytes().first().is_some_and(u8::is_ascii_alphabetic)
        && name.bytes().all(|b| {
            b.is_ascii_alphanumeric()
                || matches!(b, b'_' | b'-')
                || (allow_pattern_chars && matches!(b, b':' | b'*'))
        })
}

fn parse_tools(raw: &str) -> Result<Option<Vec<&str>>> {
    if raw.is_empty() {
        return Ok(None);
    }
    if raw.chars().any(|c| c.is_control() || c.is_whitespace()) {
        return Err("invalid --tools".into());
    }
    let items: Vec<&str> = raw.split(',').collect();
    if items == ["default"] {
        return Ok(None);
    }
    let mut seen: Vec<&str> = Vec::with_capacity(items.len());
    for &item in &items {
        if item.eq_ignore_ascii_case("default") {
            return Err("conflicting --tools value".into());
        }
        if !valid_tool_name(item, false) {
            return Err("invalid --tools".into());
        }
        if seen.iter().any(|prev| prev.eq_ignore_ascii_case(item)) {
            return Err("duplicate tool in --tools".into());
        }
        seen.push(item);
    }
    Ok(Some(seen))
}

fn parse_disallowed_tools(raw: &str) -> Result<Vec<Option<&str>>> {
    if raw.is_empty() || raw.chars().any(char::is_control) {
        return Err("invalid --disallowed-tools".into());
    }
    let mut rules = Vec::new();
    let mut depth = 0usize;
    let mut start = 0usize;
    for (i, ch) in raw.char_indices() {
        match ch {
            '(' => depth += 1,
            ')' => {
                if depth == 0 {
                    return Err("invalid --disallowed-tools".into());
                }
                depth -= 1;
            }
            ',' if depth == 0 => {
                rules.push(&raw[start..i]);
                start = i + 1;
            }
            _ => {}
        }
    }
    if depth != 0 {
        return Err("invalid --disallowed-tools".into());
    }
    rules.push(&raw[start..]);

    let mut seen_rules: Vec<&str> = Vec::with_capacity(rules.len());
    let mut bare_names: Vec<Option<&str>> = Vec::with_capacity(rules.len());
    for rule in rules {
        if rule.is_empty() {
            return Err("invalid --disallowed-tools".into());
        }
        if seen_rules.contains(&rule) {
            return Err("duplicate rule in --disallowed-tools".into());
        }
        seen_rules.push(rule);
        if let Some((name, rest)) = rule.split_once('(') {
            if !valid_tool_name(name, true) || !rest.ends_with(')') {
                return Err("invalid --disallowed-tools".into());
            }
            let mut d = 1usize;
            for (idx, ch) in rest.char_indices() {
                match ch {
                    '(' => d += 1,
                    ')' => {
                        d -= 1;
                        if d == 0 && idx + 1 != rest.len() {
                            return Err("invalid --disallowed-tools".into());
                        }
                    }
                    _ => {}
                }
            }
            let spec = &rest[..rest.len() - 1];
            if spec.trim().is_empty() {
                return Err("invalid --disallowed-tools".into());
            }
            bare_names.push(None);
        } else {
            if !valid_tool_name(rule, true) {
                return Err("invalid --disallowed-tools".into());
            }
            if bare_names
                .iter()
                .flatten()
                .any(|prev| prev.eq_ignore_ascii_case(rule))
            {
                return Err("duplicate rule in --disallowed-tools".into());
            }
            bare_names.push(Some(rule));
        }
    }
    Ok(bare_names)
}

fn has_tool_restriction_conflict(forwarded: &[&str], flags: &[&str]) -> bool {
    if flags.iter().any(|f| {
        matches!(
            *f,
            "--allowedTools"
                | "--allowed-tools"
                | "--dangerously-skip-permissions"
                | "--allow-dangerously-skip-permissions"
                | "--restricted"
        )
    }) {
        return true;
    }
    let before_sep: Vec<&str> = forwarded
        .iter()
        .copied()
        .take_while(|a| *a != "--")
        .collect();
    for (i, &arg) in before_sep.iter().enumerate() {
        let mode = if arg == "--permission-mode" {
            Some(before_sep.get(i + 1).copied().unwrap_or_default())
        } else {
            arg.strip_prefix("--permission-mode=")
        };
        if let Some(mode) = mode
            && matches!(mode, "" | "bypassPermissions" | "auto" | "acceptEdits")
        {
            return true;
        }
    }
    false
}

fn has_prompt_conflict(forwarded: &[&str], flags: &[&str]) -> bool {
    if forwarded.contains(&"--") {
        return true;
    }
    if flags.iter().any(|f| {
        matches!(
            *f,
            "-p" | "--print"
                | "--bg"
                | "--background"
                | "--desktop"
                | "--cloud"
                | "-h"
                | "--help"
                | "-v"
                | "--version"
        ) || f
            .strip_prefix('-')
            .is_some_and(|s| !s.starts_with('-') && s.contains(['p', 'h', 'v']))
    }) {
        return true;
    }
    const BOOLEAN_FLAGS: &[&str] = &[
        "--verbose",
        "--bare",
        "--brief",
        "--chrome",
        "--no-chrome",
        "--ide",
        "--safe-mode",
        "--restricted",
        "--disable-slash-commands",
        "--dangerously-skip-permissions",
        "--allow-dangerously-skip-permissions",
        "--exclude-dynamic-system-prompt-sections",
        "--ax-screen-reader",
        "--fork-session",
        "--tmux",
        "-c",
        "--continue",
    ];
    const VARIADIC_FLAGS: &[&str] = &[
        "--add-dir",
        "--allowedTools",
        "--allowed-tools",
        "--betas",
        "--file",
        "--mcp-config",
        "--plugin-dir",
    ];
    let mut in_variadic = false;
    let mut expects_value = false;
    for &arg in forwarded {
        if arg.starts_with('-') {
            let name = arg.split('=').next().unwrap();
            let has_eq = arg.contains('=');
            in_variadic = !has_eq && VARIADIC_FLAGS.contains(&name);
            expects_value = !has_eq && !in_variadic && !BOOLEAN_FLAGS.contains(&name);
        } else if expects_value {
            expects_value = false;
        } else if !in_variadic {
            return true;
        }
    }
    false
}

fn parse(args: &[String]) -> Result<clap::ArgMatches> {
    Ok(LAUNCH
        .contract
        .unwrap()
        .parser()
        .try_get_matches_from(
            std::iter::once(LAUNCH.contract.unwrap().path).chain(args.iter().map(String::as_str)),
        )?)
}

const SYSTEM_PROMPT_FLAGS: &[(&str, &str, bool)] = &[
    ("system-prompt", "cli.system-prompt", false),
    ("system-prompt-file", "cli.system-prompt", true),
    ("append-system-prompt", "cli.system-prompt.append", false),
    (
        "append-system-prompt-file",
        "cli.system-prompt.append",
        true,
    ),
];

fn validate_prompt_text(name: &str, prompt: &str) -> Result<()> {
    if prompt.trim().is_empty()
        || prompt
            .chars()
            .any(|c| c.is_control() && !matches!(c, '\n' | '\r' | '\t'))
    {
        return Err(format!("invalid --{name}").into());
    }
    Ok(())
}

fn validate_prompt_file(name: &str, raw: &str) -> Result<std::path::PathBuf> {
    if raw.trim().is_empty() || raw.chars().any(|c| c.is_control()) {
        return Err(format!("invalid --{name}").into());
    }
    let path = Path::new(raw)
        .canonicalize()
        .map_err(|e| format!("invalid --{name}: {e}"))?;
    if !path.is_file() {
        return Err(format!("invalid --{name}: expected a file").into());
    }
    let content = std::fs::read_to_string(&path).map_err(|e| format!("invalid --{name}: {e}"))?;
    validate_prompt_text(name, &content)?;
    Ok(path)
}

pub fn annotate(receipt: &mut Value, args: &[String]) -> Result<()> {
    let matches = parse(args)?;
    let mut controls: Vec<_> = CONTROLS
        .iter()
        .filter(|op| {
            op.parameter.is_some_and(|p| {
                matches.value_source(p) == Some(clap::parser::ValueSource::CommandLine)
            })
        })
        .map(|op| op.name)
        .collect();
    for &(flag, capability, is_file) in SYSTEM_PROMPT_FLAGS {
        if is_file
            && matches.value_source(flag) == Some(clap::parser::ValueSource::CommandLine)
            && !controls.contains(&capability)
        {
            controls.push(capability);
        }
    }
    receipt["controls"] = json!(controls);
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
    let prompt = if let Some(prompt) = matches.get_one::<String>("prompt") {
        validate_prompt_text("prompt", prompt)?;
        if has_prompt_conflict(&forwarded, &flags) {
            return Err("conflicting initial prompt options".into());
        }
        Some(prompt.as_str())
    } else {
        None
    };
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
    for &(name, _, is_file) in SYSTEM_PROMPT_FLAGS {
        if let Some(value) = matches.get_one::<String>(name) {
            let arg_value: std::ffi::OsString = if is_file {
                validate_prompt_file(name, value)?.into_os_string()
            } else {
                validate_prompt_text(name, value)?;
                value.into()
            };
            let own_flag = format!("--{name}");
            if flags.contains(&own_flag.as_str()) {
                return Err(format!("cannot override --{name}").into());
            }
            if flags.iter().any(|f| {
                SYSTEM_PROMPT_FLAGS
                    .iter()
                    .any(|(other, _, _)| *other != name && *f == format!("--{other}"))
            }) {
                return Err("conflicting system prompt options".into());
            }
            cmd.arg(own_flag).arg(arg_value);
        }
    }
    let permission_mode = if let Some(mode) = matches.get_one::<String>("permission-mode") {
        if !PERMISSION_MODES.contains(&mode.as_str()) {
            return Err("invalid --permission-mode".into());
        }
        if flags.contains(&"--permission-mode") {
            return Err("cannot override --permission-mode".into());
        }
        if flags.iter().any(|f| {
            matches!(
                *f,
                "--dangerously-skip-permissions" | "--allow-dangerously-skip-permissions"
            )
        }) {
            return Err("conflicting permission mode options".into());
        }
        Some(mode.as_str())
    } else {
        None
    };
    let permissive_mode = permission_mode.is_some_and(|m| matches!(m, "auto" | "acceptEdits"));
    let enabled_tools = if let Some(tools) = matches.get_one::<String>("tools") {
        let parsed = parse_tools(tools)?;
        if flags.contains(&"--tools") {
            return Err("cannot override --tools".into());
        }
        if permissive_mode || has_tool_restriction_conflict(&forwarded, &flags) {
            return Err("conflicting tool restriction options".into());
        }
        cmd.arg(format!("--tools={tools}"));
        Some(parsed)
    } else {
        None
    };
    if let Some(disallowed) = matches.get_one::<String>("disallowed-tools") {
        let denied = parse_disallowed_tools(disallowed)?;
        if flags
            .iter()
            .any(|f| matches!(*f, "--disallowedTools" | "--disallowed-tools"))
        {
            return Err("cannot override --disallowed-tools".into());
        }
        if permissive_mode || has_tool_restriction_conflict(&forwarded, &flags) {
            return Err("conflicting tool restriction options".into());
        }
        if let Some(Some(enabled)) = &enabled_tools
            && denied
                .iter()
                .flatten()
                .any(|d| enabled.iter().any(|e| e.eq_ignore_ascii_case(d)))
        {
            return Err("conflicting tool restriction options".into());
        }
        cmd.arg(format!("--disallowedTools={disallowed}"));
    }
    if let Some(mode) = permission_mode {
        cmd.args(["--permission-mode", mode]);
    }
    if let Some(sources) = matches.get_one::<String>("setting-sources") {
        let mut seen = std::collections::BTreeSet::new();
        if !sources.is_empty() {
            for source in sources.split(',') {
                if !matches!(source, "user" | "project" | "local") || !seen.insert(source) {
                    return Err("invalid --setting-sources".into());
                }
            }
        }
        if flags.contains(&"--setting-sources") {
            return Err("cannot override --setting-sources".into());
        }
        cmd.args(["--setting-sources", sources]);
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
    if let Some(raw) = matches.get_one::<String>("settings") {
        if raw.is_empty() || raw.chars().any(char::is_control) {
            return Err("invalid --settings".into());
        }
        if flags.contains(&"--settings") {
            return Err("cannot override --settings".into());
        }
        if !hooks.is_empty() {
            return Err("cannot combine --on with --settings".into());
        }
        let path = Path::new(raw)
            .canonicalize()
            .map_err(|_| "settings file must exist")?;
        if !path.is_file() {
            return Err("settings path must be a file".into());
        }
        let content = std::fs::read_to_string(&path)?;
        let parsed: Value =
            serde_json::from_str(&content).map_err(|_| "settings file must contain valid JSON")?;
        if !parsed.is_object() {
            return Err("settings file must contain a JSON object".into());
        }
        let path = path.to_str().ok_or("settings path must be UTF-8")?;
        cmd.args(["--settings", path]);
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
    if let Some(prompt) = prompt {
        cmd.arg("--").arg(prompt);
    }
    Ok(cmd)
}

#[rustfmt::skip]
pub const INVENTORY:&[Operation]=&[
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
        "cli.tools.allow",
        "Supply tool allow rules",
        "claude --help · --allowedTools",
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
            "--system-prompt",
            "--system-prompt one --system-prompt two",
            "--system-prompt one --append-system-prompt two",
            "--system-prompt one --system-prompt-file /tmp/p",
            "--system-prompt one --append-system-prompt-file /tmp/p",
            "--system-prompt one -- --system-prompt two",
            "--system-prompt one -- --system-prompt=two",
            "--system-prompt one -- --system-prompt-file /tmp/p",
            "--system-prompt one -- --append-system-prompt two",
            "--system-prompt one -- --append-system-prompt=two",
            "--system-prompt one -- --append-system-prompt-file /tmp/p",
            "--system-prompt-file",
            "--append-system-prompt",
            "--append-system-prompt one --append-system-prompt two",
            "--append-system-prompt one --system-prompt two",
            "--append-system-prompt one --system-prompt-file /tmp/p",
            "--append-system-prompt one --append-system-prompt-file /tmp/p",
            "--append-system-prompt one -- --append-system-prompt two",
            "--append-system-prompt one -- --append-system-prompt=two",
            "--append-system-prompt one -- --append-system-prompt-file /tmp/p",
            "--append-system-prompt one -- --system-prompt two",
            "--append-system-prompt one -- --system-prompt=two",
            "--append-system-prompt one -- --system-prompt-file /tmp/p",
            "--append-system-prompt-file",
            "--tools",
            "--tools Read --tools Grep",
            "--tools Read,Read",
            "--tools Read,read",
            "--tools default,Read",
            "--tools Read,default",
            "--tools Default",
            "--tools Read,",
            "--tools ,Read",
            "--tools Read,,Grep",
            "--tools Bash(rm)",
            "--tools -p",
            "--tools Read -- --tools Grep",
            "--tools Read -- --tools=Grep",
            "--tools Read -- --allowedTools Write",
            "--tools Read -- --allowedTools=Write",
            "--tools Read -- --allowed-tools Write",
            "--tools Read -- --allowed-tools=Write",
            "--tools Read -- --dangerously-skip-permissions",
            "--tools Read -- --allow-dangerously-skip-permissions",
            "--tools Read -- --permission-mode bypassPermissions",
            "--tools Read -- --permission-mode=bypassPermissions",
            "--tools Read -- --permission-mode auto",
            "--tools Read -- --permission-mode=acceptEdits",
            "--tools Read -- --restricted",
            "--disallowed-tools",
            "--disallowed-tools Bash --disallowed-tools Edit",
            "--disallowed-tools Bash,Bash",
            "--disallowed-tools Bash,bash",
            "--disallowed-tools Bash,",
            "--disallowed-tools ,Bash",
            "--disallowed-tools Bash,,Edit",
            "--disallowed-tools Bash()",
            "--disallowed-tools Bash(rm",
            "--disallowed-tools Bash)rm(",
            "--disallowed-tools -p",
            "--disallowed-tools Bash -- --disallowedTools Edit",
            "--disallowed-tools Bash -- --disallowedTools=Edit",
            "--disallowed-tools Bash -- --disallowed-tools Edit",
            "--disallowed-tools Bash -- --disallowed-tools=Edit",
            "--disallowed-tools Bash -- --allowedTools Read",
            "--disallowed-tools Bash -- --allowed-tools=Read",
            "--disallowed-tools Bash -- --dangerously-skip-permissions",
            "--disallowed-tools Bash -- --allow-dangerously-skip-permissions",
            "--disallowed-tools Bash -- --permission-mode bypassPermissions",
            "--disallowed-tools Bash -- --permission-mode=auto",
            "--disallowed-tools Bash -- --restricted",
            "--tools Read,Edit --disallowed-tools Read",
            "--tools Read,Edit --disallowed-tools read",
        ] {
            assert!(launch(&args(raw)).is_err(), "{raw}");
        }
        for flag in ["--system-prompt", "--append-system-prompt"] {
            for blank in ["", "   \n\t ", "bad\x00text", "bad\x1btext"] {
                assert!(
                    launch(&[flag.into(), blank.into()]).is_err(),
                    "{flag} {blank:?}"
                );
            }
        }
        for bad in [" ", "  \t ", "Read Grep", "Read\nGrep", "Read\x1b"] {
            assert!(
                launch(&["--tools".into(), bad.into()]).is_err(),
                "--tools {bad:?}"
            );
        }
        for bad in [
            "",
            " ",
            "Bash Edit",
            "Bash(   )",
            "Bash(rm *)extra",
            "Bash(rm\x1b)",
            "Bash\nEdit",
        ] {
            assert!(
                launch(&["--disallowed-tools".into(), bad.into()]).is_err(),
                "--disallowed-tools {bad:?}"
            );
        }
    }

    #[test]
    fn tool_restrictions_format_and_compose() {
        let empty = launch(&[
            "--tools".into(),
            "".into(),
            "--".into(),
            "-p".into(),
            "hi".into(),
        ])
        .unwrap();
        assert_eq!(
            empty
                .get_args()
                .map(|arg| arg.to_str().unwrap())
                .collect::<Vec<_>>(),
            ["--tools=", "-p", "hi"]
        );

        let composed = launch(&[
            "--model".into(),
            "sonnet".into(),
            "--tools".into(),
            "Read,Grep,Bash".into(),
            "--disallowed-tools".into(),
            "Bash(rm *),Edit".into(),
            "--".into(),
            "--permission-mode".into(),
            "plan".into(),
            "-p".into(),
            "hello".into(),
        ])
        .unwrap();
        assert_eq!(
            composed
                .get_args()
                .map(|arg| arg.to_str().unwrap())
                .collect::<Vec<_>>(),
            [
                "--model",
                "sonnet",
                "--tools=Read,Grep,Bash",
                "--disallowedTools=Bash(rm *),Edit",
                "--permission-mode",
                "plan",
                "-p",
                "hello",
            ]
        );

        let default_minus = launch(&[
            "--tools".into(),
            "default".into(),
            "--disallowed-tools".into(),
            "Bash".into(),
        ])
        .unwrap();
        assert_eq!(
            default_minus
                .get_args()
                .map(|arg| arg.to_str().unwrap())
                .collect::<Vec<_>>(),
            ["--tools=default", "--disallowedTools=Bash"]
        );
    }

    #[test]
    fn system_prompt_file_validation_and_conflicts() {
        let dir = std::env::temp_dir().join(format!("harnctl-sp-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let spaced = dir.join("dir with space");
        std::fs::create_dir_all(&spaced).unwrap();
        let valid = spaced.join("prompt file.txt");
        let empty = dir.join("empty.txt");
        let blank = dir.join("blank.txt");
        let ctrl = dir.join("ctrl.txt");
        let non_utf8 = dir.join("non_utf8.bin");
        let missing = dir.join("missing.txt");
        std::fs::write(&valid, "line one\n\tline $two 'quotes'").unwrap();
        std::fs::write(&empty, "").unwrap();
        std::fs::write(&blank, "  \n\t ").unwrap();
        std::fs::write(&ctrl, "bad\x1btext").unwrap();
        std::fs::write(&non_utf8, [0xff, 0xfe, 0xfd]).unwrap();

        let valid_str = valid.to_str().unwrap().to_owned();
        let canonical = valid.canonicalize().unwrap();

        for (flag, capability) in [
            ("--system-prompt-file", "cli.system-prompt"),
            ("--append-system-prompt-file", "cli.system-prompt.append"),
        ] {
            let cmd = launch(&[
                "--model".into(),
                "sonnet".into(),
                flag.into(),
                valid_str.clone(),
                "--".into(),
                "-p".into(),
                "hello".into(),
            ])
            .unwrap();
            let argv: Vec<_> = cmd.get_args().map(|a| a.to_os_string()).collect();
            assert_eq!(
                argv,
                vec![
                    std::ffi::OsString::from("--model"),
                    std::ffi::OsString::from("sonnet"),
                    std::ffi::OsString::from(flag),
                    canonical.clone().into_os_string(),
                    std::ffi::OsString::from("-p"),
                    std::ffi::OsString::from("hello"),
                ]
            );

            let mut receipt = json!({});
            annotate(&mut receipt, &[flag.into(), valid_str.clone()]).unwrap();
            assert_eq!(receipt["controls"], json!([capability]));

            for bad_path in [
                "".to_owned(),
                "   ".to_owned(),
                "bad\x1bpath".to_owned(),
                dir.to_str().unwrap().to_owned(),
                missing.to_str().unwrap().to_owned(),
                empty.to_str().unwrap().to_owned(),
                blank.to_str().unwrap().to_owned(),
                ctrl.to_str().unwrap().to_owned(),
                non_utf8.to_str().unwrap().to_owned(),
            ] {
                assert!(
                    launch(&[flag.into(), bad_path.clone()]).is_err(),
                    "{flag} {bad_path:?}"
                );
            }

            for native_conflict in [
                "--system-prompt",
                "--system-prompt-file",
                "--append-system-prompt",
                "--append-system-prompt-file",
            ] {
                assert!(
                    launch(&[
                        flag.into(),
                        valid_str.clone(),
                        "--".into(),
                        native_conflict.into(),
                        "x".into(),
                    ])
                    .is_err(),
                    "{flag} vs {native_conflict}"
                );
                assert!(
                    launch(&[
                        flag.into(),
                        valid_str.clone(),
                        "--".into(),
                        format!("{native_conflict}=x"),
                    ])
                    .is_err(),
                    "{flag} vs {native_conflict}=x"
                );
            }
        }

        assert!(
            launch(&[
                "--system-prompt-file".into(),
                valid_str.clone(),
                "--append-system-prompt-file".into(),
                valid_str,
            ])
            .is_err()
        );

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn system_prompt_and_append_preserve_text_and_compose() {
        for (flag, capability) in [
            ("--system-prompt", "cli.system-prompt"),
            ("--append-system-prompt", "cli.system-prompt.append"),
        ] {
            let input = [
                "--model".into(),
                "sonnet".into(),
                flag.into(),
                "line one\n\tline $two".into(),
                "--".into(),
                "-p".into(),
                "hello".into(),
            ];
            let cmd = launch(&input).unwrap();
            assert_eq!(
                cmd.get_args()
                    .map(|arg| arg.to_str().unwrap())
                    .collect::<Vec<_>>(),
                [
                    "--model",
                    "sonnet",
                    flag,
                    "line one\n\tline $two",
                    "-p",
                    "hello",
                ]
            );
            let mut receipt = json!({});
            annotate(&mut receipt, &input).unwrap();
            assert_eq!(receipt["controls"], json!(["cli.model", capability]));
        }
    }

    struct TempDir(std::path::PathBuf);
    impl TempDir {
        fn new(label: &str) -> Self {
            let unique = format!(
                "harnctl-launch-{label}-{}-{}",
                std::process::id(),
                std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .unwrap()
                    .as_nanos()
            );
            let dir = std::env::temp_dir().join(unique);
            std::fs::create_dir_all(&dir).unwrap();
            Self(dir)
        }
    }
    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn setting_sources_validates_and_composes() {
        for valid in [
            "",
            "user",
            "project",
            "local",
            "user,project",
            "project,local",
            "user,project,local",
        ] {
            let cmd = launch(&["--setting-sources".into(), valid.into()]).unwrap();
            assert_eq!(
                cmd.get_args()
                    .map(|arg| arg.to_str().unwrap())
                    .collect::<Vec<_>>(),
                ["--setting-sources", valid]
            );
        }
        let eq_empty = launch(&["--setting-sources=".into()]).unwrap();
        assert_eq!(
            eq_empty
                .get_args()
                .map(|arg| arg.to_str().unwrap())
                .collect::<Vec<_>>(),
            ["--setting-sources", ""]
        );
        // Composes with --on without overriding hook settings.
        let with_hook = launch(&[
            "--setting-sources".into(),
            "user".into(),
            "--on".into(),
            "Stop".into(),
            "/bin/echo".into(),
        ])
        .unwrap();
        let argv: Vec<_> = with_hook
            .get_args()
            .map(|arg| arg.to_str().unwrap())
            .collect();
        assert_eq!(&argv[..3], ["--setting-sources", "user", "--settings"]);

        for bad_val in [
            "bogus",
            "User",
            "managed",
            "user,",
            ",user",
            "user,,project",
            "user, project",
            " user",
            "user,user",
            "local,user,local",
        ] {
            assert!(
                launch(&["--setting-sources".into(), bad_val.into()]).is_err(),
                "{bad_val:?}"
            );
        }
        for raw in [
            "--setting-sources",
            "--setting-sources user --setting-sources project",
            "--setting-sources user -- --setting-sources project",
            "--setting-sources user -- --setting-sources=project",
        ] {
            assert!(launch(&args(raw)).is_err(), "{raw}");
        }
    }

    #[test]
    fn settings_file_validates_composes_and_protects_hooks() {
        let dir = TempDir::new("settings");
        let valid = dir.0.join("valid.json");
        std::fs::write(&valid, r#"{"model":"claude-sonnet-4-6"}"#).unwrap();
        let canonical = valid.canonicalize().unwrap();
        let canonical_str = canonical.to_str().unwrap();

        let cmd = launch(&[
            "--setting-sources".into(),
            "user".into(),
            "--settings".into(),
            valid.to_str().unwrap().into(),
            "--".into(),
            "-p".into(),
            "probe".into(),
        ])
        .unwrap();
        assert_eq!(
            cmd.get_args()
                .map(|arg| arg.to_str().unwrap())
                .collect::<Vec<_>>(),
            [
                "--setting-sources",
                "user",
                "--settings",
                canonical_str,
                "-p",
                "probe",
            ]
        );

        let mut receipt = json!({});
        annotate(
            &mut receipt,
            &[
                "--setting-sources".into(),
                "user".into(),
                "--settings".into(),
                valid.to_str().unwrap().into(),
            ],
        )
        .unwrap();
        assert_eq!(
            receipt["controls"],
            json!(["cli.settings.sources", "cli.settings"])
        );

        let invalid_json = dir.0.join("invalid.json");
        std::fs::write(&invalid_json, "{not-json").unwrap();
        let non_object = dir.0.join("array.json");
        std::fs::write(&non_object, "[1, 2, 3]").unwrap();
        let missing = dir.0.join("missing.json");

        for bad in [
            vec!["--settings".into()],
            vec!["--settings".into(), "".into()],
            vec!["--settings".into(), "bad\x00path".into()],
            vec!["--settings".into(), r#"{"model":"haiku"}"#.into()],
            vec!["--settings".into(), dir.0.to_str().unwrap().into()],
            vec!["--settings".into(), missing.to_str().unwrap().into()],
            vec!["--settings".into(), invalid_json.to_str().unwrap().into()],
            vec!["--settings".into(), non_object.to_str().unwrap().into()],
            vec![
                "--settings".into(),
                valid.to_str().unwrap().into(),
                "--settings".into(),
                valid.to_str().unwrap().into(),
            ],
            vec![
                "--settings".into(),
                valid.to_str().unwrap().into(),
                "--".into(),
                "--settings".into(),
                valid.to_str().unwrap().into(),
            ],
            vec![
                "--settings".into(),
                valid.to_str().unwrap().into(),
                "--".into(),
                "--settings={}".into(),
            ],
            vec![
                "--settings".into(),
                valid.to_str().unwrap().into(),
                "--on".into(),
                "Stop".into(),
                "/bin/echo".into(),
            ],
            vec![
                "--on".into(),
                "Stop".into(),
                "/bin/echo".into(),
                "--settings".into(),
                valid.to_str().unwrap().into(),
            ],
        ] {
            assert!(launch(&bad).is_err(), "{bad:?}");
        }
    }

    #[test]
    fn permission_mode_validates_composes_and_rejects_bypass_or_conflicts() {
        for mode in PERMISSION_MODES {
            let cmd = launch(&["--permission-mode".into(), mode.into()]).unwrap();
            assert_eq!(
                cmd.get_args()
                    .map(|arg| arg.to_str().unwrap())
                    .collect::<Vec<_>>(),
                ["--permission-mode", mode]
            );
            let mut receipt = json!({});
            annotate(&mut receipt, &["--permission-mode".into(), mode.into()]).unwrap();
            assert_eq!(receipt["controls"], json!(["cli.permissions"]));
        }

        let composed = launch(&[
            "--model".into(),
            "sonnet".into(),
            "--tools".into(),
            "Read,Grep".into(),
            "--disallowed-tools".into(),
            "Bash".into(),
            "--permission-mode".into(),
            "plan".into(),
            "--".into(),
            "-p".into(),
            "hello".into(),
        ])
        .unwrap();
        assert_eq!(
            composed
                .get_args()
                .map(|arg| arg.to_str().unwrap())
                .collect::<Vec<_>>(),
            [
                "--model",
                "sonnet",
                "--tools=Read,Grep",
                "--disallowedTools=Bash",
                "--permission-mode",
                "plan",
                "-p",
                "hello",
            ]
        );
        let mut receipt = json!({});
        annotate(
            &mut receipt,
            &[
                "--model".into(),
                "sonnet".into(),
                "--tools".into(),
                "Read,Grep".into(),
                "--disallowed-tools".into(),
                "Bash".into(),
                "--permission-mode".into(),
                "plan".into(),
            ],
        )
        .unwrap();
        assert_eq!(
            receipt["controls"],
            json!([
                "cli.model",
                "cli.tools",
                "cli.tools.deny",
                "cli.permissions"
            ])
        );

        for raw in [
            "--permission-mode",
            "--permission-mode bypassPermissions",
            "--permission-mode bogus",
            "--permission-mode Plan",
            "--permission-mode plan --permission-mode acceptEdits",
            "--permission-mode plan -- --permission-mode acceptEdits",
            "--permission-mode plan -- --permission-mode=acceptEdits",
            "--permission-mode plan -- --dangerously-skip-permissions",
            "--permission-mode plan -- --allow-dangerously-skip-permissions",
            "--tools Read --permission-mode acceptEdits",
            "--tools Read --permission-mode auto",
            "--disallowed-tools Bash --permission-mode acceptEdits",
            "--disallowed-tools Bash --permission-mode auto",
        ] {
            assert!(launch(&args(raw)).is_err(), "{raw}");
        }
        assert!(launch(&["--permission-mode".into(), "".into()]).is_err());
    }

    #[test]
    fn initial_prompt_validates_composes_and_rejects_conflicts() {
        let simple = launch(&[
            "--model".into(),
            "sonnet".into(),
            "--prompt".into(),
            "line one\n\t$two 'three'".into(),
            "--".into(),
            "--permission-mode".into(),
            "plan".into(),
        ])
        .unwrap();
        assert_eq!(
            simple
                .get_args()
                .map(|arg| arg.to_str().unwrap())
                .collect::<Vec<_>>(),
            [
                "--model",
                "sonnet",
                "--permission-mode",
                "plan",
                "--",
                "line one\n\t$two 'three'",
            ]
        );

        let typed_composed = launch(&[
            "--model".into(),
            "sonnet".into(),
            "--permission-mode".into(),
            "plan".into(),
            "--prompt".into(),
            "hello".into(),
        ])
        .unwrap();
        assert_eq!(
            typed_composed
                .get_args()
                .map(|arg| arg.to_str().unwrap())
                .collect::<Vec<_>>(),
            [
                "--model",
                "sonnet",
                "--permission-mode",
                "plan",
                "--",
                "hello"
            ]
        );
        let mut combined_receipt = json!({});
        annotate(
            &mut combined_receipt,
            &[
                "--model".into(),
                "sonnet".into(),
                "--permission-mode".into(),
                "plan".into(),
                "--prompt".into(),
                "hello".into(),
            ],
        )
        .unwrap();
        assert_eq!(
            combined_receipt["controls"],
            json!(["cli.prompt", "cli.model", "cli.permissions"])
        );

        let hyphen = launch(&["--prompt=- leading dash".into()]).unwrap();
        assert_eq!(
            hyphen
                .get_args()
                .map(|arg| arg.to_str().unwrap())
                .collect::<Vec<_>>(),
            ["--", "- leading dash"]
        );

        let mut receipt = json!({});
        annotate(
            &mut receipt,
            &[
                "--model".into(),
                "sonnet".into(),
                "--prompt".into(),
                "hello".into(),
            ],
        )
        .unwrap();
        assert_eq!(receipt["controls"], json!(["cli.prompt", "cli.model"]));

        for blank in ["", "   \n\t ", "bad\x00prompt", "bad\x1bprompt"] {
            assert!(
                launch(&["--prompt".into(), blank.into()]).is_err(),
                "--prompt {blank:?}"
            );
        }

        for raw in [
            "--prompt",
            "--prompt one --prompt two",
            "--prompt --model sonnet",
            "--prompt hi -- extra",
            "--prompt hi -- agents",
            "--prompt hi -- -- extra",
            "--prompt hi -- -p",
            "--prompt hi -- --print",
            "--prompt hi -- --print=true",
            "--prompt hi -- -vp",
            "--prompt hi -- --bg",
            "--prompt hi -- --background",
            "--prompt hi -- --desktop",
            "--prompt hi -- --cloud",
            "--prompt hi -- --help",
            "--prompt hi -- -h",
            "--prompt hi -- --version",
            "--prompt hi -- -v",
            "--prompt hi -- --verbose extra",
            "--prompt hi -- --permission-mode=plan extra",
            "--prompt hi -- --permission-mode plan extra",
        ] {
            assert!(launch(&args(raw)).is_err(), "{raw}");
        }
    }
}
