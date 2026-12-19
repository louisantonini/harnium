use crate::core::Operation;

pub const INVENTORY: &[Operation] = &[
    // Handshake and server diagnostics
    Operation::discovered(
        "protocol.initialize",
        "Negotiate App Server protocol capabilities, client metadata and notification opt-outs.",
        "client->server initialize · app-server-protocol/src/protocol/common.rs#ClientRequest::Initialize",
    ),
    Operation::discovered(
        "protocol.initialized",
        "Acknowledge initialization completion so the App Server begins accepting post-init RPCs.",
        "client->server notification initialized · app-server-protocol/src/protocol/common.rs#ClientNotification::Initialized",
    ),
    Operation::discovered(
        "protocol.server.diagnostics",
        "Read content-free, process-local App Server diagnostics.",
        "client->server server/diagnostics (experimentalApi) · app-server-protocol/src/protocol/common.rs#ClientRequest::ServerDiagnostics",
    ),
    // Turn control and review
    Operation::discovered(
        "protocol.turn.start",
        "Start a new conversational turn on a thread with user input and optional turn overrides.",
        "client->server turn/start · app-server-protocol/src/protocol/common.rs#ClientRequest::TurnStart",
    ),
    Operation::discovered(
        "protocol.turn.settings.update",
        "Update runtime settings on an active turn.",
        "client->server turn/settings/update (experimentalApi) · app-server-protocol/src/protocol/common.rs#ClientRequest::TurnSettingsUpdate",
    ),
    Operation::discovered(
        "protocol.turn.steer",
        "Append steering input to an in-flight turn without interrupting it.",
        "client->server turn/steer · app-server-protocol/src/protocol/common.rs#ClientRequest::TurnSteer",
    ),
    Operation::discovered(
        "protocol.turn.interrupt",
        "Interrupt an in-flight turn on a thread.",
        "client->server turn/interrupt · app-server-protocol/src/protocol/common.rs#ClientRequest::TurnInterrupt",
    ),
    Operation::discovered(
        "protocol.review.start",
        "Start a code review workflow on a thread.",
        "client->server review/start · app-server-protocol/src/protocol/common.rs#ClientRequest::ReviewStart",
    ),
    // Server-initiated requests (approvals, user input, dynamic tools, auth refresh, attestation)
    Operation::discovered(
        "protocol.approval.command",
        "Handle a server approval request for a command execution and return the client decision.",
        "server->client item/commandExecution/requestApproval (deprecated v1 alias: execCommandApproval) · app-server-protocol/src/protocol/common.rs#ServerRequest::CommandExecutionRequestApproval",
    ),
    Operation::discovered(
        "protocol.approval.file_change",
        "Handle a server approval request for a file change or patch and return the client decision.",
        "server->client item/fileChange/requestApproval (deprecated v1 alias: applyPatchApproval) · app-server-protocol/src/protocol/common.rs#ServerRequest::FileChangeRequestApproval",
    ),
    Operation::discovered(
        "protocol.approval.permissions",
        "Handle a server request for additional sandbox or tool permissions and return the grant decision.",
        "server->client item/permissions/requestApproval · app-server-protocol/src/protocol/common.rs#ServerRequest::PermissionsRequestApproval",
    ),
    Operation::discovered(
        "protocol.tool.request_user_input",
        "Handle a server request for structured user input during a tool call.",
        "server->client item/tool/requestUserInput (experimental) · app-server-protocol/src/protocol/common.rs#ServerRequest::ToolRequestUserInput",
    ),
    Operation::discovered(
        "protocol.tool.call",
        "Execute a client-hosted dynamic tool call requested by the server and return its result.",
        "server->client item/tool/call · app-server-protocol/src/protocol/common.rs#ServerRequest::DynamicToolCall",
    ),
    Operation::discovered(
        "protocol.mcp_server.elicitation_request",
        "Handle an MCP server elicitation prompt forwarded by the App Server and return the user response.",
        "server->client mcpServer/elicitation/request · app-server-protocol/src/protocol/common.rs#ServerRequest::McpServerElicitationRequest",
    ),
    Operation::discovered(
        "protocol.account.chatgpt_auth_tokens_refresh",
        "Refresh externally managed ChatGPT auth tokens on demand from the client.",
        "server->client account/chatgptAuthTokens/refresh · app-server-protocol/src/protocol/common.rs#ServerRequest::ChatgptAuthTokensRefresh",
    ),
    Operation::discovered(
        "protocol.attestation.generate",
        "Generate a fresh upstream attestation header value on demand from the client.",
        "server->client attestation/generate (requires capabilities.requestAttestation) · app-server-protocol/src/protocol/common.rs#ServerRequest::AttestationGenerate",
    ),
    // Account, auth, gateway OAuth, cloud provider setup and account sessions
    Operation::discovered(
        "protocol.account.read",
        "Read current account and authentication status, optionally refreshing tokens.",
        "client->server account/read (deprecated v1 alias: getAuthStatus) · app-server-protocol/src/protocol/common.rs#ClientRequest::GetAccount",
    ),
    Operation::discovered(
        "protocol.account.login.start",
        "Start an account login flow using API key, ChatGPT OAuth or external tokens.",
        "client->server account/login/start · app-server-protocol/src/protocol/common.rs#ClientRequest::LoginAccount",
    ),
    Operation::discovered(
        "protocol.account.login.cancel",
        "Cancel an in-progress account login attempt.",
        "client->server account/login/cancel · app-server-protocol/src/protocol/common.rs#ClientRequest::CancelLoginAccount",
    ),
    Operation::discovered(
        "protocol.account.logout",
        "Log out of the active Codex account.",
        "client->server account/logout · app-server-protocol/src/protocol/common.rs#ClientRequest::LogoutAccount",
    ),
    Operation::discovered(
        "protocol.account.security_setup.read",
        "Read account security setup status.",
        "client->server account/securitySetup/read · app-server-protocol/src/protocol/common.rs#ClientRequest::GetAccountSecuritySetup",
    ),
    Operation::discovered(
        "protocol.account.rate_limits.read",
        "Read current account rate limit snapshots.",
        "client->server account/rateLimits/read · app-server-protocol/src/protocol/common.rs#ClientRequest::GetAccountRateLimits",
    ),
    Operation::discovered(
        "protocol.account.rate_limit_reset_credit.consume",
        "Consume an account rate-limit reset credit.",
        "client->server account/rateLimitResetCredit/consume · app-server-protocol/src/protocol/common.rs#ClientRequest::ConsumeAccountRateLimitResetCredit",
    ),
    Operation::discovered(
        "protocol.account.usage.read",
        "Read account token usage metrics.",
        "client->server account/usage/read · app-server-protocol/src/protocol/common.rs#ClientRequest::GetAccountTokenUsage",
    ),
    Operation::discovered(
        "protocol.account.voice_settings.read",
        "Read account voice settings.",
        "client->server account/voiceSettings/read (experimentalApi) · app-server-protocol/src/protocol/common.rs#ClientRequest::AccountVoiceSettingsRead",
    ),
    Operation::discovered(
        "protocol.account.voice_settings.write",
        "Update account voice settings.",
        "client->server account/voiceSettings/write (experimentalApi) · app-server-protocol/src/protocol/common.rs#ClientRequest::AccountVoiceSettingsWrite",
    ),
    Operation::discovered(
        "protocol.account.workspace_messages.read",
        "Read workspace announcement or policy messages for the active account.",
        "client->server account/workspaceMessages/read · app-server-protocol/src/protocol/common.rs#ClientRequest::GetWorkspaceMessages",
    ),
    Operation::discovered(
        "protocol.account.send_add_credits_nudge_email",
        "Send a workspace credits nudge email request.",
        "client->server account/sendAddCreditsNudgeEmail · app-server-protocol/src/protocol/common.rs#ClientRequest::SendAddCreditsNudgeEmail",
    ),
    Operation::discovered(
        "protocol.account.gateway_oauth.read",
        "Read gateway or configuration-server OAuth status.",
        "client->server account/gatewayOAuth/read · app-server-protocol/src/protocol/common.rs#ClientRequest::GatewayOAuthRead",
    ),
    Operation::discovered(
        "protocol.account.gateway_oauth.login",
        "Start gateway or configuration-server OAuth login.",
        "client->server account/gatewayOAuth/login (also served in --startup-oauth mode) · app-server-protocol/src/protocol/common.rs#ClientRequest::GatewayOAuthLogin",
    ),
    Operation::discovered(
        "protocol.account.gateway_oauth.cancel",
        "Cancel an in-progress gateway or configuration-server OAuth login.",
        "client->server account/gatewayOAuth/cancel (also served in --startup-oauth mode) · app-server-protocol/src/protocol/common.rs#ClientRequest::GatewayOAuthCancel",
    ),
    Operation::discovered(
        "protocol.account.bedrock.discover",
        "Discover AWS Bedrock profiles, regions or models for account setup.",
        "client->server account/bedrock/discover (experimentalApi) · app-server-protocol/src/protocol/common.rs#ClientRequest::BedrockDiscover",
    ),
    Operation::discovered(
        "protocol.account.bedrock.setup",
        "Configure AWS Bedrock provider settings for the account.",
        "client->server account/bedrock/setup (experimentalApi) · app-server-protocol/src/protocol/common.rs#ClientRequest::BedrockSetup",
    ),
    Operation::discovered(
        "protocol.account.bedrock.check_govcloud_requirements",
        "Check AWS GovCloud Bedrock configuration requirements.",
        "client->server account/bedrock/checkGovCloudRequirements (experimentalApi) · app-server-protocol/src/protocol/common.rs#ClientRequest::BedrockCheckGovCloudRequirements",
    ),
    Operation::discovered(
        "protocol.account.gcp.setup",
        "Configure GCP Vertex AI provider settings for the account.",
        "client->server account/gcp/setup (experimentalApi) · app-server-protocol/src/protocol/common.rs#ClientRequest::GcpSetup",
    ),
    Operation::discovered(
        "protocol.account_session.add",
        "Add a saved account session profile.",
        "client->server accountSession/add (experimentalApi) · app-server-protocol/src/protocol/common.rs#ClientRequest::AccountSessionsAdd",
    ),
    Operation::discovered(
        "protocol.account_session.list",
        "List saved account session profiles.",
        "client->server accountSession/list (experimentalApi) · app-server-protocol/src/protocol/common.rs#ClientRequest::AccountSessionsList",
    ),
    Operation::discovered(
        "protocol.account_session.switch",
        "Switch the active account session profile.",
        "client->server accountSession/switch (experimentalApi) · app-server-protocol/src/protocol/common.rs#ClientRequest::AccountSessionsSwitch",
    ),
    // Local user verification
    Operation::discovered(
        "protocol.user_verification.status",
        "Query local platform user verification availability and enrollment status.",
        "client->server userVerification/status (experimentalApi) · app-server-protocol/src/protocol/common.rs#ClientRequest::UserVerificationStatus",
    ),
    Operation::discovered(
        "protocol.user_verification.enroll",
        "Enroll a local platform user verification credential.",
        "client->server userVerification/enroll (experimentalApi; local stdio/in-process only) · app-server-protocol/src/protocol/common.rs#ClientRequest::UserVerificationEnroll",
    ),
    Operation::discovered(
        "protocol.user_verification.delete",
        "Delete the enrolled local platform user verification credential.",
        "client->server userVerification/delete (experimentalApi; local stdio/in-process only) · app-server-protocol/src/protocol/common.rs#ClientRequest::UserVerificationDelete",
    ),
    Operation::discovered(
        "protocol.user_verification.verify",
        "Prompt local platform user verification and return the signed verification response.",
        "client->server userVerification/verify (experimentalApi; local stdio/in-process only) · app-server-protocol/src/protocol/common.rs#ClientRequest::UserVerificationVerify",
    ),
    Operation::discovered(
        "protocol.user_verification.cancel",
        "Cancel an in-flight local user verification request.",
        "client->server userVerification/cancel (experimentalApi) · app-server-protocol/src/protocol/common.rs#ClientRequest::UserVerificationCancel",
    ),
    // Configuration, requirements, feature flags, permission profiles and external config migration
    Operation::discovered(
        "protocol.config.read",
        "Read effective Codex configuration and layer provenance.",
        "client->server config/read · app-server-protocol/src/protocol/common.rs#ClientRequest::ConfigRead",
    ),
    Operation::discovered(
        "protocol.config.value.write",
        "Write a single configuration key to config.toml.",
        "client->server config/value/write · app-server-protocol/src/protocol/common.rs#ClientRequest::ConfigValueWrite",
    ),
    Operation::discovered(
        "protocol.config.batch_write",
        "Atomically apply a batch of configuration edits and optionally hot-reload loaded threads.",
        "client->server config/batchWrite · app-server-protocol/src/protocol/common.rs#ClientRequest::ConfigBatchWrite",
    ),
    Operation::discovered(
        "protocol.config.mcp_server.reload",
        "Reload configured MCP servers from current configuration.",
        "client->server config/mcpServer/reload · app-server-protocol/src/protocol/common.rs#ClientRequest::McpServerRefresh",
    ),
    Operation::discovered(
        "protocol.config_requirements.read",
        "Read enterprise or managed configuration requirements and policy constraints.",
        "client->server configRequirements/read (also served in --startup-oauth mode) · app-server-protocol/src/protocol/common.rs#ClientRequest::ConfigRequirementsRead",
    ),
    Operation::discovered(
        "protocol.experimental_feature.list",
        "List experimental feature flags and their current enablement states.",
        "client->server experimentalFeature/list · app-server-protocol/src/protocol/common.rs#ClientRequest::ExperimentalFeatureList",
    ),
    Operation::discovered(
        "protocol.experimental_feature.enablement.set",
        "Enable or disable experimental feature flags.",
        "client->server experimentalFeature/enablement/set · app-server-protocol/src/protocol/common.rs#ClientRequest::ExperimentalFeatureEnablementSet",
    ),
    Operation::discovered(
        "protocol.permission_profile.list",
        "List built-in and configured permission profiles.",
        "client->server permissionProfile/list · app-server-protocol/src/protocol/common.rs#ClientRequest::PermissionProfileList",
    ),
    Operation::discovered(
        "protocol.external_agent_config.detect",
        "Detect importable configuration from external coding agents in home or repo directories.",
        "client->server externalAgentConfig/detect · app-server-protocol/src/protocol/common.rs#ClientRequest::ExternalAgentConfigDetect",
    ),
    Operation::discovered(
        "protocol.external_agent_config.import",
        "Import detected external coding agent configuration items into Codex.",
        "client->server externalAgentConfig/import · app-server-protocol/src/protocol/common.rs#ClientRequest::ExternalAgentConfigImport",
    ),
    Operation::discovered(
        "protocol.external_agent_config.import.record_history",
        "Record an external agent configuration import history entry.",
        "client->server externalAgentConfig/import/recordHistory · app-server-protocol/src/protocol/common.rs#ClientRequest::ExternalAgentConfigImportHistoryRecord",
    ),
    Operation::discovered(
        "protocol.external_agent_config.import.read_histories",
        "Read recorded external agent configuration import histories.",
        "client->server externalAgentConfig/import/readHistories · app-server-protocol/src/protocol/common.rs#ClientRequest::ExternalAgentConfigImportHistoriesRead",
    ),
    // Models, model providers and collaboration modes
    Operation::discovered(
        "protocol.model.list",
        "List available models and their capabilities.",
        "client->server model/list · app-server-protocol/src/protocol/common.rs#ClientRequest::ModelList",
    ),
    Operation::discovered(
        "protocol.model_provider.list",
        "List configured and built-in model providers.",
        "client->server modelProvider/list · app-server-protocol/src/protocol/common.rs#ClientRequest::ModelProviderList",
    ),
    Operation::discovered(
        "protocol.model_provider.config.write",
        "Write or update a model provider configuration entry.",
        "client->server modelProvider/config/write · app-server-protocol/src/protocol/common.rs#ClientRequest::ModelProviderConfigWrite",
    ),
    Operation::discovered(
        "protocol.model_provider.default.set",
        "Set the default model provider.",
        "client->server modelProvider/default/set · app-server-protocol/src/protocol/common.rs#ClientRequest::ModelProviderDefaultSet",
    ),
    Operation::discovered(
        "protocol.model_provider.capabilities.read",
        "Read capability metadata for a model provider.",
        "client->server modelProvider/capabilities/read · app-server-protocol/src/protocol/common.rs#ClientRequest::ModelProviderCapabilitiesRead",
    ),
    Operation::discovered(
        "protocol.collaboration_mode.list",
        "List available collaboration mode presets.",
        "client->server collaborationMode/list (experimentalApi) · app-server-protocol/src/protocol/common.rs#ClientRequest::CollaborationModeList",
    ),
    // Skills, marketplaces, plugins and apps
    Operation::discovered(
        "protocol.skills.list",
        "List discovered skills for given working directories.",
        "client->server skills/list · app-server-protocol/src/protocol/common.rs#ClientRequest::SkillsList",
    ),
    Operation::discovered(
        "protocol.skills.extra_roots.set",
        "Set extra skill discovery root directories.",
        "client->server skills/extraRoots/set · app-server-protocol/src/protocol/common.rs#ClientRequest::SkillsExtraRootsSet",
    ),
    Operation::discovered(
        "protocol.skills.config.write",
        "Write per-skill enablement or configuration settings.",
        "client->server skills/config/write · app-server-protocol/src/protocol/common.rs#ClientRequest::SkillsConfigWrite",
    ),
    Operation::discovered(
        "protocol.marketplace.add",
        "Add a plugin marketplace source.",
        "client->server marketplace/add · app-server-protocol/src/protocol/common.rs#ClientRequest::MarketplaceAdd",
    ),
    Operation::discovered(
        "protocol.marketplace.remove",
        "Remove a configured plugin marketplace source.",
        "client->server marketplace/remove · app-server-protocol/src/protocol/common.rs#ClientRequest::MarketplaceRemove",
    ),
    Operation::discovered(
        "protocol.marketplace.upgrade",
        "Upgrade or refresh configured plugin marketplaces.",
        "client->server marketplace/upgrade · app-server-protocol/src/protocol/common.rs#ClientRequest::MarketplaceUpgrade",
    ),
    Operation::discovered(
        "protocol.plugin.list",
        "List available plugins across configured marketplaces.",
        "client->server plugin/list · app-server-protocol/src/protocol/common.rs#ClientRequest::PluginList",
    ),
    Operation::discovered(
        "protocol.plugin.search",
        "Search available plugins by query.",
        "client->server plugin/search (experimentalApi) · app-server-protocol/src/protocol/common.rs#ClientRequest::PluginSearch",
    ),
    Operation::discovered(
        "protocol.plugin.installed",
        "List currently installed plugins.",
        "client->server plugin/installed · app-server-protocol/src/protocol/common.rs#ClientRequest::PluginInstalled",
    ),
    Operation::discovered(
        "protocol.plugin.reconcile",
        "Reconcile installed plugin state with configured sources.",
        "client->server plugin/reconcile · app-server-protocol/src/protocol/common.rs#ClientRequest::PluginReconcile",
    ),
    Operation::discovered(
        "protocol.plugin.read",
        "Read detailed metadata and contents for a plugin.",
        "client->server plugin/read · app-server-protocol/src/protocol/common.rs#ClientRequest::PluginRead",
    ),
    Operation::discovered(
        "protocol.plugin.skill.read",
        "Read a skill definition bundled inside a plugin.",
        "client->server plugin/skill/read · app-server-protocol/src/protocol/common.rs#ClientRequest::PluginSkillRead",
    ),
    Operation::discovered(
        "protocol.plugin.install",
        "Install a plugin from a marketplace or source.",
        "client->server plugin/install · app-server-protocol/src/protocol/common.rs#ClientRequest::PluginInstall",
    ),
    Operation::discovered(
        "protocol.plugin.uninstall",
        "Uninstall an installed plugin.",
        "client->server plugin/uninstall · app-server-protocol/src/protocol/common.rs#ClientRequest::PluginUninstall",
    ),
    Operation::discovered(
        "protocol.plugin.share.save",
        "Save a shared plugin bundle.",
        "client->server plugin/share/save · app-server-protocol/src/protocol/common.rs#ClientRequest::PluginShareSave",
    ),
    Operation::discovered(
        "protocol.plugin.share.update_targets",
        "Update sharing targets for a shared plugin.",
        "client->server plugin/share/updateTargets · app-server-protocol/src/protocol/common.rs#ClientRequest::PluginShareUpdateTargets",
    ),
    Operation::discovered(
        "protocol.plugin.share.list",
        "List shared plugins.",
        "client->server plugin/share/list · app-server-protocol/src/protocol/common.rs#ClientRequest::PluginShareList",
    ),
    Operation::discovered(
        "protocol.plugin.share.checkout",
        "Check out a shared plugin bundle locally.",
        "client->server plugin/share/checkout · app-server-protocol/src/protocol/common.rs#ClientRequest::PluginShareCheckout",
    ),
    Operation::discovered(
        "protocol.plugin.share.delete",
        "Delete a shared plugin bundle.",
        "client->server plugin/share/delete · app-server-protocol/src/protocol/common.rs#ClientRequest::PluginShareDelete",
    ),
    Operation::discovered(
        "protocol.app.read",
        "Read metadata for a specific app or connector.",
        "client->server app/read · app-server-protocol/src/protocol/common.rs#ClientRequest::AppsRead",
    ),
    Operation::discovered(
        "protocol.app.list",
        "List available apps or connectors.",
        "client->server app/list · app-server-protocol/src/protocol/common.rs#ClientRequest::AppsList",
    ),
    Operation::discovered(
        "protocol.app.installed",
        "List installed apps or connectors.",
        "client->server app/installed · app-server-protocol/src/protocol/common.rs#ClientRequest::AppsInstalled",
    ),
    // MCP server operations
    Operation::discovered(
        "protocol.mcp_server.oauth.login",
        "Start an OAuth login flow for a configured MCP server.",
        "client->server mcpServer/oauth/login · app-server-protocol/src/protocol/common.rs#ClientRequest::McpServerOauthLogin",
    ),
    Operation::discovered(
        "protocol.mcp_server.status.list",
        "List status, tools and resources of configured MCP servers.",
        "client->server mcpServerStatus/list · app-server-protocol/src/protocol/common.rs#ClientRequest::McpServerStatusList",
    ),
    Operation::discovered(
        "protocol.mcp_server.resource.read",
        "Read a resource from a configured MCP server.",
        "client->server mcpServer/resource/read · app-server-protocol/src/protocol/common.rs#ClientRequest::McpResourceRead",
    ),
    Operation::discovered(
        "protocol.mcp_server.event_stream.start",
        "Start streaming server-sent events from a configured MCP server.",
        "client->server mcpServer/event/stream/start (experimentalApi) · app-server-protocol/src/protocol/common.rs#ClientRequest::McpServerEventStreamStart",
    ),
    Operation::discovered(
        "protocol.mcp_server.event_stream.stop",
        "Stop an active MCP server event stream.",
        "client->server mcpServer/event/stream/stop (experimentalApi) · app-server-protocol/src/protocol/common.rs#ClientRequest::McpServerEventStreamStop",
    ),
    Operation::discovered(
        "protocol.mcp_server.tool.call",
        "Invoke a tool on a configured MCP server directly.",
        "client->server mcpServer/tool/call · app-server-protocol/src/protocol/common.rs#ClientRequest::McpServerToolCall",
    ),
    // Filesystem and fuzzy file search
    Operation::discovered(
        "protocol.fs.read_file",
        "Read file contents from the host filesystem.",
        "client->server fs/readFile · app-server-protocol/src/protocol/common.rs#ClientRequest::FsReadFile",
    ),
    Operation::discovered(
        "protocol.fs.write_file",
        "Write file contents to the host filesystem.",
        "client->server fs/writeFile · app-server-protocol/src/protocol/common.rs#ClientRequest::FsWriteFile",
    ),
    Operation::discovered(
        "protocol.fs.create_directory",
        "Create a directory on the host filesystem.",
        "client->server fs/createDirectory · app-server-protocol/src/protocol/common.rs#ClientRequest::FsCreateDirectory",
    ),
    Operation::discovered(
        "protocol.fs.create_unique_directory",
        "Create a uniquely named directory on the host filesystem.",
        "client->server fs/createUniqueDirectory (experimentalApi) · app-server-protocol/src/protocol/common.rs#ClientRequest::FsCreateUniqueDirectory",
    ),
    Operation::discovered(
        "protocol.fs.get_metadata",
        "Read filesystem metadata for a path.",
        "client->server fs/getMetadata · app-server-protocol/src/protocol/common.rs#ClientRequest::FsGetMetadata",
    ),
    Operation::discovered(
        "protocol.fs.read_directory",
        "List entries in a host directory.",
        "client->server fs/readDirectory · app-server-protocol/src/protocol/common.rs#ClientRequest::FsReadDirectory",
    ),
    Operation::discovered(
        "protocol.fs.remove",
        "Remove a file or directory on the host filesystem.",
        "client->server fs/remove · app-server-protocol/src/protocol/common.rs#ClientRequest::FsRemove",
    ),
    Operation::discovered(
        "protocol.fs.copy",
        "Copy a file or directory on the host filesystem.",
        "client->server fs/copy · app-server-protocol/src/protocol/common.rs#ClientRequest::FsCopy",
    ),
    Operation::discovered(
        "protocol.fs.watch",
        "Start watching a filesystem path for change notifications.",
        "client->server fs/watch · app-server-protocol/src/protocol/common.rs#ClientRequest::FsWatch",
    ),
    Operation::discovered(
        "protocol.fs.unwatch",
        "Stop watching a previously registered filesystem watch.",
        "client->server fs/unwatch · app-server-protocol/src/protocol/common.rs#ClientRequest::FsUnwatch",
    ),
    Operation::discovered(
        "protocol.fuzzy_file_search.query",
        "Run a one-shot fuzzy file search across specified roots.",
        "client->server fuzzyFileSearch · app-server-protocol/src/protocol/common.rs#ClientRequest::FuzzyFileSearch",
    ),
    Operation::discovered(
        "protocol.fuzzy_file_search.session_start",
        "Start a persistent fuzzy file search session over specified roots.",
        "client->server fuzzyFileSearch/sessionStart (experimentalApi) · app-server-protocol/src/protocol/common.rs#ClientRequest::FuzzyFileSearchSessionStart",
    ),
    Operation::discovered(
        "protocol.fuzzy_file_search.session_update",
        "Update the query string for an active fuzzy file search session.",
        "client->server fuzzyFileSearch/sessionUpdate (experimentalApi) · app-server-protocol/src/protocol/common.rs#ClientRequest::FuzzyFileSearchSessionUpdate",
    ),
    Operation::discovered(
        "protocol.fuzzy_file_search.session_stop",
        "Stop an active fuzzy file search session.",
        "client->server fuzzyFileSearch/sessionStop (experimentalApi) · app-server-protocol/src/protocol/common.rs#ClientRequest::FuzzyFileSearchSessionStop",
    ),
    // Sandboxed command execution and unsandboxed process control
    Operation::discovered(
        "protocol.command.exec",
        "Execute a standalone command under the server sandbox, optionally with PTY streaming.",
        "client->server command/exec · app-server-protocol/src/protocol/common.rs#ClientRequest::OneOffCommandExec",
    ),
    Operation::discovered(
        "protocol.command.exec.write",
        "Write stdin bytes or close stdin on a running command/exec session.",
        "client->server command/exec/write · app-server-protocol/src/protocol/common.rs#ClientRequest::CommandExecWrite",
    ),
    Operation::discovered(
        "protocol.command.exec.terminate",
        "Terminate a running command/exec session by processId.",
        "client->server command/exec/terminate · app-server-protocol/src/protocol/common.rs#ClientRequest::CommandExecTerminate",
    ),
    Operation::discovered(
        "protocol.command.exec.resize",
        "Resize the PTY of a running command/exec session.",
        "client->server command/exec/resize · app-server-protocol/src/protocol/common.rs#ClientRequest::CommandExecResize",
    ),
    Operation::discovered(
        "protocol.process.spawn",
        "Spawn a standalone unsandboxed process with optional PTY.",
        "client->server process/spawn (experimentalApi) · app-server-protocol/src/protocol/common.rs#ClientRequest::ProcessSpawn",
    ),
    Operation::discovered(
        "protocol.process.write_stdin",
        "Write stdin bytes or close stdin on a running process/spawn session.",
        "client->server process/writeStdin (experimentalApi) · app-server-protocol/src/protocol/common.rs#ClientRequest::ProcessWriteStdin",
    ),
    Operation::discovered(
        "protocol.process.kill",
        "Terminate a running process/spawn session by processHandle.",
        "client->server process/kill (experimentalApi) · app-server-protocol/src/protocol/common.rs#ClientRequest::ProcessKill",
    ),
    Operation::discovered(
        "protocol.process.resize_pty",
        "Resize the PTY of a running process/spawn session.",
        "client->server process/resizePty (experimentalApi) · app-server-protocol/src/protocol/common.rs#ClientRequest::ProcessResizePty",
    ),
    // Projects, thread sections, execution environments and remote control
    Operation::discovered(
        "protocol.project.list",
        "List configured workspace projects.",
        "client->server project/list (experimentalApi) · app-server-protocol/src/protocol/common.rs#ClientRequest::ProjectList",
    ),
    Operation::discovered(
        "protocol.project.read",
        "Read metadata for a workspace project.",
        "client->server project/read (experimentalApi) · app-server-protocol/src/protocol/common.rs#ClientRequest::ProjectRead",
    ),
    Operation::discovered(
        "protocol.project.create",
        "Create a workspace project.",
        "client->server project/create (experimentalApi) · app-server-protocol/src/protocol/common.rs#ClientRequest::ProjectCreate",
    ),
    Operation::discovered(
        "protocol.project.import",
        "Import an existing directory or repository as a workspace project.",
        "client->server project/import (experimentalApi) · app-server-protocol/src/protocol/common.rs#ClientRequest::ProjectImport",
    ),
    Operation::discovered(
        "protocol.project.update",
        "Update metadata or settings of a workspace project.",
        "client->server project/update (experimentalApi) · app-server-protocol/src/protocol/common.rs#ClientRequest::ProjectUpdate",
    ),
    Operation::discovered(
        "protocol.project.move",
        "Reorder or move a workspace project.",
        "client->server project/move (experimentalApi) · app-server-protocol/src/protocol/common.rs#ClientRequest::ProjectMove",
    ),
    Operation::discovered(
        "protocol.project.delete",
        "Delete a workspace project record.",
        "client->server project/delete (experimentalApi) · app-server-protocol/src/protocol/common.rs#ClientRequest::ProjectDelete",
    ),
    Operation::discovered(
        "protocol.thread_section.list",
        "List thread organization sections.",
        "client->server threadSection/list · app-server-protocol/src/protocol/common.rs#ClientRequest::ThreadSectionList",
    ),
    Operation::discovered(
        "protocol.thread_section.create",
        "Create a thread organization section.",
        "client->server threadSection/create · app-server-protocol/src/protocol/common.rs#ClientRequest::ThreadSectionCreate",
    ),
    Operation::discovered(
        "protocol.thread_section.update",
        "Update a thread organization section.",
        "client->server threadSection/update · app-server-protocol/src/protocol/common.rs#ClientRequest::ThreadSectionUpdate",
    ),
    Operation::discovered(
        "protocol.thread_section.delete",
        "Delete a thread organization section.",
        "client->server threadSection/delete · app-server-protocol/src/protocol/common.rs#ClientRequest::ThreadSectionDelete",
    ),
    Operation::discovered(
        "protocol.environment.add",
        "Add or replace a remote execution environment by identifier.",
        "client->server environment/add (experimentalApi) · app-server-protocol/src/protocol/common.rs#ClientRequest::EnvironmentAdd",
    ),
    Operation::discovered(
        "protocol.environment.info",
        "Read configuration and metadata of a configured execution environment.",
        "client->server environment/info (experimentalApi) · app-server-protocol/src/protocol/common.rs#ClientRequest::EnvironmentInfo",
    ),
    Operation::discovered(
        "protocol.environment.status",
        "Read live connectivity and runtime status of a configured execution environment.",
        "client->server environment/status (experimentalApi) · app-server-protocol/src/protocol/common.rs#ClientRequest::EnvironmentStatus",
    ),
    Operation::discovered(
        "protocol.remote_control.enable",
        "Enable remote control access to the App Server.",
        "client->server remoteControl/enable (experimentalApi) · app-server-protocol/src/protocol/common.rs#ClientRequest::RemoteControlEnable",
    ),
    Operation::discovered(
        "protocol.remote_control.disable",
        "Disable remote control access to the App Server.",
        "client->server remoteControl/disable (experimentalApi) · app-server-protocol/src/protocol/common.rs#ClientRequest::RemoteControlDisable",
    ),
    Operation::discovered(
        "protocol.remote_control.status.read",
        "Read current remote control status.",
        "client->server remoteControl/status/read (experimentalApi) · app-server-protocol/src/protocol/common.rs#ClientRequest::RemoteControlStatusRead",
    ),
    Operation::discovered(
        "protocol.remote_control.pairing.start",
        "Start a remote control client pairing session.",
        "client->server remoteControl/pairing/start (experimentalApi) · app-server-protocol/src/protocol/common.rs#ClientRequest::RemoteControlPairingStart",
    ),
    Operation::discovered(
        "protocol.remote_control.pairing.status",
        "Read the status of an in-progress remote control pairing session.",
        "client->server remoteControl/pairing/status (experimentalApi) · app-server-protocol/src/protocol/common.rs#ClientRequest::RemoteControlPairingStatus",
    ),
    Operation::discovered(
        "protocol.remote_control.client.list",
        "List paired remote control clients.",
        "client->server remoteControl/client/list (experimentalApi) · app-server-protocol/src/protocol/common.rs#ClientRequest::RemoteControlClientsList",
    ),
    Operation::discovered(
        "protocol.remote_control.client.revoke",
        "Revoke a paired remote control client.",
        "client->server remoteControl/client/revoke (experimentalApi) · app-server-protocol/src/protocol/common.rs#ClientRequest::RemoteControlClientsRevoke",
    ),
    // Memory, rollout, git, feedback, Windows sandbox, legacy summary and test mock
    Operation::discovered(
        "protocol.memory.status",
        "Read global memory store status.",
        "client->server memory/status (experimentalApi) · app-server-protocol/src/protocol/common.rs#ClientRequest::MemoryStatus",
    ),
    Operation::discovered(
        "protocol.memory.reset",
        "Reset stored global memory state.",
        "client->server memory/reset (experimentalApi) · app-server-protocol/src/protocol/common.rs#ClientRequest::MemoryReset",
    ),
    Operation::discovered(
        "protocol.rollout.compress",
        "Start a best-effort background compression pass for cold local rollouts.",
        "client->server rollout/compress (experimentalApi) · app-server-protocol/src/protocol/common.rs#ClientRequest::RolloutCompress",
    ),
    Operation::discovered(
        "protocol.git.diff_to_remote",
        "Compute the git diff between a local working tree and its remote tracking state.",
        "client->server gitDiffToRemote · app-server-protocol/src/protocol/common.rs#ClientRequest::GitDiffToRemote",
    ),
    Operation::discovered(
        "protocol.conversation.summary",
        "Read a legacy conversation summary by conversationId or rollout path.",
        "client->server getConversationSummary (deprecated v1) · app-server-protocol/src/protocol/common.rs#ClientRequest::GetConversationSummary",
    ),
    Operation::discovered(
        "protocol.feedback.upload",
        "Upload a diagnostic feedback report and optional logs.",
        "client->server feedback/upload · app-server-protocol/src/protocol/common.rs#ClientRequest::FeedbackUpload",
    ),
    Operation::discovered(
        "protocol.feedback.save",
        "Save a diagnostic feedback bundle locally without uploading.",
        "client->server feedback/save · app-server-protocol/src/protocol/common.rs#ClientRequest::FeedbackSave",
    ),
    Operation::discovered(
        "protocol.windows_sandbox.setup_start",
        "Start Windows sandbox provisioning and setup.",
        "client->server windowsSandbox/setupStart (Windows-only) · app-server-protocol/src/protocol/common.rs#ClientRequest::WindowsSandboxSetupStart",
    ),
    Operation::discovered(
        "protocol.windows_sandbox.readiness",
        "Query Windows sandbox readiness status.",
        "client->server windowsSandbox/readiness (Windows-only; returns unavailable on macOS) · app-server-protocol/src/protocol/common.rs#ClientRequest::WindowsSandboxReadiness",
    ),
    Operation::discovered(
        "protocol.mock.experimental_method",
        "Echo a test value to validate experimentalApi capability gating.",
        "client->server mock/experimentalMethod (experimentalApi; test-only) · app-server-protocol/src/protocol/common.rs#ClientRequest::MockExperimentalMethod",
    ),
    // Server notifications: turn lifecycle and diffs/plans
    Operation::discovered(
        "protocol.turn.started",
        "Observe notification that a turn has started executing.",
        "server->client notification turn/started · app-server-protocol/src/protocol/common.rs#ServerNotification::TurnStarted",
    ),
    Operation::discovered(
        "protocol.turn.completed",
        "Observe notification that a turn has finished with final status and error details.",
        "server->client notification turn/completed · app-server-protocol/src/protocol/common.rs#ServerNotification::TurnCompleted",
    ),
    Operation::discovered(
        "protocol.turn.diff.updated",
        "Observe aggregated unified diff updates for the current turn.",
        "server->client notification turn/diff/updated · app-server-protocol/src/protocol/common.rs#ServerNotification::TurnDiffUpdated",
    ),
    Operation::discovered(
        "protocol.turn.plan.updated",
        "Observe updated structured plan steps for the current turn.",
        "server->client notification turn/plan/updated · app-server-protocol/src/protocol/common.rs#ServerNotification::TurnPlanUpdated",
    ),
    Operation::discovered(
        "protocol.turn.moderation_metadata",
        "Observe moderation metadata emitted for a turn.",
        "server->client notification turn/moderationMetadata (experimentalApi) · app-server-protocol/src/protocol/common.rs#ServerNotification::TurnModerationMetadata",
    ),
    // Server notifications: items, streaming deltas and auto-approval reviews
    Operation::discovered(
        "protocol.item.started",
        "Observe notification that a turn item has started.",
        "server->client notification item/started · app-server-protocol/src/protocol/common.rs#ServerNotification::ItemStarted",
    ),
    Operation::discovered(
        "protocol.item.completed",
        "Observe notification that a turn item has completed.",
        "server->client notification item/completed · app-server-protocol/src/protocol/common.rs#ServerNotification::ItemCompleted",
    ),
    Operation::discovered(
        "protocol.item.agent_message.delta",
        "Observe streamed text deltas for an assistant message item.",
        "server->client notification item/agentMessage/delta · app-server-protocol/src/protocol/common.rs#ServerNotification::AgentMessageDelta",
    ),
    Operation::discovered(
        "protocol.item.plan.delta",
        "Observe streamed text deltas for a proposed plan item.",
        "server->client notification item/plan/delta (experimental) · app-server-protocol/src/protocol/common.rs#ServerNotification::PlanDelta",
    ),
    Operation::discovered(
        "protocol.item.command_execution.output_delta",
        "Observe streamed output deltas for a command execution item.",
        "server->client notification item/commandExecution/outputDelta · app-server-protocol/src/protocol/common.rs#ServerNotification::CommandExecutionOutputDelta",
    ),
    Operation::discovered(
        "protocol.item.command_execution.terminal_interaction",
        "Observe terminal stdin interaction events for a command execution item.",
        "server->client notification item/commandExecution/terminalInteraction · app-server-protocol/src/protocol/common.rs#ServerNotification::TerminalInteraction",
    ),
    Operation::discovered(
        "protocol.item.file_change.patch_updated",
        "Observe updated file-change patch entries for a file change item.",
        "server->client notification item/fileChange/patchUpdated (reconciles deprecated unemitted item/fileChange/outputDelta) · app-server-protocol/src/protocol/common.rs#ServerNotification::FileChangePatchUpdated",
    ),
    Operation::discovered(
        "protocol.item.mcp_tool_call.progress",
        "Observe progress updates for an in-flight MCP tool call item.",
        "server->client notification item/mcpToolCall/progress · app-server-protocol/src/protocol/common.rs#ServerNotification::McpToolCallProgress",
    ),
    Operation::discovered(
        "protocol.item.reasoning.summary_text_delta",
        "Observe streamed reasoning summary text deltas for a reasoning item.",
        "server->client notification item/reasoning/summaryTextDelta · app-server-protocol/src/protocol/common.rs#ServerNotification::ReasoningSummaryTextDelta",
    ),
    Operation::discovered(
        "protocol.item.reasoning.summary_part_added",
        "Observe addition of a new reasoning summary part boundary.",
        "server->client notification item/reasoning/summaryPartAdded · app-server-protocol/src/protocol/common.rs#ServerNotification::ReasoningSummaryPartAdded",
    ),
    Operation::discovered(
        "protocol.item.reasoning.text_delta",
        "Observe streamed raw reasoning text deltas for a reasoning item.",
        "server->client notification item/reasoning/textDelta · app-server-protocol/src/protocol/common.rs#ServerNotification::ReasoningTextDelta",
    ),
    Operation::discovered(
        "protocol.item.auto_approval_review.started",
        "Observe notification that guardian auto-approval review has started for an item.",
        "server->client notification item/autoApprovalReview/started · app-server-protocol/src/protocol/common.rs#ServerNotification::ItemGuardianApprovalReviewStarted",
    ),
    Operation::discovered(
        "protocol.item.auto_approval_review.completed",
        "Observe notification that guardian auto-approval review has completed with an outcome.",
        "server->client notification item/autoApprovalReview/completed · app-server-protocol/src/protocol/common.rs#ServerNotification::ItemGuardianApprovalReviewCompleted",
    ),
    Operation::discovered(
        "protocol.auto_approval_review.strict_review_required",
        "Observe notification that strict guardian review is required.",
        "server->client notification autoApprovalReview/strictReviewRequired (experimentalApi) · app-server-protocol/src/protocol/common.rs#ServerNotification::StrictReviewRequired",
    ),
    Operation::discovered(
        "protocol.raw_response_item.completed",
        "Observe completion of a raw upstream Responses API item.",
        "server->client notification rawResponseItem/completed (internal-only) · app-server-protocol/src/protocol/common.rs#ServerNotification::RawResponseItemCompleted",
    ),
    Operation::discovered(
        "protocol.raw_response.completed",
        "Observe completion of a raw upstream Responses API response with exact usage.",
        "server->client notification rawResponse/completed (internal-only) · app-server-protocol/src/protocol/common.rs#ServerNotification::RawResponseCompleted",
    ),
    Operation::discovered(
        "protocol.server_request.resolved",
        "Observe notification that a pending server-to-client request was resolved.",
        "server->client notification serverRequest/resolved · app-server-protocol/src/protocol/common.rs#ServerNotification::ServerRequestResolved",
    ),
    // Server notifications: command/process, filesystem and fuzzy search
    Operation::discovered(
        "protocol.command.exec.output_delta",
        "Observe streamed base64 stdout or stderr chunks from a running command/exec session.",
        "server->client notification command/exec/outputDelta · app-server-protocol/src/protocol/common.rs#ServerNotification::CommandExecOutputDelta",
    ),
    Operation::discovered(
        "protocol.process.output_delta",
        "Observe streamed base64 stdout or stderr chunks from a running process/spawn session.",
        "server->client notification process/outputDelta (experimentalApi) · app-server-protocol/src/protocol/common.rs#ServerNotification::ProcessOutputDelta",
    ),
    Operation::discovered(
        "protocol.process.exited",
        "Observe final exit notification for a process/spawn session.",
        "server->client notification process/exited (experimentalApi) · app-server-protocol/src/protocol/common.rs#ServerNotification::ProcessExited",
    ),
    Operation::discovered(
        "protocol.fs.changed",
        "Observe filesystem change events for an active fs/watch registration.",
        "server->client notification fs/changed · app-server-protocol/src/protocol/common.rs#ServerNotification::FsChanged",
    ),
    Operation::discovered(
        "protocol.fuzzy_file_search.session_updated",
        "Observe incremental match updates for an active fuzzy file search session.",
        "server->client notification fuzzyFileSearch/sessionUpdated · app-server-protocol/src/protocol/common.rs#ServerNotification::FuzzyFileSearchSessionUpdated",
    ),
    Operation::discovered(
        "protocol.fuzzy_file_search.session_completed",
        "Observe completion of a fuzzy file search session query pass.",
        "server->client notification fuzzyFileSearch/sessionCompleted · app-server-protocol/src/protocol/common.rs#ServerNotification::FuzzyFileSearchSessionCompleted",
    ),
    // Server notifications: account, MCP, skills, apps, projects, remote control and migration
    Operation::discovered(
        "protocol.account.updated",
        "Observe notification that active account or authentication state changed.",
        "server->client notification account/updated · app-server-protocol/src/protocol/common.rs#ServerNotification::AccountUpdated",
    ),
    Operation::discovered(
        "protocol.account.gateway_oauth.changed",
        "Observe gateway or configuration-server OAuth state changes.",
        "server->client notification account/gatewayOAuth/changed (also emitted in --startup-oauth mode) · app-server-protocol/src/protocol/common.rs#ServerNotification::GatewayOAuthChanged",
    ),
    Operation::discovered(
        "protocol.account.rate_limits.updated",
        "Observe updated account rate-limit snapshots.",
        "server->client notification account/rateLimits/updated · app-server-protocol/src/protocol/common.rs#ServerNotification::AccountRateLimitsUpdated",
    ),
    Operation::discovered(
        "protocol.account.login.completed",
        "Observe completion of an asynchronous account login flow.",
        "server->client notification account/login/completed · app-server-protocol/src/protocol/common.rs#ServerNotification::AccountLoginCompleted",
    ),
    Operation::discovered(
        "protocol.mcp_server.oauth_login.completed",
        "Observe completion of an MCP server OAuth login flow.",
        "server->client notification mcpServer/oauthLogin/completed · app-server-protocol/src/protocol/common.rs#ServerNotification::McpServerOauthLoginCompleted",
    ),
    Operation::discovered(
        "protocol.mcp_server.startup_status.updated",
        "Observe startup status updates for configured MCP servers.",
        "server->client notification mcpServer/startupStatus/updated · app-server-protocol/src/protocol/common.rs#ServerNotification::McpServerStatusUpdated",
    ),
    Operation::discovered(
        "protocol.mcp_server.event_stream.notification",
        "Observe forwarded events from an active MCP server event stream.",
        "server->client notification mcpServer/event/stream/notification (experimentalApi) · app-server-protocol/src/protocol/common.rs#ServerNotification::McpServerEventStream",
    ),
    Operation::discovered(
        "protocol.skills.changed",
        "Observe notification that discovered skills changed on disk or in configuration.",
        "server->client notification skills/changed · app-server-protocol/src/protocol/common.rs#ServerNotification::SkillsChanged",
    ),
    Operation::discovered(
        "protocol.app.list.updated",
        "Observe notification that the available or installed app list changed.",
        "server->client notification app/list/updated · app-server-protocol/src/protocol/common.rs#ServerNotification::AppListUpdated",
    ),
    Operation::discovered(
        "protocol.project.changed",
        "Observe notification that workspace project metadata or membership changed.",
        "server->client notification project/changed (experimentalApi) · app-server-protocol/src/protocol/common.rs#ServerNotification::ProjectChanged",
    ),
    Operation::discovered(
        "protocol.remote_control.status.changed",
        "Observe notification that remote control connectivity or pairing status changed.",
        "server->client notification remoteControl/status/changed · app-server-protocol/src/protocol/common.rs#ServerNotification::RemoteControlStatusChanged",
    ),
    Operation::discovered(
        "protocol.external_agent_config.import.progress",
        "Observe incremental progress updates for an external agent config import.",
        "server->client notification externalAgentConfig/import/progress · app-server-protocol/src/protocol/common.rs#ServerNotification::ExternalAgentConfigImportProgress",
    ),
    Operation::discovered(
        "protocol.external_agent_config.import.completed",
        "Observe completion of an external agent config import.",
        "server->client notification externalAgentConfig/import/completed · app-server-protocol/src/protocol/common.rs#ServerNotification::ExternalAgentConfigImportCompleted",
    ),
    // Server notifications: models and model providers
    Operation::discovered(
        "protocol.model.rerouted",
        "Observe notification that a turn was rerouted to a different model.",
        "server->client notification model/rerouted · app-server-protocol/src/protocol/common.rs#ServerNotification::ModelRerouted",
    ),
    Operation::discovered(
        "protocol.model.verification",
        "Observe model verification status or requirement notifications.",
        "server->client notification model/verification · app-server-protocol/src/protocol/common.rs#ServerNotification::ModelVerification",
    ),
    Operation::discovered(
        "protocol.model.safety_buffering.updated",
        "Observe updates to model safety buffering state during streaming.",
        "server->client notification model/safetyBuffering/updated · app-server-protocol/src/protocol/common.rs#ServerNotification::ModelSafetyBufferingUpdated",
    ),
    Operation::discovered(
        "protocol.model_provider.auth_recovery.started",
        "Observe notification that automatic model provider auth recovery has started.",
        "server->client notification modelProvider/authRecoveryStarted · app-server-protocol/src/protocol/common.rs#ServerNotification::AuthRecoveryStarted",
    ),
    Operation::discovered(
        "protocol.model_provider.auth_recovery.completed",
        "Observe notification that automatic model provider auth recovery has completed.",
        "server->client notification modelProvider/authRecoveryCompleted · app-server-protocol/src/protocol/common.rs#ServerNotification::AuthRecoveryCompleted",
    ),
    // Server notifications: errors, warnings and Windows-only notices
    Operation::discovered(
        "protocol.error",
        "Observe server-emitted operational or turn error notifications.",
        "server->client notification error · app-server-protocol/src/protocol/common.rs#ServerNotification::Error",
    ),
    Operation::discovered(
        "protocol.warning",
        "Observe general server warning notifications.",
        "server->client notification warning · app-server-protocol/src/protocol/common.rs#ServerNotification::Warning",
    ),
    Operation::discovered(
        "protocol.guardian_warning",
        "Observe guardian safety or policy warning notifications.",
        "server->client notification guardianWarning · app-server-protocol/src/protocol/common.rs#ServerNotification::GuardianWarning",
    ),
    Operation::discovered(
        "protocol.deprecation_notice",
        "Observe deprecation notices emitted by the server.",
        "server->client notification deprecationNotice · app-server-protocol/src/protocol/common.rs#ServerNotification::DeprecationNotice",
    ),
    Operation::discovered(
        "protocol.config_warning",
        "Observe configuration validation or compatibility warning notifications.",
        "server->client notification configWarning · app-server-protocol/src/protocol/common.rs#ServerNotification::ConfigWarning",
    ),
    Operation::discovered(
        "protocol.windows.world_writable_warning",
        "Observe Windows warning about world-writable directories unprotected by the sandbox.",
        "server->client notification windows/worldWritableWarning (Windows-only) · app-server-protocol/src/protocol/common.rs#ServerNotification::WindowsWorldWritableWarning",
    ),
    Operation::discovered(
        "protocol.windows_sandbox.setup_completed",
        "Observe completion notification for Windows sandbox provisioning.",
        "server->client notification windowsSandbox/setupCompleted (Windows-only) · app-server-protocol/src/protocol/common.rs#ServerNotification::WindowsSandboxSetupCompleted",
    ),
];
