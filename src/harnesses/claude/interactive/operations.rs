use crate::core::Operation;

// Native identifiers are relative to the adapter target. Entries may be mode or account dependent.
pub const OPERATIONS: &[Operation] = &[
    Operation::discovered(
        "interactive.command.access",
        "View account verification program membership",
        "/access",
    ),
    Operation::discovered(
        "interactive.command.add-dir",
        "Extend the working directory set of this session",
        "/add-dir",
    ),
    Operation::discovered(
        "interactive.command.advisor",
        "Configure consultation with an advisor model",
        "/advisor",
    ),
    Operation::discovered(
        "interactive.command.agents",
        "Display the migration notice for subagent management",
        "/agents",
    ),
    Operation::discovered(
        "interactive.command.artifacts",
        "Browse shared and published artifacts",
        "/artifacts",
    ),
    Operation::discovered(
        "interactive.command.auto-mode-setup",
        "Configure auto mode for this environment",
        "/auto-mode-setup",
    ),
    Operation::discovered(
        "interactive.command.autocompact",
        "Set the automatic compaction threshold",
        "/autocompact",
    ),
    Operation::discovered(
        "interactive.command.autofix-pr",
        "Monitor the current pull request and fix issues",
        "/autofix-pr",
    ),
    Operation::discovered(
        "interactive.command.background",
        "Move the current foreground session into the background",
        "/background /bg",
    ),
    Operation::discovered(
        "interactive.command.branch",
        "Branch from the current conversation point",
        "/branch",
    ),
    Operation::discovered(
        "interactive.command.brief",
        "Toggle brief mode",
        "/brief app:toggleBrief",
    ),
    Operation::discovered(
        "interactive.command.btw",
        "Ask a side question while the current turn continues",
        "/btw",
    ),
    Operation::discovered(
        "interactive.command.cd",
        "Change the working directory of the current session",
        "/cd",
    ),
    Operation::discovered(
        "interactive.command.clear",
        "Start a fresh conversation while retaining loops",
        "/clear /new /reset",
    ),
    Operation::discovered(
        "interactive.command.cloud-plugins",
        "Set whether cloud sessions use local plugin selections",
        "/cloud-plugins",
    ),
    Operation::discovered(
        "interactive.command.color",
        "Change this session’s prompt bar color",
        "/color",
    ),
    Operation::discovered(
        "interactive.command.compact",
        "Summarize the conversation with optional instructions",
        "/compact",
    ),
    Operation::discovered(
        "interactive.command.config",
        "Edit settings interactively or by key",
        "/config /settings",
    ),
    Operation::discovered(
        "interactive.command.copy",
        "Copy a selected assistant reply to the clipboard",
        "/copy",
    ),
    Operation::discovered(
        "interactive.command.daemon",
        "Manage background services and routines interactively",
        "/daemon",
    ),
    Operation::discovered(
        "interactive.command.design-consent",
        "Grant access to Design projects",
        "/design-consent",
    ),
    Operation::discovered(
        "interactive.command.design-login",
        "Authorize Design synchronization",
        "/design-login",
    ),
    Operation::discovered(
        "interactive.command.design-revoke",
        "Revoke access to Design projects",
        "/design-revoke",
    ),
    Operation::discovered(
        "interactive.command.diff",
        "Review working tree changes",
        "/diff",
    ),
    Operation::discovered(
        "interactive.command.effort",
        "Set the current model’s effort level",
        "/effort",
    ),
    Operation::discovered(
        "interactive.command.exit",
        "End the interactive client",
        "/exit app:exit",
    ),
    Operation::discovered(
        "interactive.command.export",
        "Export this session to a file or clipboard",
        "/export",
    ),
    Operation::discovered(
        "interactive.command.fast",
        "Toggle fast mode",
        "/fast chat:fastMode",
    ),
    Operation::discovered(
        "interactive.command.feedback",
        "Open the feedback and bug reporting dialog",
        "/feedback /bug",
    ),
    Operation::discovered(
        "interactive.command.focus",
        "Toggle the focused conversation view",
        "/focus",
    ),
    Operation::discovered(
        "interactive.command.fork",
        "Start a background copy while retaining this session",
        "/fork",
    ),
    Operation::discovered(
        "interactive.command.goal",
        "Set a completion condition for continued work",
        "/goal",
    ),
    Operation::discovered(
        "interactive.command.heapdump",
        "Save a JavaScript heap snapshot",
        "/heapdump",
    ),
    Operation::discovered(
        "interactive.command.help",
        "Display available commands and help",
        "/help",
    ),
    Operation::discovered(
        "interactive.command.hooks",
        "Inspect configured hooks",
        "/hooks",
    ),
    Operation::discovered(
        "interactive.command.ide",
        "Inspect or change IDE integration",
        "/ide",
    ),
    Operation::discovered(
        "interactive.command.init",
        "Initialize the project’s Claude instructions",
        "/init",
    ),
    Operation::discovered(
        "interactive.command.insights",
        "Analyze past sessions and generate a usage report",
        "/insights",
    ),
    Operation::discovered(
        "interactive.command.install-github-app",
        "Configure the Claude GitHub integration",
        "/install-github-app",
    ),
    Operation::discovered(
        "interactive.command.install-slack-app",
        "Configure the Claude Slack integration",
        "/install-slack-app",
    ),
    Operation::discovered(
        "interactive.command.keybindings",
        "Open the keybinding configuration",
        "/keybindings",
    ),
    Operation::discovered(
        "interactive.command.list-agents",
        "List addressable subagents, teammates and peer sessions",
        "/list-agents /peers",
    ),
    Operation::discovered(
        "interactive.command.mcp",
        "Manage MCP servers in the current session",
        "/mcp",
    ),
    Operation::discovered(
        "interactive.command.memory",
        "Edit instruction files and memory preferences",
        "/memory",
    ),
    Operation::discovered(
        "interactive.command.mobile",
        "Display the mobile application download code",
        "/mobile",
    ),
    Operation::discovered(
        "interactive.command.model",
        "Open the model picker",
        "/model chat:modelPicker",
    ),
    Operation::discovered(
        "interactive.command.output-style",
        "List or change output styles",
        "/output-style",
    ),
    Operation::discovered(
        "interactive.command.passes",
        "Share trial access when eligible",
        "/passes",
    ),
    Operation::discovered(
        "interactive.command.pause-memory",
        "Suspend memory for this session",
        "/pause-memory",
    ),
    Operation::discovered(
        "interactive.command.permissions",
        "Edit tool permission rules",
        "/permissions /allowed-tools",
    ),
    Operation::discovered(
        "interactive.command.plan",
        "Enter planning mode or inspect the current plan",
        "/plan",
    ),
    Operation::discovered(
        "interactive.command.plugin",
        "Manage plugins and marketplaces interactively",
        "/plugin /plugins /marketplace",
    ),
    Operation::discovered(
        "interactive.command.powerup",
        "Open interactive feature lessons",
        "/powerup",
    ),
    Operation::discovered(
        "interactive.command.privacy-settings",
        "Inspect or change privacy preferences",
        "/privacy-settings",
    ),
    Operation::discovered(
        "interactive.command.project",
        "Assign the current session to a project for usage reporting",
        "/project",
    ),
    Operation::discovered(
        "interactive.command.radio",
        "Start Claude FM playback",
        "/radio",
    ),
    Operation::discovered(
        "interactive.command.rate-limit-options",
        "Review usage limits and upgrade options",
        "/rate-limit-options",
    ),
    Operation::discovered(
        "interactive.command.recap",
        "Generate a short recap of the active session",
        "/recap",
    ),
    Operation::discovered(
        "interactive.command.release-notes",
        "Display release notes",
        "/release-notes",
    ),
    Operation::discovered(
        "interactive.command.remote-control",
        "Connect or disconnect remote access to the current session",
        "/remote-control /rc",
    ),
    Operation::discovered(
        "interactive.command.remote-env",
        "Select the default environment for cloud agents",
        "/remote-env",
    ),
    Operation::discovered(
        "interactive.command.rename",
        "Rename the current conversation",
        "/rename /name",
    ),
    Operation::discovered(
        "interactive.command.resume",
        "Resume another conversation from the running client",
        "/resume /continue",
    ),
    Operation::discovered(
        "interactive.command.restart",
        "Restart the client and retain the current session",
        "/restart /update",
    ),
    Operation::discovered(
        "interactive.command.rewind",
        "Restore code, conversation or both from a checkpoint",
        "/rewind /checkpoint /undo",
    ),
    Operation::discovered(
        "interactive.command.scroll-speed",
        "Set mouse wheel scrolling speed",
        "/scroll-speed",
    ),
    Operation::discovered(
        "interactive.command.session",
        "Display this cloud session’s URL and QR code",
        "/session",
    ),
    Operation::discovered(
        "interactive.command.setup-bedrock",
        "Configure Bedrock credentials, region and models",
        "/setup-bedrock",
    ),
    Operation::discovered(
        "interactive.command.setup-vertex",
        "Configure Vertex credentials, region and models",
        "/setup-vertex",
    ),
    Operation::discovered(
        "interactive.command.skill-doctor",
        "Identify loaded skills that consume context without use",
        "/skill-doctor",
    ),
    Operation::discovered(
        "interactive.command.skills",
        "List available skills",
        "/skills",
    ),
    Operation::discovered(
        "interactive.command.status",
        "Display current account, model, integration and setup status",
        "/status",
    ),
    Operation::discovered(
        "interactive.command.statusline",
        "Configure the status line",
        "/statusline",
    ),
    Operation::discovered(
        "interactive.command.subtask",
        "Delegate work with current context and return the result here",
        "/subtask",
    ),
    Operation::discovered(
        "interactive.command.tasks",
        "Manage background work belonging to this session",
        "/tasks /bashes",
    ),
    Operation::discovered(
        "interactive.command.team-onboarding",
        "Generate a team guide from usage",
        "/team-onboarding",
    ),
    Operation::discovered(
        "interactive.command.terminal-setup",
        "Configure terminal integration",
        "/terminal-setup",
    ),
    Operation::discovered(
        "interactive.command.theme",
        "Open the theme picker",
        "/theme",
    ),
    Operation::discovered(
        "interactive.command.tui",
        "Choose the terminal renderer",
        "/tui",
    ),
    Operation::discovered(
        "interactive.command.ultraplan",
        "Draft an editable plan in a cloud session",
        "/ultraplan",
    ),
    Operation::discovered(
        "interactive.command.upgrade",
        "Review plan upgrades",
        "/upgrade",
    ),
    Operation::discovered(
        "interactive.command.usage",
        "Inspect session costs, activity and usage limits",
        "/usage /cost /stats",
    ),
    Operation::discovered(
        "interactive.command.usage-credits",
        "Configure or request additional usage credits",
        "/usage-credits",
    ),
    Operation::discovered(
        "interactive.command.use-case",
        "Set the applicable Life Sciences use case",
        "/use-case",
    ),
    Operation::discovered(
        "interactive.command.version",
        "Display the running client revision",
        "/version",
    ),
    Operation::discovered(
        "interactive.command.voice",
        "Toggle voice input mode",
        "/voice",
    ),
    Operation::discovered(
        "interactive.command.web-setup",
        "Configure cloud sessions for GitHub",
        "/web-setup",
    ),
    Operation::discovered(
        "interactive.command.wellbeing",
        "Configure break reminders and quiet hours",
        "/wellbeing",
    ),
    Operation::discovered(
        "interactive.command.workflows",
        "Browse active and completed workflows",
        "/workflows",
    ),
    Operation::discovered(
        "interactive.key.app.interrupt",
        "Interrupt the active operation",
        "app:interrupt",
    ),
    Operation::discovered(
        "interactive.key.app.toggle-todos",
        "Toggle the task checklist",
        "app:toggleTodos",
    ),
    Operation::discovered(
        "interactive.key.app.toggle-transcript",
        "Toggle transcript view",
        "app:toggleTranscript",
    ),
    Operation::discovered(
        "interactive.key.app.diff-file-list-up",
        "Scroll the diff file list vertically",
        "app:diffFileListUp, app:diffFileListDown",
    ),
    Operation::discovered(
        "interactive.key.app.cycle-diff-base",
        "Cycle the comparison base for the diff",
        "app:cycleDiffBase",
    ),
    Operation::discovered(
        "interactive.key.app.redraw",
        "Force the terminal to redraw",
        "app:redraw",
    ),
    Operation::discovered(
        "interactive.key.app.open-artifact",
        "Reopen the most recent session artifact",
        "app:openArtifact",
    ),
    Operation::discovered(
        "interactive.key.history.search",
        "Search prompt history",
        "history:search",
    ),
    Operation::discovered(
        "interactive.key.history.previous",
        "Move between previous and next history entries",
        "history:previous, history:next",
    ),
    Operation::discovered(
        "interactive.key.chat.cancel",
        "Cancel the current input",
        "chat:cancel",
    ),
    Operation::discovered(
        "interactive.key.chat.kill-agents",
        "Stop background subagents and disable artifact auto-replies",
        "chat:killAgents",
    ),
    Operation::discovered(
        "interactive.key.chat.cycle-mode",
        "Cycle the current permission mode",
        "chat:cycleMode",
    ),
    Operation::discovered(
        "interactive.key.chat.increase-effort",
        "Adjust model effort from the composer",
        "chat:increaseEffort, chat:decreaseEffort",
    ),
    Operation::discovered(
        "interactive.key.chat.thinking-toggle",
        "Toggle thinking mode",
        "chat:thinkingToggle",
    ),
    Operation::discovered(
        "interactive.key.chat.workflow-keyword-toggle",
        "Toggle the workflow keyword in the draft",
        "chat:workflowKeywordToggle",
    ),
    Operation::discovered(
        "interactive.key.chat.submit",
        "Submit the current draft with ordinary completion handling",
        "chat:submit",
    ),
    Operation::discovered(
        "interactive.key.chat.queue-submit",
        "Queue the draft to wait for its turn",
        "chat:queueSubmit",
    ),
    Operation::discovered(
        "interactive.key.chat.send-now",
        "Send pending messages and the draft immediately",
        "chat:sendNow",
    ),
    Operation::discovered(
        "interactive.key.chat.newline",
        "Insert a line break in the draft",
        "chat:newline",
    ),
    Operation::discovered(
        "interactive.key.chat.undo",
        "Undo a draft edit",
        "chat:undo",
    ),
    Operation::discovered(
        "interactive.key.chat.external-editor",
        "Open the draft in an external editor",
        "chat:externalEditor",
    ),
    Operation::discovered(
        "interactive.key.chat.stash",
        "Stash or restore the current draft",
        "chat:stash",
    ),
    Operation::discovered(
        "interactive.key.chat.image-paste",
        "Paste an image into the prompt",
        "chat:imagePaste",
    ),
    Operation::discovered(
        "interactive.key.chat.clear-input",
        "Clear the current input",
        "chat:clearInput",
    ),
    Operation::discovered(
        "interactive.key.chat.clear-screen",
        "Clear the terminal display",
        "chat:clearScreen",
    ),
    Operation::discovered(
        "interactive.key.autocomplete.accept",
        "Accept a completion",
        "autocomplete:accept",
    ),
    Operation::discovered(
        "interactive.key.autocomplete.dismiss",
        "Dismiss completions",
        "autocomplete:dismiss",
    ),
    Operation::discovered(
        "interactive.key.autocomplete.previous",
        "Move between completion suggestions",
        "autocomplete:previous, autocomplete:next",
    ),
    Operation::discovered(
        "interactive.key.confirm.yes",
        "Confirm the current request",
        "confirm:yes",
    ),
    Operation::discovered(
        "interactive.key.confirm.no",
        "Decline the current request",
        "confirm:no",
    ),
    Operation::discovered(
        "interactive.key.confirm.previous",
        "Move between confirmation choices",
        "confirm:previous, confirm:next",
    ),
    Operation::discovered(
        "interactive.key.confirm.next-field",
        "Move between confirmation fields",
        "confirm:nextField, confirm:previousField",
    ),
    Operation::discovered(
        "interactive.key.confirm.cycle-mode",
        "Close the comment field or select session approval when offered",
        "confirm:cycleMode",
    ),
    Operation::discovered(
        "interactive.key.confirm.toggle",
        "Toggle the highlighted confirmation option",
        "confirm:toggle",
    ),
    Operation::discovered(
        "interactive.key.tabs.next",
        "Move between tabs",
        "tabs:next, tabs:previous",
    ),
    Operation::discovered(
        "interactive.key.transcript.toggle-show-all",
        "Toggle full transcript detail in the classic renderer",
        "transcript:toggleShowAll",
    ),
    Operation::discovered(
        "interactive.key.transcript.exit",
        "Exit transcript view",
        "transcript:exit",
    ),
    Operation::discovered(
        "interactive.key.history-search.next",
        "Advance to the next search result",
        "historySearch:next",
    ),
    Operation::discovered(
        "interactive.key.history-search.accept",
        "Accept the highlighted history match",
        "historySearch:accept",
    ),
    Operation::discovered(
        "interactive.key.history-search.cancel",
        "Cancel history search",
        "historySearch:cancel",
    ),
    Operation::discovered(
        "interactive.key.history-search.execute",
        "Run the highlighted history match",
        "historySearch:execute",
    ),
    Operation::discovered(
        "interactive.key.history-search.cycle-scope",
        "Change the scope of history search",
        "historySearch:cycleScope",
    ),
    Operation::discovered(
        "interactive.key.task.background",
        "Move the current task into the background",
        "task:background",
    ),
    Operation::discovered(
        "interactive.key.theme.toggle-syntax-highlighting",
        "Toggle syntax highlighting in the theme picker",
        "theme:toggleSyntaxHighlighting",
    ),
    Operation::discovered(
        "interactive.key.theme.edit-custom",
        "Edit the selected custom theme",
        "theme:editCustom",
    ),
    Operation::discovered(
        "interactive.key.help.dismiss",
        "Close the help view",
        "help:dismiss",
    ),
    Operation::discovered(
        "interactive.key.attachments.next",
        "Navigate attached items",
        "attachments:next, attachments:previous",
    ),
    Operation::discovered(
        "interactive.key.attachments.remove",
        "Remove the selected attachment",
        "attachments:remove",
    ),
    Operation::discovered(
        "interactive.key.attachments.exit",
        "Exit attachment selection",
        "attachments:exit",
    ),
    Operation::discovered(
        "interactive.key.footer.up",
        "Navigate footer items",
        "footer:up, footer:down, footer:next, footer:previous",
    ),
    Operation::discovered(
        "interactive.key.footer.open-selected",
        "Open the focused footer item",
        "footer:openSelected",
    ),
    Operation::discovered(
        "interactive.key.footer.clear-selection",
        "Clear the footer selection",
        "footer:clearSelection",
    ),
    Operation::discovered(
        "interactive.key.footer.close",
        "Stop the selected work or dismiss a completed row",
        "footer:close",
    ),
    Operation::discovered(
        "interactive.key.above-prompt.toggle",
        "Expand or collapse the control band above the prompt",
        "abovePrompt:toggle",
    ),
    Operation::discovered(
        "interactive.key.above-prompt.focus",
        "Cycle focus through the control band, panes and prompt",
        "abovePrompt:focus",
    ),
    Operation::discovered(
        "interactive.key.above-prompt.next",
        "Navigate controls above the prompt",
        "abovePrompt:next, abovePrompt:previous",
    ),
    Operation::discovered(
        "interactive.key.above-prompt.press",
        "Activate the focused control above the prompt",
        "abovePrompt:press",
    ),
    Operation::discovered(
        "interactive.key.above-prompt.leave",
        "Return focus from the control band to the prompt",
        "abovePrompt:leave",
    ),
    Operation::discovered(
        "interactive.key.above-prompt.highlight-next",
        "Highlight an option in the focused control",
        "abovePrompt:highlightNext, abovePrompt:highlightPrevious",
    ),
    Operation::discovered(
        "interactive.key.pane.scroll-up",
        "Scroll the focused pane by line or page",
        "pane:scrollUp, pane:scrollDown, pane:pageUp, pane:pageDown",
    ),
    Operation::discovered(
        "interactive.key.pane.top",
        "Jump to either end of the focused pane",
        "pane:top, pane:bottom",
    ),
    Operation::discovered(
        "interactive.key.pane.grow",
        "Resize the focused pane",
        "pane:grow, pane:shrink",
    ),
    Operation::discovered(
        "interactive.key.pane.close",
        "Close the focused pane",
        "pane:close",
    ),
    Operation::discovered(
        "interactive.key.pane.next",
        "Switch between panes",
        "pane:next, pane:previous",
    ),
    Operation::discovered(
        "interactive.key.diff.dismiss",
        "Close the diff view",
        "diff:dismiss",
    ),
    Operation::discovered(
        "interactive.key.diff.previous-source",
        "Change the diff source",
        "diff:previousSource, diff:nextSource",
    ),
    Operation::discovered(
        "interactive.key.diff.back",
        "Return from a file diff to its list",
        "diff:back",
    ),
    Operation::discovered(
        "interactive.key.diff.previous-file",
        "Navigate files in the diff",
        "diff:previousFile, diff:nextFile",
    ),
    Operation::discovered(
        "interactive.key.model-picker.decrease-effort",
        "Adjust effort in the model picker",
        "modelPicker:decreaseEffort, modelPicker:increaseEffort",
    ),
    Operation::discovered(
        "interactive.key.model-picker.this-session-only",
        "Toggle whether the selected model applies only to this session",
        "modelPicker:thisSessionOnly",
    ),
    Operation::discovered(
        "interactive.key.effort-slider.decrease-effort",
        "Adjust the effort slider",
        "effortSlider:decreaseEffort, effortSlider:increaseEffort",
    ),
    Operation::discovered(
        "interactive.key.effort-slider.toggle-ultracode",
        "Toggle ultracode in the effort slider",
        "effortSlider:toggleUltracode",
    ),
    Operation::discovered(
        "interactive.key.effort-slider.this-session-only",
        "Toggle whether the effort change applies only to this session",
        "effortSlider:thisSessionOnly",
    ),
    Operation::discovered(
        "interactive.key.select.next",
        "Move through choices by item or page",
        "select:next, select:previous, select:pageUp, select:pageDown",
    ),
    Operation::discovered(
        "interactive.key.select.first",
        "Jump to the first or last choice",
        "select:first, select:last",
    ),
    Operation::discovered(
        "interactive.key.select.accept",
        "Accept the highlighted choice",
        "select:accept",
    ),
    Operation::discovered(
        "interactive.key.select.cancel",
        "Cancel the selection dialog",
        "select:cancel",
    ),
    Operation::discovered(
        "interactive.key.plugin.toggle",
        "Toggle plugin selection",
        "plugin:toggle",
    ),
    Operation::discovered(
        "interactive.key.plugin.install",
        "Install the selected plugins",
        "plugin:install",
    ),
    Operation::discovered(
        "interactive.key.plugin.favorite",
        "Mark a selected plugin as a favorite",
        "plugin:favorite",
    ),
    Operation::discovered(
        "interactive.key.voice.push-to-talk",
        "Dictate while the voice binding is held",
        "voice:pushToTalk",
    ),
    Operation::discovered(
        "interactive.key.scroll.page-up",
        "Scroll the transcript by a half or full viewport",
        "scroll:pageUp, scroll:pageDown, scroll:fullPageUp, scroll:fullPageDown",
    ),
    Operation::discovered(
        "interactive.key.scroll.top",
        "Jump to the start or end of the transcript",
        "scroll:top, scroll:bottom",
    ),
    Operation::discovered(
        "interactive.key.selection.copy",
        "Copy selected text",
        "selection:copy",
    ),
    Operation::discovered(
        "interactive.key.selection.clear",
        "Clear the text selection",
        "selection:clear",
    ),
    Operation::discovered(
        "interactive.key.selection.extend-left",
        "Extend the current text selection",
        "selection:extendLeft, selection:extendRight, selection:extendUp, selection:extendDown",
    ),
    Operation::discovered(
        "interactive.key.selection.extend-line-start",
        "Extend selection to a line boundary",
        "selection:extendLineStart, selection:extendLineEnd",
    ),
    Operation::discovered(
        "interactive.key.agents.switch-view",
        "Switch agent view",
        "agents:switchView",
    ),
    Operation::discovered(
        "interactive.key.agents.toggle-pin",
        "Toggle the selected agent’s pin",
        "agents:togglePin",
    ),
    Operation::discovered(
        "interactive.key.agents.find",
        "Search agent sessions",
        "agents:find",
    ),
    Operation::discovered(
        "interactive.key.agents.next-group",
        "Navigate agent groups",
        "agents:nextGroup, agents:previousGroup",
    ),
    Operation::discovered(
        "interactive.key.agents.rename",
        "Rename the highlighted agent",
        "agents:rename",
    ),
    Operation::discovered(
        "interactive.key.agents.set-group",
        "Assign the selected agent to a group",
        "agents:setGroup",
    ),
];
