use crate::core::Operation;

pub const OPERATIONS: &[Operation] = &[
    Operation::discovered(
        "cli.agents",
        "Open agent view with optional directory filter and dispatch defaults",
        "claude agents --help",
    ),
    Operation::discovered(
        "cli.auth.login",
        "Sign in to Claude",
        "claude auth login --help · /login",
    ),
    Operation::discovered(
        "cli.auth.logout",
        "Sign out of the current account",
        "claude auth logout --help · /logout",
    ),
    Operation::discovered(
        "cli.auth.status",
        "Report authentication status",
        "claude auth status --help",
    ),
    Operation::discovered(
        "cli.auto-mode.config",
        "Read effective auto mode rules",
        "claude auto-mode config --help",
    ),
    Operation::discovered(
        "cli.auto-mode.critique",
        "Request model feedback on custom auto mode rules",
        "claude auto-mode critique --help",
    ),
    super::defaults::OPERATION,
    Operation::discovered(
        "cli.auto-mode.reset",
        "Remove user auto mode overrides",
        "claude auto-mode reset --help",
    ),
    Operation::discovered(
        "cli.doctor",
        "Inspect installation and settings health",
        "claude doctor --help",
    ),
    Operation::discovered(
        "cli.gateway",
        "Run the enterprise authentication and telemetry gateway",
        "claude gateway --help",
    ),
    Operation::discovered(
        "cli.import",
        "Import configuration from another coding agent",
        "claude import --help · /import",
    ),
    Operation::discovered(
        "cli.import.preview",
        "Preview a configuration import",
        "claude import --help · --dry-run",
    ),
    Operation::discovered(
        "cli.install",
        "Install a selected native build",
        "claude install --help · /install",
    ),
    Operation::discovered(
        "cli.update",
        "Check for updates and apply an available update",
        "claude update --help",
    ),
    Operation::discovered(
        "cli.setup-token",
        "Set up a long-lived subscription token",
        "claude setup-token --help",
    ),
    Operation::discovered(
        "cli.purge",
        "Delete local Claude data for selected projects",
        "claude purge --help",
    ),
    Operation::discovered(
        "cli.purge.preview",
        "Preview deletion of local project data",
        "claude purge --help · --dry-run",
    ),
    Operation::discovered(
        "cli.respawn",
        "Restart selected background sessions on the current binary",
        "claude respawn --help",
    ),
    Operation::discovered(
        "cli.rm",
        "Remove a background session and its worktree while retaining the transcript",
        "claude rm --help",
    ),
    Operation::discovered(
        "cli.ultrareview",
        "Request cloud review of a branch or pull request",
        "claude ultrareview --help · /ultrareview",
    ),
    Operation::discovered(
        "cli.daemon.run",
        "Run the background supervisor in the foreground",
        "claude daemon --help · run",
    ),
    Operation::discovered(
        "cli.daemon.status",
        "Read the supervisor process identity, version and uptime",
        "claude daemon --help · status",
    ),
    Operation::discovered(
        "cli.daemon.logs",
        "Follow the supervisor log",
        "claude daemon --help · logs",
    ),
    Operation::discovered(
        "cli.daemon.uninstall",
        "Remove the installed background service",
        "claude daemon --help · uninstall",
    ),
    Operation::discovered(
        "cli.daemon.stop",
        "Stop the supervisor and terminate background sessions",
        "claude daemon --help · stop",
    ),
    Operation::discovered(
        "cli.daemon.detach",
        "Stop the supervisor while leaving workers running",
        "claude daemon --help · stop --keep-workers",
    ),
    Operation::discovered(
        "cli.remote-control",
        "Serve local sessions to remote clients with a spawn mode and capacity",
        "claude remote-control --help",
    ),
    Operation::discovered(
        "cli.remote-control.reattach",
        "Reconnect the remote server to a previously recorded session",
        "claude remote-control --help · --continue --session-id",
    ),
    Operation::discovered(
        "cli.mcp.add",
        "Register a named MCP server from a command, URL or JSON definition",
        "claude mcp add --help · claude mcp add-json --help",
    ),
    Operation::discovered(
        "cli.mcp.import",
        "Import MCP servers from Claude Desktop",
        "claude mcp add-from-claude-desktop --help",
    ),
    Operation::discovered(
        "cli.mcp.get",
        "Inspect a named MCP server and check health where approved",
        "claude mcp get --help",
    ),
    Operation::discovered(
        "cli.mcp.list",
        "List configured MCP servers and check health where approved",
        "claude mcp list --help",
    ),
    Operation::discovered(
        "cli.mcp.login",
        "Authenticate to an MCP server or connector",
        "claude mcp login --help",
    ),
    Operation::discovered(
        "cli.mcp.logout",
        "Clear saved OAuth credentials for an MCP server",
        "claude mcp logout --help",
    ),
    Operation::discovered(
        "cli.mcp.remove",
        "Remove a named MCP server from a configuration scope",
        "claude mcp remove --help",
    ),
    Operation::discovered(
        "cli.mcp.reset-project-choices",
        "Reset project MCP approval and rejection decisions",
        "claude mcp reset-project-choices --help",
    ),
    Operation::discovered(
        "cli.mcp.serve",
        "Run Claude Code as an MCP server",
        "claude mcp serve --help",
    ),
    Operation::discovered(
        "cli.plugin.configure",
        "Inspect plugin options and unset values",
        "claude plugin configure --help",
    ),
    Operation::discovered(
        "cli.plugin.configure.save",
        "Save plugin configuration supplied on stdin",
        "claude plugin configure --help · --values-stdin",
    ),
    Operation::discovered(
        "cli.plugin.details",
        "Report plugin components and estimated token cost",
        "claude plugin details --help",
    ),
    Operation::discovered(
        "cli.plugin.disable",
        "Disable selected plugins in a given scope",
        "claude plugin disable --help",
    ),
    Operation::discovered(
        "cli.plugin.enable",
        "Enable a plugin in a given scope",
        "claude plugin enable --help",
    ),
    Operation::discovered(
        "cli.plugin.eval",
        "Run a plugin evaluation suite and report scores",
        "claude plugin eval --help",
    ),
    Operation::discovered(
        "cli.plugin.eval.init",
        "Create an evaluation suite interactively or from a template",
        "claude plugin eval init --help",
    ),
    Operation::discovered(
        "cli.plugin.eval.publish",
        "Publish a plugin evaluation report",
        "claude plugin eval --help · --publish-report",
    ),
    Operation::discovered(
        "cli.plugin.init",
        "Scaffold a named plugin",
        "claude plugin init --help",
    ),
    Operation::discovered(
        "cli.plugin.install",
        "Install a plugin from a marketplace",
        "claude plugin install --help",
    ),
    super::plugins::OPERATION,
    Operation::discovered(
        "cli.plugin.available",
        "List plugins available through marketplaces",
        "claude plugin list --help · --available",
    ),
    Operation::discovered(
        "cli.plugin.prune",
        "Remove unneeded automatic dependencies",
        "claude plugin prune --help",
    ),
    Operation::discovered(
        "cli.plugin.prune.preview",
        "Preview unneeded automatic dependencies",
        "claude plugin prune --help · --dry-run",
    ),
    Operation::discovered(
        "cli.plugin.restore-set-aside",
        "Restore plugin options and secrets set aside after a source change",
        "claude plugin restore-set-aside --help",
    ),
    Operation::discovered(
        "cli.plugin.discard-set-aside",
        "Discard plugin options and secrets set aside after a source change",
        "claude plugin restore-set-aside --help · --discard",
    ),
    Operation::discovered(
        "cli.plugin.tag",
        "Validate the version and create a plugin release tag",
        "claude plugin tag --help",
    ),
    Operation::discovered(
        "cli.plugin.tag.preview",
        "Preview a plugin release tag",
        "claude plugin tag --help · --dry-run",
    ),
    Operation::discovered(
        "cli.plugin.tag.push",
        "Publish the plugin release tag to a Git remote",
        "claude plugin tag --help · --push",
    ),
    Operation::discovered(
        "cli.plugin.test",
        "Run tests for a mod directory",
        "claude plugin test --help",
    ),
    Operation::discovered(
        "cli.plugin.uninstall",
        "Uninstall a plugin with optional data retention and pruning",
        "claude plugin uninstall --help",
    ),
    Operation::discovered(
        "cli.plugin.update",
        "Update an installed plugin for the next launch",
        "claude plugin update --help",
    ),
    Operation::discovered(
        "cli.plugin.validate",
        "Validate manifests or a directory of plugin components",
        "claude plugin validate --help",
    ),
    Operation::discovered(
        "cli.plugin.marketplace.add",
        "Register a marketplace source",
        "claude plugin marketplace add --help",
    ),
    super::marketplaces::OPERATION,
    Operation::discovered(
        "cli.plugin.marketplace.remove",
        "Remove a registered marketplace",
        "claude plugin marketplace remove --help",
    ),
    Operation::discovered(
        "cli.plugin.marketplace.update",
        "Refresh selected marketplaces from their sources",
        "claude plugin marketplace update --help",
    ),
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
        "cli.resume",
        "Continue an existing conversation by recency, session or pull request",
        "claude --help · --continue --resume --from-pr",
    ),
    Operation::discovered(
        "cli.fork",
        "Resume an existing conversation under a new session identity",
        "claude --help · --fork-session",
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
        "cli.remote-control.interactive",
        "Start remote control alongside the interactive session",
        "claude --help · --remote-control",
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
        "cli.model",
        "Select the initial model",
        "claude --help · --model",
    ),
    Operation::discovered(
        "cli.effort",
        "Set the initial effort level",
        "claude --help · --effort",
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
        "cli.system-prompt.append",
        "Append instructions to the default system prompt",
        "claude --help · --append-system-prompt",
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
        "cli.permissions",
        "Set the initial permission mode",
        "claude --help · --permission-mode",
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
        "cli.mcp.load",
        "Load session MCP definitions with optional isolation from other sources",
        "claude --help · --mcp-config --strict-mcp-config",
    ),
    Operation::discovered(
        "cli.plugin.load",
        "Load session plugins from directories, archives or URLs",
        "claude --help · --plugin-dir --plugin-url",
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
