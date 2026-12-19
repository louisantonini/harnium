use crate::core::contract::{Contract, Effect, Response, flag, positional};
use crate::core::{Implementation, Operation, Output, Result, Target};
use std::process::Command;

pub const INVENTORY: &[Operation] = &[
    Operation::new(
        "extensions.plugin.list",
        "List installed plugins as JSON",
        "agy 1.5.31 · agy plugin list [--json] · agy plugin --help · agy plugins --help",
        &[Implementation::native(Target::Library(plugin_list))],
    )
    .bind(Contract {
        path: "plugin list",
        args: Vec::new,
        effect: Effect::Read,
        response: Response::Native("JSON"),
    }),
    Operation::discovered(
        "extensions.plugin.import",
        "Import plugins from Gemini or Claude",
        "agy 1.5.31 · agy plugin import [source] · agy plugin --help · agy plugins --help",
    ),
    Operation::discovered(
        "extensions.plugin.install",
        "Install a plugin from a directory or marketplace target (plugin[@marketplace])",
        "agy 1.5.31 · agy plugin install <target> · agy plugin --help · agy plugins --help",
    ),
    Operation::discovered(
        "extensions.plugin.uninstall",
        "Uninstall an installed plugin",
        "agy 1.5.31 · agy plugin uninstall <name> · agy plugin --help · agy plugins --help",
    ),
    Operation::discovered(
        "extensions.plugin.enable",
        "Enable an installed plugin",
        "agy 1.5.31 · agy plugin enable <name> · agy plugin --help · agy plugins --help",
    ),
    Operation::discovered(
        "extensions.plugin.disable",
        "Disable an installed plugin",
        "agy 1.5.31 · agy plugin disable <name> · agy plugin --help · agy plugins --help",
    ),
    Operation::new(
        "extensions.plugin.validate",
        "Validate a plugin manifest and files or marketplace catalog as JSON",
        "agy 1.5.31 · agy plugin validate --help · agy plugin --help · agy plugins --help",
        &[Implementation::native(Target::Library(plugin_validate))],
    )
    .bind(Contract {
        path: "plugin validate",
        args: || vec![positional("TARGET"), flag("strict")],
        effect: Effect::Read,
        response: Response::Native("JSON and validation exit status"),
    }),
    Operation::discovered(
        "extensions.plugin.link",
        "Generate a link to a marketplace target",
        "agy 1.5.31 · agy plugin link <mp> <target> · agy plugin --help · agy plugins --help",
    ),
    Operation::discovered(
        "extensions.mcp.add",
        "Add or update a named stdio or HTTP MCP server configuration with optional environment variables and HTTP headers",
        "agy 1.5.31 · agy mcp add --help",
    ),
    Operation::discovered(
        "extensions.mcp.remove",
        "Remove a configured MCP server by name",
        "agy 1.5.31 · agy mcp remove --help",
    ),
    Operation::discovered(
        "extensions.mcp.list",
        "List all configured MCP servers",
        "agy 1.5.31 · agy mcp list --help",
    ),
    Operation::discovered(
        "extensions.mcp.enable",
        "Enable a configured MCP server by name",
        "agy 1.5.31 · agy mcp enable --help",
    ),
    Operation::discovered(
        "extensions.mcp.disable",
        "Disable a configured MCP server by name",
        "agy 1.5.31 · agy mcp disable --help",
    ),
    Operation::new(
        "extensions.agent.list",
        "List available agents",
        "agy 1.5.31 · agy agents (alias agy agent) · agy agent --help · agy agents --help",
        &[Implementation::native(Target::Global(list_agents))],
    )
    .bind(Contract {
        path: "agent list",
        args: Vec::new,
        effect: Effect::Read,
        response: Response::Native("Antigravity streams and exit status"),
    }),
    Operation::discovered(
        "hooks.register.config",
        "Discover and load hooks.json definitions from workspace .agents/ (and .agent/, _agents/, _agent/), ~/.gemini/config/hooks.json, and enabled plugins",
        "agy-customizations/docs/hooks.md; cortex/customization/hooks/jsonhook#ParseHooksFile",
    ),
    Operation::discovered(
        "hooks.SessionStart",
        "Run SessionStart command hooks once when a new session starts and optionally inject steps",
        "agy-customizations/docs/hooks.md; hooks_pb.SessionStartHookArgs/Result; hookcaller.CallSessionStartHook",
    ),
    Operation::discovered(
        "hooks.PreToolUse",
        "Run regex-matched PreToolUse command hooks before tool execution to allow, deny, ask, override permissions, or overwrite arguments",
        "agy-customizations/docs/hooks.md; hooks_pb.PreToolHookArgs/Result; hookcaller.CallPreToolHook",
    ),
    Operation::discovered(
        "hooks.PostToolUse",
        "Run regex-matched PostToolUse command hooks after tool completion to inspect results or overwriteResult",
        "agy-customizations/docs/hooks.md; hooks_pb.PostToolHookArgs/Result; hookcaller.CallPostToolHook",
    ),
    Operation::discovered(
        "hooks.PreInvocation",
        "Run PreInvocation command hooks before each model call to inject steps or terminate the turn",
        "agy-customizations/docs/hooks.md; hooks_pb.PreInvocationHookArgs/Result; hookcaller.CallPreInvocationHook",
    ),
    Operation::discovered(
        "hooks.PostInvocation",
        "Run PostInvocation command hooks after model/tool invocation to inject steps or force continuation/termination",
        "agy-customizations/docs/hooks.md; hooks_pb.PostInvocationHookArgs/Result; hookcaller.CallPostInvocationHook",
    ),
    Operation::discovered(
        "hooks.Stop",
        "Run Stop command hooks on loop termination with decision=continue to keep executing",
        "agy-customizations/docs/hooks.md; hooks_pb.StopHookArgs/Result; hookcaller.CallStopHook",
    ),
    Operation::discovered(
        "extensions.skill.discover",
        "Discover skills (SKILL.md, .agents/skills, ~/.gemini/config/skills, ~/.agents/skills, skills.json, plugin skills/) for progressive-disclosure model injection",
        "agy-customizations/SKILL.md; agy-customizations/docs/skills.md; language_server/backend/skills.go",
    ),
    Operation::discovered(
        "extensions.skill.invoke",
        "Invoke discovered skills or workflows as stackable leading /<name> slash commands (disabled in print mode via --disable-slash-commands)",
        "third_party/jetski/cli/slashcmd/slashcmd.go; cortex/slashcommands#GetSkillSlashCommands",
    ),
    Operation::discovered(
        "extensions.plugin.register",
        "Discover and load plugins (plugin.json, .antigravity-plugin, .gemini-plugin, .claude-plugin) from .agents/plugins/, ~/.gemini/config/plugins/, and plugins.json",
        "agy-customizations/docs/plugins.md; third_party/jetski/cli/plugins/plugin.go",
    ),
    Operation::discovered(
        "extensions.mcp.register",
        "Load configured stdio and Streamable HTTP MCP servers from ~/.gemini/config/mcp_config.json and enabled plugin mcp_config.json/.mcp.json into the agent toolset",
        "agy-customizations/docs/mcp_servers.md; cortex/core/components/mcp_loader.go",
    ),
    Operation::discovered(
        "extensions.agent.register",
        "Discover and load custom Markdown agents (agent.md / agents/*.md) from .agents/agents/, ~/.gemini/config/agents/, and agents.json",
        "third_party/jetski/cli/plugins/plugin.go#scanAgents",
    ),
    Operation::discovered(
        "extensions.rules.register",
        "Discover and apply hierarchical and contextual rules from GEMINI.md, AGENTS.md, .agents/rules/*.md, rules.json, and plugin rules/",
        "agy-customizations/SKILL.md; agy-customizations/docs/rules.md; cortex/core/prehooks/directory_customizations_hook.go",
    ),
    Operation::discovered(
        "extensions.workflows.register",
        "Discover legacy Markdown workflows from .agents/workflows/*.md, ~/.gemini/config/workflows/*.md, and workflows.json",
        "cortex/slashcommands/slash_commands.go#GetWorkflowSlashCommands",
    ),
    Operation::discovered(
        "extensions.subagent.define",
        "Define custom subagent types dynamically at runtime via the define_subagent tool",
        "cortex/tools/subagent/define.go",
    ),
    Operation::discovered(
        "extensions.subagent.invoke",
        "Invoke an isolated subagent with model and workspace mode (inherit, branch, share) via the invoke_subagent tool",
        "cortex/tools/subagent/invoke.go",
    ),
    Operation::discovered(
        "extensions.subagent.manage",
        "List or kill running subagents via the manage_subagents tool",
        "cortex/tools/subagent/manage.go",
    ),
    Operation::discovered(
        "extensions.workflow.run",
        "Execute Python multi-agent workflow orchestration scripts via the run_workflow tool",
        "cortex/core/tools/runworkflow",
    ),
];

fn plugin_list(_: &clap::ArgMatches) -> Result<Output> {
    Ok(Output::Exec(build_plugin_list_command()))
}

fn plugin_validate(matches: &clap::ArgMatches) -> Result<Output> {
    let target = matches
        .get_one::<String>("TARGET")
        .ok_or("missing TARGET")?;
    let strict = matches.get_flag("strict");
    Ok(Output::Exec(build_plugin_validate_command(target, strict)?))
}

fn build_plugin_list_args() -> [&'static str; 3] {
    ["plugin", "list", "--json"]
}

fn build_plugin_list_command() -> Command {
    let mut cmd = Command::new("agy");
    cmd.args(build_plugin_list_args());
    cmd
}

fn validate_target(target: &str) -> Result<()> {
    if target.trim().is_empty() || target.starts_with('-') || target.contains('\0') {
        return Err(
            "invalid TARGET: expected a non-empty plugin path or target not starting with '-'"
                .into(),
        );
    }
    Ok(())
}

fn build_plugin_validate_args(target: &str, strict: bool) -> Result<Vec<&str>> {
    validate_target(target)?;
    let mut argv = Vec::with_capacity(5);
    argv.extend(["plugin", "validate", target]);
    if strict {
        argv.push("--strict");
    }
    argv.push("--json");
    Ok(argv)
}

fn build_plugin_validate_command(target: &str, strict: bool) -> Result<Command> {
    let argv = build_plugin_validate_args(target, strict)?;
    let mut cmd = Command::new("agy");
    cmd.args(argv);
    Ok(cmd)
}

pub(crate) fn agent_list_command(args: &[String]) -> Result<Command> {
    if !args.is_empty() {
        return Err("agent list takes no arguments".into());
    }
    let mut cmd = Command::new("agy");
    cmd.arg("agents");
    Ok(cmd)
}

fn list_agents(args: &[String]) -> Result<Output> {
    Ok(Output::Exec(agent_list_command(args)?))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::ffi::OsStr;

    fn operation(name: &str) -> &'static Operation {
        INVENTORY
            .iter()
            .find(|op| op.name == name)
            .expect("operation in inventory")
    }

    #[test]
    fn builds_readonly_plugin_list_native_command() {
        assert_eq!(build_plugin_list_args(), ["plugin", "list", "--json"]);
        let cmd = build_plugin_list_command();
        assert_eq!(cmd.get_program(), OsStr::new("agy"));
        let argv: Vec<_> = cmd.get_args().collect();
        assert_eq!(
            argv,
            [
                OsStr::new("plugin"),
                OsStr::new("list"),
                OsStr::new("--json")
            ]
        );
    }

    #[test]
    fn builds_readonly_plugin_validate_native_command() {
        assert_eq!(
            build_plugin_validate_args("./my-plugin", false).unwrap(),
            ["plugin", "validate", "./my-plugin", "--json"]
        );
        assert_eq!(
            build_plugin_validate_args("./my-plugin", true).unwrap(),
            ["plugin", "validate", "./my-plugin", "--strict", "--json"]
        );
        assert_eq!(
            build_plugin_validate_args("catalog@market", true).unwrap(),
            ["plugin", "validate", "catalog@market", "--strict", "--json"]
        );

        let cmd = build_plugin_validate_command("./demo", true).unwrap();
        assert_eq!(cmd.get_program(), OsStr::new("agy"));
        let argv: Vec<_> = cmd.get_args().collect();
        assert_eq!(
            argv,
            [
                OsStr::new("plugin"),
                OsStr::new("validate"),
                OsStr::new("./demo"),
                OsStr::new("--strict"),
                OsStr::new("--json"),
            ]
        );
    }

    #[test]
    fn rejects_invalid_validate_targets() {
        for bad in ["", "   ", "\t", "-", "-s", "--strict", "--json", "a\0b"] {
            assert!(
                build_plugin_validate_args(bad, false).is_err(),
                "expected target {bad:?} to be rejected"
            );
            assert!(
                build_plugin_validate_command(bad, true).is_err(),
                "expected strict target {bad:?} to be rejected"
            );
        }
    }

    #[test]
    fn contracts_enforce_typed_flags_and_readonly_handoff() {
        let list_spec = operation("extensions.plugin.list")
            .contract
            .expect("plugin list contract");
        list_spec.parser().debug_assert();
        assert!(matches!(list_spec.effect, Effect::Read));
        assert!(matches!(list_spec.response, Response::Native(_)));
        assert!(
            list_spec
                .parser()
                .try_get_matches_from(["plugin list"])
                .is_ok()
        );
        for bad in [
            &["plugin list", "--json"][..],
            &["plugin list", "--strict"],
            &["plugin list", "extra"],
        ] {
            assert!(
                list_spec.parser().try_get_matches_from(bad).is_err(),
                "expected list args {bad:?} to fail"
            );
        }

        let validate_spec = operation("extensions.plugin.validate")
            .contract
            .expect("plugin validate contract");
        validate_spec.parser().debug_assert();
        assert!(matches!(validate_spec.effect, Effect::Read));
        assert!(matches!(validate_spec.response, Response::Native(_)));

        let m1 = validate_spec
            .parser()
            .try_get_matches_from(["plugin validate", "./plugin"])
            .unwrap();
        assert_eq!(
            m1.get_one::<String>("TARGET").map(String::as_str),
            Some("./plugin")
        );
        assert!(!m1.get_flag("strict"));

        let m2 = validate_spec
            .parser()
            .try_get_matches_from(["plugin validate", "--strict", "./plugin"])
            .unwrap();
        assert_eq!(
            m2.get_one::<String>("TARGET").map(String::as_str),
            Some("./plugin")
        );
        assert!(m2.get_flag("strict"));

        let m3 = validate_spec
            .parser()
            .try_get_matches_from(["plugin validate", "./plugin", "--strict"])
            .unwrap();
        assert_eq!(
            m3.get_one::<String>("TARGET").map(String::as_str),
            Some("./plugin")
        );
        assert!(m3.get_flag("strict"));

        for bad in [
            &["plugin validate"][..],
            &["plugin validate", "--strict"],
            &["plugin validate", "./a", "./b"],
            &["plugin validate", "./a", "--json"],
            &["plugin validate", "./a", "--unknown"],
            &["plugin validate", "./a", "--strict", "--strict"],
        ] {
            assert!(
                validate_spec.parser().try_get_matches_from(bad).is_err(),
                "expected validate args {bad:?} to fail"
            );
        }
    }

    #[test]
    fn readonly_extension_operations_are_implemented_and_truthfully_unverified() {
        for op in INVENTORY {
            let expected_impl = matches!(
                op.name,
                "extensions.plugin.list" | "extensions.plugin.validate" | "extensions.agent.list"
            );
            assert_eq!(op.implemented(), expected_impl, "op {}", op.name);
            assert_eq!(op.contract.is_some(), expected_impl, "contract {}", op.name);
            for route in op.implementations {
                assert!(
                    route.tested.is_none(),
                    "fake-argv tests must not claim live agy verification for {}",
                    op.name
                );
            }
        }
    }

    #[test]
    fn builds_exact_agy_agents_command_with_no_extra_args() {
        let cmd = agent_list_command(&[]).expect("agent list command");
        assert_eq!(cmd.get_program(), OsStr::new("agy"));
        let argv: Vec<&OsStr> = cmd.get_args().collect();
        assert_eq!(argv, vec![OsStr::new("agents")]);
    }

    #[test]
    fn rejects_unexpected_arguments() {
        for bad in [
            vec!["--json".to_owned()],
            vec!["--all".to_owned()],
            vec!["extra".to_owned()],
            vec!["--".to_owned()],
            vec!["".to_owned()],
        ] {
            let err = agent_list_command(&bad).expect_err("expected error");
            assert!(err.to_string().contains("no arguments"), "got: {err}");
        }
    }

    #[test]
    fn operation_contract_is_readonly_native_handoff_and_unverified() {
        let op = INVENTORY
            .iter()
            .find(|op| op.name == "extensions.agent.list")
            .expect("extensions.agent.list operation");
        assert!(op.implemented());
        assert_eq!(op.implementations.len(), 1);
        assert_eq!(op.implementations[0].id, "cli");
        assert!(!op.implementations[0].custom);
        assert!(op.implementations[0].tested.is_none());

        let spec = op.contract.expect("contract");
        assert_eq!(spec.path, "agent list");
        assert!(matches!(spec.effect, Effect::Read));
        assert!(matches!(spec.response, Response::Native(_)));
        assert!((spec.args)().is_empty());
        spec.parser().debug_assert();
    }
}
