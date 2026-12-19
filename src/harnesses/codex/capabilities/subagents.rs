use crate::core::Operation;

pub const INVENTORY: &[Operation] = &[
    Operation::discovered(
        "subagents.config.enable",
        "Enable or disable subagent delegation tools for new threads via --subagents/--no-subagents (fresh local codex exec), [agents].enabled, feature flags (multi_agent deprecated V1 default-on; multi_agent_v2 stable opt-in), or the TUI /experimental Subagents toggle",
        "exec/src/launch_flags.rs#LaunchFlags · config/src/config_toml.rs#AgentsToml::enabled · features/src/lib.rs#Feature::Collab · features/src/lib.rs#Feature::MultiAgentV2 · tui/src/app/experimental_features.rs",
    ),
    Operation::discovered(
        "subagents.config.limits",
        "Configure per-session subagent concurrency ([agents].max_concurrent_threads_per_session, alias max_threads), V1 nesting depth ([agents].max_depth, ignored by V2), default subagent model and reasoning effort, and interrupt message recording",
        "config/src/config_toml.rs#AgentsToml · config/src/key_aliases.rs",
    ),
    Operation::discovered(
        "subagents.roles.define",
        "Define custom subagent roles with descriptions, nickname candidates, and bounded config overrides via [agents.<name>] in config.toml or agents/**/*.toml files across config layers (alongside built-in default, explorer, and worker roles)",
        "agent-roles/src/loader.rs#load_agent_roles · agent-roles/src/agent_role_config.rs#parse_agent_role_file_contents · core/src/agent/role.rs#apply_role_to_config",
    ),
    Operation::discovered(
        "subagents.roles.import",
        "Detect and import external subagent definitions (such as Claude Code .md agents) into Codex agent role .toml files",
        "external-agent-migration/src/subagents.rs#import_subagents_with_rewrite_profile · externalAgentConfig/detect (client->server) · externalAgentConfig/import (client->server)",
    ),
    Operation::discovered(
        "subagents.protocol.list",
        "List subagent threads over App Server JSON-RPC filtered by sourceKinds (subAgent, subAgentReview, subAgentCompact, subAgentThreadSpawn, subAgentOther), parentThreadId, or ancestorThreadId",
        "thread/list (client->server) · app-server/src/request_processors/thread_processor.rs",
    ),
    Operation::discovered(
        "subagents.protocol.read",
        "Read or attach to a spawned subagent thread's transcript, metadata, and status by thread ID over App Server JSON-RPC",
        "thread/read (client->server) · thread/resume (client->server) · app-server/src/request_processors/thread_processor.rs",
    ),
    Operation::discovered(
        "subagents.protocol.observe-calls",
        "Observe model-initiated subagent collaboration tool calls (collabAgentToolCall items with sender/receiver thread IDs, tool kind, and per-agent states) via live notifications or thread history",
        "item/started (server->client) · item/completed (server->client) · app-server/src/bespoke_event_handling.rs · protocol/src/items.rs#CollabAgentToolCallItem",
    ),
    Operation::discovered(
        "subagents.protocol.observe-activity",
        "Observe subagent lifecycle transitions (subAgentActivity items: started, interacted, interrupted, completed) and turn-level ThreadTurnAgentActivity metadata summaries",
        "item/started (server->client) · item/completed (server->client) · thread/metadata/list (client->server) · protocol/src/items.rs#SubAgentActivityItem",
    ),
    Operation::discovered(
        "subagents.protocol.inject-mail",
        "Inject inter-agent ResponseItem::AgentMessage mailbox items (with valid AgentPath author and recipient) into a Multi-Agent V2/V3 subagent thread; experimental, requires native multi-agent tools enabled",
        "thread/inject_items (client->server) · app-server/src/request_processors/turn_processor.rs#thread_inject_items",
    ),
    Operation::discovered(
        "subagents.protocol.direct-input",
        "Submit or steer direct user turns on a spawned subagent thread by thread ID (Multi-Agent V1 only; rejected on Multi-Agent V2/V3 parent-owned subagents where canAcceptDirectInput is false)",
        "turn/start (client->server) · turn/steer (client->server) · app-server/src/request_processors/thread_input.rs#ensure_direct_input_allowed",
    ),
    Operation::discovered(
        "subagents.exec.observe",
        "Observe subagent collaboration tool calls and lifecycle activity in non-interactive codex exec stderr output or --json JSONL events (collab_tool_call and sub_agent_activity)",
        "exec/src/exec_events.rs#ThreadItemDetails::CollabToolCall · exec/src/event_processor_with_jsonl_output.rs · exec/src/event_processor_with_human_output.rs",
    ),
    Operation::discovered(
        "subagents.tui.switch",
        "Open the in-session subagent picker (/subagents) or cycle spawned subagent threads in spawn order (Alt+Left/Alt+Right, with macOS empty-composer Option+b/Option+f fallback); V2/V3 child views block direct user input while V1 child views allow it",
        "tui/src/slash_command.rs#SlashCommand::MultiAgents · tui/src/app/agent_picker.rs#AGENT_PICKER_VIEW_ID · tui/src/app/agent_navigation.rs#AgentNavigationState · tui/src/multi_agents.rs#previous_agent_shortcut",
    ),
    Operation::discovered(
        "subagents.tui.sidebar",
        "Inspect the current session's subagent spawn tree, live statuses, and individual subagent transcripts in the TUI sidebar subagents panel or by following inline transcript links",
        "tui/src/app/sidebar_subagents.rs#Overview · tui/src/multi_agents.rs#CollabHistoryCell",
    ),
    Operation::discovered(
        "subagents.tui.command-center",
        "Open the Agent Command Center (codex agents, /agents, or open_agents keybind) to browse, switch, create, fork, rename, stop, pin, archive, and delete top-level agent sessions/tasks",
        "cli/src/main.rs#Subcommand::Agents · tui/src/slash_command.rs#SlashCommand::Agents · tui/src/app/agents_overview.rs",
    ),
    Operation::discovered(
        "subagents.tool.spawn",
        "Model-only tool: spawn a subagent thread with optional role (agent_type), model/reasoning/service-tier overrides, and history fork (multi_agent_v1.spawn_agent in V1; spawn_agent with task_name, canonical path, fork_turns, and optional environment_ids in V2/V3)",
        "core/src/tools/handlers/multi_agents/spawn.rs#Handler · core/src/tools/handlers/multi_agents_v2/spawn.rs#Handler · core/src/tools/spec_plan.rs",
    ),
    Operation::discovered(
        "subagents.tool.send-task",
        "Model-only tool: send input or a follow-up task that triggers or wakes a turn on an existing subagent (multi_agent_v1.send_input with optional interrupt in V1; followup_task in V2; send_message in V3; omitted in V2/V3 when disable_direct_message is set)",
        "core/src/tools/handlers/multi_agents/send_input.rs#Handler · core/src/tools/handlers/multi_agents_v2/followup_task.rs#Handler · core/src/tools/handlers/multi_agents_v2/send_message.rs#Handler",
    ),
    Operation::discovered(
        "subagents.tool.send-message",
        "Model-only tool: queue a direct inter-agent message without starting a turn on an idle worker (send_message in Multi-Agent V2; optional root wake with under-development wake_on_agent_messages; omitted when disable_direct_message is set)",
        "core/src/tools/handlers/multi_agents_v2/send_message.rs#Handler · core/src/tools/spec_plan.rs",
    ),
    Operation::discovered(
        "subagents.tool.wait",
        "Model-only tool: wait for subagent completion, mailbox notification, failure event, user input, or timeout (multi_agent_v1.wait_agent by thread IDs in V1; wait_agent event wait in V2/V3 gated by multi_agent_v2.wait_agent_enabled)",
        "core/src/tools/handlers/multi_agents/wait.rs#Handler · core/src/tools/handlers/multi_agents_v2/wait.rs#Handler",
    ),
    Operation::discovered(
        "subagents.tool.interrupt",
        "Model-only tool: interrupt an active subagent's current turn without closing its thread or releasing its slot (interrupt_agent in Multi-Agent V2)",
        "core/src/tools/handlers/multi_agents_v2/interrupt_agent.rs#Handler::Interrupt",
    ),
    Operation::discovered(
        "subagents.tool.close",
        "Model-only tool: shut down or stop a subagent (and descendants in V1, or self-stop a worker in V3) and release its thread slot (multi_agent_v1.close_agent in V1; stop_agent in V3)",
        "core/src/tools/handlers/multi_agents/close_agent.rs#Handler · core/src/tools/handlers/multi_agents_v2/interrupt_agent.rs#Handler::Stop",
    ),
    Operation::discovered(
        "subagents.tool.resume",
        "Model-only tool: resume a previously closed subagent by thread ID (multi_agent_v1.resume_agent in Multi-Agent V1 only)",
        "core/src/tools/handlers/multi_agents/resume_agent.rs#Handler",
    ),
    Operation::discovered(
        "subagents.tool.list",
        "Model-only tool: list live agents in the current session tree with canonical paths and statuses (list_agents in Multi-Agent V2/V3)",
        "core/src/tools/handlers/multi_agents_v2/list_agents.rs#Handler",
    ),
    Operation::discovered(
        "subagents.tool.list-models",
        "Model-only tool: list currently available spawn_agent models, reasoning efforts, defaults, and selectable service tiers (list_agent_models; conditional on features.model_catalog_lookup, and expose_spawn_agent_model_overrides in V2/V3)",
        "core/src/tools/handlers/list_agent_models.rs#ListAgentModelsHandler",
    ),
    Operation::discovered(
        "subagents.board.create-channel",
        "Model-only tool: create a discussion channel on the session tree's agent message board (create_channel; under-development V2/V3 extension gated by agent_message_board, agent_message_board_mcp, or message_board_* config)",
        "ext/agent-message-board/src/extension.rs#BoardExtension · message-board/src/tools/selection.rs#MessageBoardTool::CreateChannel",
    ),
    Operation::discovered(
        "subagents.board.list-channels",
        "Model-only tool: list channels on the session tree's agent message board (get_channels; under-development V2/V3 extension)",
        "ext/agent-message-board/src/extension.rs#BoardExtension · message-board/src/tools/selection.rs#MessageBoardTool::GetChannels",
    ),
    Operation::discovered(
        "subagents.board.list-threads",
        "Model-only tool: list discussion threads in an agent message-board channel (list_threads; under-development V2/V3 extension)",
        "ext/agent-message-board/src/extension.rs#BoardExtension · message-board/src/tools/selection.rs#MessageBoardTool::ListThreads",
    ),
    Operation::discovered(
        "subagents.board.search-posts",
        "Model-only tool: search posts across the agent message board (search_posts; under-development V2/V3 extension)",
        "ext/agent-message-board/src/extension.rs#BoardExtension · message-board/src/tools/selection.rs#MessageBoardTool::SearchPosts",
    ),
    Operation::discovered(
        "subagents.board.read-thread",
        "Model-only tool: read posts in an agent message-board thread (read_thread; under-development V2/V3 extension)",
        "ext/agent-message-board/src/extension.rs#BoardExtension · message-board/src/tools/selection.rs#MessageBoardTool::ReadThread",
    ),
    Operation::discovered(
        "subagents.board.read-post",
        "Model-only tool: read a single agent message-board post by ID with bounded pagination (read_post; under-development V2/V3 extension)",
        "ext/agent-message-board/src/extension.rs#BoardExtension · message-board/src/tools/selection.rs#MessageBoardTool::ReadPost",
    ),
    Operation::discovered(
        "subagents.board.subscribe",
        "Model-only tool: subscribe the calling agent to an agent message-board channel or thread for notifications (subscribe; under-development V2/V3 extension)",
        "ext/agent-message-board/src/extension.rs#BoardExtension · message-board/src/tools/selection.rs#MessageBoardTool::Subscribe",
    ),
    Operation::discovered(
        "subagents.board.unsubscribe",
        "Model-only tool: unsubscribe the calling agent from an agent message-board channel or thread (unsubscribe; under-development V2/V3 extension)",
        "ext/agent-message-board/src/extension.rs#BoardExtension · message-board/src/tools/selection.rs#MessageBoardTool::Unsubscribe",
    ),
    Operation::discovered(
        "subagents.board.post",
        "Model-only tool: post a message to an agent message-board channel or thread and notify subscribed or mentioned agents (post; under-development V2/V3 extension)",
        "ext/agent-message-board/src/extension.rs#BoardExtension · message-board/src/tools/selection.rs#MessageBoardTool::Post",
    ),
];
