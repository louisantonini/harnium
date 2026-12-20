use crate::core::Binding;

pub const INVENTORY: &[Binding] = &[
    Binding::discovered(
        "config",
        "config.statusline.command",
        "Observe live session telemetry via a configured settings.json statusLine shell command receiving JSON on stdin",
        "third_party/jetski/cli/types/settings.go#StatusLineConfig; third_party/jetski/cli/store/statusline_runner.go#StatusLineRunner.run",
    ),
    Binding::discovered(
        "config",
        "config.settings.permissions",
        "Configure persistent tool permission rules (permissions.allow, permissions.deny, permissions.ask) in settings.json",
        "agy 1.5.31 arm64 · types.CliSetting@0xdf161a8, types.Permissions@0xd736b88, release_note@0x5512657",
    ),
    Binding::discovered(
        "config",
        "config.settings.tool-permission",
        "Configure persistent tool permission preset (toolPermission) in settings.json",
        "agy 1.5.31 arm64 · types.CliSetting@0xdf161a8, daemonsettings.(*Provider).GetPermissionPreset, model.remoteSettingFields@0x43b4a84",
    ),
    Binding::discovered(
        "config",
        "config.settings.terminal-sandbox",
        "Enable or disable persistent terminal sandbox enforcement (enableTerminalSandbox) in settings.json",
        "agy 1.5.31 arm64 · types.CliSetting@0xdf161a8, daemonsettings.(*Provider).GetEnableTerminalSandbox",
    ),
    Binding::discovered(
        "config",
        "config.settings.allow-non-workspace-access",
        "Allow or restrict persistent file access outside workspace roots (allowNonWorkspaceAccess) in settings.json",
        "agy 1.5.31 arm64 · types.CliSetting@0xdf161a8, daemonsettings.(*Provider).GetAllowNonWorkspaceAccess",
    ),
    Binding::discovered(
        "config",
        "config.settings.agent-mode",
        "Set persistent default agent execution mode (agentMode) in settings.json",
        "agy 1.5.31 arm64 · types.CliSetting@0xdf161a8, daemonsettings.(*Provider).agentMode, model.remoteSettingFields@0x43b492c",
    ),
    Binding::discovered(
        "config",
        "config.settings.artifact-review-policy",
        "Configure artifact review confirmation policy (artifactReviewPolicy) in settings.json",
        "agy 1.5.31 arm64 · types.CliSetting@0xdf161a8, model.remoteSettingFields@0x43b4c04, store.(*Manager).SetArtifactReviewPolicy",
    ),
    Binding::discovered(
        "config",
        "config.settings.model",
        "Set persistent default model (model) in settings.json",
        "agy 1.5.31 arm64 · types.CliSetting@0xdf161a8, store.(*Manager).SetDefaultModel",
    ),
    Binding::discovered(
        "config",
        "config.settings.usage-indicators",
        "Configure prompt/status-line usage indicators (usageIndicators: context, quota, reset) in settings.json",
        "agy 1.5.31 arm64 · types.CliSetting@0xdf161a8, model.usageIndicatorsField@0x43d5c10, store.(*Manager).applySettingsSideEffects@0x3fdcbe0",
    ),
    Binding::discovered(
        "config",
        "config.settings.alt-screen-mode",
        "Configure alternate screen vs native scrollback rendering mode (altScreenMode) in settings.json",
        "agy 1.5.31 arm64 · types.CliSetting@0xdf161a8, model.settingFields.func1@0x442e8b4",
    ),
    Binding::discovered(
        "config",
        "config.settings.verbosity",
        "Configure TUI tool/thought output verbosity level (verbosity) in settings.json",
        "agy 1.5.31 arm64 · types.CliSetting@0xdf161a8, model.settingFields.func1@0x442e414",
    ),
    Binding::discovered(
        "config",
        "config.settings.queued-messages",
        "Configure whether mid-turn messages queue or send immediately (queuedMessages) in settings.json",
        "agy 1.5.31 arm64 · types.CliSetting@0xdf161a8, model.settingFields.func1@0x442f480",
    ),
    Binding::discovered(
        "config",
        "config.settings.picker-grouping",
        "Configure conversation picker workspace grouping vs flat list (pickerGrouping) in settings.json",
        "agy 1.5.31 arm64 · types.CliSetting@0xdf161a8, model.settingFields.func1@0x442efe0",
    ),
    Binding::discovered(
        "config",
        "config.settings.copy-on-select",
        "Toggle automatic clipboard copy on text selection (copyOnSelect) in settings.json",
        "agy 1.5.31 arm64 · types.CliSetting@0xdf161a8, model.appendExternalSettingFields@0x43d41c4",
    ),
    Binding::discovered(
        "config",
        "config.settings.history-size",
        "Configure saved input history limit (historySize) in settings.json",
        "agy 1.5.31 arm64 · types.CliSetting@0xdf161a8, types.ParseSettingsFields@0xfb33e4",
    ),
];
