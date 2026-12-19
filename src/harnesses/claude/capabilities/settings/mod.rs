mod config;
mod defaults;
use crate::core::Operation;

#[rustfmt::skip]
pub const INVENTORY:&[Operation]=&[
    config::OPERATION,
    Operation::discovered(
        "cli.auto-mode.critique",
        "Request model feedback on custom auto mode rules",
        "claude auto-mode critique --help",
    ),
    defaults::OPERATION,
    Operation::discovered(
        "cli.auto-mode.reset",
        "Remove user auto mode overrides",
        "claude auto-mode reset --help",
    ),
    Operation::discovered(
        "cli.permissions",
        "Set the initial permission mode",
        "claude --help · --permission-mode",
    ),
    Operation::discovered(
        "cli.permissions.enable-bypass",
        "Make permission bypass available without activating it",
        "claude --help · --allow-dangerously-skip-permissions",
    ),
    Operation::discovered(
        "cli.permissions.bypass",
        "Start with permission checks bypassed",
        "claude --help · --dangerously-skip-permissions",
    ),
    Operation::discovered(
        "cli.settings",
        "Supply session settings",
        "claude --help · --settings",
    ),
    Operation::discovered(
        "cli.settings.sources",
        "Choose settings sources",
        "claude --help · --setting-sources",
    ),
    Operation::discovered(
        "interactive.command.config",
        "Edit settings interactively or by key",
        "/config /settings",
    ),
    Operation::discovered(
        "interactive.command.effort",
        "Set the current model’s effort level",
        "/effort",
    ),
    Operation::discovered(
        "interactive.command.model",
        "Open the model picker",
        "/model chat:modelPicker",
    ),
    Operation::discovered(
        "interactive.command.permissions",
        "Edit tool permission rules",
        "/permissions /allowed-tools",
    ),
    export!("settings.resolve",resolveSettings,"Resolve effective Claude Code settings and provenance without spawning the CLI (alpha)"),
    query!("permissions.mode",setPermissionMode,"Change the running session's permission mode and report the effective mode"),
    query!("permissions.mcp-override",setMcpPermissionModeOverride,"Tighten or clear a named MCP server's permission override"),
    query!("model.select",setModel,"Change the model for subsequent responses or restore the default","/model <model>"),
    query!("model.thinking",setMaxThinkingTokens,"Adjust the thinking budget and display for this session (deprecated)"),
    query!("settings.apply",applyFlagSettings,"Merge runtime settings into the session flag layer"),
    query!("settings.update",updateSettings,"Persist allowed settings to the selected settings file"),
    query!("models.list",supportedModels,"List models available for this session"),
];
