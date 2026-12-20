//! Pure typed ACP v1 session protocol models, request builders, response validators,
//! exact workspace filtering, and `session/load` replay handling for Antigravity CLI (`1.5.31`).
//!
//! This module contains no transport, subprocess, filesystem, or network I/O. It is designed
//! to compose directly with a sibling JSON-RPC 2.0 stdio ACP client (`agy acp`).
//!
//! # Scope and Guarantees
//! - Wire format: JSON-RPC 2.0 objects (`"jsonrpc": "2.0"`), matching ACP protocol version `1`.
//! - Target server identity observed in probe: `Antigravity ACP Server` `1.5.31` advertising
//!   `agentCapabilities.sessionCapabilities` (`list`, `load`, `resume`, `close`,
//!   `additionalDirectories`, `fork`).
//! - `session/list` on Antigravity can return sessions from unrelated workspaces; callers must
//!   apply [`WorkspaceFilter`] locally for exact workspace matching.
//! - `session/load` replays stored history via `session/update` notifications (such as
//!   `agent_message_chunk`) before returning its result, while `session/resume` resumes by ID
//!   without replaying history.
//! - No live TUI synchrony guarantee: ACP session state and replayed updates reflect the ACP
//!   server's stored view only.

use serde_json::{Map, Value, json};
use std::fmt;

/// ACP protocol version supported by Antigravity CLI `1.5.31`.
pub const ACP_PROTOCOL_VERSION: u64 = 1;

/// Target Antigravity CLI revision observed in the ACP probe.
pub const TARGET_ANTIGRAVITY_REVISION: &str = env!("ANTIGRAVITY_REVISION");

/// Expected `agentInfo.name` reported by `agy acp` during `initialize`.
pub const TARGET_ANTIGRAVITY_AGENT_NAME: &str = "Antigravity ACP Server";

/// JSON-RPC 2.0 protocol version string.
pub const JSONRPC_VERSION: &str = "2.0";

/// JSON-RPC method name for `session/new`.
pub const METHOD_SESSION_NEW: &str = "session/new";

/// JSON-RPC method name for `session/list`.
pub const METHOD_SESSION_LIST: &str = "session/list";

/// JSON-RPC method name for `session/load`.
pub const METHOD_SESSION_LOAD: &str = "session/load";

/// JSON-RPC method name for `session/resume`.
pub const METHOD_SESSION_RESUME: &str = "session/resume";

/// JSON-RPC method name for `session/close`.
pub const METHOD_SESSION_CLOSE: &str = "session/close";

/// JSON-RPC notification method name for `session/update`.
pub const METHOD_SESSION_UPDATE: &str = "session/update";

/// Default upper bound on replayed `session/update` notifications retained per `session/load`.
pub const DEFAULT_MAX_REPLAY_UPDATES: usize = 65_536;

/// Errors produced by pure ACP session request construction, response validation,
/// capability gating, workspace filtering, or replay handling.
#[derive(Debug, Clone, PartialEq)]
pub enum AcpSessionError {
    /// Caller supplied an invalid request parameter (empty ID, relative/traversal path, etc.).
    InvalidInput(String),
    /// Server response or notification violated the expected JSON-RPC 2.0 / ACP schema.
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
    /// Received a notification method other than `session/update`.
    UnexpectedMethod { expected: String, actual: String },
    /// Received a `session/update` or response for a different `sessionId`.
    SessionIdMismatch { expected: String, actual: String },
    /// `session/load` replay exceeded the configured update bound.
    ReplayLimitExceeded { limit: usize },
}

impl fmt::Display for AcpSessionError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidInput(msg) => write!(f, "invalid ACP session input: {msg}"),
            Self::InvalidMessage(msg) => write!(f, "invalid ACP session message: {msg}"),
            Self::ResponseIdMismatch { expected, actual } => match actual {
                Some(actual) => write!(
                    f,
                    "JSON-RPC response id mismatch: expected {expected}, got {actual}"
                ),
                None => write!(f, "JSON-RPC response missing id (expected {expected})"),
            },
            Self::Rpc(err) => write!(f, "{err}"),
            Self::UnsupportedCapability(cap) => {
                write!(
                    f,
                    "ACP server does not advertise capability `{}`",
                    cap.as_str()
                )
            }
            Self::UnexpectedMethod { expected, actual } => {
                write!(
                    f,
                    "unexpected JSON-RPC method: expected `{expected}`, got `{actual}`"
                )
            }
            Self::SessionIdMismatch { expected, actual } => write!(
                f,
                "ACP sessionId mismatch: expected `{expected}`, got `{actual}`"
            ),
            Self::ReplayLimitExceeded { limit } => {
                write!(f, "ACP session replay exceeded maximum of {limit} updates")
            }
        }
    }
}

impl std::error::Error for AcpSessionError {}

/// JSON-RPC 2.0 request/response identifier.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum JsonRpcId {
    Integer(i64),
    String(String),
}

impl JsonRpcId {
    pub fn to_json(&self) -> Value {
        match self {
            Self::Integer(n) => Value::from(*n),
            Self::String(s) => Value::String(s.clone()),
        }
    }

    pub fn from_json(value: &Value) -> Option<Self> {
        match value {
            Value::Number(n) => n.as_i64().map(Self::Integer),
            Value::String(s) if !s.trim().is_empty() => Some(Self::String(s.clone())),
            _ => None,
        }
    }
}

impl fmt::Display for JsonRpcId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Integer(n) => write!(f, "{n}"),
            Self::String(s) => f.write_str(s),
        }
    }
}

/// JSON-RPC 2.0 error payload.
#[derive(Debug, Clone, PartialEq)]
pub struct JsonRpcError {
    pub code: i64,
    pub message: String,
    pub data: Option<Value>,
}

impl JsonRpcError {
    pub fn from_json(value: &Value) -> Result<Self, AcpSessionError> {
        let obj = value.as_object().ok_or_else(|| {
            AcpSessionError::InvalidMessage("JSON-RPC error must be an object".into())
        })?;
        let code = obj.get("code").and_then(Value::as_i64).ok_or_else(|| {
            AcpSessionError::InvalidMessage("JSON-RPC error missing integer `code`".into())
        })?;
        let message = obj
            .get("message")
            .and_then(Value::as_str)
            .ok_or_else(|| {
                AcpSessionError::InvalidMessage("JSON-RPC error missing string `message`".into())
            })?
            .to_string();
        let data = obj.get("data").cloned();
        Ok(Self {
            code,
            message,
            data,
        })
    }
}

impl fmt::Display for JsonRpcError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "JSON-RPC error {}: {}", self.code, self.message)
    }
}

/// Typed ACP response parser.
pub trait AcpResponse: Sized {
    fn from_json(value: Value) -> Result<Self, AcpSessionError>;
}

/// Typed ACP request definition ready for integration with a JSON-RPC 2.0 stdio client.
pub trait AcpRequest {
    type Response: AcpResponse;
    const METHOD: &'static str;
    const CAPABILITY: SessionCapability;

    /// Validate all request fields before serialization.
    fn validate(&self) -> Result<(), AcpSessionError>;

    /// Validate and serialize the JSON-RPC `params` object.
    fn to_params(&self) -> Result<Value, AcpSessionError>;
}

/// Build a full JSON-RPC 2.0 request envelope for a typed ACP session request.
pub fn build_jsonrpc_request<R: AcpRequest>(
    id: JsonRpcId,
    request: &R,
) -> Result<Value, AcpSessionError> {
    if let JsonRpcId::String(ref s) = id
        && s.trim().is_empty()
    {
        return Err(AcpSessionError::InvalidInput(
            "JSON-RPC request `id` string must not be empty".into(),
        ));
    }
    let params = request.to_params()?;
    Ok(json!({
        "jsonrpc": JSONRPC_VERSION,
        "id": id.to_json(),
        "method": R::METHOD,
        "params": params,
    }))
}

/// Validate a JSON-RPC 2.0 response envelope against `expected_id` and parse its typed `result`.
pub fn parse_jsonrpc_response<R: AcpResponse>(
    expected_id: &JsonRpcId,
    envelope: Value,
) -> Result<R, AcpSessionError> {
    let mut obj = match envelope {
        Value::Object(map) => map,
        _ => {
            return Err(AcpSessionError::InvalidMessage(
                "JSON-RPC response envelope must be an object".into(),
            ));
        }
    };

    validate_jsonrpc_version(&obj)?;
    if obj.contains_key("method") {
        return Err(AcpSessionError::InvalidMessage(
            "JSON-RPC response must not contain `method`".into(),
        ));
    }

    let actual_id = match obj.get("id") {
        Some(raw_id) => Some(JsonRpcId::from_json(raw_id).ok_or_else(|| {
            AcpSessionError::InvalidMessage(
                "JSON-RPC response `id` must be an integer or string".into(),
            )
        })?),
        None => None,
    };
    if actual_id.as_ref() != Some(expected_id) {
        return Err(AcpSessionError::ResponseIdMismatch {
            expected: expected_id.clone(),
            actual: actual_id,
        });
    }

    let has_result = obj.contains_key("result");
    let has_error = obj.contains_key("error");
    match (has_result, has_error) {
        (true, true) => Err(AcpSessionError::InvalidMessage(
            "JSON-RPC response cannot contain both `result` and `error`".into(),
        )),
        (false, false) => Err(AcpSessionError::InvalidMessage(
            "JSON-RPC response must contain either `result` or `error`".into(),
        )),
        (false, true) => {
            let err_val = obj.remove("error").expect("checked contains_key");
            Err(AcpSessionError::Rpc(JsonRpcError::from_json(&err_val)?))
        }
        (true, false) => {
            let result = obj.remove("result").expect("checked contains_key");
            R::from_json(result)
        }
    }
}

/// Session capability flags advertised by `initialize.agentCapabilities.sessionCapabilities`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum SessionCapability {
    New,
    List,
    Load,
    Resume,
    Close,
    Fork,
    AdditionalDirectories,
}

impl SessionCapability {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::New => "session/new",
            Self::List => "sessionCapabilities.list",
            Self::Load => "sessionCapabilities.load",
            Self::Resume => "sessionCapabilities.resume",
            Self::Close => "sessionCapabilities.close",
            Self::Fork => "sessionCapabilities.fork",
            Self::AdditionalDirectories => "sessionCapabilities.additionalDirectories",
        }
    }
}

/// Parsed `initialize` session capability surface from an ACP server.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ServerSessionCapabilities {
    pub protocol_version: u64,
    pub agent_name: String,
    pub agent_version: String,
    pub list: bool,
    pub load: bool,
    pub resume: bool,
    pub close: bool,
    pub fork: bool,
    pub additional_directories: bool,
}

impl ServerSessionCapabilities {
    /// Parse and validate session capabilities from an ACP `initialize` result object.
    pub fn from_initialize_result(value: &Value) -> Result<Self, AcpSessionError> {
        let obj = value.as_object().ok_or_else(|| {
            AcpSessionError::InvalidMessage("initialize result must be an object".into())
        })?;

        let protocol_version = obj
            .get("protocolVersion")
            .and_then(Value::as_u64)
            .ok_or_else(|| {
                AcpSessionError::InvalidMessage(
                    "initialize result missing unsigned integer `protocolVersion`".into(),
                )
            })?;
        if protocol_version != ACP_PROTOCOL_VERSION {
            return Err(AcpSessionError::InvalidMessage(format!(
                "unsupported ACP protocolVersion {protocol_version}; expected {ACP_PROTOCOL_VERSION}"
            )));
        }

        let agent_info = obj
            .get("agentInfo")
            .and_then(Value::as_object)
            .ok_or_else(|| {
                AcpSessionError::InvalidMessage(
                    "initialize result missing object `agentInfo`".into(),
                )
            })?;
        let agent_name = required_non_empty_string(agent_info, "name", "agentInfo")?;
        let agent_version = required_non_empty_string(agent_info, "version", "agentInfo")?;

        let agent_caps = match obj.get("agentCapabilities") {
            Some(Value::Object(map)) => Some(map),
            Some(Value::Null) | None => None,
            Some(_) => {
                return Err(AcpSessionError::InvalidMessage(
                    "`agentCapabilities` must be an object".into(),
                ));
            }
        };

        let load_session_flag = match agent_caps.and_then(|c| c.get("loadSession")) {
            Some(Value::Bool(b)) => *b,
            Some(Value::Null) | None => false,
            Some(_) => {
                return Err(AcpSessionError::InvalidMessage(
                    "`agentCapabilities.loadSession` must be a boolean".into(),
                ));
            }
        };

        let session_caps = match agent_caps.and_then(|c| c.get("sessionCapabilities")) {
            Some(Value::Object(map)) => Some(map),
            Some(Value::Null) | None => None,
            Some(_) => {
                return Err(AcpSessionError::InvalidMessage(
                    "`agentCapabilities.sessionCapabilities` must be an object".into(),
                ));
            }
        };

        let cap_enabled = |key: &str| -> Result<bool, AcpSessionError> {
            match session_caps.and_then(|m| m.get(key)) {
                Some(Value::Object(_)) => Ok(true),
                Some(Value::Null) | None => Ok(false),
                Some(_) => Err(AcpSessionError::InvalidMessage(format!(
                    "`agentCapabilities.sessionCapabilities.{key}` must be an object or null"
                ))),
            }
        };

        Ok(Self {
            protocol_version,
            agent_name,
            agent_version,
            list: cap_enabled("list")?,
            load: load_session_flag || cap_enabled("load")?,
            resume: cap_enabled("resume")?,
            close: cap_enabled("close")?,
            fork: cap_enabled("fork")?,
            additional_directories: cap_enabled("additionalDirectories")?,
        })
    }

    /// Returns whether the server advertises the given session capability.
    pub fn supports(&self, capability: SessionCapability) -> bool {
        match capability {
            SessionCapability::New => true,
            SessionCapability::List => self.list,
            SessionCapability::Load => self.load,
            SessionCapability::Resume => self.resume,
            SessionCapability::Close => self.close,
            SessionCapability::Fork => self.fork,
            SessionCapability::AdditionalDirectories => self.additional_directories,
        }
    }

    /// Fail closed if the server does not advertise `capability`.
    pub fn require(&self, capability: SessionCapability) -> Result<(), AcpSessionError> {
        if self.supports(capability) {
            Ok(())
        } else {
            Err(AcpSessionError::UnsupportedCapability(capability))
        }
    }

    /// Returns `true` if `agentInfo` matches the target Antigravity ACP Server revision (`1.5.31`).
    pub fn is_target_antigravity(&self) -> bool {
        self.protocol_version == ACP_PROTOCOL_VERSION
            && self.agent_name == TARGET_ANTIGRAVITY_AGENT_NAME
            && self.agent_version == TARGET_ANTIGRAVITY_REVISION
    }
}

/// Exact workspace path matcher for filtering `session/list` results locally.
///
/// Performs pure lexical normalization (strips redundant `/` and `.` segments) without
/// touching the host filesystem, and rejects relative paths, NUL bytes, and `..` traversal
/// segments. Never performs prefix matching.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct WorkspaceFilter {
    normalized: String,
}

impl WorkspaceFilter {
    /// Construct an exact workspace filter from an absolute workspace path.
    pub fn exact(path: impl AsRef<str>) -> Result<Self, AcpSessionError> {
        let normalized = normalize_absolute_path(path.as_ref(), "workspace")?;
        Ok(Self { normalized })
    }

    /// Normalized absolute workspace path used for exact equality comparison.
    pub fn path(&self) -> &str {
        &self.normalized
    }

    /// Returns `true` iff `candidate_cwd` is a valid absolute path (without `..` or NUL)
    /// that lexically normalizes to the exact same path as this filter.
    pub fn matches(&self, candidate_cwd: &str) -> bool {
        normalize_absolute_path(candidate_cwd, "cwd")
            .map(|norm| norm == self.normalized)
            .unwrap_or(false)
    }
}

/// A selectable session mode reported in `modes.availableModes`.
#[derive(Debug, Clone, PartialEq)]
pub struct SessionMode {
    pub id: String,
    pub name: String,
    pub description: Option<String>,
    pub meta: Option<Map<String, Value>>,
}

impl SessionMode {
    fn from_json(value: &Value) -> Result<Self, AcpSessionError> {
        let obj = value.as_object().ok_or_else(|| {
            AcpSessionError::InvalidMessage("session mode entry must be an object".into())
        })?;
        Ok(Self {
            id: required_non_empty_string(obj, "id", "session mode")?,
            name: required_non_empty_string(obj, "name", "session mode")?,
            description: optional_string(obj, "description", "session mode")?,
            meta: optional_meta(obj, "session mode")?,
        })
    }
}

/// Active and available modes for an ACP session (`modes`).
#[derive(Debug, Clone, PartialEq)]
pub struct SessionModeState {
    pub current_mode_id: String,
    pub available_modes: Vec<SessionMode>,
}

impl SessionModeState {
    fn from_json(value: &Value) -> Result<Self, AcpSessionError> {
        let obj = value
            .as_object()
            .ok_or_else(|| AcpSessionError::InvalidMessage("`modes` must be an object".into()))?;
        let current_mode_id = required_non_empty_string(obj, "currentModeId", "modes")?;
        let raw_modes = obj
            .get("availableModes")
            .and_then(Value::as_array)
            .ok_or_else(|| {
                AcpSessionError::InvalidMessage("`modes.availableModes` must be an array".into())
            })?;
        let mut available_modes = Vec::with_capacity(raw_modes.len());
        for entry in raw_modes {
            available_modes.push(SessionMode::from_json(entry)?);
        }
        Ok(Self {
            current_mode_id,
            available_modes,
        })
    }
}

/// A selectable model reported in `models.availableModels`.
#[derive(Debug, Clone, PartialEq)]
pub struct SessionModelInfo {
    pub model_id: String,
    pub name: String,
    pub description: Option<String>,
    pub meta: Option<Map<String, Value>>,
}

impl SessionModelInfo {
    fn from_json(value: &Value) -> Result<Self, AcpSessionError> {
        let obj = value.as_object().ok_or_else(|| {
            AcpSessionError::InvalidMessage("session model entry must be an object".into())
        })?;
        Ok(Self {
            model_id: required_non_empty_string(obj, "modelId", "session model")?,
            name: required_non_empty_string(obj, "name", "session model")?,
            description: optional_string(obj, "description", "session model")?,
            meta: optional_meta(obj, "session model")?,
        })
    }
}

/// Active and available models for an ACP session (`models`).
#[derive(Debug, Clone, PartialEq)]
pub struct SessionModelState {
    pub current_model_id: String,
    pub available_models: Vec<SessionModelInfo>,
}

impl SessionModelState {
    fn from_json(value: &Value) -> Result<Self, AcpSessionError> {
        let obj = value
            .as_object()
            .ok_or_else(|| AcpSessionError::InvalidMessage("`models` must be an object".into()))?;
        let current_model_id = required_non_empty_string(obj, "currentModelId", "models")?;
        let raw_models = obj
            .get("availableModels")
            .and_then(Value::as_array)
            .ok_or_else(|| {
                AcpSessionError::InvalidMessage("`models.availableModels` must be an array".into())
            })?;
        let mut available_models = Vec::with_capacity(raw_models.len());
        for entry in raw_models {
            available_models.push(SessionModelInfo::from_json(entry)?);
        }
        Ok(Self {
            current_model_id,
            available_models,
        })
    }
}

/// Typed session configuration option reported in `configOptions`.
#[derive(Debug, Clone, PartialEq)]
pub struct SessionConfigOption {
    pub id: String,
    pub name: String,
    pub description: Option<String>,
    pub category: Option<String>,
    pub option_type: Option<String>,
    pub current_value: Option<Value>,
    pub options: Option<Value>,
    pub meta: Option<Map<String, Value>>,
}

impl SessionConfigOption {
    pub(crate) fn from_json(value: &Value) -> Result<Self, AcpSessionError> {
        let obj = value.as_object().ok_or_else(|| {
            AcpSessionError::InvalidMessage("configOption entry must be an object".into())
        })?;
        Ok(Self {
            id: required_non_empty_string(obj, "id", "configOption")?,
            name: required_non_empty_string(obj, "name", "configOption")?,
            description: optional_string(obj, "description", "configOption")?,
            category: optional_string(obj, "category", "configOption")?,
            option_type: optional_string(obj, "type", "configOption")?,
            current_value: obj.get("currentValue").cloned(),
            options: obj.get("options").cloned(),
            meta: optional_meta(obj, "configOption")?,
        })
    }
}

/// Request parameters for `session/new`.
#[derive(Debug, Clone, PartialEq)]
pub struct SessionNewRequest {
    pub cwd: String,
    pub mcp_servers: Vec<Value>,
    pub additional_directories: Vec<String>,
    pub meta: Option<Map<String, Value>>,
}

impl SessionNewRequest {
    /// Create a `session/new` request with explicit workspace `cwd` and empty `mcpServers: []`.
    pub fn new(cwd: impl Into<String>) -> Self {
        Self {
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
}

/// Validated response payload for `session/new`.
#[derive(Debug, Clone, PartialEq)]
pub struct SessionNewResponse {
    pub session_id: String,
    pub models: Option<SessionModelState>,
    pub modes: Option<SessionModeState>,
    pub config_options: Option<Vec<SessionConfigOption>>,
    pub meta: Option<Map<String, Value>>,
    pub raw: Value,
}

impl AcpResponse for SessionNewResponse {
    fn from_json(value: Value) -> Result<Self, AcpSessionError> {
        let obj = value.as_object().ok_or_else(|| {
            AcpSessionError::InvalidMessage("session/new result must be an object".into())
        })?;
        let session_id = required_non_empty_string(obj, "sessionId", METHOD_SESSION_NEW)?;
        let models = optional_models(obj)?;
        let modes = optional_modes(obj)?;
        let config_options = optional_config_options(obj)?;
        let meta = optional_meta(obj, METHOD_SESSION_NEW)?;
        Ok(Self {
            session_id,
            models,
            modes,
            config_options,
            meta,
            raw: value,
        })
    }
}

impl AcpRequest for SessionNewRequest {
    type Response = SessionNewResponse;
    const METHOD: &'static str = METHOD_SESSION_NEW;
    const CAPABILITY: SessionCapability = SessionCapability::New;

    fn validate(&self) -> Result<(), AcpSessionError> {
        let _ = normalize_absolute_path(&self.cwd, "cwd")?;
        validate_mcp_servers(&self.mcp_servers)?;
        for dir in &self.additional_directories {
            let _ = normalize_absolute_path(dir, "additionalDirectories")?;
        }
        Ok(())
    }

    fn to_params(&self) -> Result<Value, AcpSessionError> {
        self.validate()?;
        let mut map = Map::new();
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

/// Request parameters for `session/list`.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct SessionListRequest {
    pub cwd: Option<String>,
    pub cursor: Option<String>,
    pub meta: Option<Map<String, Value>>,
}

impl SessionListRequest {
    pub fn all() -> Self {
        Self::default()
    }

    pub fn for_workspace(cwd: impl Into<String>) -> Self {
        Self {
            cwd: Some(cwd.into()),
            cursor: None,
            meta: None,
        }
    }

    pub fn with_cursor(mut self, cursor: impl Into<String>) -> Self {
        self.cursor = Some(cursor.into());
        self
    }

    pub fn with_meta(mut self, meta: Map<String, Value>) -> Self {
        self.meta = Some(meta);
        self
    }
}

/// Metadata for a single stored session returned by `session/list`.
#[derive(Debug, Clone, PartialEq)]
pub struct SessionInfo {
    pub session_id: String,
    pub cwd: String,
    pub title: Option<String>,
    pub updated_at: Option<String>,
    pub meta: Option<Map<String, Value>>,
    pub raw: Value,
}

impl SessionInfo {
    fn from_json(value: &Value) -> Result<Self, AcpSessionError> {
        let obj = value.as_object().ok_or_else(|| {
            AcpSessionError::InvalidMessage("session/list entry must be an object".into())
        })?;
        Ok(Self {
            session_id: required_non_empty_string(obj, "sessionId", "session/list entry")?,
            cwd: required_non_empty_string(obj, "cwd", "session/list entry")?,
            title: optional_string(obj, "title", "session/list entry")?,
            updated_at: optional_string(obj, "updatedAt", "session/list entry")?,
            meta: optional_meta(obj, "session/list entry")?,
            raw: value.clone(),
        })
    }
}

/// Workspace-filtered view of a `session/list` response.
#[derive(Debug, Clone, PartialEq)]
pub struct FilteredSessionList {
    pub workspace: String,
    pub sessions: Vec<SessionInfo>,
    pub excluded_count: usize,
    pub next_cursor: Option<String>,
    pub meta: Option<Map<String, Value>>,
}

/// Validated response payload for `session/list`.
#[derive(Debug, Clone, PartialEq)]
pub struct SessionListResponse {
    pub sessions: Vec<SessionInfo>,
    pub next_cursor: Option<String>,
    pub meta: Option<Map<String, Value>>,
}

impl SessionListResponse {
    /// Filter sessions locally to those matching `workspace` exactly.
    ///
    /// Preserves server order among matching sessions, records the number of excluded
    /// unrelated-workspace sessions, and retains `next_cursor` for pagination.
    pub fn filter_workspace(&self, workspace: &WorkspaceFilter) -> FilteredSessionList {
        let mut matched = Vec::new();
        let mut excluded_count = 0usize;
        for session in &self.sessions {
            if workspace.matches(&session.cwd) {
                matched.push(session.clone());
            } else {
                excluded_count += 1;
            }
        }
        FilteredSessionList {
            workspace: workspace.path().to_string(),
            sessions: matched,
            excluded_count,
            next_cursor: self.next_cursor.clone(),
            meta: self.meta.clone(),
        }
    }

    /// Look up a session by exact `session_id` restricted to `workspace`.
    pub fn find_in_workspace(
        &self,
        session_id: &str,
        workspace: &WorkspaceFilter,
    ) -> Option<&SessionInfo> {
        self.sessions
            .iter()
            .find(|s| s.session_id == session_id && workspace.matches(&s.cwd))
    }
}

impl AcpResponse for SessionListResponse {
    fn from_json(value: Value) -> Result<Self, AcpSessionError> {
        let obj = value.as_object().ok_or_else(|| {
            AcpSessionError::InvalidMessage("session/list result must be an object".into())
        })?;
        let raw_sessions = obj
            .get("sessions")
            .and_then(Value::as_array)
            .ok_or_else(|| {
                AcpSessionError::InvalidMessage(
                    "session/list result missing `sessions` array".into(),
                )
            })?;
        let mut sessions = Vec::with_capacity(raw_sessions.len());
        for entry in raw_sessions {
            sessions.push(SessionInfo::from_json(entry)?);
        }
        let next_cursor = optional_non_empty_string(obj, "nextCursor", METHOD_SESSION_LIST)?;
        let meta = optional_meta(obj, METHOD_SESSION_LIST)?;
        Ok(Self {
            sessions,
            next_cursor,
            meta,
        })
    }
}

impl AcpRequest for SessionListRequest {
    type Response = SessionListResponse;
    const METHOD: &'static str = METHOD_SESSION_LIST;
    const CAPABILITY: SessionCapability = SessionCapability::List;

    fn validate(&self) -> Result<(), AcpSessionError> {
        if let Some(cwd) = &self.cwd {
            let _ = normalize_absolute_path(cwd, "cwd")?;
        }
        if let Some(cursor) = &self.cursor {
            validate_non_empty_input(cursor, "cursor")?;
        }
        Ok(())
    }

    fn to_params(&self) -> Result<Value, AcpSessionError> {
        self.validate()?;
        let mut map = Map::new();
        if let Some(cwd) = &self.cwd {
            map.insert("cwd".into(), Value::String(cwd.clone()));
        }
        if let Some(cursor) = &self.cursor {
            map.insert("cursor".into(), Value::String(cursor.clone()));
        }
        if let Some(meta) = &self.meta {
            map.insert("_meta".into(), Value::Object(meta.clone()));
        }
        Ok(Value::Object(map))
    }
}

/// Request parameters for `session/load` (loads a session by ID and replays `session/update` history).
#[derive(Debug, Clone, PartialEq)]
pub struct SessionLoadRequest {
    pub session_id: String,
    pub cwd: String,
    pub mcp_servers: Vec<Value>,
    pub meta: Option<Map<String, Value>>,
}

impl SessionLoadRequest {
    pub fn new(session_id: impl Into<String>, cwd: impl Into<String>) -> Self {
        Self {
            session_id: session_id.into(),
            cwd: cwd.into(),
            mcp_servers: Vec::new(),
            meta: None,
        }
    }

    pub fn with_mcp_servers(mut self, mcp_servers: Vec<Value>) -> Self {
        self.mcp_servers = mcp_servers;
        self
    }

    pub fn with_meta(mut self, meta: Map<String, Value>) -> Self {
        self.meta = Some(meta);
        self
    }
}

/// Validated response payload for `session/load`.
#[derive(Debug, Clone, PartialEq)]
pub struct SessionLoadResponse {
    pub session_id: Option<String>,
    pub models: Option<SessionModelState>,
    pub modes: Option<SessionModeState>,
    pub config_options: Option<Vec<SessionConfigOption>>,
    pub meta: Option<Map<String, Value>>,
    pub raw: Value,
}

impl SessionLoadResponse {
    /// Verify that if the server echoed `sessionId`, it matches `expected_session_id`.
    pub fn verify_session_id(&self, expected_session_id: &str) -> Result<(), AcpSessionError> {
        if let Some(actual) = &self.session_id
            && actual != expected_session_id
        {
            return Err(AcpSessionError::SessionIdMismatch {
                expected: expected_session_id.to_string(),
                actual: actual.clone(),
            });
        }
        Ok(())
    }
}

impl AcpResponse for SessionLoadResponse {
    fn from_json(value: Value) -> Result<Self, AcpSessionError> {
        let obj = value.as_object().ok_or_else(|| {
            AcpSessionError::InvalidMessage("session/load result must be an object".into())
        })?;
        Ok(Self {
            session_id: optional_non_empty_string(obj, "sessionId", METHOD_SESSION_LOAD)?,
            models: optional_models(obj)?,
            modes: optional_modes(obj)?,
            config_options: optional_config_options(obj)?,
            meta: optional_meta(obj, METHOD_SESSION_LOAD)?,
            raw: value,
        })
    }
}

impl AcpRequest for SessionLoadRequest {
    type Response = SessionLoadResponse;
    const METHOD: &'static str = METHOD_SESSION_LOAD;
    const CAPABILITY: SessionCapability = SessionCapability::Load;

    fn validate(&self) -> Result<(), AcpSessionError> {
        validate_non_empty_input(&self.session_id, "sessionId")?;
        let _ = normalize_absolute_path(&self.cwd, "cwd")?;
        validate_mcp_servers(&self.mcp_servers)?;
        Ok(())
    }

    fn to_params(&self) -> Result<Value, AcpSessionError> {
        self.validate()?;
        let mut map = Map::new();
        map.insert("sessionId".into(), Value::String(self.session_id.clone()));
        map.insert("cwd".into(), Value::String(self.cwd.clone()));
        map.insert("mcpServers".into(), Value::Array(self.mcp_servers.clone()));
        if let Some(meta) = &self.meta {
            map.insert("_meta".into(), Value::Object(meta.clone()));
        }
        Ok(Value::Object(map))
    }
}

/// Request parameters for `session/resume` (resumes a session by ID without replaying history).
#[derive(Debug, Clone, PartialEq)]
pub struct SessionResumeRequest {
    pub session_id: String,
    pub cwd: String,
    pub mcp_servers: Vec<Value>,
    pub meta: Option<Map<String, Value>>,
}

impl SessionResumeRequest {
    pub fn new(session_id: impl Into<String>, cwd: impl Into<String>) -> Self {
        Self {
            session_id: session_id.into(),
            cwd: cwd.into(),
            mcp_servers: Vec::new(),
            meta: None,
        }
    }

    pub fn with_mcp_servers(mut self, mcp_servers: Vec<Value>) -> Self {
        self.mcp_servers = mcp_servers;
        self
    }

    pub fn with_meta(mut self, meta: Map<String, Value>) -> Self {
        self.meta = Some(meta);
        self
    }
}

/// Validated response payload for `session/resume`.
#[derive(Debug, Clone, PartialEq)]
pub struct SessionResumeResponse {
    pub session_id: Option<String>,
    pub models: Option<SessionModelState>,
    pub modes: Option<SessionModeState>,
    pub config_options: Option<Vec<SessionConfigOption>>,
    pub meta: Option<Map<String, Value>>,
    pub raw: Value,
}

impl SessionResumeResponse {
    /// Verify that if the server echoed `sessionId`, it matches `expected_session_id`.
    pub fn verify_session_id(&self, expected_session_id: &str) -> Result<(), AcpSessionError> {
        if let Some(actual) = &self.session_id
            && actual != expected_session_id
        {
            return Err(AcpSessionError::SessionIdMismatch {
                expected: expected_session_id.to_string(),
                actual: actual.clone(),
            });
        }
        Ok(())
    }
}

impl AcpResponse for SessionResumeResponse {
    fn from_json(value: Value) -> Result<Self, AcpSessionError> {
        let obj = value.as_object().ok_or_else(|| {
            AcpSessionError::InvalidMessage("session/resume result must be an object".into())
        })?;
        let session_id = optional_non_empty_string(obj, "sessionId", METHOD_SESSION_RESUME)?;
        let models = optional_models(obj)?;
        let modes = optional_modes(obj)?;
        let config_options = optional_config_options(obj)?;
        let meta = optional_meta(obj, METHOD_SESSION_RESUME)?;
        Ok(Self {
            session_id,
            models,
            modes,
            config_options,
            meta,
            raw: value,
        })
    }
}

impl AcpRequest for SessionResumeRequest {
    type Response = SessionResumeResponse;
    const METHOD: &'static str = METHOD_SESSION_RESUME;
    const CAPABILITY: SessionCapability = SessionCapability::Resume;

    fn validate(&self) -> Result<(), AcpSessionError> {
        validate_non_empty_input(&self.session_id, "sessionId")?;
        let _ = normalize_absolute_path(&self.cwd, "cwd")?;
        validate_mcp_servers(&self.mcp_servers)?;
        Ok(())
    }

    fn to_params(&self) -> Result<Value, AcpSessionError> {
        self.validate()?;
        let mut map = Map::new();
        map.insert("sessionId".into(), Value::String(self.session_id.clone()));
        map.insert("cwd".into(), Value::String(self.cwd.clone()));
        map.insert("mcpServers".into(), Value::Array(self.mcp_servers.clone()));
        if let Some(meta) = &self.meta {
            map.insert("_meta".into(), Value::Object(meta.clone()));
        }
        Ok(Value::Object(map))
    }
}

/// Request parameters for `session/close`.
#[derive(Debug, Clone, PartialEq)]
pub struct SessionCloseRequest {
    pub session_id: String,
    pub meta: Option<Map<String, Value>>,
}

impl SessionCloseRequest {
    pub fn new(session_id: impl Into<String>) -> Self {
        Self {
            session_id: session_id.into(),
            meta: None,
        }
    }

    pub fn with_meta(mut self, meta: Map<String, Value>) -> Self {
        self.meta = Some(meta);
        self
    }
}

/// Validated response payload for `session/close`.
#[derive(Debug, Clone, PartialEq)]
pub struct SessionCloseResponse {
    pub meta: Option<Map<String, Value>>,
}

impl AcpResponse for SessionCloseResponse {
    fn from_json(value: Value) -> Result<Self, AcpSessionError> {
        let obj = value.as_object().ok_or_else(|| {
            AcpSessionError::InvalidMessage("session/close result must be an object".into())
        })?;
        Ok(Self {
            meta: optional_meta(obj, METHOD_SESSION_CLOSE)?,
        })
    }
}

impl AcpRequest for SessionCloseRequest {
    type Response = SessionCloseResponse;
    const METHOD: &'static str = METHOD_SESSION_CLOSE;
    const CAPABILITY: SessionCapability = SessionCapability::Close;

    fn validate(&self) -> Result<(), AcpSessionError> {
        validate_non_empty_input(&self.session_id, "sessionId")
    }

    fn to_params(&self) -> Result<Value, AcpSessionError> {
        self.validate()?;
        let mut map = Map::new();
        map.insert("sessionId".into(), Value::String(self.session_id.clone()));
        if let Some(meta) = &self.meta {
            map.insert("_meta".into(), Value::Object(meta.clone()));
        }
        Ok(Value::Object(map))
    }
}

/// Content block carried by `agent_message_chunk`, `user_message_chunk`, and `agent_thought_chunk`.
#[derive(Debug, Clone, PartialEq)]
pub enum ContentBlock {
    Text { text: String },
    Other { block_type: String, raw: Value },
}

impl ContentBlock {
    pub fn from_json(value: &Value) -> Result<Self, AcpSessionError> {
        let obj = value.as_object().ok_or_else(|| {
            AcpSessionError::InvalidMessage("session/update content block must be an object".into())
        })?;
        let block_type = required_non_empty_string(obj, "type", "content block")?;
        if block_type == "text" {
            let text = obj
                .get("text")
                .and_then(Value::as_str)
                .ok_or_else(|| {
                    AcpSessionError::InvalidMessage(
                        "text content block missing string `text`".into(),
                    )
                })?
                .to_string();
            Ok(Self::Text { text })
        } else {
            Ok(Self::Other {
                block_type,
                raw: value.clone(),
            })
        }
    }

    pub fn as_text(&self) -> Option<&str> {
        match self {
            Self::Text { text } => Some(text.as_str()),
            Self::Other { .. } => None,
        }
    }
}

/// Typed `session/update` payload variants replayed during `session/load`.
#[derive(Debug, Clone, PartialEq)]
pub enum SessionUpdateKind {
    AgentMessageChunk {
        content: ContentBlock,
    },
    UserMessageChunk {
        content: ContentBlock,
    },
    AgentThoughtChunk {
        content: ContentBlock,
    },
    CurrentModeUpdate {
        current_mode_id: String,
    },
    ConfigOptionUpdate {
        config_options: Vec<SessionConfigOption>,
    },
    UsageUpdate {
        raw: Value,
    },
    ToolCall {
        tool_call_id: String,
        raw: Value,
    },
    ToolCallUpdate {
        tool_call_id: String,
        raw: Value,
    },
    Plan {
        raw: Value,
    },
    AvailableCommandsUpdate {
        raw: Value,
    },
    Other {
        kind: String,
        raw: Value,
    },
}

impl SessionUpdateKind {
    pub fn from_json(value: &Value) -> Result<Self, AcpSessionError> {
        let obj = value.as_object().ok_or_else(|| {
            AcpSessionError::InvalidMessage("session/update `update` must be an object".into())
        })?;
        let kind = required_non_empty_string(obj, "sessionUpdate", "session/update")?;
        match kind.as_str() {
            "agent_message_chunk" => {
                let content = obj.get("content").ok_or_else(|| {
                    AcpSessionError::InvalidMessage("agent_message_chunk missing `content`".into())
                })?;
                Ok(Self::AgentMessageChunk {
                    content: ContentBlock::from_json(content)?,
                })
            }
            "user_message_chunk" => {
                let content = obj.get("content").ok_or_else(|| {
                    AcpSessionError::InvalidMessage("user_message_chunk missing `content`".into())
                })?;
                Ok(Self::UserMessageChunk {
                    content: ContentBlock::from_json(content)?,
                })
            }
            "agent_thought_chunk" => {
                let content = obj.get("content").ok_or_else(|| {
                    AcpSessionError::InvalidMessage("agent_thought_chunk missing `content`".into())
                })?;
                Ok(Self::AgentThoughtChunk {
                    content: ContentBlock::from_json(content)?,
                })
            }
            "current_mode_update" => {
                let current_mode_id =
                    required_non_empty_string(obj, "currentModeId", "current_mode_update")?;
                Ok(Self::CurrentModeUpdate { current_mode_id })
            }
            "config_option_update" => {
                let raw_options = obj
                    .get("configOptions")
                    .and_then(Value::as_array)
                    .ok_or_else(|| {
                        AcpSessionError::InvalidMessage(
                            "config_option_update missing `configOptions` array".into(),
                        )
                    })?;
                let mut config_options = Vec::with_capacity(raw_options.len());
                for item in raw_options {
                    config_options.push(SessionConfigOption::from_json(item)?);
                }
                Ok(Self::ConfigOptionUpdate { config_options })
            }
            "usage_update" => Ok(Self::UsageUpdate { raw: value.clone() }),
            "tool_call" => {
                let tool_call_id = required_non_empty_string(obj, "toolCallId", "tool_call")?;
                Ok(Self::ToolCall {
                    tool_call_id,
                    raw: value.clone(),
                })
            }
            "tool_call_update" => {
                let tool_call_id =
                    required_non_empty_string(obj, "toolCallId", "tool_call_update")?;
                Ok(Self::ToolCallUpdate {
                    tool_call_id,
                    raw: value.clone(),
                })
            }
            "plan" => Ok(Self::Plan { raw: value.clone() }),
            "available_commands_update" => Ok(Self::AvailableCommandsUpdate { raw: value.clone() }),
            _ => Ok(Self::Other {
                kind,
                raw: value.clone(),
            }),
        }
    }
}

/// A validated `session/update` notification payload.
#[derive(Debug, Clone, PartialEq)]
pub struct SessionUpdate {
    pub session_id: String,
    pub update: SessionUpdateKind,
    pub message_id: Option<String>,
    pub raw_update: Value,
    pub meta: Option<Map<String, Value>>,
}

impl SessionUpdate {
    /// Parse `session/update` params (already unwrapped from the JSON-RPC notification).
    pub fn from_params(params: &Value) -> Result<Self, AcpSessionError> {
        let obj = params.as_object().ok_or_else(|| {
            AcpSessionError::InvalidMessage("session/update params must be an object".into())
        })?;
        let session_id = required_non_empty_string(obj, "sessionId", METHOD_SESSION_UPDATE)?;
        let update_val = obj.get("update").ok_or_else(|| {
            AcpSessionError::InvalidMessage("session/update params missing `update`".into())
        })?;
        let update = SessionUpdateKind::from_json(update_val)?;
        let message_id = update_val
            .as_object()
            .map(|u| optional_string(u, "messageId", METHOD_SESSION_UPDATE))
            .transpose()?
            .flatten()
            .filter(|s| !s.trim().is_empty());
        let meta = optional_meta(obj, METHOD_SESSION_UPDATE)?;
        Ok(Self {
            session_id,
            update,
            message_id,
            raw_update: update_val.clone(),
            meta,
        })
    }

    /// Parse a full JSON-RPC 2.0 `session/update` notification envelope.
    pub fn from_jsonrpc_notification(envelope: &Value) -> Result<Self, AcpSessionError> {
        let obj = envelope.as_object().ok_or_else(|| {
            AcpSessionError::InvalidMessage(
                "JSON-RPC notification envelope must be an object".into(),
            )
        })?;
        validate_jsonrpc_version(obj)?;
        if obj.contains_key("id") {
            return Err(AcpSessionError::InvalidMessage(
                "JSON-RPC notification must not contain `id`".into(),
            ));
        }
        let method = obj.get("method").and_then(Value::as_str).ok_or_else(|| {
            AcpSessionError::InvalidMessage("JSON-RPC notification missing string `method`".into())
        })?;
        if method != METHOD_SESSION_UPDATE {
            return Err(AcpSessionError::UnexpectedMethod {
                expected: METHOD_SESSION_UPDATE.to_string(),
                actual: method.to_string(),
            });
        }
        let params = obj.get("params").ok_or_else(|| {
            AcpSessionError::InvalidMessage("session/update notification missing `params`".into())
        })?;
        Self::from_params(params)
    }
}

/// Bounded accumulator for `session/update` notifications replayed during `session/load`.
///
/// Enforces exact `sessionId` attribution and an upper bound on retained updates.
#[derive(Debug, Clone, PartialEq)]
pub struct SessionReplayAccumulator {
    session_id: String,
    max_updates: usize,
    updates: Vec<SessionUpdate>,
}

impl SessionReplayAccumulator {
    /// Create a replay accumulator bound to `session_id` with an explicit update cap.
    pub fn new(session_id: impl Into<String>, max_updates: usize) -> Result<Self, AcpSessionError> {
        let session_id = session_id.into();
        validate_non_empty_input(&session_id, "sessionId")?;
        Ok(Self {
            session_id,
            max_updates,
            updates: Vec::new(),
        })
    }

    /// Create a replay accumulator matching `request.session_id` with [`DEFAULT_MAX_REPLAY_UPDATES`].
    pub fn for_load(request: &SessionLoadRequest) -> Result<Self, AcpSessionError> {
        Self::for_load_with_limit(request, DEFAULT_MAX_REPLAY_UPDATES)
    }

    /// Create a replay accumulator matching `request.session_id` with an explicit update bound.
    pub fn for_load_with_limit(
        request: &SessionLoadRequest,
        max_updates: usize,
    ) -> Result<Self, AcpSessionError> {
        request.validate()?;
        if max_updates == 0 {
            return Err(AcpSessionError::InvalidInput(
                "`max_updates` must be greater than zero".into(),
            ));
        }
        Self::new(request.session_id.clone(), max_updates)
    }

    pub fn session_id(&self) -> &str {
        &self.session_id
    }

    pub fn updates(&self) -> &[SessionUpdate] {
        &self.updates
    }

    /// Push an already-parsed [`SessionUpdate`], enforcing exact `sessionId` and bound checks.
    pub fn push_update(&mut self, update: SessionUpdate) -> Result<(), AcpSessionError> {
        if update.session_id != self.session_id {
            return Err(AcpSessionError::SessionIdMismatch {
                expected: self.session_id.clone(),
                actual: update.session_id,
            });
        }
        if self.updates.len() >= self.max_updates {
            return Err(AcpSessionError::ReplayLimitExceeded {
                limit: self.max_updates,
            });
        }
        self.updates.push(update);
        Ok(())
    }

    /// Parse and push a `(method, params)` notification received from an ACP client.
    pub fn push_notification(
        &mut self,
        method: &str,
        params: Option<&Value>,
    ) -> Result<(), AcpSessionError> {
        if method != METHOD_SESSION_UPDATE {
            return Err(AcpSessionError::UnexpectedMethod {
                expected: METHOD_SESSION_UPDATE.to_string(),
                actual: method.to_string(),
            });
        }
        let params = params.ok_or_else(|| {
            AcpSessionError::InvalidMessage("session/update notification missing `params`".into())
        })?;
        let parsed = SessionUpdate::from_params(params)?;
        self.push_update(parsed)
    }

    /// Parse and push a full JSON-RPC 2.0 `session/update` notification envelope.
    pub fn push_jsonrpc_notification(&mut self, envelope: &Value) -> Result<(), AcpSessionError> {
        let parsed = SessionUpdate::from_jsonrpc_notification(envelope)?;
        self.push_update(parsed)
    }

    /// Concatenated text from all replayed `agent_message_chunk` text blocks in arrival order.
    pub fn agent_text(&self) -> String {
        let mut out = String::new();
        for item in &self.updates {
            if let SessionUpdateKind::AgentMessageChunk { content } = &item.update
                && let Some(text) = content.as_text()
            {
                out.push_str(text);
            }
        }
        out
    }

    /// Concatenated text from all replayed `user_message_chunk` text blocks in arrival order.
    pub fn user_text(&self) -> String {
        let mut out = String::new();
        for item in &self.updates {
            if let SessionUpdateKind::UserMessageChunk { content } = &item.update
                && let Some(text) = content.as_text()
            {
                out.push_str(text);
            }
        }
        out
    }

    /// Concatenated text from all replayed `agent_thought_chunk` text blocks in arrival order.
    pub fn agent_thought_text(&self) -> String {
        let mut out = String::new();
        for item in &self.updates {
            if let SessionUpdateKind::AgentThoughtChunk { content } = &item.update
                && let Some(text) = content.as_text()
            {
                out.push_str(text);
            }
        }
        out
    }

    /// Number of replayed `agent_message_chunk` notifications observed.
    pub fn agent_message_chunk_count(&self) -> usize {
        self.updates
            .iter()
            .filter(|u| matches!(u.update, SessionUpdateKind::AgentMessageChunk { .. }))
            .count()
    }

    /// Most recent `currentModeId` seen in replayed `current_mode_update` notifications.
    pub fn latest_mode_id(&self) -> Option<&str> {
        self.updates.iter().rev().find_map(|u| match &u.update {
            SessionUpdateKind::CurrentModeUpdate { current_mode_id } => {
                Some(current_mode_id.as_str())
            }
            _ => None,
        })
    }

    /// Finalize a `session/load` call by pairing replayed updates with the validated response.
    pub fn finish(self, response: SessionLoadResponse) -> Result<LoadedSession, AcpSessionError> {
        response.verify_session_id(&self.session_id)?;
        let agent_text = self.agent_text();
        let user_text = self.user_text();
        let agent_thought_text = self.agent_thought_text();
        let latest_replayed_mode_id = self.latest_mode_id().map(ToOwned::to_owned);
        Ok(LoadedSession {
            session_id: self.session_id,
            response,
            replayed_updates: self.updates,
            agent_text,
            user_text,
            agent_thought_text,
            latest_replayed_mode_id,
            max_updates: self.max_updates,
            ignored_other_notifications: 0,
        })
    }
}

/// Completed result of a `session/load` operation combining replayed updates and final response.
#[derive(Debug, Clone, PartialEq)]
pub struct LoadedSession {
    pub session_id: String,
    pub response: SessionLoadResponse,
    pub replayed_updates: Vec<SessionUpdate>,
    pub agent_text: String,
    pub user_text: String,
    pub agent_thought_text: String,
    pub latest_replayed_mode_id: Option<String>,
    pub max_updates: usize,
    pub ignored_other_notifications: usize,
}

fn validate_jsonrpc_version(obj: &Map<String, Value>) -> Result<(), AcpSessionError> {
    match obj.get("jsonrpc").and_then(Value::as_str) {
        Some(JSONRPC_VERSION) => Ok(()),
        Some(other) => Err(AcpSessionError::InvalidMessage(format!(
            "unsupported jsonrpc version `{other}`; expected `{JSONRPC_VERSION}`"
        ))),
        None => Err(AcpSessionError::InvalidMessage(
            "missing string field `jsonrpc`".into(),
        )),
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

fn normalize_absolute_path(raw: &str, field: &str) -> Result<String, AcpSessionError> {
    if raw.is_empty() {
        return Err(AcpSessionError::InvalidInput(format!(
            "`{field}` must be a non-empty absolute path"
        )));
    }
    if raw.contains('\0') {
        return Err(AcpSessionError::InvalidInput(format!(
            "`{field}` must not contain NUL bytes"
        )));
    }
    if !raw.starts_with('/') {
        return Err(AcpSessionError::InvalidInput(format!(
            "`{field}` must be an absolute path starting with `/`, got `{raw}`"
        )));
    }
    let mut parts = Vec::new();
    for segment in raw.split('/') {
        match segment {
            "" | "." => continue,
            ".." => {
                return Err(AcpSessionError::InvalidInput(format!(
                    "`{field}` must not contain `..` parent traversal segments: `{raw}`"
                )));
            }
            other => parts.push(other),
        }
    }
    if parts.is_empty() {
        Ok("/".to_string())
    } else {
        Ok(format!("/{}", parts.join("/")))
    }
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

fn optional_string(
    obj: &Map<String, Value>,
    key: &str,
    context: &str,
) -> Result<Option<String>, AcpSessionError> {
    match obj.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(s)) => Ok(Some(s.clone())),
        Some(_) => Err(AcpSessionError::InvalidMessage(format!(
            "{context} field `{key}` must be a string or null"
        ))),
    }
}

fn optional_non_empty_string(
    obj: &Map<String, Value>,
    key: &str,
    context: &str,
) -> Result<Option<String>, AcpSessionError> {
    match optional_string(obj, key, context)? {
        None => Ok(None),
        Some(s) if s.trim().is_empty() => Err(AcpSessionError::InvalidMessage(format!(
            "{context} field `{key}` must not be empty when present"
        ))),
        Some(s) => Ok(Some(s)),
    }
}

fn optional_meta(
    obj: &Map<String, Value>,
    context: &str,
) -> Result<Option<Map<String, Value>>, AcpSessionError> {
    match obj.get("_meta") {
        None | Some(Value::Null) => Ok(None),
        Some(Value::Object(map)) => Ok(Some(map.clone())),
        Some(_) => Err(AcpSessionError::InvalidMessage(format!(
            "{context} field `_meta` must be an object or null"
        ))),
    }
}

fn optional_models(obj: &Map<String, Value>) -> Result<Option<SessionModelState>, AcpSessionError> {
    match obj.get("models") {
        None | Some(Value::Null) => Ok(None),
        Some(val) => Ok(Some(SessionModelState::from_json(val)?)),
    }
}

fn optional_modes(obj: &Map<String, Value>) -> Result<Option<SessionModeState>, AcpSessionError> {
    match obj.get("modes") {
        None | Some(Value::Null) => Ok(None),
        Some(val) => Ok(Some(SessionModeState::from_json(val)?)),
    }
}

fn optional_config_options(
    obj: &Map<String, Value>,
) -> Result<Option<Vec<SessionConfigOption>>, AcpSessionError> {
    match obj.get("configOptions") {
        None | Some(Value::Null) => Ok(None),
        Some(Value::Array(items)) => {
            let mut parsed = Vec::with_capacity(items.len());
            for item in items {
                parsed.push(SessionConfigOption::from_json(item)?);
            }
            Ok(Some(parsed))
        }
        Some(_) => Err(AcpSessionError::InvalidMessage(
            "`configOptions` must be an array or null".into(),
        )),
    }
}

/// Insert lossless native session response fields (`model`, `mode`, `models`, `modes`,
/// `config_options`, `meta`, and any additional top-level keys in `extra`) into `out`.
pub(crate) fn insert_session_response_fields(
    out: &mut Map<String, Value>,
    raw: &Value,
    models: Option<&SessionModelState>,
    modes: Option<&SessionModeState>,
) {
    out.insert(
        "model".into(),
        models
            .map(|v| Value::String(v.current_model_id.clone()))
            .unwrap_or(Value::Null),
    );
    out.insert(
        "mode".into(),
        modes
            .map(|v| Value::String(v.current_mode_id.clone()))
            .unwrap_or(Value::Null),
    );
    out.insert(
        "models".into(),
        raw.get("models").cloned().unwrap_or(Value::Null),
    );
    out.insert(
        "modes".into(),
        raw.get("modes").cloned().unwrap_or(Value::Null),
    );
    out.insert(
        "config_options".into(),
        raw.get("configOptions").cloned().unwrap_or(Value::Null),
    );
    out.insert(
        "meta".into(),
        raw.get("_meta").cloned().unwrap_or(Value::Null),
    );
    let extra = raw
        .as_object()
        .map(|obj| {
            obj.iter()
                .filter(|(k, _)| {
                    !matches!(
                        k.as_str(),
                        "sessionId" | "models" | "modes" | "configOptions" | "_meta"
                    )
                })
                .map(|(k, v)| (k.clone(), v.clone()))
                .collect::<Map<String, Value>>()
        })
        .unwrap_or_default();
    out.insert(
        "extra".into(),
        if extra.is_empty() {
            Value::Null
        } else {
            Value::Object(extra)
        },
    );
}
