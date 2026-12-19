use crate::core::Operation;

pub const INVENTORY: &[Operation] = &[
    Operation::discovered(
        "interactive.command.add-dir",
        "Add a directory to the active TUI workspace via /add-dir",
        "third_party/jetski/cli/commands/add_workspace_dir.go#addWorkspaceDirCommand",
    ),
    Operation::discovered(
        "interactive.command.agents",
        "List available custom agents in the TUI via /agents",
        "third_party/jetski/cli/commands/agents.go#agentsCommand",
    ),
    Operation::discovered(
        "interactive.command.artifact",
        "View and review session artifacts via /artifact",
        "third_party/jetski/cli/commands/artifact.go#artifactCommand",
    ),
    Operation::discovered(
        "interactive.command.btw",
        "Ask a side question without interrupting the current task via /btw",
        "third_party/jetski/cli/commands/btw.go#btwCommand",
    ),
    Operation::discovered(
        "interactive.command.changelog",
        "Show release notes and changes in the TUI via /changelog",
        "third_party/jetski/cli/commands/changelog.go#changelogCommand",
    ),
    Operation::discovered(
        "interactive.command.clear",
        "Clear conversation and start a new one via /clear (alias /new)",
        "third_party/jetski/cli/commands/clear.go#clearCommand",
    ),
    Operation::discovered(
        "interactive.command.config",
        "Open interactive settings panel via /config (alias /settings)",
        "third_party/jetski/cli/commands/settings.go#configCommand",
    ),
    Operation::discovered(
        "interactive.command.context",
        "Visualize current context usage via /context",
        "third_party/jetski/cli/commands/context.go#contextCommand",
    ),
    Operation::discovered(
        "interactive.command.copy",
        "Copy the last or n-th planner response or /btw answer to the clipboard via /copy [n|btw]",
        "third_party/jetski/cli/commands/copy.go#copyCommand",
    ),
    Operation::discovered(
        "interactive.command.credentials",
        "Manage cloud credentials and secrets via /credentials [list|delete] (alias /creds)",
        "third_party/jetski/cli/commands/credentials.go#credentialsCommand",
    ),
    Operation::discovered(
        "interactive.command.credits",
        "Show remaining G1 credits and purchase link via /credits",
        "third_party/jetski/cli/commands/credits.go#creditsCommand",
    ),
    Operation::discovered(
        "interactive.command.diff",
        "View uncommitted changes and per-turn diffs via /diff",
        "third_party/jetski/cli/commands/diff.go#diffCommand",
    ),
    Operation::discovered(
        "interactive.command.effort",
        "Set the reasoning effort for the active TUI session via /effort",
        "third_party/jetski/cli/commands/effort.go#effortCommand",
    ),
    Operation::discovered(
        "interactive.command.exit",
        "Exit the CLI TUI via /exit (alias /quit)",
        "third_party/jetski/cli/commands/exit.go#exitCommand",
    ),
    Operation::discovered(
        "interactive.command.feedback",
        "Submit qualitative feedback to improve the agent via /feedback",
        "third_party/jetski/cli/commands/feedback.go#feedbackCommand",
    ),
    Operation::discovered(
        "interactive.command.fork",
        "Create a branch of the current conversation via /fork (alias /branch)",
        "third_party/jetski/cli/commands/fork.go#forkCommand",
    ),
    Operation::discovered(
        "interactive.command.help",
        "Show available commands and keybindings via /help",
        "third_party/jetski/cli/commands/help.go#helpCommand",
    ),
    Operation::discovered(
        "interactive.command.hooks",
        "Manage hook configurations for tool events interactively via /hooks",
        "third_party/jetski/cli/commands/hooks.go#hooksCommand",
    ),
    Operation::discovered(
        "interactive.command.keybindings",
        "Set custom keybindings in editor via /keybindings",
        "third_party/jetski/cli/commands/keybindings.go#keybindingsCommand",
    ),
    Operation::discovered(
        "interactive.command.logout",
        "Log out from the active account in the TUI via /logout",
        "third_party/jetski/cli/commands/logout.go#logoutCommand",
    ),
    Operation::discovered(
        "interactive.command.mcp",
        "Manage MCP servers interactively via /mcp",
        "third_party/jetski/cli/commands/mcp.go#mcpCommand",
    ),
    Operation::discovered(
        "interactive.command.model",
        "Set a model or run a single prompt on another model via /model [model]",
        "third_party/jetski/cli/commands/model.go#modelCommand",
    ),
    Operation::discovered(
        "interactive.command.open",
        "Open a file or view opened/edited files in the TUI via /open",
        "third_party/jetski/cli/commands/open.go#openCommand",
    ),
    Operation::discovered(
        "interactive.command.permissions",
        "Manage tool permissions interactively via /permissions",
        "third_party/jetski/cli/commands/permissions.go#permissionsCommand",
    ),
    Operation::discovered(
        "interactive.command.plugin",
        "Manage, discover, install, uninstall, enable, disable, or disconnect plugins via /plugin",
        "third_party/jetski/cli/commands/plugin.go#pluginCommand; third_party/jetski/cli/commands/plugin_cloud.go",
    ),
    Operation::discovered(
        "interactive.command.projects",
        "Create and edit projects via /projects",
        "third_party/jetski/cli/commands/projects.go#projectsCommand",
    ),
    Operation::discovered(
        "interactive.command.remote-control",
        "Turn on or disable remote control for the active session via /remote-control [off]",
        "third_party/jetski/cli/commands/remote_control.go#remoteControlCommand",
    ),
    Operation::discovered(
        "interactive.command.rename",
        "Rename the current conversation via /rename",
        "third_party/jetski/cli/commands/rename.go#renameCommand",
    ),
    Operation::discovered(
        "interactive.command.resume",
        "Browse and resume past conversations via /resume (aliases /switch, /conversation)",
        "third_party/jetski/cli/commands/load.go#resumeCommand",
    ),
    Operation::discovered(
        "interactive.command.rewind",
        "Rewind conversation to a previous message via /rewind (alias /undo)",
        "third_party/jetski/cli/commands/rewind.go#rewindCommand",
    ),
    Operation::discovered(
        "interactive.command.skills",
        "List available skills or reload skills from disk via /skills [reload]",
        "third_party/jetski/cli/commands/skills.go#skillsCommand",
    ),
    Operation::discovered(
        "interactive.command.statusline",
        "Toggle the TUI statusline via /statusline",
        "third_party/jetski/cli/commands/statusline.go#statuslineCommand",
    ),
    Operation::discovered(
        "interactive.command.tasks",
        "View background tasks via /tasks",
        "third_party/jetski/cli/commands/tasks.go#tasksCommand",
    ),
    Operation::discovered(
        "interactive.command.theme",
        "Select the CLI color scheme via /theme [scheme]",
        "third_party/jetski/cli/commands/theme.go#themeCommand",
    ),
    Operation::discovered(
        "interactive.command.thinking",
        "Toggle streaming the model's full thinking in the transcript via /thinking [on|off]",
        "third_party/jetski/cli/commands/thinking.go#thinkingCommand",
    ),
    Operation::discovered(
        "interactive.command.title",
        "Toggle custom terminal window title via /title",
        "third_party/jetski/cli/commands/title.go#titleCommand",
    ),
    Operation::discovered(
        "interactive.command.usage",
        "View model quota usage panel via /usage (alias /quota)",
        "third_party/jetski/cli/commands/usage.go#usageCommand",
    ),
    Operation::discovered(
        "interactive.command.voice",
        "Dictate a prompt using microphone via /voice (alias /record)",
        "third_party/jetski/cli/commands/voice.go#dictateCommand",
    ),
    Operation::discovered(
        "interactive.command.swarm",
        "View or open the live swarm board via /swarm board [--channel <name>]",
        "third_party/jetski/cli/swarm/tui/tui.go#NewLiveBoard",
    ),
    Operation::discovered(
        "interactive.keybinding.escape",
        "Cancel in-flight generation or dismiss active TUI modal/overlay via Escape",
        "third_party/jetski/cli/keybindings/keybindings.go#cli.escape/KeyEscape",
    ),
    Operation::discovered(
        "interactive.keybinding.exit",
        "Exit the interactive TUI via exit keybinding (default ctrl+d)",
        "third_party/jetski/cli/keybindings/keybindings.go#cli.exit/KeyExit",
    ),
    Operation::discovered(
        "interactive.keybinding.suspend",
        "Suspend the TUI process via suspend keybinding",
        "third_party/jetski/cli/keybindings/keybindings.go#cli.suspend/KeySuspend",
    ),
    Operation::discovered(
        "interactive.keybinding.clear-screen",
        "Clear the terminal screen via keybinding",
        "third_party/jetski/cli/keybindings/keybindings.go#cli.clear_screen/KeyClearScreen",
    ),
    Operation::discovered(
        "interactive.keybinding.cycle-mode",
        "Cycle the agent execution mode in the TUI via keybinding",
        "third_party/jetski/cli/keybindings/keybindings.go#cli.cycle_mode/KeyCycleMode",
    ),
    Operation::discovered(
        "interactive.keybinding.open-editor",
        "Open current prompt or artifact/diff file in external editor via keybinding",
        "third_party/jetski/cli/keybindings/keybindings.go#edit.open_editor/KeyOpenEditor",
    ),
    Operation::discovered(
        "interactive.keybinding.toggle-trajectory",
        "Toggle expanded tool/trajectory detail view via keybinding",
        "third_party/jetski/cli/keybindings/keybindings.go#view.toggle_trajectory/KeyToggleTrajectory",
    ),
    Operation::discovered(
        "interactive.keybinding.review-artifact",
        "Open artifact review mode via keybinding",
        "third_party/jetski/cli/keybindings/keybindings.go#view.review_artifact/KeyReviewArtifact",
    ),
    Operation::discovered(
        "interactive.keybinding.view-diff",
        "Open diff view via keybinding",
        "third_party/jetski/cli/keybindings/keybindings.go#KeyViewDiff",
    ),
    Operation::discovered(
        "interactive.keybinding.outline",
        "Open artifact/document outline view via keybinding",
        "third_party/jetski/cli/keybindings/keybindings.go#KeyOutline",
    ),
    Operation::discovered(
        "interactive.keybinding.search",
        "Open in-view/transcript search and step through matches via keybinding",
        "third_party/jetski/cli/keybindings/keybindings.go#KeySearch/KeyNextMatch/KeyPrevMatch",
    ),
    Operation::discovered(
        "interactive.keybinding.approval",
        "Approve, reject, approve-all, reject-all, or select numbered option (1-9) on interactive tool/prompt confirmation",
        "third_party/jetski/cli/keybindings/keybindings.go#confirm.yes/KeyApprove/KeyReject/KeyApproveAll/KeyRejectAll",
    ),
    Operation::discovered(
        "interactive.keybinding.subagent",
        "Fast-approve, jump to waiting, manage, kill, or respond to subagents via keybindings",
        "third_party/jetski/cli/keybindings/keybindings.go#subagent.approve_fast/KeySubagentManage/KeyKillSubagent",
    ),
    Operation::discovered(
        "interactive.keybinding.swarm-board",
        "Open or dismiss the live swarm board view via keybindings",
        "third_party/jetski/cli/keybindings/keybindings.go#swarm.board/swarm.dismiss/KeySwarmBoard",
    ),
    Operation::discovered(
        "interactive.keybinding.voice-dictation",
        "Start or toggle voice dictation via keybinding",
        "third_party/jetski/cli/keybindings/keybindings.go#voice.start_dictation/KeyToggleDictation",
    ),
    Operation::discovered(
        "interactive.keybinding.live-audio",
        "Toggle, mute, or stop live audio session via keybindings",
        "third_party/jetski/cli/keybindings/keybindings.go#live.toggle/live.mute/live.stop",
    ),
    Operation::discovered(
        "interactive.keybinding.composer-editing",
        "Undo, redo, yank, paste, insert newline, submit alternate, and Vim insert/normal editing bindings",
        "third_party/jetski/cli/keybindings/keybindings.go#edit.*/prompt.*/vim.*",
    ),
    Operation::discovered(
        "interactive.keybinding.navigation",
        "List and viewport navigation (up/down/left/right/page/half-page/top/bottom/tab) and item rename/delete",
        "third_party/jetski/cli/keybindings/keybindings.go#navigation.*/item.rename/item.delete",
    ),
    Operation::discovered(
        "interactive.keybinding.diff-navigation",
        "Diff view navigation across files, blocks, turns, full-file toggle, folds, and line numbers",
        "third_party/jetski/cli/keybindings/keybindings.go#KeyDiffViewNextFile..KeyDiffExpandFold",
    ),
    Operation::discovered(
        "interactive.keybinding.transcript-controls",
        "Transcript/artifact flatten, expand group, mermaid toggle, zoom, comment, copy prompt, and rewind bindings",
        "third_party/jetski/cli/keybindings/keybindings.go#KeyToggleFlatten/KeyZoomIn/KeyTranscriptCopyPrompt/KeyTranscriptRewind",
    ),
    Operation::discovered(
        "interactive.keybinding.shell-background",
        "Toggle inline shell or background a running command via keybindings",
        "third_party/jetski/cli/keybindings/keybindings.go#KeyToggleShell/KeyBackgroundCommand",
    ),
    Operation::discovered(
        "interactive.panel.tool-confirmation",
        "Interactive tool confirmation modal",
        "third_party/jetski/cli/model/tool_confirmation.go#ToolConfirmationModel",
    ),
    Operation::discovered(
        "interactive.panel.ask-question",
        "Interactive multi-option question prompt modal",
        "third_party/jetski/cli/model/ask_question.go#AskQuestionModel",
    ),
    Operation::discovered(
        "interactive.panel.workspace-trust",
        "Interactive workspace trust confirmation modal",
        "third_party/jetski/cli/model/workspace_trust.go#WorkspaceTrustModel",
    ),
    Operation::discovered(
        "interactive.panel.limit-options",
        "Interactive quota/limit reached action selector modal",
        "third_party/jetski/cli/model/limit_options.go#LimitOptionsModel",
    ),
    Operation::discovered(
        "interactive.panel.subagent-detail",
        "Inspect subagent trajectory and pending interactions",
        "third_party/jetski/cli/model/subagent_detail.go#SubagentDetailModel",
    ),
    Operation::discovered(
        "interactive.panel.task-detail",
        "Inspect a background task and its output",
        "third_party/jetski/cli/model/task_detail.go#TaskDetailModel",
    ),
    Operation::discovered(
        "interactive.panel.detail-view",
        "Interactive scrollable detail view overlay",
        "third_party/jetski/cli/layout/detail_view.go#DetailView",
    ),
    Operation::discovered(
        "interactive.panel.completion",
        "Inline slash-command, argument, and @-mention autocomplete popups",
        "third_party/jetski/cli/model/autocomplete.go#SuggestionModel",
    ),
    Operation::discovered(
        "interactive.keybinding.task-kill",
        "Stop a running task in the task list",
        "third_party/jetski/cli/keybindings/keybindings.go#tasks/KeyTaskKill",
    ),
    Operation::discovered(
        "interactive.keybinding.task-remove",
        "Remove an entry from the task list",
        "third_party/jetski/cli/keybindings/keybindings.go#tasks/KeyTaskRemove",
    ),
];
