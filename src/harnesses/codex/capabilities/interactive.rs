use crate::core::Operation;

pub const INVOCATIONS: &[(&str, &str, &str, &str)] = &[
    (
        "session.thread.compact.start",
        "interactive.command.compact",
        "Compact and summarize the conversation to free context (active idle primary TUI thread; unavailable in side conversations)",
        "tui/src/slash_command.rs#SlashCommand::Compact",
    ),
    (
        "session.thread.background_terminals.clean",
        "interactive.command.stop",
        "Stop and clean all running background terminals (alias /clean; active primary TUI thread, unavailable in side conversations)",
        "tui/src/slash_command.rs#SlashCommand::Stop",
    ),
    (
        "session.thread.shell_command",
        "interactive.input.shell-escape",
        "Prefix a composer prompt with ! to execute a local user shell command (active local non-Cloud TUI thread; default timeout_ms: None)",
        "tui/src/chatwidget/input_submission.rs#submit_user_message_with_history_and_shell_escape_policy",
    ),
    (
        "session.thread.name.set",
        "interactive.command.rename",
        "Rename the current thread via prompt or inline argument",
        "tui/src/slash_command.rs#SlashCommand::Rename, tui/src/app_server_session.rs#ThreadSetNameParams",
    ),
    (
        "protocol.review.start",
        "interactive.command.review",
        "Open the interactive code review picker or start a custom review",
        "tui/src/slash_command.rs#SlashCommand::Review, tui/src/app_server_session.rs#ReviewStartParams",
    ),
    (
        "protocol.windows_sandbox.setup_start",
        "interactive.command.setup-default-sandbox",
        "Set up the elevated Windows agent sandbox (Windows only; unavailable on macOS arm64)",
        "tui/src/slash_command.rs#SlashCommand::ElevateSandbox, tui/src/chatwidget/slash_dispatch.rs#builtin_command_flags, tui/src/app/platform_actions.rs#WindowsSandboxSetupStartParams",
    ),
    (
        "protocol.turn.interrupt",
        "interactive.key.chat.interrupt-turn",
        "Interrupt the active agent turn",
        "tui/src/keymap/bindings.rs#chat.interrupt_turn, tui/src/app/thread_routing.rs#TurnInterruptParams",
    ),
];

pub const INVENTORY: &[Operation] = &[
    Operation::discovered(
        "interactive.command.agents",
        "Open and focus the Agent Command Center overview",
        "tui/src/slash_command.rs#SlashCommand::Agents, tui/src/keymap/bindings.rs#global.open_agents",
    ),
    Operation::discovered(
        "interactive.command.app",
        "Continue the current session in the Codex Desktop app (macOS and Windows only)",
        "tui/src/slash_command.rs#SlashCommand::App",
    ),
    Operation::discovered(
        "interactive.command.approve",
        "Approve one retry of a recent auto-review denial",
        "tui/src/slash_command.rs#SlashCommand::AutoReview",
    ),
    Operation::discovered(
        "interactive.command.apps",
        "Inspect connected apps and connectors (hidden from popup; conditional on connectors enabled)",
        "tui/src/slash_command.rs#SlashCommand::Apps, tui/src/bottom_pane/slash_commands.rs#builtins_for_input",
    ),
    Operation::discovered(
        "interactive.command.archive",
        "Archive the current session or active side conversation with confirmation",
        "tui/src/slash_command.rs#SlashCommand::Archive, tui/src/chatwidget/slash_dispatch.rs#dispatch_command_from_source",
    ),
    Operation::discovered(
        "interactive.command.cd",
        "Change the working directory of the current session",
        "tui/src/slash_command.rs#SlashCommand::Cd, tui/src/chatwidget/slash_dispatch.rs#dispatch_prepared_command_with_args",
    ),
    Operation::discovered(
        "interactive.command.clear",
        "Clear the terminal and start a new chat session",
        "tui/src/slash_command.rs#SlashCommand::Clear, tui/src/chatwidget/slash_dispatch.rs#dispatch_command_from_source",
    ),
    Operation::discovered(
        "interactive.command.config",
        "Open the interactive TUI configuration panel",
        "tui/src/slash_command.rs#SlashCommand::Config, tui/src/chatwidget/config_panel.rs#open_config_panel",
    ),
    Operation::discovered(
        "interactive.command.copy",
        "Open the copy picker for the last response or a section of it (unavailable on Android)",
        "tui/src/slash_command.rs#SlashCommand::Copy",
    ),
    Operation::discovered(
        "interactive.command.daemon",
        "Open the local background daemon management menu",
        "tui/src/slash_command.rs#SlashCommand::Daemon",
    ),
    Operation::discovered(
        "interactive.command.daybreak",
        "Toggle Daybreak mode (conditional on Feature::CliDaybreak and eligible OpenAI account/model catalog)",
        "tui/src/slash_command.rs#SlashCommand::Daybreak, tui/src/chatwidget/slash_dispatch.rs#dispatch_command_from_source",
    ),
    Operation::discovered(
        "interactive.command.debug-config",
        "Display effective config layers and requirement sources for debugging (hidden from popup)",
        "tui/src/slash_command.rs#SlashCommand::DebugConfig",
    ),
    Operation::discovered(
        "interactive.command.debug-memory",
        "Invoke debug memory maintenance stubs (/debug-m-drop, /debug-m-update; hidden from popup)",
        "tui/src/slash_command.rs#SlashCommand::MemoryDrop, tui/src/slash_command.rs#SlashCommand::MemoryUpdate",
    ),
    Operation::discovered(
        "interactive.command.delete",
        "Permanently delete the current session, subagents, and saved side chats with confirmation",
        "tui/src/slash_command.rs#SlashCommand::Delete",
    ),
    Operation::discovered(
        "interactive.command.diff",
        "Show working tree git diff including untracked files in the TUI",
        "tui/src/slash_command.rs#SlashCommand::Diff",
    ),
    Operation::discovered(
        "interactive.command.dot",
        "Open the Dot conversation view (experimental; conditional on Feature::TuiDots)",
        "tui/src/slash_command.rs#SlashCommand::Dot, tui/src/bottom_pane/slash_commands.rs#builtins_for_input",
    ),
    Operation::discovered(
        "interactive.command.experimental",
        "Open the experimental features toggle popup",
        "tui/src/slash_command.rs#SlashCommand::Experimental",
    ),
    Operation::discovered(
        "interactive.command.export",
        "Export the conversation transcript as Markdown to a file or clipboard",
        "tui/src/slash_command.rs#SlashCommand::Export, tui/src/chatwidget/slash_dispatch.rs#dispatch_prepared_command_with_args",
    ),
    Operation::discovered(
        "interactive.command.feedback",
        "Open the feedback and diagnostic log upload or ZIP export dialog",
        "tui/src/slash_command.rs#SlashCommand::Feedback",
    ),
    Operation::discovered(
        "interactive.command.fork",
        "Fork the current chat, optionally selecting a managed worktree checkout",
        "tui/src/slash_command.rs#SlashCommand::Fork",
    ),
    Operation::discovered(
        "interactive.command.goal",
        "Set, view, edit, pause, resume, or clear the thread goal (alias /go...al; conditional on Feature::Goals)",
        "tui/src/slash_command.rs#SlashCommand::Goal, tui/src/bottom_pane/slash_commands.rs#builtin_command_name",
    ),
    Operation::discovered(
        "interactive.command.hooks",
        "Open the interactive lifecycle hooks browser in the TUI",
        "tui/src/slash_command.rs#SlashCommand::Hooks",
    ),
    Operation::discovered(
        "interactive.command.ide",
        "Configure IDE context integration (selection and open files)",
        "tui/src/slash_command.rs#SlashCommand::Ide",
    ),
    Operation::discovered(
        "interactive.command.import",
        "Import setup, project configuration, and recent chats from Claude Code",
        "tui/src/slash_command.rs#SlashCommand::Import",
    ),
    Operation::discovered(
        "interactive.command.init",
        "Submit the built-in prompt to create an AGENTS.md file",
        "tui/src/slash_command.rs#SlashCommand::Init",
    ),
    Operation::discovered(
        "interactive.command.keymap",
        "Open the interactive TUI shortcut remapper or keymap debug view (/keymap [debug])",
        "tui/src/slash_command.rs#SlashCommand::Keymap, tui/src/chatwidget/slash_dispatch.rs#dispatch_prepared_command_with_args",
    ),
    Operation::discovered(
        "interactive.command.logout",
        "Log out of Codex from the TUI",
        "tui/src/slash_command.rs#SlashCommand::Logout",
    ),
    Operation::discovered(
        "interactive.command.mcp",
        "List MCP servers and tools (/mcp [verbose]) or start MCP OAuth login (/mcp login <name> [--environment <id>])",
        "tui/src/slash_command.rs#SlashCommand::Mcp, tui/src/slash_command_settings.rs#for_command",
    ),
    Operation::discovered(
        "interactive.command.memories",
        "Configure memory use and generation",
        "tui/src/slash_command.rs#SlashCommand::Memories",
    ),
    Operation::discovered(
        "interactive.command.mention",
        "Insert @ into the composer to trigger the file and context mention popup",
        "tui/src/slash_command.rs#SlashCommand::Mention",
    ),
    Operation::discovered(
        "interactive.command.model",
        "Select model, reasoning effort, and speed (/model [--reasoning] [--speed])",
        "tui/src/slash_command.rs#SlashCommand::Model, tui/src/slash_command_settings.rs#for_command",
    ),
    Operation::discovered(
        "interactive.command.new",
        "Start a new chat session, optionally selecting a managed worktree checkout",
        "tui/src/slash_command.rs#SlashCommand::New",
    ),
    Operation::discovered(
        "interactive.command.permissions",
        "Select sandbox and approval permissions (/permissions [--approval-policy] [--reviewer])",
        "tui/src/slash_command.rs#SlashCommand::Permissions, tui/src/slash_command_settings.rs#for_command",
    ),
    Operation::discovered(
        "interactive.command.persistent",
        "Enable persistent mode for the current thread (conditional on persistent mode availability)",
        "tui/src/slash_command.rs#SlashCommand::Persistent, tui/src/bottom_pane/slash_commands.rs#builtins_for_input",
    ),
    Operation::discovered(
        "interactive.command.pets",
        "Choose or hide the terminal pet (alias /pet; conditional on pets enabled)",
        "tui/src/slash_command.rs#SlashCommand::Pets, tui/src/chatwidget/slash_dispatch.rs#dispatch_prepared_command_with_args",
    ),
    Operation::discovered(
        "interactive.command.plan",
        "Switch to Plan collaboration mode and optionally submit an inline prompt (conditional on collaboration modes enabled)",
        "tui/src/slash_command.rs#SlashCommand::Plan, tui/src/bottom_pane/slash_commands.rs#builtins_for_input",
    ),
    Operation::discovered(
        "interactive.command.plugins",
        "Browse local or Cloud plugins in the TUI (conditional on Feature::Plugins)",
        "tui/src/slash_command.rs#SlashCommand::Plugins, tui/src/chatwidget/slash_dispatch.rs#dispatch_command_from_source",
    ),
    Operation::discovered(
        "interactive.command.presets",
        "Open the quick-dial presets HUD to run, save, edit, or delete reusable prompts and slash commands",
        "tui/src/slash_command.rs#SlashCommand::Presets, tui/src/keymap/bindings.rs#chat.open_presets",
    ),
    Operation::discovered(
        "interactive.command.ps",
        "List running background terminals in the TUI",
        "tui/src/slash_command.rs#SlashCommand::Ps",
    ),
    Operation::discovered(
        "interactive.command.pwd",
        "Display the current session working directory (alias /cwd)",
        "tui/src/slash_command.rs#SlashCommand::Pwd",
    ),
    Operation::discovered(
        "interactive.command.quit",
        "Exit the interactive TUI immediately (aliases /quit, /exit)",
        "tui/src/slash_command.rs#SlashCommand::Quit, tui/src/slash_command.rs#SlashCommand::Exit",
    ),
    Operation::discovered(
        "interactive.command.raw",
        "Toggle raw scrollback mode for copy-friendly terminal selection (/raw [on|off])",
        "tui/src/slash_command.rs#SlashCommand::Raw, tui/src/keymap/bindings.rs#global.toggle_raw_output",
    ),
    Operation::discovered(
        "interactive.command.rc",
        "Manage remote control for the local background server (alias /remote)",
        "tui/src/slash_command.rs#SlashCommand::Rc",
    ),
    Operation::discovered(
        "interactive.command.recap",
        "Generate a recap summary of the current conversation",
        "tui/src/slash_command.rs#SlashCommand::Recap",
    ),
    Operation::discovered(
        "interactive.command.resume",
        "Open the session resume picker or resume a saved chat by id or name",
        "tui/src/slash_command.rs#SlashCommand::Resume, tui/src/keymap/bindings.rs#agents.resume",
    ),
    Operation::discovered(
        "interactive.command.rollout",
        "Print the current rollout file path (debug builds only via cfg!(debug_assertions))",
        "tui/src/slash_command.rs#SlashCommand::Rollout",
    ),
    Operation::discovered(
        "interactive.command.service-tier",
        "Toggle a model-advertised service tier such as /fast (conditional on model service tiers and Feature::FastMode)",
        "tui/src/bottom_pane/slash_commands.rs#SlashCommandItem::ServiceTier, tui/src/keymap/bindings.rs#global.toggle_fast_mode",
    ),
    Operation::discovered(
        "interactive.command.side",
        "Start, open, or toggle a side conversation (aliases /side, /btw)",
        "tui/src/slash_command.rs#SlashCommand::Side, tui/src/slash_command.rs#SlashCommand::Btw, tui/src/keymap/bindings.rs#global.toggle_side_conversation",
    ),
    Operation::discovered(
        "interactive.command.skills",
        "Open the interactive skills browser and toggle menu",
        "tui/src/slash_command.rs#SlashCommand::Skills",
    ),
    Operation::discovered(
        "interactive.command.status",
        "Display current session configuration, rate limits, and token usage",
        "tui/src/slash_command.rs#SlashCommand::Status",
    ),
    Operation::discovered(
        "interactive.command.statusline",
        "Configure status line items and colors (/statusline [--clear] [colors])",
        "tui/src/slash_command.rs#SlashCommand::Statusline, tui/src/slash_command_settings.rs#for_command",
    ),
    Operation::discovered(
        "interactive.command.subagents",
        "Open the interactive subagent switcher picker for the current session",
        "tui/src/slash_command.rs#SlashCommand::MultiAgents · tui/src/app/agent_picker.rs#AGENT_PICKER_VIEW_ID",
    ),
    Operation::discovered(
        "interactive.command.test-approval",
        "Trigger a synthetic apply-patch approval prompt (debug builds only via cfg!(debug_assertions))",
        "tui/src/slash_command.rs#SlashCommand::TestApproval",
    ),
    Operation::discovered(
        "interactive.command.theme",
        "Open the syntax highlighting theme picker",
        "tui/src/slash_command.rs#SlashCommand::Theme",
    ),
    Operation::discovered(
        "interactive.command.title",
        "Configure terminal title items (/title [--clear])",
        "tui/src/slash_command.rs#SlashCommand::Title, tui/src/slash_command_settings.rs#for_command",
    ),
    Operation::discovered(
        "interactive.command.tui",
        "Choose the TUI transcript mode (Scrollback or Fullscreen) for the next launch",
        "tui/src/slash_command.rs#SlashCommand::Tui, tui/src/chatwidget/tui_mode_picker.rs#show_tui_mode_picker",
    ),
    Operation::discovered(
        "interactive.command.usage",
        "Open the interactive usage analytics dashboard or usage limit reset menu (/usage [daily|weekly|cumulative]; conditional on ChatGPT auth)",
        "tui/src/slash_command.rs#SlashCommand::Usage, tui/src/chatwidget/slash_dispatch.rs#ensure_usage_command_available",
    ),
    Operation::discovered(
        "interactive.command.vim",
        "Toggle Vim mode for the composer",
        "tui/src/slash_command.rs#SlashCommand::Vim, tui/src/keymap/bindings.rs#global.toggle_vim_mode",
    ),
    Operation::discovered(
        "interactive.command.voice",
        "Start or stop a realtime voice conversation (/voice [stop]; conditional on realtime voice availability)",
        "tui/src/slash_command.rs#SlashCommand::Voice, tui/src/keymap/bindings.rs#chat.toggle_voice",
    ),
    Operation::discovered(
        "interactive.command.voice.mute",
        "Mute or unmute the realtime voice microphone (/voice mute; conditional on realtime voice availability)",
        "tui/src/chatwidget/slash_dispatch.rs#dispatch_prepared_command_with_args, tui/src/keymap/bindings.rs#chat.toggle_voice_mute",
    ),
    Operation::discovered(
        "interactive.command.voice.settings",
        "Open realtime voice settings to choose a voice (/voice settings; conditional on realtime voice availability)",
        "tui/src/chatwidget/slash_dispatch.rs#dispatch_prepared_command_with_args",
    ),
    Operation::discovered(
        "interactive.command.warnings",
        "Open the retained warnings and diagnostic details view",
        "tui/src/slash_command.rs#SlashCommand::Warnings, tui/src/keymap/bindings.rs#global.open_warnings",
    ),
    Operation::discovered(
        "interactive.command.worktree",
        "Start or continue a conversation in a new managed Git worktree (conditional on local worktree operations)",
        "tui/src/slash_command.rs#SlashCommand::Worktree, tui/src/bottom_pane/slash_commands.rs#builtins_for_input",
    ),
    Operation::discovered(
        "interactive.input.file-mention",
        "Type @ in the composer to search and attach workspace files or context mentions",
        "tui/src/bottom_pane/chat_composer/popup_state.rs#ActivePopup::File, tui/src/bottom_pane/chat_composer/popup_state.rs#ActivePopup::MentionV2",
    ),
    Operation::discovered(
        "interactive.input.hyperlink-open",
        "Hover and click rendered hyperlinks in the transcript or sidebar to open external URLs, documents, or subagents",
        "tui/src/app/link_hover.rs#App::transcript_link_at, tui/src/transcript_view/input.rs#ViewAction",
    ),
    Operation::discovered(
        "interactive.input.image-paste",
        "Paste clipboard images into the composer draft",
        "tui/src/bottom_pane/chat_composer/image_paste.rs#ChatComposer::reserve_image_paste",
    ),
    Operation::discovered(
        "interactive.input.mouse-paste",
        "Paste clipboard text via right-click or PRIMARY selection via middle-click (conditional on owned screen, non-SSH, and terminal support)",
        "tui/src/app/right_click_paste.rs#App::start_right_click_paste",
    ),
    Operation::discovered(
        "interactive.input.mouse-select-copy",
        "Select text by mouse drag or multi-click in the transcript or composer and copy on release or explicit copy",
        "tui/src/transcript_view/input.rs#TranscriptView::selection_copy, tui/src/bottom_pane/chat_composer/mouse.rs#ChatComposer::copy_selection",
    ),
    Operation::discovered(
        "interactive.input.skill-mention",
        "Type $ in the composer to search and insert a skill",
        "tui/src/bottom_pane/chat_composer/popup_state.rs#ActivePopup::Skill",
    ),
    Operation::discovered(
        "interactive.input.slash-completion",
        "Type / in the composer to open slash-command and inline-argument autocomplete popups",
        "tui/src/bottom_pane/chat_composer/popup_state.rs#ActivePopup::Command, tui/src/bottom_pane/chat_composer/popup_state.rs#ActivePopup::Argument",
    ),
    Operation::discovered(
        "interactive.key.agents.archive",
        "Archive the selected task and its child agents from Command Center",
        "tui/src/keymap/bindings.rs#agents.archive",
    ),
    Operation::discovered(
        "interactive.key.agents.delete",
        "Permanently delete the selected task and its child agents from Command Center",
        "tui/src/keymap/bindings.rs#agents.delete",
    ),
    Operation::discovered(
        "interactive.key.agents.fork",
        "Fork the selected conversation from Command Center",
        "tui/src/keymap/bindings.rs#agents.fork",
    ),
    Operation::discovered(
        "interactive.key.agents.hide",
        "Hide the selected task in Command Center until explicitly resumed",
        "tui/src/keymap/bindings.rs#agents.hide",
    ),
    Operation::discovered(
        "interactive.key.agents.navigate-group",
        "Jump to the next or previous task group in Command Center",
        "tui/src/keymap/bindings.rs#agents.next_group, tui/src/keymap/bindings.rs#agents.previous_group",
    ),
    Operation::discovered(
        "interactive.key.agents.new-task",
        "Open a new session in the selected checkout from Command Center",
        "tui/src/keymap/bindings.rs#agents.new_task",
    ),
    Operation::discovered(
        "interactive.key.agents.new-worktree",
        "Open a new session in a worktree from the project default branch in Command Center",
        "tui/src/keymap/bindings.rs#agents.new_worktree",
    ),
    Operation::discovered(
        "interactive.key.agents.rename",
        "Rename the selected task in Command Center",
        "tui/src/keymap/bindings.rs#agents.rename",
    ),
    Operation::discovered(
        "interactive.key.agents.search",
        "Search available agent tasks in Command Center",
        "tui/src/keymap/bindings.rs#agents.search",
    ),
    Operation::discovered(
        "interactive.key.agents.stop",
        "Stop the selected running task from Command Center",
        "tui/src/keymap/bindings.rs#agents.stop",
    ),
    Operation::discovered(
        "interactive.key.agents.toggle-grouping",
        "Cycle Command Center task grouping by project, directory, status, or model",
        "tui/src/keymap/bindings.rs#agents.toggle_grouping",
    ),
    Operation::discovered(
        "interactive.key.agents.toggle-pin",
        "Pin or unpin the selected task in Command Center",
        "tui/src/keymap/bindings.rs#agents.toggle_pin",
    ),
    Operation::discovered(
        "interactive.key.analytics.controls",
        "Switch range, grouping, model filter, task metric, plan window, zero-credit groups, or dashboard view in the usage analytics overlay",
        "tui/src/analytics/controls.rs#Control",
    ),
    Operation::discovered(
        "interactive.key.approval.approve",
        "Approve a pending request once, for the session, or for an exec-policy prefix",
        "tui/src/keymap/bindings.rs#approval.approve, tui/src/keymap/bindings.rs#approval.approve_for_session, tui/src/keymap/bindings.rs#approval.approve_for_prefix",
    ),
    Operation::discovered(
        "interactive.key.approval.cancel",
        "Cancel a pending elicitation request",
        "tui/src/keymap/bindings.rs#approval.cancel",
    ),
    Operation::discovered(
        "interactive.key.approval.deny",
        "Deny a pending request or decline with corrective guidance",
        "tui/src/keymap/bindings.rs#approval.deny, tui/src/keymap/bindings.rs#approval.decline",
    ),
    Operation::discovered(
        "interactive.key.approval.inspect",
        "Open approval details fullscreen or jump to the approval source thread",
        "tui/src/keymap/bindings.rs#approval.open_fullscreen, tui/src/keymap/bindings.rs#approval.open_thread",
    ),
    Operation::discovered(
        "interactive.key.chat.backtrack",
        "Prime backtrack with Esc, browse earlier user prompts in preview, and confirm with Enter to revert and edit",
        "tui/src/app_backtrack.rs#App::handle_backtrack_esc_key, tui/src/app_backtrack.rs#App::confirm_backtrack_from_main",
    ),
    Operation::discovered(
        "interactive.key.chat.collaboration-mode",
        "Cycle collaboration mode with Shift+Tab while idle (conditional on collaboration modes enabled)",
        "tui/src/chatwidget/interaction.rs#KeyCode::BackTab",
    ),
    Operation::discovered(
        "interactive.key.chat.jump-boundary",
        "Jump the transcript viewport to the beginning or latest entry",
        "tui/src/transcript_view/input.rs#JumpTarget::from_key",
    ),
    Operation::discovered(
        "interactive.key.chat.permission-mode",
        "Switch to the previous or next available permission mode",
        "tui/src/keymap/bindings.rs#chat.previous_permission_mode, tui/src/keymap/bindings.rs#chat.next_permission_mode",
    ),
    Operation::discovered(
        "interactive.key.chat.prompt-stack",
        "Navigate pending questions and edit the last queued message",
        "tui/src/keymap/bindings.rs#chat.edit_queued_message, tui/src/keymap/bindings.rs#chat.prompt_stack_back",
    ),
    Operation::discovered(
        "interactive.key.chat.quit-shortcut",
        "Confirm exit via double-press Ctrl+C or Ctrl+D on an empty composer",
        "tui/src/chatwidget/interaction.rs#ChatWidget::on_ctrl_c, tui/src/chatwidget/interaction.rs#ChatWidget::on_ctrl_d, tui/src/bottom_pane/footer.rs#FooterMode::QuitShortcutReminder",
    ),
    Operation::discovered(
        "interactive.key.chat.read-only-actions",
        "Navigate or recover from read-only, archived, external-writer, or provider-error views",
        "tui/src/app/input.rs#App::handle_key_event",
    ),
    Operation::discovered(
        "interactive.key.chat.reasoning-effort",
        "Decrease or increase reasoning effort inline",
        "tui/src/keymap/bindings.rs#chat.decrease_reasoning_effort, tui/src/keymap/bindings.rs#chat.increase_reasoning_effort",
    ),
    Operation::discovered(
        "interactive.key.chat.scroll",
        "Scroll the chat transcript up or down by row",
        "tui/src/keymap/bindings.rs#chat.scroll_up, tui/src/keymap/bindings.rs#chat.scroll_down",
    ),
    Operation::discovered(
        "interactive.key.chat.skip-question",
        "Skip the focused pending question",
        "tui/src/keymap/bindings.rs#chat.skip_question",
    ),
    Operation::discovered(
        "interactive.key.chat.switch-subagent",
        "Switch to the previous or next subagent thread in the session (Alt+Left / Alt+Right or macOS Option+b / Option+f with an empty composer)",
        "tui/src/multi_agents.rs#previous_agent_shortcut, tui/src/multi_agents.rs#next_agent_shortcut · tui/src/app/agent_navigation.rs#AgentNavigationState",
    ),
    Operation::discovered(
        "interactive.key.composer.history-search",
        "Open interactive prompt history search and cycle previous or next matches",
        "tui/src/keymap/bindings.rs#composer.history_search_previous, tui/src/keymap/bindings.rs#composer.history_search_next",
    ),
    Operation::discovered(
        "interactive.key.composer.queue",
        "Queue the current composer draft while a task is running",
        "tui/src/keymap/bindings.rs#composer.queue",
    ),
    Operation::discovered(
        "interactive.key.composer.submit",
        "Submit the current composer draft",
        "tui/src/keymap/bindings.rs#composer.submit",
    ),
    Operation::discovered(
        "interactive.key.composer.toggle-shortcuts",
        "Show or hide the composer shortcut overlay and toggle between list and keyboard views",
        "tui/src/keymap/bindings.rs#composer.toggle_shortcuts, tui/src/bottom_pane/shortcut_overlay.rs#ShortcutView",
    ),
    Operation::discovered(
        "interactive.key.composer.undo-redo",
        "Undo or redo composer edits",
        "tui/src/keymap/bindings.rs#composer.undo, tui/src/keymap/bindings.rs#composer.redo, tui/src/keymap/bindings.rs#vim_normal.undo, tui/src/keymap/bindings.rs#vim_normal.redo",
    ),
    Operation::discovered(
        "interactive.key.editor.delete",
        "Delete characters or words backward or forward in the composer",
        "tui/src/keymap/bindings.rs#editor.delete_backward, tui/src/keymap/bindings.rs#editor.delete_forward, tui/src/keymap/bindings.rs#editor.delete_backward_word, tui/src/keymap/bindings.rs#editor.delete_forward_word",
    ),
    Operation::discovered(
        "interactive.key.editor.insert-newline",
        "Insert a newline in the composer editor",
        "tui/src/keymap/bindings.rs#editor.insert_newline",
    ),
    Operation::discovered(
        "interactive.key.editor.kill-yank",
        "Kill text to line start, line end, or whole line and yank from the kill buffer",
        "tui/src/keymap/bindings.rs#editor.kill_line_start, tui/src/keymap/bindings.rs#editor.kill_whole_line, tui/src/keymap/bindings.rs#editor.kill_line_end, tui/src/keymap/bindings.rs#editor.yank",
    ),
    Operation::discovered(
        "interactive.key.editor.move-cursor",
        "Move the composer cursor by character, line, word, or line boundary",
        "tui/src/keymap/bindings.rs#editor.move_left, tui/src/keymap/bindings.rs#editor.move_right, tui/src/keymap/bindings.rs#editor.move_up, tui/src/keymap/bindings.rs#editor.move_down, tui/src/keymap/bindings.rs#editor.move_word_left, tui/src/keymap/bindings.rs#editor.move_word_right, tui/src/keymap/bindings.rs#editor.move_line_start, tui/src/keymap/bindings.rs#editor.move_line_end",
    ),
    Operation::discovered(
        "interactive.key.global.change-host",
        "Change the backend host where a new conversation runs (conditional on MultiBackend)",
        "tui/src/keymap/bindings.rs#global.change_host",
    ),
    Operation::discovered(
        "interactive.key.global.choose-cloud-environment",
        "Choose a saved Codex Cloud environment",
        "tui/src/keymap/bindings.rs#global.choose_cloud_environment",
    ),
    Operation::discovered(
        "interactive.key.global.clear-terminal",
        "Clear and redraw the terminal UI without resetting the session",
        "tui/src/keymap/bindings.rs#global.clear_terminal",
    ),
    Operation::discovered(
        "interactive.key.global.copy",
        "Copy the active selection or last agent response to the clipboard",
        "tui/src/keymap/bindings.rs#global.copy",
    ),
    Operation::discovered(
        "interactive.key.global.find-transcript",
        "Open incremental search over the full transcript and navigate matches",
        "tui/src/keymap/bindings.rs#global.find_transcript, tui/src/keymap/bindings.rs#pager.find, tui/src/transcript_view/search.rs#TranscriptView::handle_search_key",
    ),
    Operation::discovered(
        "interactive.key.global.focus-activity",
        "Focus transcript activity groups to expand or collapse turn details",
        "tui/src/keymap/bindings.rs#global.focus_activity",
    ),
    Operation::discovered(
        "interactive.key.global.leader",
        "Activate the shared leader key prefix for chord shortcuts",
        "tui/src/keymap/leader.rs#resolve",
    ),
    Operation::discovered(
        "interactive.key.global.open-external-editor",
        "Open the current composer draft in an external editor",
        "tui/src/keymap/bindings.rs#global.open_external_editor",
    ),
    Operation::discovered(
        "interactive.key.global.open-transcript",
        "Open or close the full transcript overlay",
        "tui/src/keymap/bindings.rs#global.open_transcript, tui/src/keymap/bindings.rs#pager.close_transcript",
    ),
    Operation::discovered(
        "interactive.key.global.select-transcript",
        "Toggle keyboard transcript selection mode for marking text, Markdown blocks, or tables, yanking, and activating links",
        "tui/src/keymap/bindings.rs#global.select_transcript, tui/src/keymap/bindings.rs#pager.mark_markdown, tui/src/transcript_view/select_mode.rs#TranscriptView::handle_select_mode_key",
    ),
    Operation::discovered(
        "interactive.key.global.suspend",
        "Suspend the TUI via SIGTSTP and restore terminal modes on resume (Ctrl+Z; Unix controlling terminal only)",
        "tui/src/tui/job_control.rs#SUSPEND_KEY",
    ),
    Operation::discovered(
        "interactive.key.list.accept",
        "Accept the highlighted selection in a list picker",
        "tui/src/keymap/bindings.rs#list.accept",
    ),
    Operation::discovered(
        "interactive.key.list.cancel",
        "Cancel and close the active selection view",
        "tui/src/keymap/bindings.rs#list.cancel",
    ),
    Operation::discovered(
        "interactive.key.list.navigate",
        "Move list selection by row, column, page, or jump to top or bottom",
        "tui/src/keymap/bindings.rs#list.move_up, tui/src/keymap/bindings.rs#list.move_down, tui/src/keymap/bindings.rs#list.move_left, tui/src/keymap/bindings.rs#list.move_right, tui/src/keymap/bindings.rs#list.page_up, tui/src/keymap/bindings.rs#list.page_down, tui/src/keymap/bindings.rs#list.jump_top, tui/src/keymap/bindings.rs#list.jump_bottom",
    ),
    Operation::discovered(
        "interactive.key.pager.close",
        "Close the active pager overlay",
        "tui/src/keymap/bindings.rs#pager.close",
    ),
    Operation::discovered(
        "interactive.key.pager.scroll",
        "Scroll the pager overlay by row, half-page, full-page, or jump to top or bottom",
        "tui/src/keymap/bindings.rs#pager.scroll_up, tui/src/keymap/bindings.rs#pager.scroll_down, tui/src/keymap/bindings.rs#pager.half_page_up, tui/src/keymap/bindings.rs#pager.half_page_down, tui/src/keymap/bindings.rs#pager.page_up, tui/src/keymap/bindings.rs#pager.page_down, tui/src/keymap/bindings.rs#pager.jump_top, tui/src/keymap/bindings.rs#pager.jump_bottom",
    ),
    Operation::discovered(
        "interactive.key.vim.edit",
        "Perform Vim normal-mode edits (delete, replace, substitute, yank line, paste, repeat change)",
        "tui/src/keymap/bindings.rs#vim_normal.delete_char, tui/src/keymap/bindings.rs#vim_normal.delete_char_backward, tui/src/keymap/bindings.rs#vim_normal.replace_char, tui/src/keymap/bindings.rs#vim_normal.repeat_last_change, tui/src/keymap/bindings.rs#vim_normal.substitute_char, tui/src/keymap/bindings.rs#vim_normal.substitute_line, tui/src/keymap/bindings.rs#vim_normal.delete_to_line_end, tui/src/keymap/bindings.rs#vim_normal.change_to_line_end, tui/src/keymap/bindings.rs#vim_normal.yank_line, tui/src/keymap/bindings.rs#vim_normal.paste_before, tui/src/keymap/bindings.rs#vim_normal.paste_after",
    ),
    Operation::discovered(
        "interactive.key.vim.mode-switch",
        "Enter Vim insert, append, open-line, or replace mode from normal mode",
        "tui/src/keymap/bindings.rs#vim_normal.enter_insert, tui/src/keymap/bindings.rs#vim_normal.append_after_cursor, tui/src/keymap/bindings.rs#vim_normal.append_line_end, tui/src/keymap/bindings.rs#vim_normal.insert_line_start, tui/src/keymap/bindings.rs#vim_normal.open_line_below, tui/src/keymap/bindings.rs#vim_normal.open_line_above, tui/src/keymap/bindings.rs#vim_normal.enter_replace_mode",
    ),
    Operation::discovered(
        "interactive.key.vim.motion",
        "Move cursor in Vim normal mode by character, line, word, line boundary, find/till, or buffer boundary",
        "tui/src/keymap/bindings.rs#vim_normal.move_left, tui/src/keymap/bindings.rs#vim_normal.move_right, tui/src/keymap/bindings.rs#vim_normal.move_up, tui/src/keymap/bindings.rs#vim_normal.move_down, tui/src/keymap/bindings.rs#vim_normal.move_word_forward, tui/src/keymap/bindings.rs#vim_normal.move_word_backward, tui/src/keymap/bindings.rs#vim_normal.move_word_end, tui/src/keymap/bindings.rs#vim_normal.move_line_start, tui/src/keymap/bindings.rs#vim_normal.move_line_end, tui/src/keymap/bindings.rs#vim_normal.find_forward, tui/src/keymap/bindings.rs#vim_normal.find_backward, tui/src/keymap/bindings.rs#vim_normal.till_forward, tui/src/keymap/bindings.rs#vim_normal.till_backward, tui/src/keymap/bindings.rs#vim_normal.jump_top, tui/src/keymap/bindings.rs#vim_normal.jump_bottom",
    ),
    Operation::discovered(
        "interactive.key.vim.operator",
        "Apply Vim delete, yank, or change operators over motions or inner/around text objects, or cancel",
        "tui/src/keymap/bindings.rs#vim_normal.start_delete_operator, tui/src/keymap/bindings.rs#vim_normal.start_yank_operator, tui/src/keymap/bindings.rs#vim_normal.start_change_operator, tui/src/keymap/bindings.rs#vim_normal.cancel_operator, tui/src/keymap/bindings.rs#vim_operator, tui/src/keymap/bindings.rs#vim_text_object",
    ),
    Operation::discovered(
        "interactive.key.vim.search",
        "Search forward or backward in the composer buffer and repeat next or previous match",
        "tui/src/keymap/bindings.rs#vim_search.forward, tui/src/keymap/bindings.rs#vim_search.backward, tui/src/keymap/bindings.rs#vim_search.next, tui/src/keymap/bindings.rs#vim_search.previous",
    ),
    Operation::discovered(
        "interactive.key.workspace.focus-pane",
        "Switch focus between the main composer, sidebar content, sidebar tabs, and left or right panes (conditional on Workspace)",
        "tui/src/keymap/bindings.rs#global.focus_main_composer, tui/src/keymap/bindings.rs#global.focus_sidebar_content, tui/src/keymap/bindings.rs#global.focus_sidebar_tabs, tui/src/keymap/bindings.rs#global.focus_pane_left, tui/src/keymap/bindings.rs#global.focus_pane_right",
    ),
    Operation::discovered(
        "interactive.key.workspace.pane-resize",
        "Resize visible pane dividers, minimize, maximize, equalize, or zoom pane width (conditional on Workspace)",
        "tui/src/keymap/bindings.rs#global.resize_panes, tui/src/keymap/bindings.rs#global.move_divider_left, tui/src/keymap/bindings.rs#global.move_divider_right, tui/src/keymap/bindings.rs#global.minimize_pane_width, tui/src/keymap/bindings.rs#global.maximize_pane_width, tui/src/keymap/bindings.rs#global.equalize_pane_widths, tui/src/keymap/bindings.rs#global.toggle_pane_zoom",
    ),
    Operation::discovered(
        "interactive.key.workspace.sidebar-close-tab",
        "Close the active sidebar tab (conditional on Workspace)",
        "tui/src/keymap/bindings.rs#global.close_sidebar_tab",
    ),
    Operation::discovered(
        "interactive.key.workspace.sidebar-hide",
        "Hide the focused sidebar pane or hide all sidebars (conditional on Workspace)",
        "tui/src/keymap/bindings.rs#global.hide_pane, tui/src/keymap/bindings.rs#global.hide_all_sidebars",
    ),
    Operation::discovered(
        "interactive.key.workspace.sidebar-tab-navigate",
        "Switch to the previous or next sidebar tab (conditional on Workspace)",
        "tui/src/keymap/bindings.rs#global.sidebar_up, tui/src/keymap/bindings.rs#global.sidebar_down",
    ),
    Operation::discovered(
        "interactive.state.config-preferences",
        "Inspect and persist TUI preferences via the configuration panel (animations, recaps, turn details, stars, copy-on-select, right-click paste, notifications, paste detection, Vim startup, status-line colors, tips, scroll speed, session picker layout, resume directory, reasoning summary, model providers)",
        "tui/src/config_panel/toggle.rs#ConfigPreference, tui/src/config_panel/mod.rs#ConfigEditor",
    ),
    Operation::discovered(
        "interactive.state.overlay",
        "Track the active fullscreen overlay surface (transcript, static pager, or usage analytics)",
        "tui/src/pager_overlay.rs#Overlay",
    ),
    Operation::discovered(
        "interactive.state.sidebar-content",
        "Track the active per-thread sidebar surface and pane focus (chooser, side chat, document viewer, or subagents overview)",
        "tui/src/app/sidebar.rs#SidebarContent, tui/src/app/sidebar.rs#PaneFocus",
    ),
    Operation::discovered(
        "interactive.state.transcript-mode",
        "Track effective launch-time transcript ownership (owned fullscreen screen vs inline terminal scrollback)",
        "tui/src/transcript_mode.rs#TranscriptMode",
    ),
];
