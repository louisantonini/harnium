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
    &Implementation::native(Target::Global(|args| Ok(Output::Exec(launch(args)?)))).tested_on(
        "0.179.0",
        "tests/codex.py",
        "disposable isolated PTY handoff without live model requests",
    ),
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
        &Implementation::native(Target::Global(|args| Ok(Output::Exec(launch(args)?))))
                .tested_on(
                    "0.179.0",
                    "tests/codex.py",
                    "disposable isolated PTY handoff without live model requests",
                ),
    )
    .parameter("cli launch", "model"),
    Binding::new(
        "launch.control.effort",
        "Select initial reasoning effort via `-c model_reasoning_effort=<LEVEL>`",
        "utils/cli/src/config_override.rs#CliConfigOverrides::raw_overrides, protocol/src/openai_models.rs#ReasoningEffort",
        &Implementation::native(Target::Global(|args| Ok(Output::Exec(launch(args)?))))
                .tested_on(
                    "0.179.0",
                    "tests/codex_effort.py",
                    "disposable isolated PTY handoff against a local fake Responses endpoint",
                ),
    )
    .parameter("cli launch", "effort"),
    Binding::new(
        "launch.control.resume",
        "Resume a saved interactive session by explicit UUID via `codex resume <SESSION_ID>`",
        "cli/src/main.rs#Subcommand::Resume, cli/src/main.rs#ResumeCommand",
        &Implementation::native(Target::Global(|args| Ok(Output::Exec(launch(args)?))))
                .tested_on(
                    "0.179.0",
                    "tests/codex_resume.py",
                    "disposable isolated PTY handoff against a seeded local mock session",
                ),
    )
    .parameter("cli launch", "resume"),
    Binding::new(
        "launch.control.fork",
        "Fork a saved interactive session by explicit UUID via `codex fork <SESSION_ID>`",
        "cli/src/main.rs#Subcommand::Fork, cli/src/main.rs#ForkCommand",
        &Implementation::native(Target::Global(|args| Ok(Output::Exec(launch(args)?))))
                .tested_on(
                    "0.179.0",
                    "tests/codex_resume.py",
                    "disposable isolated PTY handoff against a seeded local mock session",
                ),
    )
    .parameter("cli launch", "fork"),
    Binding::new(
        "launch.control.sandbox",
        "Select the shell command sandbox policy (`read-only`, `workspace-write`, `danger-full-access`) via `-s`/`--sandbox` (incompatible with `--cloud`, `--approve-for-me`, and bypass)",
        "utils/cli/src/shared_options.rs#SharedCliOptions::sandbox_mode",
        &Implementation::native(Target::Global(|args| Ok(Output::Exec(launch(args)?))))
                .tested_on(
                    "0.179.0",
                    "tests/codex_launch_policy.py",
                    "disposable isolated PTY handoff and /status readback without live model requests",
                ),
    )
    .parameter("cli launch", "sandbox"),
    Binding::new(
        "launch.control.approval_policy",
        "Configure when human approval is required (`on-request`, `never`) via `-a`/`--ask-for-approval` (interactive TUI only; conflicts with `--cloud`, `--approve-for-me`, and bypass)",
        "tui/src/cli.rs#Cli::approval_policy",
        &Implementation::native(Target::Global(|args| Ok(Output::Exec(launch(args)?))))
                .tested_on(
                    "0.179.0",
                    "tests/codex_launch_policy.py",
                    "disposable isolated PTY handoff and /status readback without live model requests",
                ),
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

pub const INVENTORY: &[Binding] = &[
    Binding::discovered(
        "cli",
        "launch.exec.subagents",
        "Enable or disable default subagent tools for a fresh local `exec` thread via `--subagents` / `--no-subagents` (local prompt only; incompatible with subcommands, `--remote`, and `--cloud`)",
        "exec/src/launch_flags.rs#ExecLaunchFlags",
    ),
    Binding::discovered(
        "cli",
        "launch.agents",
        "Open the interactive agent command center to browse, switch, and manage top-level agent sessions",
        "cli/src/main.rs#Subcommand::Agents, cli/src/main.rs#AgentsCommand, tui/src/app/agents_overview.rs",
    ),
    Binding::discovered(
        "cli",
        "launch.review",
        "Run a non-interactive code review against uncommitted changes, a base branch, a commit, or custom instructions (reconciles `review` and `exec review`; overlaps App Server `client->server review/start`)",
        "cli/src/main.rs#Subcommand::Review, exec/src/cli.rs#Command::Review, exec/src/cli.rs#ReviewArgs",
    ),
    Binding::discovered(
        "cli",
        "launch.app",
        "Launch the Codex Desktop app for a workspace path or open its installer if missing (macOS and Windows only; supports `--download-url`)",
        "cli/src/main.rs#Subcommand::App, cli/src/app_cmd.rs#AppCommand",
    ),
    Binding::discovered(
        "cli",
        "launch.control.config_override",
        "Override a legacy configuration key for the invocation via `-c`/`--config <key=value>` (deprecated, repeatable, global)",
        "utils/cli/src/config_override.rs#CliConfigOverrides::raw_overrides",
    ),
    Binding::discovered(
        "cli",
        "launch.control.strict_config",
        "Fail startup when `config.toml` contains unrecognized fields (`--strict-config`; supported on interactive, `exec`, `review`, `app-server`, `exec-server`, `doctor`, and session commands)",
        "tui/src/cli.rs#Cli::strict_config, exec/src/cli.rs#Cli::strict_config, cli/src/main.rs#AppServerCommand::strict_config",
    ),
    Binding::discovered(
        "cli",
        "launch.control.feature_enable",
        "Enable a known feature flag for the invocation via `--enable <FEATURE>` (repeatable, global)",
        "cli/src/main.rs#FeatureToggles::enable",
    ),
    Binding::discovered(
        "cli",
        "launch.control.feature_disable",
        "Disable a known feature flag for the invocation via `--disable <FEATURE>` (repeatable, global)",
        "cli/src/main.rs#FeatureToggles::disable",
    ),
    Binding::discovered(
        "cli",
        "launch.control.profile",
        "Layer `$CODEX_HOME/<name>.config.toml` over base user config via `-p`/`--profile` (incompatible with `--cloud`)",
        "utils/cli/src/shared_options.rs#SharedCliOptions::config_profile_v2",
    ),
    Binding::discovered(
        "cli",
        "launch.control.oss",
        "Select an open-source local model provider via `--oss` and optional `--local-provider <lmstudio|ollama>` (incompatible with `--cloud`)",
        "utils/cli/src/shared_options.rs#SharedCliOptions::oss, utils/cli/src/shared_options.rs#SharedCliOptions::oss_provider",
    ),
    Binding::discovered(
        "cli",
        "launch.control.image",
        "Attach one or more image files to the initial prompt via `-i`/`--image`",
        "utils/cli/src/shared_options.rs#SharedCliOptions::images",
    ),
    Binding::discovered(
        "cli",
        "launch.control.cwd",
        "Set the agent working root directory via `-C`/`--cd`",
        "utils/cli/src/shared_options.rs#SharedCliOptions::cwd",
    ),
    Binding::discovered(
        "cli",
        "launch.control.worktree",
        "Run the session in a new managed Git worktree via `--worktree` (incompatible with `--cloud`)",
        "utils/cli/src/shared_options.rs#SharedCliOptions::worktree",
    ),
    Binding::discovered(
        "cli",
        "launch.control.add_dir",
        "Grant write access to additional directories alongside the primary workspace via `--add-dir` (repeatable; incompatible with `--cloud`)",
        "utils/cli/src/shared_options.rs#SharedCliOptions::add_dir",
    ),
    Binding::discovered(
        "cli",
        "launch.control.approve_for_me",
        "Route approval requests through automatic review under `workspace-write` sandbox via `--approve-for-me` (reconciles hidden alias `--not-so-yolo`; incompatible with `--cloud`, `--sandbox`, `--ask-for-approval`, and bypass)",
        "utils/cli/src/shared_options.rs#SharedCliOptions::auto_review",
    ),
    Binding::discovered(
        "cli",
        "launch.control.dangerously_bypass_approvals_and_sandbox",
        "Skip all confirmation prompts and disable sandboxing via `--dangerously-bypass-approvals-and-sandbox` (reconciles hidden alias `--yolo`; incompatible with `--cloud`)",
        "utils/cli/src/shared_options.rs#SharedCliOptions::dangerously_bypass_approvals_and_sandbox",
    ),
    Binding::discovered(
        "cli",
        "launch.control.dangerously_bypass_hook_trust",
        "Run enabled hooks without persisted hook trust for this invocation via `--dangerously-bypass-hook-trust` or `bypass_hook_trust` config override (incompatible with `--cloud`; still honors explicit `enabled = false`)",
        "utils/cli/src/shared_options.rs#SharedCliOptions::bypass_hook_trust, cli/src/main.rs#bypass_hook_trust, hooks/src/engine/discovery.rs#append_matcher_groups",
    ),
    Binding::discovered(
        "cli",
        "launch.control.web_search",
        "Enable the native live `web_search` tool without per-call approval via `--search` (interactive TUI only)",
        "tui/src/cli.rs#Cli::web_search",
    ),
    Binding::discovered(
        "cli",
        "launch.control.no_alt_screen",
        "Run the interactive TUI in inline mode without alternate screen via `--no-alt-screen` (interactive and `agents`)",
        "tui/src/cli.rs#Cli::no_alt_screen, cli/src/main.rs#AgentsCommand::no_alt_screen",
    ),
    Binding::discovered(
        "cli",
        "launch.control.no_daemon",
        "Run without the shared background app-server daemon via `--no-daemon` (interactive, `agents`, and `remote-control`)",
        "tui/src/cli.rs#Cli::no_daemon, cli/src/main.rs#AgentsCommand::no_daemon, cli/src/remote_control_cmd.rs#RemoteControlCommand::no_daemon",
    ),
    Binding::discovered(
        "cli",
        "launch.control.remote",
        "Connect interactive TUI, `agents`, or `exec` to a remote app-server endpoint (`ws://`, `wss://`, `unix://`) via `--remote` and optional `--remote-auth-token-env`",
        "cli/src/main.rs#InteractiveRemoteOptions, exec/src/cli.rs#Cli::remote",
    ),
    Binding::discovered(
        "cli",
        "launch.control.cloud",
        "Open a session on Codex Cloud via `--cloud` and optional saved environment `--env <ENV_ID>` (incompatible with local provider, profile, sandbox, hook-trust, and worktree flags)",
        "utils/cli/src/cloud_options.rs#CloudOptions",
    ),
    Binding::discovered(
        "cli",
        "launch.exec.thread_source",
        "Set the thread source classification for newly created or forked `exec` threads via `--thread-source`",
        "exec/src/cli.rs#Cli::thread_source",
    ),
    Binding::discovered(
        "cli",
        "launch.exec.cyber_access_program",
        "Request an experimental Cyber access program (`standard`, `daybreak_blue`, `daybreak_red`) for an `exec` turn via `--cyber-access-program` (experimental, OpenAI provider only, unsupported with `review`)",
        "exec/src/cli.rs#Cli::cyber_access_program",
    ),
    Binding::discovered(
        "cli",
        "launch.exec.skip_git_repo_check",
        "Allow running `codex exec` outside a Git repository via `--skip-git-repo-check`",
        "exec/src/cli.rs#Cli::skip_git_repo_check",
    ),
    Binding::discovered(
        "cli",
        "launch.exec.trust",
        "Persist project trust for future sessions during `exec` or `review` via `--trust` (does not override explicitly untrusted projects)",
        "exec/src/cli.rs#Cli::trust, cli/src/main.rs#ReviewCommand::trust",
    ),
    Binding::discovered(
        "cli",
        "launch.exec.ephemeral",
        "Run `codex exec` without persisting session files to disk via `--ephemeral`",
        "exec/src/cli.rs#Cli::ephemeral",
    ),
    Binding::discovered(
        "cli",
        "launch.exec.ignore_user_config",
        "Skip loading `$CODEX_HOME/config.toml` in `codex exec` while retaining `CODEX_HOME` auth via `--ignore-user-config`",
        "exec/src/cli.rs#Cli::ignore_user_config",
    ),
    Binding::discovered(
        "cli",
        "launch.exec.ignore_rules",
        "Skip loading user and project execpolicy `.rules` files in `codex exec` via `--ignore-rules`",
        "exec/src/cli.rs#Cli::ignore_rules",
    ),
    Binding::discovered(
        "cli",
        "launch.exec.output_schema",
        "Constrain the final `codex exec` response to a JSON Schema file via `--output-schema` (unsupported with `review`)",
        "exec/src/cli.rs#Cli::output_schema",
    ),
    Binding::discovered(
        "cli",
        "launch.exec.color",
        "Control ANSI color formatting in `codex exec` via `--color <always|never|auto>`",
        "exec/src/cli.rs#Cli::color",
    ),
    Binding::discovered(
        "cli",
        "launch.exec.json",
        "Emit `codex exec` events to stdout as JSONL via `--json` (reconciles alias `--experimental-json`)",
        "exec/src/cli.rs#Cli::json",
    ),
    Binding::discovered(
        "cli",
        "launch.exec.output_last_message",
        "Write the final agent message from `codex exec` to a file via `-o`/`--output-last-message`",
        "exec/src/cli.rs#Cli::last_message_file",
    ),
    Binding::discovered(
        "cli",
        "launch.auth.login",
        "Authenticate Codex via browser OAuth, device code (`--device-auth`), stdin API key (`--with-api-key`), or stdin access token (`--with-access-token`; hidden experimental `--experimental_issuer`/`--experimental_client-id`; overlaps App Server `client->server account/login/start`)",
        "cli/src/main.rs#Subcommand::Login, cli/src/main.rs#LoginCommand",
    ),
    Binding::discovered(
        "cli",
        "launch.auth.status",
        "Print current authentication status (`codex login status`",
        "cli/src/main.rs#LoginSubcommand::Status",
    ),
    Binding::discovered(
        "cli",
        "launch.auth.logout",
        "Remove stored credentials and log out of the remote configuration server (`codex logout`)",
        "cli/src/login.rs#run_logout",
    ),
    Binding::discovered(
        "cli",
        "launch.auth.git_credential",
        "Supply existing Codex login bearer token to Git's credential-helper protocol (`codex git-credential <get|store|erase|capability>`; hidden internal, scoped to `chatgpt.com`/`chatgpt-staging.com` git endpoints)",
        "cli/src/main.rs#Subcommand::GitCredential, cli/src/git_credential.rs#GitCredentialArgs",
    ),
    Binding::discovered(
        "cli",
        "launch.features.list",
        "List known feature flags with their stage and effective state (`codex features list`; overlaps App Server `client->server experimentalFeature/list`)",
        "cli/src/main.rs#FeaturesSubcommand::List",
    ),
    Binding::discovered(
        "cli",
        "launch.features.enable",
        "Persist enabling a feature flag in `config.toml` (`codex features enable`; overlaps App Server `client->server experimentalFeature/enablement/set`, `client->server config/value/write`)",
        "cli/src/main.rs#FeaturesSubcommand::Enable",
    ),
    Binding::discovered(
        "cli",
        "launch.features.disable",
        "Persist disabling a feature flag in `config.toml` (`codex features disable`; overlaps App Server `client->server experimentalFeature/enablement/set`, `client->server config/value/write`)",
        "cli/src/main.rs#FeaturesSubcommand::Disable",
    ),
    Binding::discovered(
        "cli",
        "launch.mcp.list",
        "List configured external MCP servers with optional `--json` (`codex mcp list`",
        "cli/src/mcp_cmd.rs#McpSubcommand::List",
    ),
    Binding::discovered(
        "cli",
        "launch.mcp.get",
        "Show configuration for a single MCP server with optional `--json` (`codex mcp get`; overlaps App Server `client->server config/read`)",
        "cli/src/mcp_cmd.rs#McpSubcommand::Get",
    ),
    Binding::discovered(
        "cli",
        "launch.mcp.add",
        "Add a stdio or streamable HTTP MCP server entry to `config.toml` (`codex mcp add`; overlaps App Server `client->server config/value/write`, `client->server config/batchWrite`)",
        "cli/src/mcp_cmd.rs#McpSubcommand::Add, cli/src/mcp_cmd.rs#AddArgs",
    ),
    Binding::discovered(
        "cli",
        "launch.mcp.remove",
        "Remove a configured MCP server entry (`codex mcp remove`; overlaps App Server `client->server config/value/write`, `client->server config/batchWrite`)",
        "cli/src/mcp_cmd.rs#McpSubcommand::Remove",
    ),
    Binding::discovered(
        "cli",
        "launch.mcp.login",
        "Authenticate with an external MCP server via OAuth (`codex mcp login` with `--no-browser`, `--scopes`, `--oauth-client-registration`; overlaps App Server `client->server mcpServer/oauth/login`)",
        "cli/src/mcp_cmd.rs#McpSubcommand::Login",
    ),
    Binding::discovered(
        "cli",
        "launch.mcp.logout",
        "Remove stored OAuth credentials for an external MCP server (`codex mcp logout`)",
        "cli/src/mcp_cmd.rs#McpSubcommand::Logout",
    ),
    Binding::discovered(
        "cli",
        "launch.plugin.list",
        "List installed or available marketplace plugins (`codex plugin list` with `--marketplace`, `--json`, `--available`; overlaps App Server `client->server plugin/list`, `client->server plugin/installed`)",
        "cli/src/plugin_cmd.rs#PluginSubcommand::List",
    ),
    Binding::discovered(
        "cli",
        "launch.plugin.add",
        "Install a plugin from a configured or remote marketplace (`codex plugin add`; overlaps App Server `client->server plugin/install`)",
        "cli/src/plugin_cmd.rs#PluginSubcommand::Add",
    ),
    Binding::discovered(
        "cli",
        "launch.plugin.remove",
        "Uninstall a plugin and remove its local cache (`codex plugin remove`; overlaps App Server `client->server plugin/uninstall`)",
        "cli/src/plugin_cmd.rs#PluginSubcommand::Remove",
    ),
    Binding::discovered(
        "cli",
        "launch.plugin.marketplace.add",
        "Add a local or Git plugin marketplace source (`codex plugin marketplace add` with `--ref`, `--sparse`, `--json`; overlaps App Server `client->server marketplace/add`)",
        "cli/src/marketplace_cmd.rs#MarketplaceSubcommand::Add",
    ),
    Binding::discovered(
        "cli",
        "launch.plugin.marketplace.list",
        "List configured plugin marketplaces and their roots (`codex plugin marketplace list` with `--json`)",
        "cli/src/marketplace_cmd.rs#MarketplaceSubcommand::List",
    ),
    Binding::discovered(
        "cli",
        "launch.plugin.marketplace.upgrade",
        "Refresh one or all configured Git marketplace snapshots (`codex plugin marketplace upgrade`; overlaps App Server `client->server marketplace/upgrade`)",
        "cli/src/marketplace_cmd.rs#MarketplaceSubcommand::Upgrade",
    ),
    Binding::discovered(
        "cli",
        "launch.plugin.marketplace.remove",
        "Remove a configured plugin marketplace source (`codex plugin marketplace remove`; overlaps App Server `client->server marketplace/remove`)",
        "cli/src/marketplace_cmd.rs#MarketplaceSubcommand::Remove",
    ),
    Binding::discovered(
        "cli",
        "launch.app_server.run",
        "Run the experimental app server over `stdio://` (reconciles `--stdio`), `unix://`, `ws://`, or `off` with startup, code-mode, and WebSocket auth options",
        "cli/src/main.rs#AppServerCommand, utils/cli/src/server_startup.rs#ServerStartupOptions, app-server/src/code_mode_host.rs#AppServerCodeModeHostArgs, websocket-auth/src/lib.rs#WebsocketAuthArgs",
    ),
    Binding::discovered(
        "cli",
        "launch.app_server.startup_config",
        "Validate config and print startup requirements as JSON without starting the app server (`codex app-server --print-startup-config`, optional `--startup-sign-out`, `--startup-client-info`; experimental; overlaps App Server `client->server configRequirements/read`)",
        "app-server/src/startup_config.rs#StartupConfigArgs::print_startup_config",
    ),
    Binding::discovered(
        "cli",
        "launch.app_server.startup_oauth",
        "Serve startup requirements and configuration-server OAuth over stdio without starting the app server (`codex app-server --startup-oauth`, optional `--startup-client-info`; experimental)",
        "app-server/src/startup_config.rs#StartupConfigArgs::startup_oauth",
    ),
    Binding::discovered(
        "cli",
        "launch.app_server.daemon.bootstrap",
        "Install durable local app-server daemon management for SSH-driven use (`codex app-server daemon bootstrap`, optional `--remote-control`; experimental)",
        "cli/src/main.rs#AppServerDaemonSubcommand::Bootstrap",
    ),
    Binding::discovered(
        "cli",
        "launch.app_server.daemon.start",
        "Start the local app-server daemon if not already running (`codex app-server daemon start`; experimental)",
        "cli/src/main.rs#AppServerDaemonSubcommand::Start",
    ),
    Binding::discovered(
        "cli",
        "launch.app_server.daemon.restart",
        "Restart the local app-server daemon (`codex app-server daemon restart`; experimental)",
        "cli/src/main.rs#AppServerDaemonSubcommand::Restart",
    ),
    Binding::discovered(
        "cli",
        "launch.app_server.daemon.stop",
        "Stop the local app-server daemon (reconciles `codex app-server daemon stop` and `codex remote-control stop`; experimental)",
        "cli/src/main.rs#AppServerDaemonSubcommand::Stop, cli/src/remote_control_cmd.rs#RemoteControlSubcommand::Stop",
    ),
    Binding::discovered(
        "cli",
        "launch.app_server.daemon.update",
        "Update the managed app-server daemon package (`codex app-server daemon update`, optional `--from-cli`, `-y`/`--yes`; experimental)",
        "cli/src/main.rs#AppServerDaemonSubcommand::Update",
    ),
    Binding::discovered(
        "cli",
        "launch.app_server.daemon.version",
        "Print local CLI and running app-server daemon versions as JSON (`codex app-server daemon version`; experimental)",
        "cli/src/main.rs#AppServerDaemonSubcommand::Version",
    ),
    Binding::discovered(
        "cli",
        "launch.app_server.daemon.remote_control.enable",
        "Enable remote control on the managed app-server daemon (reconciles `app-server daemon enable-remote-control`, `remote-control start`, and bare `remote-control` daemon mode; experimental; overlaps App Server `client->server remoteControl/enable`)",
        "cli/src/main.rs#AppServerDaemonSubcommand::EnableRemoteControl, cli/src/remote_control_cmd.rs#RemoteControlSubcommand::Start",
    ),
    Binding::discovered(
        "cli",
        "launch.app_server.daemon.remote_control.disable",
        "Disable remote control on the managed app-server daemon (`codex app-server daemon disable-remote-control`; experimental; overlaps App Server `client->server remoteControl/disable`)",
        "cli/src/main.rs#AppServerDaemonSubcommand::DisableRemoteControl",
    ),
    Binding::discovered(
        "cli",
        "launch.app_server.daemon.pid_update_loop",
        "Run the internal detached PID-backed daemon updater loop (`codex app-server daemon pid-update-loop`; hidden internal, experimental)",
        "cli/src/main.rs#AppServerDaemonSubcommand::PidUpdateLoop",
    ),
    Binding::discovered(
        "cli",
        "launch.remote_control.foreground",
        "Run an embedded foreground app-server with remote control enabled until Ctrl-C (`codex remote-control --no-daemon`, or bare `remote-control` with `--json` or daemon-ineligible overrides; experimental)",
        "cli/src/remote_control_cmd.rs#RemoteControlCommand::no_daemon",
    ),
    Binding::discovered(
        "cli",
        "launch.remote_control.pair",
        "Create and print a short-lived manual remote-control pairing code (`codex remote-control pair`; experimental; overlaps App Server `client->server remoteControl/pairing/start`)",
        "cli/src/remote_control_cmd.rs#RemoteControlSubcommand::Pair",
    ),
    Binding::discovered(
        "cli",
        "launch.app_server.proxy",
        "Proxy stdio bytes to the running app-server Unix domain control socket (`codex app-server proxy`, optional `--sock`; experimental)",
        "cli/src/main.rs#AppServerSubcommand::Proxy, cli/src/main.rs#AppServerProxyCommand",
    ),
    Binding::discovered(
        "cli",
        "launch.app_server.generate_ts",
        "Generate TypeScript bindings for the app-server protocol (`codex app-server generate-ts -o <DIR>`, optional `--prettier`, `--experimental`; experimental)",
        "cli/src/main.rs#AppServerSubcommand::GenerateTs",
    ),
    Binding::discovered(
        "cli",
        "launch.app_server.generate_json_schema",
        "Generate JSON Schema bundle for the app-server protocol (`codex app-server generate-json-schema -o <DIR>`, optional `--experimental`; experimental)",
        "cli/src/main.rs#AppServerSubcommand::GenerateJsonSchema",
    ),
    Binding::discovered(
        "cli",
        "launch.app_server.generate_internal_json_schema",
        "Generate internal JSON Schema artifacts for Codex tooling (`codex app-server generate-internal-json-schema -o <DIR>`; hidden internal)",
        "cli/src/main.rs#AppServerSubcommand::GenerateInternalJsonSchema",
    ),
    Binding::discovered(
        "cli",
        "launch.exec_server.run",
        "Run the experimental standalone exec-server service over WebSocket, stdio, or remote registration (`codex exec-server`; Linux-only flags `--linux-sandbox-pid-namespace`/`--linux-sandbox-transparent-tcp`)",
        "cli/src/main.rs#Subcommand::ExecServer, exec-server-cli/src/command.rs#ExecServerCommand",
    ),
    Binding::discovered(
        "cli",
        "launch.exec_server.forward",
        "Register an existing WebSocket exec-server as a remote environment (`codex exec-server forward --connect <URL> --remote <URL> --environment-id <ID>`; experimental)",
        "exec-server-cli/src/command.rs#ExecServerSubcommand::Forward",
    ),
    Binding::discovered(
        "cli",
        "launch.sandbox.run",
        "Run a command inside the host Codex sandbox (`codex sandbox`; macOS Seatbelt on macOS arm64 with `--allow-unix-socket`, `--log-denials`, `--permission-profile`/`--permissions-profile`/`-P`, and `--sandbox-state-json`; overlaps App Server `client->server command/exec`)",
        "cli/src/main.rs#Subcommand::Sandbox, cli/src/lib.rs#SeatbeltCommand",
    ),
    Binding::discovered(
        "cli",
        "launch.sandbox.uninstall",
        "Remove legacy Windows sandbox accounts and network rules (`codex sandbox uninstall`; Windows-only, returns error on macOS arm64)",
        "cli/src/main.rs#SandboxSubcommand::Uninstall, cli/src/sandbox_uninstall.rs#SandboxUninstallCommand",
    ),
    Binding::discovered(
        "cli",
        "launch.execpolicy.check",
        "Evaluate a command against execpolicy `.rules` files and print JSON (`codex execpolicy check`; hidden subcommand)",
        "cli/src/main.rs#Subcommand::Execpolicy, execpolicy/src/execpolicycheck.rs#ExecPolicyCheckCommand",
    ),
    Binding::discovered(
        "cli",
        "launch.doctor",
        "Diagnose local Codex installation, config, auth, and runtime health (`codex doctor` with `--json`, `--network-only`, `--summary`, `--all`, `--no-color`, `--ascii`, hidden `--feedback`/`--probe-filesystem-path`; overlaps App Server `client->server server/diagnostics`)",
        "cli/src/main.rs#Subcommand::Doctor, cli/src/doctor.rs#DoctorCommand",
    ),
    Binding::discovered(
        "cli",
        "launch.update",
        "Update Codex CLI and managed background server to the latest version (`codex update`)",
        "cli/src/main.rs#Subcommand::Update",
    ),
    Binding::discovered(
        "cli",
        "launch.completion",
        "Generate shell completion scripts for bash, elvish, fish, powershell, or zsh (`codex completion`)",
        "cli/src/main.rs#Subcommand::Completion, cli/src/main.rs#CompletionCommand",
    ),
    Binding::discovered(
        "cli",
        "launch.migrate_nfs_db",
        "Migrate configured SQLite databases in place to DELETE journal mode for NFS (`codex migrate-nfs-db [--staging-dir <DIR>]`; experimental, Unix-only, requires confirmation)",
        "cli/src/main.rs#Subcommand::MigrateNfsDb, cli/src/migrate_nfs_db.rs#MigrateNfsDbCommand",
    ),
    Binding::discovered(
        "cli",
        "launch.debug.models",
        "Render the raw model catalog as JSON (`codex debug models`, optional `--bundled`",
        "cli/src/main.rs#DebugSubcommand::Models",
    ),
    Binding::discovered(
        "cli",
        "launch.debug.prompt_input",
        "Render the model-visible prompt input list as JSON (`codex debug prompt-input [PROMPT] [-i <FILE>]`)",
        "cli/src/main.rs#DebugSubcommand::PromptInput",
    ),
    Binding::discovered(
        "cli",
        "launch.debug.app_server.send_message_v2",
        "Send a test user message to an app server via the v2 test client (`codex debug app-server send-message-v2`)",
        "cli/src/main.rs#DebugAppServerSubcommand::SendMessageV2",
    ),
    Binding::discovered(
        "cli",
        "launch.debug.trace_reduce",
        "Replay a rollout trace bundle and write reduced state JSON (`codex debug trace-reduce`; hidden)",
        "cli/src/main.rs#DebugSubcommand::TraceReduce · cli/src/main.rs#DebugTraceReduceCommand",
    ),
    Binding::discovered(
        "cli",
        "launch.internal.responses_api_proxy",
        "Run the internal Responses API HTTP proxy (`codex responses-api-proxy`; hidden internal)",
        "cli/src/main.rs#Subcommand::ResponsesApiProxy, responses-api-proxy/src/lib.rs#Args",
    ),
    Binding::discovered(
        "cli",
        "launch.internal.tcp_tunnel",
        "Forward SSH stdio or local TCP through an authenticated Cloud Portals gateway (`codex tcp-tunnel`; hidden internal)",
        "cli/src/main.rs#Subcommand::TcpTunnel, tcp-tunnel/src/lib.rs#Args",
    ),
    Binding::discovered(
        "cli",
        "launch.internal.sandbox_launcher",
        "Run the internal shared sandbox launcher helper (`codex --codex-run-as-sandbox-launcher`; hidden Unix-only arg1 dispatch)",
        "cli/src/main.rs#main, cli/src/shared_sandbox_launcher.rs#run",
    ),
    Binding::discovered(
        "cli",
        "launch.internal.apply_patch",
        "Apply a patch via internal multicall dispatch (reconciles argv0 `apply_patch`/`applypatch` and arg1 `--codex-run-as-apply-patch`)",
        "arg0/src/lib.rs#arg0_dispatch",
    ),
    Binding::discovered(
        "cli",
        "launch.internal.exec_helper",
        "Run the internal arg0 exec helper (`codex --codex-run-as-exec-helper`; hidden Unix-only arg1 dispatch)",
        "arg0/src/lib.rs#arg0_dispatch",
    ),
    Binding::discovered(
        "cli",
        "launch.internal.fs_helper",
        "Run the internal filesystem helper (`codex --codex-run-as-fs-helper`; hidden arg1 dispatch)",
        "arg0/src/lib.rs#arg0_dispatch",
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
