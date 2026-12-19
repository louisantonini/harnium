use crate::core::Operation;

pub const INVENTORY: &[Operation] = &[
    Operation::discovered(
        "hooks.register.config",
        "Register lifecycle hook matcher groups and command or MCP tool handlers in hooks.json or config.toml [hooks] across config layers, gated by [features].hooks (legacy alias codex_hooks, stable and default-enabled). Prompt and agent handler types are rejected with warnings; commandWindows/command_windows overrides apply on Windows only.",
        "hooks/src/engine/discovery.rs#discover_handlers; config/src/hook_config.rs#HooksFile; features/src/lib.rs#Feature::CodexHooks",
    ),
    Operation::discovered(
        "hooks.register.managed_requirements",
        "Enforce required managed hooks from system, MDM, or enterprise requirements.toml and optionally restrict discovery to managed hooks via allow_managed_hooks_only; unloadable required managed hooks fail session startup.",
        "hooks/src/engine/discovery.rs#append_managed_requirement_handlers; hooks/src/registry.rs#Hooks::new",
    ),
    Operation::discovered(
        "hooks.register.plugin",
        "Register hooks declared by enabled plugins with ${PLUGIN_ROOT}/${CLAUDE_PLUGIN_ROOT} and ${PLUGIN_DATA}/${CLAUDE_PLUGIN_DATA} expansion and execution-time plugin content fingerprinting (conditional on [features].plugins; disabled under allow_managed_hooks_only).",
        "hooks/src/engine/discovery.rs#append_plugin_hook_sources; hooks/src/engine/plugin_trust.rs#PluginHookTrust::verify",
    ),
    Operation::discovered(
        "hooks.register.environment",
        "Admit owner-managed environment hooks scoped to an attached execution environment's working directory and validated before environment acceptance; environment PermissionRequest hooks can deny but never allow.",
        "hooks/src/engine/discovery.rs#discover_environment_hooks; hooks/src/registry.rs#Hooks::with_environment_hooks",
    ),
    Operation::discovered(
        "hooks.register.executor_plugin",
        "Attach executor-scoped MCP plugin hooks that always run asynchronously without emitting public hook lifecycle events or summaries.",
        "hooks/src/engine/mod.rs#ClaudeHooksEngine::set_executor_hooks; hooks/src/registry.rs#Hooks::with_executor_hooks",
    ),
    Operation::discovered(
        "hooks.register.mcp_tool",
        "Execute an MCP server tool as a synchronous hook handler (type = \"mcp_tool\") with recursive ${field.nested} event-input argument templating (unsupported on SessionEnd; disallowed in explicit-isolation sessions when matching).",
        "hooks/src/engine/mcp_runner.rs#run_mcp_tool; protocol/src/hooks.rs#HookHandlerConfig::McpTool",
    ),
    Operation::discovered(
        "hooks.register.legacy_notify",
        "Register a legacy notify command argv that spawns fire-and-forget on AfterAgent turn completion with an agent-turn-complete JSON argument (disabled under managed_only).",
        "hooks/src/legacy_notify.rs#notify_hook; hooks/src/registry.rs#Hooks::from_config",
    ),
    Operation::discovered(
        "hooks.state.enable_disable",
        "Enable or disable individual non-managed, non-builtin hooks via [hooks.state.<key>].enabled in user config or session-flag layers.",
        "hooks/src/config_rules.rs#hook_states_from_stack; hooks/src/engine/discovery.rs#hook_enabled",
    ),
    Operation::discovered(
        "hooks.trust.approve",
        "Approve a discovered hook's normalized declaration hash and optional plugin content hash via [hooks.state.<key>].trusted_hash and trusted_content_hash (App Server config/batchWrite splits opaque <declaration>/<content> hashes from hooks/list; managed and builtin hooks bypass trust).",
        "hooks/src/engine/discovery.rs#hook_trust_status; app-server/src/config_manager_service.rs#persist_user_edits",
    ),
    Operation::discovered(
        "hooks.trust.bypass",
        "Bypass persisted hook trust checks for enabled hooks in the current invocation via --dangerously-bypass-hook-trust or bypass_hook_trust config override while still honoring explicit enabled = false.",
        "cli/src/main.rs#bypass_hook_trust; hooks/src/engine/discovery.rs#append_matcher_groups",
    ),
    Operation::discovered(
        "hooks.execution.async_command",
        "Run a command hook asynchronously (async: true) without blocking the triggering turn; control effects are ignored, pending tasks are aborted and joined on shutdown, SessionEnd coerces async to sync with a warning, and async is incompatible with onFailure: \"block\".",
        "hooks/src/engine/mod.rs#ConfiguredHandler::execution_mode; hooks/src/engine/dispatcher.rs#execute_handlers_with_progress",
    ),
    Operation::discovered(
        "hooks.execution.failure_block",
        "Configure fail-closed blocking (onFailure: \"block\") on a synchronous hook so execution errors, timeouts, non-zero exits, or invalid JSON apply the event's blocking outcome (rejected at load time for SessionEnd, PreModelRequest, PostModelRequest, and async hooks; Interrupt cannot be undone).",
        "protocol/src/hooks.rs#HookFailurePolicy::Block; hooks/src/engine/mod.rs#ConfiguredHandler::failure_block_reason",
    ),
    Operation::discovered(
        "hooks.execution.workspace_roots",
        "Opt a PreToolUse, PostToolUse, Stop, or SubagentStop handler into receiving workspace_roots in its event input via includeWorkspaceRoots: true.",
        "hooks/src/engine/mod.rs#ConfiguredHandler::event_input; protocol/src/hooks.rs#HookHandlerConfig",
    ),
    Operation::discovered(
        "hooks.execution.context_spill",
        "Spill oversized hook additionalContext and Stop/SubagentStop continuation prompts to <temp_dir>/hook_outputs/<thread_id>/<uuid>.txt with a truncated preview and recovery path footer, configurable per handler via additionalContextLimit (default 2,500 tokens; 0 disables for command hooks; MCP clamped to 1..=10,000; valid only on context-injecting events).",
        "hooks/src/output_spill.rs#HookOutputSpiller::maybe_spill_text_with_limit; hooks/src/engine/discovery.rs#normalize_additional_context_limit",
    ),
    Operation::discovered(
        "hooks.output.system_message",
        "Surface a user-visible Warning output entry from JSON systemMessage across SessionStart, SubagentStart, UserPromptSubmit, PreToolUse, PermissionRequest, PostToolUse, PreCompact, PostCompact, Stop, SubagentStop, and Interrupt hooks.",
        "hooks/src/engine/output_parser.rs#UniversalOutput; hooks/src/events/interrupt.rs#parse_completed",
    ),
    Operation::discovered(
        "hooks.session_start.inject_context",
        "Inject plaintext additionalContext (JSON or plain stdout) or synchronous MCP encrypted context (up to 40,000 bytes) into model input on SessionStart matched against startup, resume, clear, compact, or fork (skipped for internal/system subagents).",
        "hooks/src/events/session_start.rs#run; hooks/src/engine/mcp_runner.rs#run_mcp_tool",
    ),
    Operation::discovered(
        "hooks.session_start.stop",
        "Stop turn processing on SessionStart via synchronous JSON continue: false (with optional stopReason) or onFailure: \"block\", preserving any emitted context for later turns.",
        "hooks/src/events/session_start.rs#parse_completed; core/src/hook_runtime.rs#run_pending_session_start_hooks",
    ),
    Operation::discovered(
        "hooks.session_end.observe",
        "Observe session teardown on SessionEnd (matched against \"other\") via synchronous command hooks with timeout clamped to 1..=3s (default 1s); no veto or context injection; mcp_tool and async are unsupported.",
        "hooks/src/events/session_end.rs#run; core/src/hook_runtime.rs#run_session_end_hooks",
    ),
    Operation::discovered(
        "hooks.user_prompt_submit.inject_context",
        "Inject additionalContext (JSON or plain stdout) into model input on UserPromptSubmit before processing, and optionally emit display feedback via explicit continue: true with non-empty reason (matcher ignored).",
        "hooks/src/events/user_prompt_submit.rs#parse_completed; core/src/hook_runtime.rs#inspect_pending_input",
    ),
    Operation::discovered(
        "hooks.user_prompt_submit.veto",
        "Veto or stop a submitted user prompt before processing via synchronous decision: \"block\" with non-empty reason, exit code 2 with stderr reason, continue: false with optional stopReason, or onFailure: \"block\".",
        "hooks/src/events/user_prompt_submit.rs#parse_completed; hooks/src/engine/output_parser.rs#parse_user_prompt_submit",
    ),
    Operation::discovered(
        "hooks.pre_tool_use.veto",
        "Veto a tool call before execution on PreToolUse (matched on canonical tool_name and compatibility aliases such as Write/Edit for apply_patch and Agent for spawn_agent) via synchronous permissionDecision: \"deny\", legacy decision: \"block\", exit code 2 with stderr reason, or onFailure: \"block\".",
        "hooks/src/events/pre_tool_use.rs#parse_completed; core/src/tools/registry.rs#apply_pre_tool_use",
    ),
    Operation::discovered(
        "hooks.pre_tool_use.rewrite_input",
        "Rewrite tool call arguments before execution via synchronous PreToolUse permissionDecision: \"allow\" with updatedInput (latest-completing handler wins; supported on Bash/exec, apply_patch, MCP, extension, request_permissions, and environment_info tools; bare allow, ask, continue: false, stopReason, and suppressOutput are rejected).",
        "hooks/src/events/pre_tool_use.rs#latest_updated_input; core/src/tools/registry.rs#apply_pre_tool_use",
    ),
    Operation::discovered(
        "hooks.pre_tool_use.inject_context",
        "Inject additionalContext into model input from PreToolUse before a tool runs (omitted during recorded review mode where review_only: true).",
        "hooks/src/events/pre_tool_use.rs#run; core/src/hook_runtime.rs#run_pre_tool_use_hooks",
    ),
    Operation::discovered(
        "hooks.permission_request.allow",
        "Approve a pending tool permission request via synchronous PermissionRequest hookSpecificOutput.decision.behavior: \"allow\", bypassing guardian or user prompts unless a human checkpoint or strict encrypted-MCP auto-review is required, or any handler denies (ignored for environment-sourced hooks; updatedInput, updatedPermissions, interrupt: true, continue: false, stopReason, and suppressOutput are rejected).",
        "hooks/src/events/permission_request.rs#resolve_permission_request_decision; core/src/tools/approvals.rs#run_permission_request_hooks",
    ),
    Operation::discovered(
        "hooks.permission_request.deny",
        "Deny a pending tool permission request via synchronous PermissionRequest hookSpecificOutput.decision.behavior: \"deny\" (with optional message), exit code 2 with stderr reason, or onFailure: \"block\"; any deny overrides all allows.",
        "hooks/src/events/permission_request.rs#parse_completed; core/src/tools/approvals.rs#run_permission_request_hooks",
    ),
    Operation::discovered(
        "hooks.post_tool_use.inject_context",
        "Inject additionalContext into model input after a tool call completes on PostToolUse (matched on canonical tool_name and compatibility aliases; updatedMCPToolOutput and suppressOutput are rejected).",
        "hooks/src/events/post_tool_use.rs#run; core/src/tools/registry.rs#apply_post_tool_use",
    ),
    Operation::discovered(
        "hooks.post_tool_use.block_feedback",
        "Flag a completed tool call and deliver model-visible feedback on PostToolUse via synchronous decision: \"block\" with non-empty reason, exit code 2 with stderr feedback, continue: false with stopReason/reason, or onFailure: \"block\".",
        "hooks/src/events/post_tool_use.rs#parse_completed; hooks/src/engine/output_parser.rs#parse_post_tool_use",
    ),
    Operation::discovered(
        "hooks.pre_compact.veto",
        "Observe or abort context compaction before it runs on PreCompact (matched on compaction trigger such as manual or auto) via synchronous continue: false or onFailure: \"block\", aborting compaction with TurnAborted (no additionalContext).",
        "hooks/src/events/compact.rs#run_pre; core/src/compact.rs#run_pre_compact_hooks",
    ),
    Operation::discovered(
        "hooks.post_compact.stop",
        "Observe completed context compaction on PostCompact (matched on compaction trigger) and optionally stop the turn afterward via synchronous continue: false or onFailure: \"block\", returning TurnAborted (no additionalContext).",
        "hooks/src/events/compact.rs#run_post; core/src/compact.rs#run_post_compact_hooks",
    ),
    Operation::discovered(
        "hooks.subagent_start.inject_context",
        "Inject additionalContext (JSON or plain stdout) into a newly spawned or forked subagent on SubagentStart matched against agent_type (context-injection-only; continue: false is ignored; internal/system subagents skipped).",
        "hooks/src/events/session_start.rs#parse_completed; core/src/hook_runtime.rs#run_pending_session_start_hooks",
    ),
    Operation::discovered(
        "hooks.subagent_stop.continue_work",
        "Keep a subagent running with a continuation prompt fragment on SubagentStop (matched against agent_type) via synchronous decision: \"block\" with non-empty reason, exit code 2 with stderr prompt, or onFailure: \"block\".",
        "hooks/src/events/stop.rs#parse_completed; hooks/src/events/stop.rs#StopHookTarget::SubagentStop",
    ),
    Operation::discovered(
        "hooks.subagent_stop.stop",
        "Force-stop a subagent turn on SubagentStop via synchronous continue: false with optional stopReason.",
        "hooks/src/events/stop.rs#parse_completed; hooks/src/engine/output_parser.rs#parse_subagent_stop",
    ),
    Operation::discovered(
        "hooks.stop.continue_turn",
        "Block turn completion and continue the turn with a hook continuation prompt fragment on Stop (matcher ignored; memory consolidation runs only managed and executor hooks) via synchronous decision: \"block\" with non-empty reason, exit code 2 with stderr prompt, or onFailure: \"block\".",
        "hooks/src/events/stop.rs#parse_completed; core/src/session/turn.rs#TurnCompletionHooks::run_stop",
    ),
    Operation::discovered(
        "hooks.stop.stop_turn",
        "Halt turn completion on Stop via synchronous continue: false with optional stopReason, suppressing legacy AfterAgent notify hooks.",
        "hooks/src/events/stop.rs#parse_completed; core/src/session/turn.rs#TurnCompletionHooks::run_stop",
    ),
    Operation::discovered(
        "hooks.interrupt.observe",
        "Observe turn interruption on Interrupt (matcher ignored; sync/async command and MCP tool handlers supported; timeout clamped to 1..=3s, default 1s; optional JSON systemMessage warning; cannot undo or resume the interrupt).",
        "hooks/src/events/interrupt.rs#run; core/src/hook_runtime.rs#run_turn_interrupt_hooks",
    ),
    Operation::discovered(
        "hooks.pre_model_request.observe",
        "Observe each model sampling or compaction request attempt on PreModelRequest before opening the response stream (matcher ignored; observer-only, stdout is diagnostic only, no veto or context injection).",
        "hooks/src/events/model_request.rs#run; core/src/hook_runtime/sampling.rs#SamplingRequest::open_attempt",
    ),
    Operation::discovered(
        "hooks.post_model_request.observe",
        "Observe model request completion, failure, or cancellation on PostModelRequest with status, error, token_usage, and response_id (matcher ignored; command stdout is diagnostic only).",
        "hooks/src/events/model_request.rs#run; core/src/hook_runtime/sampling.rs#PostHooks::run",
    ),
    Operation::discovered(
        "hooks.post_model_request.report_charge",
        "Add extra_codex_rollout_budget_units to the rollout budget from a synchronous MCP PostModelRequest hook's structuredContent on completed responses or failed responses with provider-reported token_usage.",
        "hooks/src/events/model_request.rs#parse_completed; hooks/src/events/model_request.rs#HookCharge",
    ),
    Operation::discovered(
        "hooks.app_server.list",
        "Query discovered hooks, trust status, enablement, hashes, warnings, and load errors via App Server hooks/list for one or more working directories (cwds) or a loaded thread including attached environments (threadId, mutually exclusive with cwds).",
        "protocol client->server hooks/list; app-server/src/request_processors/catalog_processor.rs#hooks_list_response",
    ),
    Operation::discovered(
        "hooks.app_server.started",
        "Receive hook/started App Server notifications with threadId, optional turnId, and running HookRunSummary when public hooks begin executing (executor-scoped hooks omitted).",
        "protocol server->client hook/started; app-server-protocol/src/protocol/v2/hook.rs#HookStartedNotification",
    ),
    Operation::discovered(
        "hooks.app_server.completed",
        "Receive hook/completed App Server notifications with threadId, optional turnId, and final HookRunSummary (status completed/failed/blocked/stopped, duration, and warning/stop/feedback/context/error entries) when public hooks finish, including async completions.",
        "protocol server->client hook/completed; app-server-protocol/src/protocol/v2/hook.rs#HookCompletedNotification",
    ),
];
