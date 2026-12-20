#[path = "hook_agents.rs"]
mod hook_agents;
#[path = "hook_compact.rs"]
pub mod hook_compact;
#[path = "hook_control.rs"]
mod hook_control;

use crate::core::contract::*;
use crate::core::{Binding, Implementation, Output, Result, Target};
use crate::harnesses::codex::interfaces::app_server::{
    AppServerClient, Config, codex_stdio_command,
};
use clap::{Arg, ArgMatches};
use serde_json::{Map, Value, json};
use std::path::{Path, PathBuf};
use std::process::Command;

pub(super) const DEFAULT_TIMEOUT_SEC: u64 = 10;
const MAX_TIMEOUT_SEC: u64 = 3600;

pub(super) const HOOK_REGISTRATION_RESPONSE: Shape = Shape::Object(&[
    ("event", Shape::String),
    ("key", Shape::String),
    ("command", Shape::String),
    ("matcher", Shape::Nullable(&Shape::String)),
    ("timeoutSec", Shape::Integer),
    ("sourcePath", Shape::String),
    ("configVersion", Shape::String),
    ("currentHash", Shape::String),
    ("enabled", Shape::Boolean),
    ("trustStatus", Shape::String),
]);

const APP_SERVER_SESSION_START: &Implementation = &Implementation {
    id: "app-server",
    interface: "App Server (stdio)",
    custom: false,
    target: Target::Library(register_session_start),
    tested: None,
}
.tested_on(
    "0.179.0",
    "tests/codex_hooks_context.py",
    "disposable stdio App Server hook registration/approval and isolated Codex 0.179.0 context delivery against local mock Responses endpoint",
);

const APP_SERVER_USER_PROMPT_SUBMIT: &Implementation = &Implementation {
    id: "app-server",
    interface: "App Server (stdio)",
    custom: false,
    target: Target::Library(register_user_prompt_submit),
    tested: None,
}
.tested_on(
    "0.179.0",
    "tests/codex_hooks_context.py",
    "disposable stdio App Server hook registration/approval and isolated Codex 0.179.0 context delivery against local mock Responses endpoint",
);

pub(super) fn hook_registration_args(supports_matcher: bool) -> Vec<Arg> {
    let mut args = vec![
        option("codex-home", "DIR").required(true),
        option("command", "CMD").required(true),
    ];
    if supports_matcher {
        args.push(option("matcher", "REGEX"));
    }
    args.extend([
        option("timeout", "SECONDS"),
        option("project", "DIR"),
        option("expected-version", "VERSION"),
        flag("trust"),
    ]);
    args
}

pub(super) fn matcher_hook_args() -> Vec<Arg> {
    hook_registration_args(true)
}

pub(super) fn session_start_args() -> Vec<Arg> {
    hook_registration_args(true)
}

fn user_prompt_submit_args() -> Vec<Arg> {
    hook_registration_args(false)
}

pub const INVENTORY: &[Binding] = &[
    Binding::discovered("hooks",
        "hooks.register.config",
        "Register lifecycle hook matcher groups and command or MCP tool handlers in hooks.json or config.toml [hooks] across config layers, gated by [features].hooks (legacy alias codex_hooks, stable and default-enabled). Prompt and agent handler types are rejected with warnings; commandWindows/command_windows overrides apply on Windows only.",
        "hooks/src/engine/discovery.rs#discover_handlers; config/src/hook_config.rs#HooksFile; features/src/lib.rs#Feature::CodexHooks",
    ),
    Binding::discovered("hooks",
        "hooks.register.managed_requirements",
        "Enforce required managed hooks from system, MDM, or enterprise requirements.toml and optionally restrict discovery to managed hooks via allow_managed_hooks_only; unloadable required managed hooks fail session startup.",
        "hooks/src/engine/discovery.rs#append_managed_requirement_handlers; hooks/src/registry.rs#Hooks::new",
    ),
    Binding::discovered("hooks",
        "hooks.register.plugin",
        "Register hooks declared by enabled plugins with ${PLUGIN_ROOT}/${CLAUDE_PLUGIN_ROOT} and ${PLUGIN_DATA}/${CLAUDE_PLUGIN_DATA} expansion and execution-time plugin content fingerprinting (conditional on [features].plugins; disabled under allow_managed_hooks_only).",
        "hooks/src/engine/discovery.rs#append_plugin_hook_sources; hooks/src/engine/plugin_trust.rs#PluginHookTrust::verify",
    ),
    Binding::discovered("hooks",
        "hooks.register.environment",
        "Admit owner-managed environment hooks scoped to an attached execution environment's working directory and validated before environment acceptance; environment PermissionRequest hooks can deny but never allow.",
        "hooks/src/engine/discovery.rs#discover_environment_hooks; hooks/src/registry.rs#Hooks::with_environment_hooks",
    ),
    Binding::discovered("hooks",
        "hooks.register.executor_plugin",
        "Attach executor-scoped MCP plugin hooks that always run asynchronously without emitting public hook lifecycle events or summaries.",
        "hooks/src/engine/mod.rs#ClaudeHooksEngine::set_executor_hooks; hooks/src/registry.rs#Hooks::with_executor_hooks",
    ),
    Binding::discovered("hooks",
        "hooks.register.mcp_tool",
        "Execute an MCP server tool as a synchronous hook handler (type = \"mcp_tool\") with recursive ${field.nested} event-input argument templating (unsupported on SessionEnd; disallowed in explicit-isolation sessions when matching).",
        "hooks/src/engine/mcp_runner.rs#run_mcp_tool; protocol/src/hooks.rs#HookHandlerConfig::McpTool",
    ),
    Binding::discovered("hooks",
        "hooks.register.legacy_notify",
        "Register a legacy notify command argv that spawns fire-and-forget on AfterAgent turn completion with an agent-turn-complete JSON argument (disabled under managed_only).",
        "hooks/src/legacy_notify.rs#notify_hook; hooks/src/registry.rs#Hooks::from_config",
    ),
    Binding::discovered("hooks",
        "hooks.state.enable_disable",
        "Enable or disable individual non-managed, non-builtin hooks via [hooks.state.<key>].enabled in user config or session-flag layers.",
        "hooks/src/config_rules.rs#hook_states_from_stack; hooks/src/engine/discovery.rs#hook_enabled",
    ),
    Binding::discovered("hooks",
        "hooks.trust.approve",
        "Approve a discovered hook's normalized declaration hash and optional plugin content hash via [hooks.state.<key>].trusted_hash and trusted_content_hash (App Server config/batchWrite splits opaque <declaration>/<content> hashes from hooks/list; managed and builtin hooks bypass trust).",
        "hooks/src/engine/discovery.rs#hook_trust_status; app-server/src/config_manager_service.rs#persist_user_edits",
    ),
    Binding::discovered("hooks",
        "hooks.execution.async_command",
        "Run a command hook asynchronously (async: true) without blocking the triggering turn; control effects are ignored, pending tasks are aborted and joined on shutdown, SessionEnd coerces async to sync with a warning, and async is incompatible with onFailure: \"block\".",
        "hooks/src/engine/mod.rs#ConfiguredHandler::execution_mode; hooks/src/engine/dispatcher.rs#execute_handlers_with_progress",
    ),
    Binding::discovered("hooks",
        "hooks.execution.failure_block",
        "Configure fail-closed blocking (onFailure: \"block\") on a synchronous hook so execution errors, timeouts, non-zero exits, or invalid JSON apply the event's blocking outcome (rejected at load time for SessionEnd, PreModelRequest, PostModelRequest, and async hooks; Interrupt cannot be undone).",
        "protocol/src/hooks.rs#HookFailurePolicy::Block; hooks/src/engine/mod.rs#ConfiguredHandler::failure_block_reason",
    ),
    Binding::discovered("hooks",
        "hooks.execution.workspace_roots",
        "Opt a PreToolUse, PostToolUse, Stop, or SubagentStop handler into receiving workspace_roots in its event input via includeWorkspaceRoots: true.",
        "hooks/src/engine/mod.rs#ConfiguredHandler::event_input; protocol/src/hooks.rs#HookHandlerConfig",
    ),
    Binding::discovered("hooks",
        "hooks.execution.context_spill",
        "Spill oversized hook additionalContext and Stop/SubagentStop continuation prompts to <temp_dir>/hook_outputs/<thread_id>/<uuid>.txt with a truncated preview and recovery path footer, configurable per handler via additionalContextLimit (default 2,500 tokens; 0 disables for command hooks; MCP clamped to 1..=10,000; valid only on context-injecting events).",
        "hooks/src/output_spill.rs#HookOutputSpiller::maybe_spill_text_with_limit; hooks/src/engine/discovery.rs#normalize_additional_context_limit",
    ),
    Binding::discovered("hooks",
        "hooks.output.system_message",
        "Surface a user-visible Warning output entry from JSON systemMessage across SessionStart, SubagentStart, UserPromptSubmit, PreToolUse, PermissionRequest, PostToolUse, PreCompact, PostCompact, Stop, SubagentStop, and Interrupt hooks.",
        "hooks/src/engine/output_parser.rs#UniversalOutput; hooks/src/events/interrupt.rs#parse_completed",
    ),
    Binding::new(
        "hooks.session_start.inject_context",
        "Register and confirm a SessionStart command hook that injects additionalContext into model input via disposable stdio App Server.",
        "hooks/src/events/session_start.rs#run; hooks/src/engine/mcp_runner.rs#run_mcp_tool",
        APP_SERVER_SESSION_START,
    )
    .bind(Contract {
        path: "app-server hooks session-start",
        args: matcher_hook_args,
        effect: Effect::Edit,
        response: Response::Json(HOOK_REGISTRATION_RESPONSE),
    }),
    Binding::discovered("hooks",
        "hooks.session_start.stop",
        "Stop turn processing on SessionStart via synchronous JSON continue: false (with optional stopReason) or onFailure: \"block\", preserving any emitted context for later turns.",
        "hooks/src/events/session_start.rs#parse_completed; core/src/hook_runtime.rs#run_pending_session_start_hooks",
    ),
    hook_control::SESSION_END_OBSERVE,
    Binding::new(
        "hooks.user_prompt_submit.inject_context",
        "Register and confirm a UserPromptSubmit command hook that injects additionalContext into model input via disposable stdio App Server.",
        "hooks/src/events/user_prompt_submit.rs#parse_completed; core/src/hook_runtime.rs#inspect_pending_input",
        APP_SERVER_USER_PROMPT_SUBMIT,
    )
    .bind(Contract {
        path: "app-server hooks user-prompt-submit",
        args: user_prompt_submit_args,
        effect: Effect::Edit,
        response: Response::Json(HOOK_REGISTRATION_RESPONSE),
    }),
    Binding::discovered("hooks",
        "hooks.user_prompt_submit.veto",
        "Veto or stop a submitted user prompt before processing via synchronous decision: \"block\" with non-empty reason, exit code 2 with stderr reason, continue: false with optional stopReason, or onFailure: \"block\".",
        "hooks/src/events/user_prompt_submit.rs#parse_completed; hooks/src/engine/output_parser.rs#parse_user_prompt_submit",
    ),
    hook_control::PRE_TOOL_USE_VETO,
    Binding::discovered("hooks",
        "hooks.pre_tool_use.rewrite_input",
        "Rewrite tool call arguments before execution via synchronous PreToolUse permissionDecision: \"allow\" with updatedInput (latest-completing handler wins; supported on Bash/exec, apply_patch, MCP, extension, request_permissions, and environment_info tools; bare allow, ask, continue: false, stopReason, and suppressOutput are rejected).",
        "hooks/src/events/pre_tool_use.rs#latest_updated_input; core/src/tools/registry.rs#apply_pre_tool_use",
    ),
    Binding::discovered("hooks",
        "hooks.pre_tool_use.inject_context",
        "Inject additionalContext into model input from PreToolUse before a tool runs (omitted during recorded review mode where review_only: true).",
        "hooks/src/events/pre_tool_use.rs#run; core/src/hook_runtime.rs#run_pre_tool_use_hooks",
    ),
    Binding::discovered("hooks",
        "hooks.permission_request.allow",
        "Approve a pending tool permission request via synchronous PermissionRequest hookSpecificOutput.decision.behavior: \"allow\", bypassing guardian or user prompts unless a human checkpoint or strict encrypted-MCP auto-review is required, or any handler denies (ignored for environment-sourced hooks; updatedInput, updatedPermissions, interrupt: true, continue: false, stopReason, and suppressOutput are rejected).",
        "hooks/src/events/permission_request.rs#resolve_permission_request_decision; core/src/tools/approvals.rs#run_permission_request_hooks",
    ),
    Binding::discovered("hooks",
        "hooks.permission_request.deny",
        "Deny a pending tool permission request via synchronous PermissionRequest hookSpecificOutput.decision.behavior: \"deny\" (with optional message), exit code 2 with stderr reason, or onFailure: \"block\"; any deny overrides all allows.",
        "hooks/src/events/permission_request.rs#parse_completed; core/src/tools/approvals.rs#run_permission_request_hooks",
    ),
    Binding::discovered("hooks",
        "hooks.post_tool_use.inject_context",
        "Inject additionalContext into model input after a tool call completes on PostToolUse (matched on canonical tool_name and compatibility aliases; updatedMCPToolOutput and suppressOutput are rejected).",
        "hooks/src/events/post_tool_use.rs#run; core/src/tools/registry.rs#apply_post_tool_use",
    ),
    Binding::discovered("hooks",
        "hooks.post_tool_use.block_feedback",
        "Flag a completed tool call and deliver model-visible feedback on PostToolUse via synchronous decision: \"block\" with non-empty reason, exit code 2 with stderr feedback, continue: false with stopReason/reason, or onFailure: \"block\".",
        "hooks/src/events/post_tool_use.rs#parse_completed; hooks/src/engine/output_parser.rs#parse_post_tool_use",
    ),
    hook_compact::PRE_COMPACT_VETO,
    Binding::discovered("hooks",
        "hooks.post_compact.stop",
        "Observe completed context compaction on PostCompact (matched on compaction trigger) and optionally stop the turn afterward via synchronous continue: false or onFailure: \"block\", returning TurnAborted (no additionalContext).",
        "hooks/src/events/compact.rs#run_post; core/src/compact.rs#run_post_compact_hooks",
    ),
    hook_agents::SUBAGENT_START_OBSERVE,
    Binding::discovered("hooks",
        "hooks.subagent_start.inject_context",
        "Inject additionalContext (JSON or plain stdout) into a newly spawned or forked subagent on SubagentStart matched against agent_type (context-injection-only; continue: false is ignored; internal/system subagents skipped).",
        "hooks/src/events/session_start.rs#parse_completed; core/src/hook_runtime.rs#run_pending_session_start_hooks",
    ),
    hook_agents::SUBAGENT_STOP_OBSERVE,
    Binding::discovered("hooks",
        "hooks.subagent_stop.continue_work",
        "Keep a subagent running with a continuation prompt fragment on SubagentStop (matched against agent_type) via synchronous decision: \"block\" with non-empty reason, exit code 2 with stderr prompt, or onFailure: \"block\".",
        "hooks/src/events/stop.rs#parse_completed; hooks/src/events/stop.rs#StopHookTarget::SubagentStop",
    ),
    Binding::discovered("hooks",
        "hooks.subagent_stop.stop",
        "Force-stop a subagent turn on SubagentStop via synchronous continue: false with optional stopReason.",
        "hooks/src/events/stop.rs#parse_completed; hooks/src/engine/output_parser.rs#parse_subagent_stop",
    ),
    Binding::discovered("hooks",
        "hooks.stop.continue_turn",
        "Block turn completion and continue the turn with a hook continuation prompt fragment on Stop (matcher ignored; memory consolidation runs only managed and executor hooks) via synchronous decision: \"block\" with non-empty reason, exit code 2 with stderr prompt, or onFailure: \"block\".",
        "hooks/src/events/stop.rs#parse_completed; core/src/session/turn.rs#TurnCompletionHooks::run_stop",
    ),
    Binding::discovered("hooks",
        "hooks.stop.stop_turn",
        "Halt turn completion on Stop via synchronous continue: false with optional stopReason, suppressing legacy AfterAgent notify hooks.",
        "hooks/src/events/stop.rs#parse_completed; core/src/session/turn.rs#TurnCompletionHooks::run_stop",
    ),
    Binding::discovered("hooks",
        "hooks.interrupt.observe",
        "Observe turn interruption on Interrupt (matcher ignored; sync/async command and MCP tool handlers supported; timeout clamped to 1..=3s, default 1s; optional JSON systemMessage warning; cannot undo or resume the interrupt).",
        "hooks/src/events/interrupt.rs#run; core/src/hook_runtime.rs#run_turn_interrupt_hooks",
    ),
    Binding::discovered("hooks",
        "hooks.pre_model_request.observe",
        "Observe each model sampling or compaction request attempt on PreModelRequest before opening the response stream (matcher ignored; observer-only, stdout is diagnostic only, no veto or context injection).",
        "hooks/src/events/model_request.rs#run; core/src/hook_runtime/sampling.rs#SamplingRequest::open_attempt",
    ),
    Binding::discovered("hooks",
        "hooks.post_model_request.observe",
        "Observe model request completion, failure, or cancellation on PostModelRequest with status, error, token_usage, and response_id (matcher ignored; command stdout is diagnostic only).",
        "hooks/src/events/model_request.rs#run; core/src/hook_runtime/sampling.rs#PostHooks::run",
    ),
    Binding::discovered("hooks",
        "hooks.post_model_request.report_charge",
        "Add extra_codex_rollout_budget_units to the rollout budget from a synchronous MCP PostModelRequest hook's structuredContent on completed responses or failed responses with provider-reported token_usage.",
        "hooks/src/events/model_request.rs#parse_completed; hooks/src/events/model_request.rs#HookCharge",
    ),
    Binding::discovered("app-server",
        "hooks.app_server.list",
        "Query discovered hooks, trust status, enablement, hashes, warnings, and load errors via App Server hooks/list for one or more working directories (cwds) or a loaded thread including attached environments (threadId, mutually exclusive with cwds).",
        "protocol client->server hooks/list; app-server/src/request_processors/catalog_processor.rs#hooks_list_response",
    ),
    Binding::discovered("app-server",
        "hooks.app_server.started",
        "Receive hook/started App Server notifications with threadId, optional turnId, and running HookRunSummary when public hooks begin executing (executor-scoped hooks omitted).",
        "protocol server->client hook/started; app-server-protocol/src/protocol/v2/hook.rs#HookStartedNotification",
    ),
    Binding::discovered("app-server",
        "hooks.app_server.completed",
        "Receive hook/completed App Server notifications with threadId, optional turnId, and final HookRunSummary (status completed/failed/blocked/stopped, duration, and warning/stop/feedback/context/error entries) when public hooks finish, including async completions.",
        "protocol server->client hook/completed; app-server-protocol/src/protocol/v2/hook.rs#HookCompletedNotification",
    ),
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum HookEvent {
    SessionStart,
    UserPromptSubmit,
    PreToolUse,
    SessionEnd,
    PreCompact,
    SubagentStart,
    SubagentStop,
}

impl HookEvent {
    const fn toml_name(self) -> &'static str {
        match self {
            Self::SessionStart => "SessionStart",
            Self::UserPromptSubmit => "UserPromptSubmit",
            Self::PreToolUse => "PreToolUse",
            Self::SessionEnd => "SessionEnd",
            Self::PreCompact => "PreCompact",
            Self::SubagentStart => "SubagentStart",
            Self::SubagentStop => "SubagentStop",
        }
    }

    const fn protocol_name(self) -> &'static str {
        match self {
            Self::SessionStart => "sessionStart",
            Self::UserPromptSubmit => "userPromptSubmit",
            Self::PreToolUse => "preToolUse",
            Self::SessionEnd => "sessionEnd",
            Self::PreCompact => "preCompact",
            Self::SubagentStart => "subagentStart",
            Self::SubagentStop => "subagentStop",
        }
    }

    const fn config_key_path(self) -> &'static str {
        match self {
            Self::SessionStart => "hooks.SessionStart",
            Self::UserPromptSubmit => "hooks.UserPromptSubmit",
            Self::PreToolUse => "hooks.PreToolUse",
            Self::SessionEnd => "hooks.SessionEnd",
            Self::PreCompact => "hooks.PreCompact",
            Self::SubagentStart => "hooks.SubagentStart",
            Self::SubagentStop => "hooks.SubagentStop",
        }
    }

    const fn supports_matcher(self) -> bool {
        !matches!(self, Self::UserPromptSubmit)
    }

    const fn default_timeout_sec(self) -> u64 {
        match self {
            Self::SessionEnd => 1,
            _ => DEFAULT_TIMEOUT_SEC,
        }
    }

    const fn max_timeout_sec(self) -> u64 {
        match self {
            Self::SessionEnd => 3,
            _ => MAX_TIMEOUT_SEC,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct RegistrationSpec {
    pub(super) event: HookEvent,
    pub(super) codex_home: PathBuf,
    pub(super) command: String,
    pub(super) matcher: Option<String>,
    pub(super) timeout_sec: u64,
    pub(super) project: PathBuf,
    pub(super) expected_version: Option<String>,
    pub(super) trust: bool,
}

impl RegistrationSpec {
    pub(super) fn from_matches(event: HookEvent, args: &ArgMatches) -> Result<Self> {
        let codex_home = parse_required_dir(args, "codex-home")?;
        let command = parse_command(args)?;
        let matcher = if event.supports_matcher() {
            parse_optional_matcher(args)?
        } else {
            None
        };
        let timeout_sec =
            parse_timeout(args, event.default_timeout_sec(), event.max_timeout_sec())?;
        let project = parse_project(args)?;
        let expected_version = parse_optional_expected_version(args)?;
        let trust = args.get_flag("trust");
        Ok(Self {
            event,
            codex_home,
            command,
            matcher,
            timeout_sec,
            project,
            expected_version,
            trust,
        })
    }
}

fn parse_required_dir(args: &ArgMatches, name: &str) -> Result<PathBuf> {
    let raw = args
        .get_one::<String>(name)
        .ok_or_else(|| format!("missing --{name}"))?;
    if raw.trim().is_empty() || raw.chars().any(char::is_control) {
        return Err(format!("expected valid --{name} directory").into());
    }
    let canonical = Path::new(raw)
        .canonicalize()
        .map_err(|_| format!("--{name} directory does not exist or cannot be resolved"))?;
    if !canonical.is_dir() {
        return Err(format!("expected --{name} to be a directory").into());
    }
    if canonical.to_str().is_none() {
        return Err(format!("expected UTF-8 --{name} path").into());
    }
    Ok(canonical)
}

fn parse_optional_expected_version(args: &ArgMatches) -> Result<Option<String>> {
    match args.get_one::<String>("expected-version") {
        Some(raw) => {
            if raw.trim().is_empty() || raw.chars().any(char::is_control) {
                return Err(
                    "expected non-empty --expected-version without control characters".into(),
                );
            }
            Ok(Some(raw.clone()))
        }
        None => Ok(None),
    }
}

fn parse_command(args: &ArgMatches) -> Result<String> {
    let raw = args
        .get_one::<String>("command")
        .ok_or("missing --command")?;
    if raw.trim().is_empty() {
        return Err("expected non-empty --command".into());
    }
    if raw.chars().any(char::is_control) {
        return Err("expected --command without control characters".into());
    }
    Ok(raw.clone())
}

fn parse_optional_matcher(args: &ArgMatches) -> Result<Option<String>> {
    match args.get_one::<String>("matcher") {
        Some(raw) => {
            if raw.trim().is_empty() {
                return Err("expected non-empty --matcher".into());
            }
            if raw.chars().any(char::is_control) {
                return Err("expected --matcher without control characters".into());
            }
            Ok(Some(raw.clone()))
        }
        None => Ok(None),
    }
}

fn parse_timeout(args: &ArgMatches, default_sec: u64, max_sec: u64) -> Result<u64> {
    match args.get_one::<String>("timeout") {
        Some(raw) => {
            let parsed: u64 = raw
                .parse()
                .map_err(|_| "expected positive integer for --timeout")?;
            if parsed == 0 || parsed > max_sec {
                return Err(format!("expected --timeout between 1 and {max_sec} seconds").into());
            }
            Ok(parsed)
        }
        None => Ok(default_sec),
    }
}

fn parse_project(args: &ArgMatches) -> Result<PathBuf> {
    let path = match args.get_one::<String>("project") {
        Some(raw) => {
            if raw.trim().is_empty() || raw.chars().any(char::is_control) {
                return Err("expected valid --project directory".into());
            }
            PathBuf::from(raw)
        }
        None => std::env::current_dir()?,
    };
    let canonical = path
        .canonicalize()
        .map_err(|_| "project directory does not exist or cannot be resolved")?;
    if !canonical.is_dir() {
        return Err("expected --project to be a directory".into());
    }
    if canonical.to_str().is_none() {
        return Err("expected UTF-8 --project path".into());
    }
    Ok(canonical)
}

pub(super) fn register_event(event: HookEvent, args: &ArgMatches) -> Result<Output> {
    let spec = RegistrationSpec::from_matches(event, args)?;
    run_registration(&spec)
}

pub(super) fn register_hook_event(event: HookEvent, args: &ArgMatches) -> Result<Output> {
    register_event(event, args)
}

pub fn register_session_start(args: &ArgMatches) -> Result<Output> {
    register_event(HookEvent::SessionStart, args)
}

pub fn register_user_prompt_submit(args: &ArgMatches) -> Result<Output> {
    register_event(HookEvent::UserPromptSubmit, args)
}

pub(super) fn run_registration(spec: &RegistrationSpec) -> Result<Output> {
    let mut cmd = codex_stdio_command(super::super::NAME);
    cmd.current_dir(&spec.project);
    cmd.env("CODEX_HOME", &spec.codex_home);
    let result = register_with_command(cmd, Config::default(), spec)?;
    Ok(Output::Json(result))
}

fn register_with_command(
    command: Command,
    config: Config,
    spec: &RegistrationSpec,
) -> Result<Value> {
    let mut client = AppServerClient::connect(command, config)?;
    let outcome = register_with_client(&mut client, spec);
    let shutdown = client.shutdown();
    let value = outcome?;
    shutdown?;
    Ok(value)
}

pub(super) struct UserConfigSnapshot {
    pub(super) file_path: Option<String>,
    pub(super) version: Option<String>,
    pub(super) existing_groups: Vec<Value>,
    pub(super) hooks_explicitly_disabled: bool,
}

pub(super) fn extract_user_config_snapshot(
    raw: &Value,
    event: HookEvent,
) -> Result<UserConfigSnapshot> {
    let obj = raw
        .as_object()
        .ok_or("config/read response must be a JSON object")?;
    let hooks_explicitly_disabled = obj
        .get("config")
        .and_then(|c| c.get("features"))
        .and_then(|f| f.get("hooks"))
        .and_then(Value::as_bool)
        == Some(false);
    let layers = obj
        .get("layers")
        .and_then(Value::as_array)
        .ok_or("config/read response missing layers array")?;

    let user_layer = layers.iter().find(|layer| {
        let Some(name) = layer.get("name").and_then(Value::as_object) else {
            return false;
        };
        name.get("type").and_then(Value::as_str) == Some("user")
            && name.get("profile").is_none_or(Value::is_null)
    });

    let Some(layer) = user_layer else {
        return Ok(UserConfigSnapshot {
            file_path: None,
            version: None,
            existing_groups: Vec::new(),
            hooks_explicitly_disabled,
        });
    };

    let file_path = layer
        .get("name")
        .and_then(|n| n.get("file"))
        .and_then(Value::as_str)
        .map(ToOwned::to_owned);
    let version = layer
        .get("version")
        .and_then(Value::as_str)
        .filter(|v| !v.is_empty())
        .map(ToOwned::to_owned);

    let existing_groups = match layer
        .get("config")
        .and_then(|c| c.get("hooks"))
        .and_then(|h| h.get(event.toml_name()))
    {
        None | Some(Value::Null) => Vec::new(),
        Some(Value::Array(groups)) => groups.clone(),
        Some(_) => {
            return Err(format!(
                "existing user config hooks.{} is not an array",
                event.toml_name()
            )
            .into());
        }
    };

    Ok(UserConfigSnapshot {
        file_path,
        version,
        existing_groups,
        hooks_explicitly_disabled,
    })
}

fn build_matcher_group(spec: &RegistrationSpec) -> Value {
    let mut handler = Map::new();
    handler.insert("type".into(), Value::String("command".into()));
    handler.insert("command".into(), Value::String(spec.command.clone()));
    handler.insert("timeout".into(), Value::from(spec.timeout_sec));

    let mut group = Map::new();
    if let Some(matcher) = &spec.matcher {
        group.insert("matcher".into(), Value::String(matcher.clone()));
    }
    group.insert("hooks".into(), Value::Array(vec![Value::Object(handler)]));
    Value::Object(group)
}

pub(super) fn hook_state_key_path(hook_key: &str, field: &str) -> String {
    let escaped = hook_key.replace('\\', "\\\\").replace('"', "\\\"");
    format!(r#"hooks.state."{escaped}".{field}"#)
}

struct WriteReceipt {
    file_path: String,
    version: String,
}

fn parse_write_receipt(raw: &Value) -> Result<WriteReceipt> {
    let obj = raw
        .as_object()
        .ok_or("config/batchWrite response must be a JSON object")?;
    let file_path = obj
        .get("filePath")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .ok_or("config/batchWrite response missing filePath")?
        .to_owned();
    let version = obj
        .get("version")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .ok_or("config/batchWrite response missing version")?
        .to_owned();
    Ok(WriteReceipt { file_path, version })
}

#[derive(Debug, Clone)]
pub(super) struct ListedHook {
    pub(super) key: String,
    pub(super) event_name: String,
    pub(super) command: String,
    pub(super) matcher: Option<String>,
    pub(super) timeout_sec: i64,
    pub(super) source_path: String,
    pub(super) display_order: i64,
    pub(super) enabled: bool,
    pub(super) current_hash: String,
    pub(super) trust_status: String,
}

pub(super) fn parse_listed_hook(value: &Value) -> Option<ListedHook> {
    let obj = value.as_object()?;
    if obj.get("handlerType").and_then(Value::as_str) != Some("command") {
        return None;
    }
    let key = obj.get("key")?.as_str()?.to_owned();
    let event_name = obj.get("eventName")?.as_str()?.to_owned();
    let command = obj.get("command")?.as_str()?.to_owned();
    let matcher = match obj.get("matcher") {
        None | Some(Value::Null) => None,
        Some(Value::String(s)) => Some(s.clone()),
        Some(_) => return None,
    };
    let timeout_sec = obj.get("timeoutSec")?.as_i64()?;
    let source_path = obj.get("sourcePath")?.as_str()?.to_owned();
    let display_order = obj.get("displayOrder")?.as_i64()?;
    let enabled = obj.get("enabled")?.as_bool()?;
    let current_hash = obj.get("currentHash")?.as_str()?.to_owned();
    let trust_status = obj.get("trustStatus")?.as_str()?.to_owned();
    Some(ListedHook {
        key,
        event_name,
        command,
        matcher,
        timeout_sec,
        source_path,
        display_order,
        enabled,
        current_hash,
        trust_status,
    })
}

fn paths_match(a: &str, b: &str) -> bool {
    if a == b {
        return true;
    }
    match (Path::new(a).canonicalize(), Path::new(b).canonicalize()) {
        (Ok(ca), Ok(cb)) => ca == cb,
        _ => false,
    }
}

fn extract_hooks_for_project(
    raw: &Value,
    project: &Path,
) -> Result<(Vec<ListedHook>, Vec<String>)> {
    let obj = raw
        .as_object()
        .ok_or("hooks/list response must be a JSON object")?;
    let data = obj
        .get("data")
        .and_then(Value::as_array)
        .ok_or("hooks/list response missing data array")?;
    let project_str = project.to_str().ok_or("expected UTF-8 --project path")?;

    let entry = data
        .iter()
        .find(|item| {
            item.get("cwd")
                .and_then(Value::as_str)
                .is_some_and(|cwd| paths_match(cwd, project_str))
        })
        .ok_or("hooks/list response did not include the requested project directory")?;

    let mut diagnostics = Vec::new();
    if let Some(warnings) = entry.get("warnings").and_then(Value::as_array) {
        for warning in warnings {
            if let Some(text) = warning.as_str() {
                diagnostics.push(text.to_owned());
            }
        }
    }
    if let Some(errors) = entry.get("errors").and_then(Value::as_array) {
        for err in errors {
            if let Some(msg) = err.get("message").and_then(Value::as_str) {
                diagnostics.push(msg.to_owned());
            }
        }
    }

    let hooks = entry
        .get("hooks")
        .and_then(Value::as_array)
        .ok_or("hooks/list entry missing hooks array")?
        .iter()
        .filter_map(parse_listed_hook)
        .collect();

    Ok((hooks, diagnostics))
}

pub(super) fn find_registered_hook(
    hooks: &[ListedHook],
    spec: &RegistrationSpec,
    written_file: &str,
) -> Option<ListedHook> {
    hooks
        .iter()
        .filter(|h| {
            h.event_name == spec.event.protocol_name()
                && h.command == spec.command
                && h.matcher == spec.matcher
                && paths_match(&h.source_path, written_file)
        })
        .max_by_key(|h| h.display_order)
        .cloned()
}

fn register_with_client(client: &mut AppServerClient, spec: &RegistrationSpec) -> Result<Value> {
    let project_str = spec
        .project
        .to_str()
        .ok_or("expected UTF-8 --project path")?;
    let initialized_home = Path::new(&client.initialize_response().codex_home)
        .canonicalize()
        .map_err(|_| "App Server reported an unresolvable codexHome")?;
    if initialized_home != spec.codex_home {
        return Err("App Server codexHome does not match explicit --codex-home target".into());
    }
    let target_config = spec.codex_home.join("config.toml");
    let target_config_str = target_config
        .to_str()
        .ok_or("expected UTF-8 target config.toml path")?
        .to_owned();

    // 1. Read current user config layer to preserve existing hooks and lock expectedVersion.
    let read_raw = client.request_raw(
        "config/read",
        Some(json!({
            "includeLayers": true,
            "cwd": project_str,
        })),
    )?;
    let snapshot = extract_user_config_snapshot(&read_raw, spec.event)?;
    if snapshot.hooks_explicitly_disabled {
        return Err(
            "hooks feature is explicitly disabled in target config; refusing to overwrite [features].hooks"
                .into(),
        );
    }
    if let Some(layer_file) = &snapshot.file_path
        && !paths_match(layer_file, &target_config_str)
    {
        return Err(
            "App Server user config layer path does not match explicit --codex-home/config.toml"
                .into(),
        );
    }
    if let Some(expected) = &spec.expected_version
        && snapshot.version.as_deref() != Some(expected.as_str())
    {
        return Err(format!(
            "stale config version: expected {expected}, found {}",
            snapshot.version.as_deref().unwrap_or("<none>")
        )
        .into());
    }

    // 2. Append the new matcher group only (avoiding broad config replacement).
    let mut updated_groups = snapshot.existing_groups;
    updated_groups.push(build_matcher_group(spec));

    let mut write_params = Map::new();
    write_params.insert(
        "edits".into(),
        json!([
            {
                "keyPath": spec.event.config_key_path(),
                "value": updated_groups,
                "mergeStrategy": "replace"
            }
        ]),
    );
    write_params.insert("filePath".into(), Value::String(target_config_str.clone()));
    let write_expected_version = spec.expected_version.clone().or(snapshot.version);
    if let Some(version) = write_expected_version {
        write_params.insert("expectedVersion".into(), Value::String(version));
    }

    let write_raw = client.request_raw("config/batchWrite", Some(Value::Object(write_params)))?;
    let mut receipt = parse_write_receipt(&write_raw)?;
    if !paths_match(&receipt.file_path, &target_config_str) {
        return Err(
            "config/batchWrite wrote outside explicit --codex-home/config.toml target".into(),
        );
    }

    // 3. Discover the newly registered hook via hooks/list to obtain Codex's key and currentHash.
    let list_raw = client.request_raw("hooks/list", Some(json!({ "cwds": [project_str] })))?;
    let (listed, diagnostics) = extract_hooks_for_project(&list_raw, &spec.project)?;
    let registered = find_registered_hook(&listed, spec, &receipt.file_path).ok_or_else(|| {
        if diagnostics.is_empty() {
            format!(
                "registered {} hook was not reported by hooks/list",
                spec.event.toml_name()
            )
        } else {
            format!(
                "registered {} hook was not reported by hooks/list ({})",
                spec.event.toml_name(),
                diagnostics.join("; ")
            )
        }
    })?;

    // 4. Approve trusted_hash ONLY when --trust is explicitly requested.
    if spec.trust {
        let trust_raw = client.request_raw(
            "config/batchWrite",
            Some(json!({
                "edits": [
                    {
                        "keyPath": hook_state_key_path(&registered.key, "trusted_hash"),
                        "value": registered.current_hash,
                        "mergeStrategy": "replace"
                    }
                ],
                "filePath": receipt.file_path,
                "expectedVersion": receipt.version,
            })),
        )?;
        receipt = parse_write_receipt(&trust_raw)?;
    }

    // 5. Confirm final state by readback via hooks/list.
    let confirm_raw = client.request_raw("hooks/list", Some(json!({ "cwds": [project_str] })))?;
    let (confirmed_hooks, confirm_diags) = extract_hooks_for_project(&confirm_raw, &spec.project)?;
    let confirmed = confirmed_hooks
        .into_iter()
        .find(|h| h.key == registered.key)
        .ok_or_else(|| {
            if confirm_diags.is_empty() {
                format!("hook {} disappeared during readback", registered.key)
            } else {
                format!(
                    "hook {} disappeared during readback ({})",
                    registered.key,
                    confirm_diags.join("; ")
                )
            }
        })?;

    if confirmed.command != spec.command
        || confirmed.matcher != spec.matcher
        || confirmed.event_name != spec.event.protocol_name()
    {
        return Err(format!("hook {} readback did not match registration", confirmed.key).into());
    }
    if spec.trust && (!confirmed.enabled || confirmed.trust_status != "trusted") {
        return Err(format!(
            "hook {} was not confirmed as enabled and trusted (enabled={}, trustStatus={})",
            confirmed.key, confirmed.enabled, confirmed.trust_status
        )
        .into());
    }

    Ok(json!({
        "event": spec.event.toml_name(),
        "key": confirmed.key,
        "command": confirmed.command,
        "matcher": confirmed.matcher,
        "timeoutSec": confirmed.timeout_sec,
        "sourcePath": confirmed.source_path,
        "configVersion": receipt.version,
        "currentHash": confirmed.current_hash,
        "enabled": confirmed.enabled,
        "trustStatus": confirmed.trust_status,
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse_session_start(argv: &[&str]) -> Result<RegistrationSpec> {
        let op = INVENTORY
            .iter()
            .find(|o| o.name == "hooks.session_start.inject_context")
            .unwrap();
        let matches = op.contract.unwrap().parser().try_get_matches_from(
            std::iter::once("app-server hooks session-start").chain(argv.iter().copied()),
        )?;
        RegistrationSpec::from_matches(HookEvent::SessionStart, &matches)
    }

    fn parse_user_prompt_submit(argv: &[&str]) -> Result<RegistrationSpec> {
        let op = INVENTORY
            .iter()
            .find(|o| o.name == "hooks.user_prompt_submit.inject_context")
            .unwrap();
        let matches = op.contract.unwrap().parser().try_get_matches_from(
            std::iter::once("app-server hooks user-prompt-submit").chain(argv.iter().copied()),
        )?;
        RegistrationSpec::from_matches(HookEvent::UserPromptSubmit, &matches)
    }

    #[test]
    fn rejects_invalid_registration_inputs() {
        let tmp = std::env::temp_dir();
        let tmp_str = tmp.to_str().unwrap();
        assert!(parse_session_start(&[]).is_err());
        assert!(parse_session_start(&["--command", "echo hi"]).is_err());
        assert!(
            parse_session_start(&[
                "--codex-home",
                "/nonexistent/codex/home",
                "--command",
                "echo hi"
            ])
            .is_err()
        );
        assert!(parse_session_start(&["--codex-home", tmp_str, "--command", "   "]).is_err());
        assert!(parse_session_start(&["--codex-home", tmp_str, "--command", "echo\nhi"]).is_err());
        assert!(
            parse_session_start(&[
                "--codex-home",
                tmp_str,
                "--command",
                "echo hi",
                "--matcher",
                "  "
            ])
            .is_err()
        );
        assert!(
            parse_session_start(&[
                "--codex-home",
                tmp_str,
                "--command",
                "echo hi",
                "--timeout",
                "0"
            ])
            .is_err()
        );
        assert!(
            parse_session_start(&[
                "--codex-home",
                tmp_str,
                "--command",
                "echo hi",
                "--timeout",
                "3601"
            ])
            .is_err()
        );
        assert!(
            parse_session_start(&[
                "--codex-home",
                tmp_str,
                "--command",
                "echo hi",
                "--timeout",
                "abc"
            ])
            .is_err()
        );
        assert!(
            parse_session_start(&[
                "--codex-home",
                tmp_str,
                "--command",
                "echo hi",
                "--expected-version",
                "   "
            ])
            .is_err()
        );
        assert!(
            parse_session_start(&[
                "--codex-home",
                tmp_str,
                "--command",
                "echo hi",
                "--project",
                "/nonexistent/codex/dir"
            ])
            .is_err()
        );
        assert!(parse_user_prompt_submit(&["--codex-home", tmp_str, "--command", ""]).is_err());
        assert!(
            parse_user_prompt_submit(&[
                "--codex-home",
                tmp_str,
                "--command",
                "echo hi",
                "--matcher",
                "^startup$"
            ])
            .is_err()
        );
    }

    #[test]
    fn parses_valid_registration_inputs_with_opt_in_trust() {
        let tmp = std::env::temp_dir();
        let tmp_str = tmp.to_str().unwrap();
        let ss = parse_session_start(&[
            "--codex-home",
            tmp_str,
            "--command",
            "python3 hook.py",
            "--matcher",
            "^startup$",
            "--timeout",
            "15",
            "--project",
            tmp_str,
            "--expected-version",
            "v1",
        ])
        .unwrap();
        assert_eq!(ss.event, HookEvent::SessionStart);
        assert_eq!(ss.command, "python3 hook.py");
        assert_eq!(ss.matcher.as_deref(), Some("^startup$"));
        assert_eq!(ss.timeout_sec, 15);
        assert_eq!(ss.expected_version.as_deref(), Some("v1"));
        assert!(!ss.trust);

        let ups = parse_user_prompt_submit(&[
            "--codex-home",
            tmp_str,
            "--command",
            "python3 prompt.py",
            "--project",
            tmp_str,
            "--trust",
        ])
        .unwrap();
        assert_eq!(ups.event, HookEvent::UserPromptSubmit);
        assert_eq!(ups.command, "python3 prompt.py");
        assert_eq!(ups.matcher, None);
        assert_eq!(ups.timeout_sec, DEFAULT_TIMEOUT_SEC);
        assert!(ups.trust);
    }

    #[test]
    fn escapes_hook_key_in_state_key_path() {
        assert_eq!(
            hook_state_key_path(r#"user:config.toml:SessionStart:0:0"#, "trusted_hash"),
            r#"hooks.state."user:config.toml:SessionStart:0:0".trusted_hash"#
        );
        assert_eq!(
            hook_state_key_path(r#"plugin."quoted"\path"#, "trusted_hash"),
            r#"hooks.state."plugin.\"quoted\"\\path".trusted_hash"#
        );
    }

    #[test]
    fn extracts_existing_user_layer_and_preserves_groups() {
        let raw = json!({
            "config": {},
            "origins": {},
            "layers": [
                {
                    "name": { "type": "user", "file": "/tmp/codex/config.toml", "profile": null },
                    "version": "v1",
                    "config": {
                        "hooks": {
                            "SessionStart": [
                                { "matcher": "^resume$", "hooks": [{ "type": "command", "command": "echo existing" }] }
                            ]
                        }
                    },
                    "disabledReason": null
                }
            ]
        });
        let snap = extract_user_config_snapshot(&raw, HookEvent::SessionStart).unwrap();
        assert_eq!(snap.file_path.as_deref(), Some("/tmp/codex/config.toml"));
        assert_eq!(snap.version.as_deref(), Some("v1"));
        assert_eq!(snap.existing_groups.len(), 1);
    }
}
