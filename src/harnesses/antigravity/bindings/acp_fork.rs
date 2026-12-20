//! Typed ACP v1 `session/fork` protocol models, identity & independent child-session checks,
//! lineage tracking, and harness-local stdio client wrapper for Antigravity CLI (`1.5.31`).
//!
//! # Scope and verification boundary
//!
//! - Wire format: JSON-RPC 2.0 newline-delimited frames (`"jsonrpc": "2.0"`), matching ACP
//!   `protocolVersion: 1`.
//! - Target server identity observed in probe: `Antigravity ACP Server` `1.5.31` advertising
//!   `agentCapabilities.sessionCapabilities` (`resume`, `close`, `load`, `list`,
//!   `additionalDirectories`, `fork`).
//! - `session/fork` requires the server to advertise `sessionCapabilities.fork` (and
//!   `sessionCapabilities.additionalDirectories` when `additionalDirectories` is non-empty).
//! - Independent child identity is enforced fail-closed: a forked child `sessionId` must be
//!   non-empty, strictly distinct from its parent `sessionId`, and distinct from all known
//!   session IDs tracked by the caller or wrapper.
//! - When verifying parent membership via `session/list`, exact local [`WorkspaceFilter`]
//!   filtering is always applied because Antigravity `session/list` can include unrelated
//!   workspaces.
//! - Verification is bounded to synthetic ACP protocol fixtures and local Python stdio mock
//!   processes only. No live Antigravity CLI process, account/user session access, or live TUI
//!   synchrony is exercised or claimed.

use serde_json::{Map, Value};
use std::collections::{HashMap, HashSet};
use std::fmt;
use std::process::{Command, ExitStatus};

use super::acp_session::{
    AcpRequest, AcpResponse, AcpSessionError, JsonRpcError, JsonRpcId, ServerSessionCapabilities,
    SessionCapability, SessionConfigOption, SessionListRequest, SessionListResponse,
    SessionModeState, SessionModelState, SessionNewResponse, WorkspaceFilter,
    build_jsonrpc_request, parse_jsonrpc_response,
};
use super::super::interfaces::acp::{
    AcpClient, Config as AcpConfig, Error as TransportError, InitializeResult,
};

/// ACP protocol version supported by Antigravity CLI `1.5.31`.
pub const ACP_PROTOCOL_VERSION: u64 = 1;

/// Target Antigravity CLI revision observed in the ACP probe.
pub const TARGET_ANTIGRAVITY_REVISION: &str = env!("ANTIGRAVITY_REVISION");

/// Expected `agentInfo.name` reported by `agy acp` during `initialize`.
pub const TARGET_ANTIGRAVITY_AGENT_NAME: &str = "Antigravity ACP Server";

/// JSON-RPC 2.0 protocol version string.
pub const JSONRPC_VERSION: &str = "2.0";

/// JSON-RPC method name for `session/fork`.
pub const METHOD_SESSION_FORK: &str = "session/fork";

/// Truthful verification boundary for this module and its wrapper.
pub const VERIFICATION_SCOPE: &str = "synthetic ACP protocol fixtures and local Python stdio mock process only (no live Antigravity CLI process, no account/user session access, no TUI synchrony guarantee)";

/// Errors produced by typed ACP `session/fork` validation, identity checks, lineage tracking,
/// or the harness-local stdio wrapper.
#[derive(Debug)]
pub enum ForkError {
    /// Caller supplied an invalid input (empty session ID, relative/traversal path, etc.).
    InvalidInput(String),
    /// Server response or capability frame violated the expected JSON-RPC 2.0 / ACP schema.
    InvalidMessage(String),
    /// JSON-RPC response ID did not match the expected request ID.
    ResponseIdMismatch {
        expected: JsonRpcId,
        actual: Option<JsonRpcId>,
    },
    /// Server returned a JSON-RPC error object.
    Rpc(JsonRpcError),
    /// Server did not advertise a required session capability during `initialize`.
    UnsupportedCapability(SessionCapability),
    /// `initialize` identity (`protocolVersion`, `agentInfo.name`, or `agentInfo.version`)
    /// did not match the expected target server identity.
    IdentityMismatch {
        field: &'static str,
        expected: String,
        actual: String,
    },
    /// Parent session ID was not found in the workspace-filtered `session/list` result.
    ParentNotFoundInWorkspace {
        parent_session_id: String,
        workspace: String,
    },
    /// Requested fork workspace does not match the expected workspace filter or parent workspace.
    WorkspaceMismatch {
        expected: String,
        actual: String,
    },
    /// Server returned the parent `sessionId` as the forked child `sessionId`.
    ChildMatchesParentSessionId {
        session_id: String,
    },
    /// Server returned a child `sessionId` that collides with an already-known session ID.
    ChildSessionIdCollision {
        child_session_id: String,
    },
    /// Underlying stdio JSON-RPC transport error.
    Transport(TransportError),
    /// Notification buffer evicted notifications while awaiting a response.
    DroppedNotifications {
        operation: &'static str,
        dropped: usize,
    },
}

impl fmt::Display for ForkError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidInput(msg) => write!(f, "invalid ACP session/fork input: {msg}"),
            Self::InvalidMessage(msg) => write!(f, "invalid ACP session/fork message: {msg}"),
            Self::ResponseIdMismatch { expected, actual } => match actual {
                Some(actual) => write!(
                    f,
                    "JSON-RPC response id mismatch: expected {expected}, got {actual}"
                ),
                None => write!(f, "JSON-RPC response missing id (expected {expected})"),
            },
            Self::Rpc(err) => write!(f, "{err}"),
            Self::UnsupportedCapability(cap) => write!(
                f,
                "ACP server does not advertise capability `{}`",
                cap.as_str()
            ),
            Self::IdentityMismatch {
                field,
                expected,
                actual,
            } => write!(
                f,
                "ACP server identity mismatch for `{field}`: expected `{expected}`, got `{actual}`"
            ),
            Self::ParentNotFoundInWorkspace {
                parent_session_id,
                workspace,
            } => write!(
                f,
                "parent session `{parent_session_id}` was not found in workspace `{workspace}`"
            ),
            Self::WorkspaceMismatch { expected, actual } => write!(
                f,
                "ACP session/fork workspace mismatch: expected `{expected}`, got `{actual}`"
            ),
            Self::ChildMatchesParentSessionId { session_id } => write!(
                f,
                "ACP session/fork returned parent sessionId `{session_id}` instead of an independent child sessionId"
            ),
            Self::ChildSessionIdCollision { child_session_id } => write!(
                f,
                "ACP session/fork returned non-unique child sessionId `{child_session_id}` that collides with a known session"
            ),
            Self::Transport(err) => write!(f, "ACP transport error: {err}"),
            Self::DroppedNotifications { operation, dropped } => write!(
                f,
                "ACP notification buffer dropped {dropped} notification(s) during `{operation}`"
            ),
        }
    }
}

impl std::error::Error for ForkError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Transport(err) => Some(err),
            _ => None,
        }
    }
}

impl From<TransportError> for ForkError {
    fn from(err: TransportError) -> Self {
        match err {
            TransportError::Rpc(rpc) => Self::Rpc(JsonRpcError {
                code: rpc.code,
                message: rpc.message,
                data: rpc.data,
            }),
            TransportError::ProtocolVersionMismatch { expected, actual } => {
                Self::IdentityMismatch {
                    field: "protocolVersion",
                    expected: expected.to_string(),
                    actual: actual.to_string(),
                }
            }
            TransportError::AgentNameMismatch { expected, actual } => Self::IdentityMismatch {
                field: "agentInfo.name",
                expected,
                actual,
            },
            TransportError::AgentVersionMismatch { expected, actual } => Self::IdentityMismatch {
                field: "agentInfo.version",
                expected,
                actual,
            },
            other => Self::Transport(other),
        }
    }
}

impl From<AcpSessionError> for ForkError {
    fn from(err: AcpSessionError) -> Self {
        match err {
            AcpSessionError::InvalidInput(msg) => Self::InvalidInput(msg),
            AcpSessionError::InvalidMessage(msg) => Self::InvalidMessage(msg),
            AcpSessionError::ResponseIdMismatch { expected, actual } => {
                Self::ResponseIdMismatch { expected, actual }
            }
            AcpSessionError::Rpc(rpc) => Self::Rpc(rpc),
            AcpSessionError::UnsupportedCapability(cap) => Self::UnsupportedCapability(cap),
            AcpSessionError::UnexpectedMethod { expected, actual } => Self::InvalidMessage(
                format!("unexpected JSON-RPC method: expected `{expected}`, got `{actual}`"),
            ),
            AcpSessionError::SessionIdMismatch { expected, actual } => Self::InvalidMessage(
                format!("ACP sessionId mismatch: expected `{expected}`, got `{actual}`"),
            ),
            AcpSessionError::ReplayLimitExceeded { limit } => {
                Self::InvalidMessage(format!("ACP replay limit exceeded: {limit}"))
            }
        }
    }
}

/// Target ACP server identity and capability expectation checked before issuing `session/fork`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ForkIdentityExpectation {
    pub protocol_version: u64,
    pub expected_agent_name: Option<String>,
    pub expected_agent_version: Option<String>,
}

impl Default for ForkIdentityExpectation {
    fn default() -> Self {
        Self::antigravity_1_5_31()
    }
}

impl ForkIdentityExpectation {
    /// Identity expectation matching the Antigravity CLI `1.5.31` ACP server probe.
    pub fn antigravity_1_5_31() -> Self {
        Self {
            protocol_version: ACP_PROTOCOL_VERSION,
            expected_agent_name: Some(TARGET_ANTIGRAVITY_AGENT_NAME.to_string()),
            expected_agent_version: Some(TARGET_ANTIGRAVITY_REVISION.to_string()),
        }
    }

    /// Verify server identity (`protocolVersion`, `agentInfo.name`, `agentInfo.version`) and
    /// confirm `agentCapabilities.sessionCapabilities.fork` is advertised.
    pub fn validate(&self, capabilities: &ServerSessionCapabilities) -> Result<(), ForkError> {
        if capabilities.protocol_version != self.protocol_version {
            return Err(ForkError::IdentityMismatch {
                field: "protocolVersion",
                expected: self.protocol_version.to_string(),
                actual: capabilities.protocol_version.to_string(),
            });
        }
        if let Some(expected_name) = &self.expected_agent_name
            && capabilities.agent_name != *expected_name
        {
            return Err(ForkError::IdentityMismatch {
                field: "agentInfo.name",
                expected: expected_name.clone(),
                actual: capabilities.agent_name.clone(),
            });
        }
        if let Some(expected_version) = &self.expected_agent_version
            && capabilities.agent_version != *expected_version
        {
            return Err(ForkError::IdentityMismatch {
                field: "agentInfo.version",
                expected: expected_version.clone(),
                actual: capabilities.agent_version.clone(),
            });
        }
        capabilities.require(SessionCapability::Fork)?;
        Ok(())
    }
}

/// Request parameters for ACP `session/fork`.
#[derive(Debug, Clone, PartialEq)]
pub struct SessionForkRequest {
    pub session_id: String,
    pub cwd: String,
    pub mcp_servers: Vec<Value>,
    pub additional_directories: Vec<String>,
    pub meta: Option<Map<String, Value>>,
}

impl SessionForkRequest {
    /// Construct a `session/fork` request targeting `session_id` in workspace `cwd` with empty
    /// `mcpServers: []`.
    pub fn new(session_id: impl Into<String>, cwd: impl Into<String>) -> Self {
        Self {
            session_id: session_id.into(),
            cwd: cwd.into(),
            mcp_servers: Vec::new(),
            additional_directories: Vec::new(),
            meta: None,
        }
    }

    pub fn with_mcp_servers(mut self, mcp_servers: Vec<Value>) -> Self {
        self.mcp_servers = mcp_servers;
        self
    }

    pub fn with_additional_directories(mut self, dirs: Vec<String>) -> Self {
        self.additional_directories = dirs;
        self
    }

    pub fn with_meta(mut self, meta: Map<String, Value>) -> Self {
        self.meta = Some(meta);
        self
    }

    /// Validate all request parameters and return the normalized workspace path.
    pub fn normalized_cwd(&self) -> Result<String, ForkError> {
        let filter = WorkspaceFilter::exact(&self.cwd)?;
        Ok(filter.path().to_string())
    }

    /// Validate all request parameters and check required server capabilities.
    pub fn check_capabilities(
        &self,
        capabilities: &ServerSessionCapabilities,
    ) -> Result<(), ForkError> {
        capabilities.require(SessionCapability::Fork)?;
        if !self.additional_directories.is_empty() {
            capabilities.require(SessionCapability::AdditionalDirectories)?;
        }
        Ok(())
    }

    /// Build a full JSON-RPC 2.0 `session/fork` request envelope.
    pub fn to_jsonrpc_request(&self, id: JsonRpcId) -> Result<Value, ForkError> {
        Ok(build_jsonrpc_request(id, self)?)
    }
}

/// Validated response payload for ACP `session/fork`.
#[derive(Debug, Clone, PartialEq)]
pub struct SessionForkResponse {
    pub session_id: String,
    pub models: Option<SessionModelState>,
    pub modes: Option<SessionModeState>,
    pub config_options: Option<Vec<SessionConfigOption>>,
    pub meta: Option<Map<String, Value>>,
    pub raw: Value,
}

impl SessionForkResponse {
    /// Parse and validate a `session/fork` JSON-RPC `result` object.
    pub fn from_result_json(value: Value) -> Result<Self, ForkError> {
        Ok(<Self as AcpResponse>::from_json(value)?)
    }

    /// Validate a JSON-RPC 2.0 response envelope against `expected_id` and parse its
    /// `session/fork` result payload.
    pub fn from_jsonrpc_response(
        expected_id: &JsonRpcId,
        envelope: Value,
    ) -> Result<Self, ForkError> {
        Ok(parse_jsonrpc_response::<Self>(expected_id, envelope)?)
    }

    /// Enforce independent child identity:
    /// - `parent_session_id` must be non-empty.
    /// - `self.session_id` must differ from `parent_session_id`.
    /// - `self.session_id` must not collide with any ID in `known_session_ids`.
    pub fn verify_independent_child(
        &self,
        parent_session_id: &str,
        cwd: &str,
        known_session_ids: &[&str],
    ) -> Result<ForkedSessionIdentity, ForkError> {
        validate_non_empty_input(parent_session_id, "sessionId")?;
        let normalized_cwd = WorkspaceFilter::exact(cwd)?.path().to_string();
        if self.session_id == parent_session_id {
            return Err(ForkError::ChildMatchesParentSessionId {
                session_id: self.session_id.clone(),
            });
        }
        if known_session_ids
            .iter()
            .any(|known| *known == self.session_id)
        {
            return Err(ForkError::ChildSessionIdCollision {
                child_session_id: self.session_id.clone(),
            });
        }
        Ok(ForkedSessionIdentity {
            parent_session_id: parent_session_id.to_string(),
            child_session_id: self.session_id.clone(),
            cwd: normalized_cwd,
        })
    }
}

impl AcpResponse for SessionForkResponse {
    fn from_json(value: Value) -> Result<Self, AcpSessionError> {
        let obj = value.as_object().ok_or_else(|| {
            AcpSessionError::InvalidMessage("session/fork result must be an object".into())
        })?;
        let session_id = required_non_empty_string(obj, "sessionId", METHOD_SESSION_FORK)?;
        if let Some(meta) = obj.get("_meta")
            && !meta.is_null()
            && !meta.is_object()
        {
            return Err(AcpSessionError::InvalidMessage(
                "session/fork field `_meta` must be an object or null".into(),
            ));
        }

        // Reuse the typed `models`, `modes`, `configOptions`, and `_meta` parsers from
        // `SessionNewResponse` after validating `session/fork`-specific top-level fields.
        let parsed = SessionNewResponse::from_json(value)?;
        Ok(Self {
            session_id,
            models: parsed.models,
            modes: parsed.modes,
            config_options: parsed.config_options,
            meta: parsed.meta,
            raw: parsed.raw,
        })
    }
}

impl AcpRequest for SessionForkRequest {
    type Response = SessionForkResponse;
    const METHOD: &'static str = METHOD_SESSION_FORK;
    const CAPABILITY: SessionCapability = SessionCapability::Fork;

    fn validate(&self) -> Result<(), AcpSessionError> {
        validate_non_empty_input(&self.session_id, "sessionId")?;
        let _ = WorkspaceFilter::exact(&self.cwd)?;
        validate_mcp_servers(&self.mcp_servers)?;
        for dir in &self.additional_directories {
            let _ = WorkspaceFilter::exact(dir)?;
        }
        Ok(())
    }

    fn to_params(&self) -> Result<Value, AcpSessionError> {
        self.validate()?;
        let mut map = Map::new();
        map.insert("sessionId".into(), Value::String(self.session_id.clone()));
        map.insert("cwd".into(), Value::String(self.cwd.clone()));
        map.insert("mcpServers".into(), Value::Array(self.mcp_servers.clone()));
        if !self.additional_directories.is_empty() {
            map.insert(
                "additionalDirectories".into(),
                Value::Array(
                    self.additional_directories
                        .iter()
                        .cloned()
                        .map(Value::String)
                        .collect(),
                ),
            );
        }
        if let Some(meta) = &self.meta {
            map.insert("_meta".into(), Value::Object(meta.clone()));
        }
        Ok(Value::Object(map))
    }
}

/// Verified parent-to-child identity pair produced by `session/fork`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ForkedSessionIdentity {
    pub parent_session_id: String,
    pub child_session_id: String,
    pub cwd: String,
}

impl ForkedSessionIdentity {
    /// Returns `true` when `child_session_id` is non-empty and strictly distinct from
    /// `parent_session_id`.
    pub fn has_independent_child_id(&self) -> bool {
        !self.child_session_id.trim().is_empty() && self.child_session_id != self.parent_session_id
    }

    /// Returns `true` iff this forked session's workspace matches `workspace` exactly.
    pub fn matches_workspace(&self, workspace: &WorkspaceFilter) -> bool {
        workspace.matches(&self.cwd)
    }
}

/// Completed, identity-verified result of an ACP `session/fork` operation.
#[derive(Debug, Clone, PartialEq)]
pub struct ForkedSession {
    pub identity: ForkedSessionIdentity,
    pub response: SessionForkResponse,
    pub agent_name: String,
    pub agent_version: String,
    pub protocol_version: u64,
}

impl ForkedSession {
    pub fn parent_session_id(&self) -> &str {
        &self.identity.parent_session_id
    }

    pub fn child_session_id(&self) -> &str {
        &self.identity.child_session_id
    }

    pub fn cwd(&self) -> &str {
        &self.identity.cwd
    }

    pub fn has_independent_child_id(&self) -> bool {
        self.identity.has_independent_child_id()
    }
}

/// Pure in-memory session lineage tracker enforcing independent child identities and collision
/// detection across `session/fork` calls.
#[derive(Debug, Clone, Default)]
pub struct ForkLineageTracker {
    known_sessions: HashMap<String, Option<String>>,
    parent_by_child: HashMap<String, String>,
    children_by_parent: HashMap<String, Vec<String>>,
}

impl ForkLineageTracker {
    pub fn new() -> Self {
        Self::default()
    }

    /// Register an existing session ID (for example from `session/new` or workspace-filtered
    /// `session/list`) so future forks cannot collide with it.
    pub fn register_session(
        &mut self,
        session_id: impl Into<String>,
        cwd: Option<&str>,
    ) -> Result<(), ForkError> {
        let session_id = session_id.into();
        validate_non_empty_input(&session_id, "sessionId")?;
        let normalized_cwd = match cwd {
            Some(path) => Some(WorkspaceFilter::exact(path)?.path().to_string()),
            None => None,
        };
        self.known_sessions.insert(session_id, normalized_cwd);
        Ok(())
    }

    /// Verify that a `session/fork` response yields a fresh child session ID that differs from
    /// the parent and from all previously tracked sessions, then record the parent->child link.
    pub fn verify_and_record_fork(
        &mut self,
        request: &SessionForkRequest,
        response: &SessionForkResponse,
    ) -> Result<ForkedSessionIdentity, ForkError> {
        request.validate()?;
        let normalized_cwd = request.normalized_cwd()?;

        if let Some(Some(parent_cwd)) = self.known_sessions.get(&request.session_id)
            && *parent_cwd != normalized_cwd
        {
            return Err(ForkError::WorkspaceMismatch {
                expected: parent_cwd.clone(),
                actual: normalized_cwd,
            });
        }

        let known_ids: Vec<&str> = self.known_sessions.keys().map(String::as_str).collect();
        let identity =
            response.verify_independent_child(&request.session_id, &normalized_cwd, &known_ids)?;

        self.known_sessions
            .entry(identity.parent_session_id.clone())
            .or_insert_with(|| Some(identity.cwd.clone()));
        self.known_sessions.insert(
            identity.child_session_id.clone(),
            Some(identity.cwd.clone()),
        );
        self.parent_by_child.insert(
            identity.child_session_id.clone(),
            identity.parent_session_id.clone(),
        );
        self.children_by_parent
            .entry(identity.parent_session_id.clone())
            .or_default()
            .push(identity.child_session_id.clone());

        Ok(identity)
    }

    pub fn is_known(&self, session_id: &str) -> bool {
        self.known_sessions.contains_key(session_id)
    }

    pub fn parent_of(&self, child_session_id: &str) -> Option<&str> {
        self.parent_by_child.get(child_session_id).map(String::as_str)
    }

    pub fn children_of(&self, parent_session_id: &str) -> Vec<&str> {
        self.children_by_parent
            .get(parent_session_id)
            .map(|children| children.iter().map(String::as_str).collect())
            .unwrap_or_default()
    }

    pub fn is_independent_pair(&self, parent_session_id: &str, child_session_id: &str) -> bool {
        parent_session_id != child_session_id
            && self.parent_of(child_session_id) == Some(parent_session_id)
    }

    pub fn known_session_ids(&self) -> HashSet<&str> {
        self.known_sessions.keys().map(String::as_str).collect()
    }
}

/// Stateless wrapper executing a typed `session/fork` request over an already-connected
/// [`AcpClient`], enforcing server identity/capability checks, notification drop checks, and
/// independent child identity validation.
pub fn fork_session_with_client(
    client: &mut AcpClient,
    capabilities: &ServerSessionCapabilities,
    expectation: &ForkIdentityExpectation,
    request: &SessionForkRequest,
    known_session_ids: &[&str],
) -> Result<ForkedSession, ForkError> {
    expectation.validate(capabilities)?;
    request.check_capabilities(capabilities)?;
    let params = request.to_params()?;

    // Clear stale buffered notifications so any drop observed is scoped to this request.
    let _ = client.drain_notifications();
    let _ = client.take_dropped_notifications();

    let raw = client.request(METHOD_SESSION_FORK, Some(params))?;
    let dropped = client.take_dropped_notifications();
    if dropped > 0 {
        return Err(ForkError::DroppedNotifications {
            operation: METHOD_SESSION_FORK,
            dropped,
        });
    }

    let response = SessionForkResponse::from_result_json(raw)?;
    let identity =
        response.verify_independent_child(&request.session_id, &request.cwd, known_session_ids)?;

    Ok(ForkedSession {
        identity,
        response,
        agent_name: capabilities.agent_name.clone(),
        agent_version: capabilities.agent_version.clone(),
        protocol_version: capabilities.protocol_version,
    })
}

/// Harness-local wrapper owning an [`AcpClient`] and [`ForkLineageTracker`] for typed
/// `session/fork` operations with identity verification, optional workspace-filtered parent
/// membership checks, and child-ID uniqueness enforcement.
pub struct AcpForkWrapper {
    client: AcpClient,
    capabilities: ServerSessionCapabilities,
    expectation: ForkIdentityExpectation,
    lineage: ForkLineageTracker,
}

impl AcpForkWrapper {
    /// Spawn a local ACP stdio child, validate `initialize` identity/version, and parse
    /// `agentCapabilities.sessionCapabilities`.
    pub fn connect(command: Command, config: AcpConfig) -> Result<Self, ForkError> {
        let expectation = ForkIdentityExpectation {
            protocol_version: config.protocol_version,
            expected_agent_name: config.expected_agent_name.clone(),
            expected_agent_version: config.expected_agent_version.clone(),
        };
        let client = AcpClient::connect(command, config)?;
        Self::from_client_with_expectation(client, expectation)
    }

    /// Wrap an already-connected [`AcpClient`] using the default Antigravity `1.5.31` identity
    /// expectation.
    pub fn from_client(client: AcpClient) -> Result<Self, ForkError> {
        Self::from_client_with_expectation(client, ForkIdentityExpectation::antigravity_1_5_31())
    }

    /// Wrap an already-connected [`AcpClient`] with an explicit [`ForkIdentityExpectation`].
    pub fn from_client_with_expectation(
        client: AcpClient,
        expectation: ForkIdentityExpectation,
    ) -> Result<Self, ForkError> {
        let capabilities =
            ServerSessionCapabilities::from_initialize_result(&client.initialize_result().raw)?;
        Ok(Self {
            client,
            capabilities,
            expectation,
            lineage: ForkLineageTracker::new(),
        })
    }

    pub fn initialize_result(&self) -> &InitializeResult {
        self.client.initialize_result()
    }

    pub fn capabilities(&self) -> &ServerSessionCapabilities {
        &self.capabilities
    }

    pub fn lineage(&self) -> &ForkLineageTracker {
        &self.lineage
    }

    pub fn lineage_mut(&mut self) -> &mut ForkLineageTracker {
        &mut self.lineage
    }

    pub fn client(&self) -> &AcpClient {
        &self.client
    }

    pub fn client_mut(&mut self) -> &mut AcpClient {
        &mut self.client
    }

    /// Register a known session ID (for example after `session/new`) so subsequent forks check
    /// workspace consistency and cannot collide with it.
    pub fn register_session(
        &mut self,
        session_id: impl Into<String>,
        cwd: Option<&str>,
    ) -> Result<(), ForkError> {
        self.lineage.register_session(session_id, cwd)
    }

    /// Execute `session/fork` with full server identity, capability, parameter, notification-drop,
    /// and independent child identity checks.
    pub fn fork(&mut self, request: &SessionForkRequest) -> Result<ForkedSession, ForkError> {
        self.expectation.validate(&self.capabilities)?;
        request.check_capabilities(&self.capabilities)?;
        let params = request.to_params()?;

        // Pre-validate workspace consistency against any previously registered parent session
        // before sending the RPC over the wire.
        let normalized_cwd = request.normalized_cwd()?;
        if let Some(Some(parent_cwd)) = self.lineage.known_sessions.get(&request.session_id)
            && *parent_cwd != normalized_cwd
        {
            return Err(ForkError::WorkspaceMismatch {
                expected: parent_cwd.clone(),
                actual: normalized_cwd,
            });
        }

        let _ = self.client.drain_notifications();
        let _ = self.client.take_dropped_notifications();

        let raw = self.client.request(METHOD_SESSION_FORK, Some(params))?;
        let dropped = self.client.take_dropped_notifications();
        if dropped > 0 {
            return Err(ForkError::DroppedNotifications {
                operation: METHOD_SESSION_FORK,
                dropped,
            });
        }

        let response = SessionForkResponse::from_result_json(raw)?;
        let identity = self.lineage.verify_and_record_fork(request, &response)?;

        Ok(ForkedSession {
            identity,
            response,
            agent_name: self.capabilities.agent_name.clone(),
            agent_version: self.capabilities.agent_version.clone(),
            protocol_version: self.capabilities.protocol_version,
        })
    }

    fn verify_session_in_workspace(
        &mut self,
        workspace: &WorkspaceFilter,
        target_session_id: &str,
    ) -> Result<(), ForkError> {
        const MAX_SESSION_LIST_PAGES: usize = 32;
        let mut seen_cursors = HashSet::new();
        let mut cursor = None;
        for _ in 0..MAX_SESSION_LIST_PAGES {
            let mut list_req = SessionListRequest::for_workspace(workspace.path());
            if let Some(c) = cursor {
                list_req = list_req.with_cursor(c);
            }
            let list_params = list_req.to_params()?;
            let list_raw = self
                .client
                .request(SessionListRequest::METHOD, Some(list_params))?;
            let dropped = self.client.take_dropped_notifications();
            if dropped > 0 {
                return Err(ForkError::DroppedNotifications {
                    operation: SessionListRequest::METHOD,
                    dropped,
                });
            }
            let list_response = SessionListResponse::from_json(list_raw)?;
            let filtered = list_response.filter_workspace(workspace);

            let mut found = false;
            for session in &filtered.sessions {
                self.lineage
                    .register_session(session.session_id.clone(), Some(&session.cwd))?;
                if session.session_id == target_session_id {
                    found = true;
                }
            }

            if found {
                return Ok(());
            }

            match filtered.next_cursor {
                None => {
                    return Err(ForkError::ParentNotFoundInWorkspace {
                        parent_session_id: target_session_id.to_string(),
                        workspace: workspace.path().to_string(),
                    });
                }
                Some(next) if seen_cursors.insert(next.clone()) => cursor = Some(next),
                _ => {
                    return Err(ForkError::InvalidMessage(
                        "repeated ACP session/list cursor".into(),
                    ));
                }
            }
        }
        Err(ForkError::InvalidMessage(format!(
            "ACP session/list search exceeded {MAX_SESSION_LIST_PAGES}-page limit"
        )))
    }

    /// Verify that `request.session_id` exists in `workspace` via workspace-filtered
    /// `session/list` before executing `session/fork`.
    ///
    /// Antigravity `session/list` can include sessions from unrelated workspaces; this method
    /// filters locally with `workspace` and fails closed with
    /// [`ForkError::ParentNotFoundInWorkspace`] if the parent is absent or belongs to another
    /// workspace.
    pub fn fork_verified_in_workspace(
        &mut self,
        request: &SessionForkRequest,
        workspace: &WorkspaceFilter,
    ) -> Result<ForkedSession, ForkError> {
        self.expectation.validate(&self.capabilities)?;
        request.check_capabilities(&self.capabilities)?;
        self.capabilities.require(SessionCapability::List)?;

        let normalized_cwd = request.normalized_cwd()?;
        if !workspace.matches(&normalized_cwd) {
            return Err(ForkError::WorkspaceMismatch {
                expected: workspace.path().to_string(),
                actual: normalized_cwd,
            });
        }

        self.verify_session_in_workspace(workspace, &request.session_id)?;
        self.fork(request)
    }

    /// Verify that `root_session_id` exists in `workspace` via workspace-filtered `session/list`
    /// before executing `session/fork` on a caller-verified completed child `request.session_id`.
    pub fn fork_verified_child_in_workspace(
        &mut self,
        request: &SessionForkRequest,
        workspace: &WorkspaceFilter,
        root_session_id: &str,
    ) -> Result<ForkedSession, ForkError> {
        self.expectation.validate(&self.capabilities)?;
        request.check_capabilities(&self.capabilities)?;
        self.capabilities.require(SessionCapability::List)?;
        validate_non_empty_input(root_session_id, "rootSessionId")?;

        let normalized_cwd = request.normalized_cwd()?;
        if !workspace.matches(&normalized_cwd) {
            return Err(ForkError::WorkspaceMismatch {
                expected: workspace.path().to_string(),
                actual: normalized_cwd,
            });
        }
        if request.session_id == root_session_id {
            return Err(ForkError::InvalidInput(
                "child sessionId cannot equal root sessionId".into(),
            ));
        }

        self.verify_session_in_workspace(workspace, root_session_id)?;
        self.lineage
            .register_session(request.session_id.clone(), Some(workspace.path()))?;
        self.fork(request)
    }

    /// Cleanly shut down the underlying ACP stdio child process.
    pub fn shutdown(self) -> Result<ExitStatus, ForkError> {
        Ok(self.client.shutdown()?)
    }
}

fn validate_non_empty_input(value: &str, field: &str) -> Result<(), AcpSessionError> {
    if value.trim().is_empty() {
        return Err(AcpSessionError::InvalidInput(format!(
            "`{field}` must be a non-empty string"
        )));
    }
    Ok(())
}

fn validate_mcp_servers(servers: &[Value]) -> Result<(), AcpSessionError> {
    for (idx, server) in servers.iter().enumerate() {
        if !server.is_object() {
            return Err(AcpSessionError::InvalidInput(format!(
                "`mcpServers[{idx}]` must be a JSON object"
            )));
        }
    }
    Ok(())
}

fn required_non_empty_string(
    obj: &Map<String, Value>,
    key: &str,
    context: &str,
) -> Result<String, AcpSessionError> {
    let value = obj.get(key).and_then(Value::as_str).ok_or_else(|| {
        AcpSessionError::InvalidMessage(format!("{context} missing string field `{key}`"))
    })?;
    if value.trim().is_empty() {
        return Err(AcpSessionError::InvalidMessage(format!(
            "{context} field `{key}` must not be empty"
        )));
    }
    Ok(value.to_string())
}
