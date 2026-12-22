//! Typed ACP turn prompt payloads and `session/update` aggregation for Antigravity CLI (`1.5.31`).
//!
//! # Scope and verification boundary
//!
//! This module implements pure protocol data types and a deterministic state machine for
//! ACP (`protocolVersion: 1`, JSON-RPC 2.0 newline-delimited frames):
//! - Typed `session/prompt` request payloads and `session/cancel` notifications.
//! - Typed `session/update` notification parsing and streaming chunk aggregation.
//! - Strict separation of `session/load` replay updates from live `session/prompt` replies.
//! - Session-id and request-id scoping, cancellation handling, and terminal failure handling.
//!
//! No transport, subprocess spawning, or live Antigravity CLI interaction is included here.
//! Verification is bounded to synthetic protocol fixtures only, and no live TUI synchrony is
//! claimed or guaranteed.

use serde_json::{Map, Value, json};
use std::fmt;

pub use super::super::interfaces::acp::JSONRPC_VERSION;

/// JSON-RPC method for submitting a conversational turn.
pub const METHOD_SESSION_PROMPT: &str = "session/prompt";

/// JSON-RPC notification method for cancelling an in-flight turn.
pub const METHOD_SESSION_CANCEL: &str = "session/cancel";

/// JSON-RPC method for loading a stored session and replaying history.
pub const METHOD_SESSION_LOAD: &str = "session/load";

/// JSON-RPC notification method for streaming session updates.
pub const METHOD_SESSION_UPDATE: &str = "session/update";

/// Standard JSON-RPC / LSP request-cancelled error code.
pub const RPC_ERROR_REQUEST_CANCELLED: i64 = -32800;

/// Truthful verification boundary for this module.
pub const VERIFICATION_SCOPE: &str = "synthetic ACP protocol fixtures only (no transport, no live Antigravity CLI process, no TUI synchrony guarantee)";

/// Default maximum number of accepted `session/update` notifications per phase.
pub const DEFAULT_MAX_UPDATES_PER_PHASE: usize = 65_536;

/// Default maximum accumulated text bytes per phase (16 MiB).
pub const DEFAULT_MAX_TEXT_BYTES_PER_PHASE: usize = 16 * 1024 * 1024;

/// Errors returned while constructing payloads, parsing frames, or driving turn aggregation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TurnError {
    /// Caller-supplied input violated a payload or scoping invariant.
    InvalidInput(String),
    /// Inbound JSON or JSON-RPC 2.0 frame was malformed.
    MalformedFrame(String),
    /// Operation is not valid in the aggregator's current lifecycle state.
    InvalidState(String),
}

impl fmt::Display for TurnError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidInput(msg) => write!(f, "invalid ACP turn input: {msg}"),
            Self::MalformedFrame(msg) => write!(f, "malformed ACP JSON-RPC frame: {msg}"),
            Self::InvalidState(msg) => write!(f, "invalid ACP turn aggregator state: {msg}"),
        }
    }
}

impl std::error::Error for TurnError {}

/// JSON-RPC 2.0 request identifier (integer or non-empty string).
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum RequestId {
    Integer(i64),
    String(String),
}

impl RequestId {
    pub fn from_json(value: &Value) -> Result<Self, TurnError> {
        if let Some(n) = value.as_i64() {
            return Ok(Self::Integer(n));
        }
        if let Some(s) = value.as_str() {
            if s.trim().is_empty() {
                return Err(TurnError::MalformedFrame(
                    "JSON-RPC id string must not be empty".into(),
                ));
            }
            return Ok(Self::String(s.to_owned()));
        }
        Err(TurnError::MalformedFrame(
            "JSON-RPC id must be an integer or non-empty string".into(),
        ))
    }

    pub fn to_json(&self) -> Value {
        match self {
            Self::Integer(n) => Value::from(*n),
            Self::String(s) => Value::String(s.clone()),
        }
    }
}

impl From<i64> for RequestId {
    fn from(value: i64) -> Self {
        Self::Integer(value)
    }
}

impl From<String> for RequestId {
    fn from(value: String) -> Self {
        Self::String(value)
    }
}

impl From<&str> for RequestId {
    fn from(value: &str) -> Self {
        Self::String(value.to_owned())
    }
}

impl fmt::Display for RequestId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Integer(n) => write!(f, "{n}"),
            Self::String(s) => f.write_str(s),
        }
    }
}

/// ACP content block used in `session/prompt` requests and `session/update` message chunks.
#[derive(Debug, Clone, PartialEq)]
pub enum ContentBlock {
    Text {
        text: String,
    },
    Image {
        data: String,
        mime_type: String,
    },
    ResourceLink {
        uri: String,
        name: String,
        mime_type: Option<String>,
        title: Option<String>,
        description: Option<String>,
    },
    Resource {
        uri: String,
        text: String,
        mime_type: Option<String>,
    },
    /// Forward-compatible unknown content block preserved losslessly.
    Other {
        block_type: String,
        raw: Value,
    },
}

impl ContentBlock {
    pub fn text(text: impl Into<String>) -> Self {
        Self::Text { text: text.into() }
    }

    pub fn resource_text(uri: impl Into<String>, text: impl Into<String>) -> Self {
        Self::Resource {
            uri: uri.into(),
            text: text.into(),
            mime_type: None,
        }
    }

    pub fn as_text(&self) -> Option<&str> {
        match self {
            Self::Text { text } => Some(text.as_str()),
            _ => None,
        }
    }

    pub fn block_type(&self) -> &str {
        match self {
            Self::Text { .. } => "text",
            Self::Image { .. } => "image",
            Self::ResourceLink { .. } => "resource_link",
            Self::Resource { .. } => "resource",
            Self::Other { block_type, .. } => block_type.as_str(),
        }
    }

    pub fn validate_for_prompt(&self) -> Result<(), TurnError> {
        match self {
            Self::Text { text } => {
                if text.is_empty() {
                    return Err(TurnError::InvalidInput(
                        "prompt text block must not be empty".into(),
                    ));
                }
            }
            Self::Image { data, mime_type } => {
                if data.trim().is_empty() || mime_type.trim().is_empty() {
                    return Err(TurnError::InvalidInput(
                        "prompt image block requires non-empty data and mimeType".into(),
                    ));
                }
            }
            Self::ResourceLink { uri, name, .. } => {
                if uri.trim().is_empty() || name.trim().is_empty() {
                    return Err(TurnError::InvalidInput(
                        "prompt resource_link block requires non-empty uri and name".into(),
                    ));
                }
            }
            Self::Resource { uri, text, .. } => {
                if uri.trim().is_empty() {
                    return Err(TurnError::InvalidInput(
                        "prompt resource block requires non-empty uri".into(),
                    ));
                }
                if text.is_empty() {
                    return Err(TurnError::InvalidInput(
                        "prompt resource block requires non-empty text".into(),
                    ));
                }
            }
            Self::Other { block_type, raw } => {
                if block_type.trim().is_empty() || !raw.is_object() {
                    return Err(TurnError::InvalidInput(
                        "extension content block requires non-empty type and object payload".into(),
                    ));
                }
            }
        }
        Ok(())
    }

    pub fn to_json(&self) -> Value {
        match self {
            Self::Text { text } => json!({
                "type": "text",
                "text": text,
            }),
            Self::Image { data, mime_type } => json!({
                "type": "image",
                "data": data,
                "mimeType": mime_type,
            }),
            Self::ResourceLink {
                uri,
                name,
                mime_type,
                title,
                description,
            } => {
                let mut map = Map::new();
                map.insert("type".into(), Value::String("resource_link".into()));
                map.insert("uri".into(), Value::String(uri.clone()));
                map.insert("name".into(), Value::String(name.clone()));
                if let Some(v) = mime_type {
                    map.insert("mimeType".into(), Value::String(v.clone()));
                }
                if let Some(v) = title {
                    map.insert("title".into(), Value::String(v.clone()));
                }
                if let Some(v) = description {
                    map.insert("description".into(), Value::String(v.clone()));
                }
                Value::Object(map)
            }
            Self::Resource {
                uri,
                text,
                mime_type,
            } => {
                let mut resource = Map::new();
                resource.insert("uri".into(), Value::String(uri.clone()));
                resource.insert("text".into(), Value::String(text.clone()));
                if let Some(v) = mime_type {
                    resource.insert("mimeType".into(), Value::String(v.clone()));
                }
                json!({
                    "type": "resource",
                    "resource": Value::Object(resource),
                })
            }
            Self::Other { raw, .. } => raw.clone(),
        }
    }

    pub fn from_json(value: &Value) -> Result<Self, TurnError> {
        let obj = value.as_object().ok_or_else(|| {
            TurnError::MalformedFrame("content block must be a JSON object".into())
        })?;
        let block_type = required_non_empty_str(obj, "type", "content block")?;
        match block_type {
            "text" => {
                let text = obj
                    .get("text")
                    .and_then(Value::as_str)
                    .ok_or_else(|| {
                        TurnError::MalformedFrame("text content block missing string `text`".into())
                    })?
                    .to_owned();
                Ok(Self::Text { text })
            }
            "image" => {
                let data = required_non_empty_str(obj, "data", "image content block")?.to_owned();
                let mime_type =
                    required_non_empty_str(obj, "mimeType", "image content block")?.to_owned();
                Ok(Self::Image { data, mime_type })
            }
            "resource_link" => {
                let uri =
                    required_non_empty_str(obj, "uri", "resource_link content block")?.to_owned();
                let name =
                    required_non_empty_str(obj, "name", "resource_link content block")?.to_owned();
                let mime_type = optional_str(obj, "mimeType", "resource_link content block")?;
                let title = optional_str(obj, "title", "resource_link content block")?;
                let description = optional_str(obj, "description", "resource_link content block")?;
                Ok(Self::ResourceLink {
                    uri,
                    name,
                    mime_type,
                    title,
                    description,
                })
            }
            "resource" if value.pointer("/resource/blob").is_none() => {
                let resource = obj
                    .get("resource")
                    .and_then(Value::as_object)
                    .ok_or_else(|| {
                        TurnError::MalformedFrame(
                            "resource content block missing object `resource`".into(),
                        )
                    })?;
                let uri =
                    required_non_empty_str(resource, "uri", "resource content block")?.to_owned();
                let text = resource
                    .get("text")
                    .and_then(Value::as_str)
                    .ok_or_else(|| {
                        TurnError::MalformedFrame(
                            "resource content block missing string `text`".into(),
                        )
                    })?
                    .to_owned();
                let mime_type = optional_str(resource, "mimeType", "resource content block")?;
                Ok(Self::Resource {
                    uri,
                    text,
                    mime_type,
                })
            }
            other => Ok(Self::Other {
                block_type: other.to_owned(),
                raw: value.clone(),
            }),
        }
    }
}

/// Typed ACP `session/prompt` request payload.
#[derive(Debug, Clone, PartialEq)]
pub struct PromptRequest {
    pub session_id: String,
    pub prompt: Vec<ContentBlock>,
    pub meta: Option<Map<String, Value>>,
}

impl PromptRequest {
    pub fn new(
        session_id: impl Into<String>,
        prompt: Vec<ContentBlock>,
    ) -> Result<Self, TurnError> {
        let session_id = session_id.into();
        if session_id.trim().is_empty() {
            return Err(TurnError::InvalidInput(
                "session_id must not be empty".into(),
            ));
        }
        if prompt.is_empty() {
            return Err(TurnError::InvalidInput(
                "prompt must contain at least one content block".into(),
            ));
        }
        for block in &prompt {
            block.validate_for_prompt()?;
        }
        Ok(Self {
            session_id,
            prompt,
            meta: None,
        })
    }

    pub fn text(session_id: impl Into<String>, text: impl Into<String>) -> Result<Self, TurnError> {
        Self::new(session_id, vec![ContentBlock::text(text)])
    }

    pub fn with_meta(mut self, meta: Map<String, Value>) -> Self {
        self.meta = Some(meta);
        self
    }

    pub fn to_params_json(&self) -> Value {
        let mut map = Map::new();
        map.insert("sessionId".into(), Value::String(self.session_id.clone()));
        map.insert(
            "prompt".into(),
            Value::Array(self.prompt.iter().map(ContentBlock::to_json).collect()),
        );
        if let Some(meta) = &self.meta {
            map.insert("_meta".into(), Value::Object(meta.clone()));
        }
        Value::Object(map)
    }

    pub fn to_jsonrpc_request(&self, id: &RequestId) -> Value {
        json!({
            "jsonrpc": JSONRPC_VERSION,
            "id": id.to_json(),
            "method": METHOD_SESSION_PROMPT,
            "params": self.to_params_json(),
        })
    }

    pub fn from_jsonrpc_request(value: &Value) -> Result<(RequestId, Self), TurnError> {
        let obj = validate_jsonrpc_object(value)?;
        let id_val = obj.get("id").ok_or_else(|| {
            TurnError::MalformedFrame("session/prompt request missing `id`".into())
        })?;
        let id = RequestId::from_json(id_val)?;
        let method = required_non_empty_str(obj, "method", "session/prompt request")?;
        if method != METHOD_SESSION_PROMPT {
            return Err(TurnError::MalformedFrame(format!(
                "expected method `{METHOD_SESSION_PROMPT}`, got `{method}`"
            )));
        }
        let params = obj
            .get("params")
            .and_then(Value::as_object)
            .ok_or_else(|| {
                TurnError::MalformedFrame("session/prompt request missing object `params`".into())
            })?;
        let session_id = required_non_empty_str(params, "sessionId", "session/prompt params")?;
        let prompt_arr = params
            .get("prompt")
            .and_then(Value::as_array)
            .ok_or_else(|| {
                TurnError::MalformedFrame("session/prompt params missing array `prompt`".into())
            })?;
        let mut blocks = Vec::with_capacity(prompt_arr.len());
        for item in prompt_arr {
            blocks.push(ContentBlock::from_json(item)?);
        }
        let mut req = Self::new(session_id, blocks)?;
        if let Some(meta_val) = params.get("_meta") {
            let meta = meta_val
                .as_object()
                .ok_or_else(|| {
                    TurnError::MalformedFrame("session/prompt `_meta` must be an object".into())
                })?
                .clone();
            req = req.with_meta(meta);
        }
        Ok((id, req))
    }
}

/// Typed ACP `session/cancel` notification payload.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CancelNotification {
    pub session_id: String,
}

impl CancelNotification {
    pub fn new(session_id: impl Into<String>) -> Result<Self, TurnError> {
        let session_id = session_id.into();
        if session_id.trim().is_empty() {
            return Err(TurnError::InvalidInput(
                "session_id must not be empty".into(),
            ));
        }
        Ok(Self { session_id })
    }

    pub fn to_params_json(&self) -> Value {
        json!({
            "sessionId": self.session_id,
        })
    }

    pub fn to_jsonrpc_notification(&self) -> Value {
        json!({
            "jsonrpc": JSONRPC_VERSION,
            "method": METHOD_SESSION_CANCEL,
            "params": self.to_params_json(),
        })
    }
}

/// Terminal stop reason returned by `session/prompt`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StopReason {
    EndTurn,
    MaxTokens,
    MaxTurnRequests,
    Refusal,
    Cancelled,
    Other(String),
}

impl StopReason {
    pub fn parse(raw: &str) -> Result<Self, TurnError> {
        if raw.trim().is_empty() {
            return Err(TurnError::MalformedFrame(
                "stopReason must not be empty".into(),
            ));
        }
        Ok(match raw {
            "end_turn" => Self::EndTurn,
            "max_tokens" => Self::MaxTokens,
            "max_turn_requests" => Self::MaxTurnRequests,
            "refusal" => Self::Refusal,
            "cancelled" => Self::Cancelled,
            other => Self::Other(other.to_owned()),
        })
    }

    pub fn as_str(&self) -> &str {
        match self {
            Self::EndTurn => "end_turn",
            Self::MaxTokens => "max_tokens",
            Self::MaxTurnRequests => "max_turn_requests",
            Self::Refusal => "refusal",
            Self::Cancelled => "cancelled",
            Self::Other(s) => s.as_str(),
        }
    }

    pub fn is_cancelled(&self) -> bool {
        matches!(self, Self::Cancelled)
    }

    pub fn is_end_turn(&self) -> bool {
        matches!(self, Self::EndTurn)
    }
}

/// Token usage summary optionally returned on a `session/prompt` response.
#[derive(Debug, Clone, PartialEq)]
pub struct PromptUsage {
    pub input_tokens: Option<u64>,
    pub output_tokens: Option<u64>,
    pub total_tokens: Option<u64>,
    pub cached_read_tokens: Option<u64>,
    pub cached_write_tokens: Option<u64>,
    pub thought_tokens: Option<u64>,
    pub raw: Value,
}

impl PromptUsage {
    pub fn from_json(value: &Value) -> Result<Self, TurnError> {
        let obj = value
            .as_object()
            .ok_or_else(|| TurnError::MalformedFrame("prompt usage must be an object".into()))?;
        Ok(Self {
            input_tokens: optional_u64(obj, "inputTokens", "prompt usage")?,
            output_tokens: optional_u64(obj, "outputTokens", "prompt usage")?,
            total_tokens: optional_u64(obj, "totalTokens", "prompt usage")?,
            cached_read_tokens: optional_u64(obj, "cachedReadTokens", "prompt usage")?,
            cached_write_tokens: optional_u64(obj, "cachedWriteTokens", "prompt usage")?,
            thought_tokens: optional_u64(obj, "thoughtTokens", "prompt usage")?,
            raw: value.clone(),
        })
    }
}

/// Typed `session/prompt` JSON-RPC result payload.
#[derive(Debug, Clone, PartialEq)]
pub struct PromptResponse {
    pub stop_reason: StopReason,
    pub usage: Option<PromptUsage>,
    pub meta: Option<Map<String, Value>>,
}

impl PromptResponse {
    pub fn from_json(value: &Value) -> Result<Self, TurnError> {
        let obj = value.as_object().ok_or_else(|| {
            TurnError::MalformedFrame("session/prompt result must be a JSON object".into())
        })?;
        let _ = optional_non_empty_str(obj, "sessionId", "session/prompt result")?;
        let stop_reason_str = required_non_empty_str(obj, "stopReason", "session/prompt result")?;
        let stop_reason = StopReason::parse(stop_reason_str)?;
        let usage = match obj.get("usage") {
            Some(Value::Null) | None => None,
            Some(v) => Some(PromptUsage::from_json(v)?),
        };
        let meta = match obj.get("_meta") {
            Some(Value::Null) | None => None,
            Some(v) => Some(
                v.as_object()
                    .ok_or_else(|| {
                        TurnError::MalformedFrame("session/prompt `_meta` must be an object".into())
                    })?
                    .clone(),
            ),
        };
        Ok(Self {
            stop_reason,
            usage,
            meta,
        })
    }
}

/// JSON-RPC 2.0 error object.
#[derive(Debug, Clone, PartialEq)]
pub struct RpcError {
    pub code: i64,
    pub message: String,
    pub data: Option<Value>,
}

impl RpcError {
    pub fn from_json(value: &Value) -> Result<Self, TurnError> {
        let obj = value
            .as_object()
            .ok_or_else(|| TurnError::MalformedFrame("JSON-RPC error must be an object".into()))?;
        let code = obj.get("code").and_then(Value::as_i64).ok_or_else(|| {
            TurnError::MalformedFrame("JSON-RPC error missing integer `code`".into())
        })?;
        let message = obj
            .get("message")
            .and_then(Value::as_str)
            .ok_or_else(|| {
                TurnError::MalformedFrame("JSON-RPC error missing string `message`".into())
            })?
            .to_owned();
        let data = obj.get("data").cloned();
        Ok(Self {
            code,
            message,
            data,
        })
    }
}

impl fmt::Display for RpcError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "JSON-RPC error {}: {}", self.code, self.message)
    }
}

/// Monetary cost reported inside an ACP `usage_update`.
#[derive(Debug, Clone, PartialEq)]
pub struct UsageCost {
    pub amount: f64,
    pub currency: String,
}

/// Typed ACP `session/update` with `sessionUpdate == "usage_update"`.
#[derive(Debug, Clone, PartialEq)]
pub struct UsageUpdate {
    pub used: Option<u64>,
    pub size: Option<u64>,
    pub cost: Option<UsageCost>,
    pub raw: Value,
}

impl UsageUpdate {
    pub fn from_json(value: &Value) -> Result<Self, TurnError> {
        let obj = value
            .as_object()
            .ok_or_else(|| TurnError::MalformedFrame("usage_update must be an object".into()))?;
        let used = optional_u64(obj, "used", "usage_update")?;
        let size = optional_u64(obj, "size", "usage_update")?;
        let cost = match obj.get("cost") {
            Some(Value::Null) | None => None,
            Some(cost_val) => {
                let cost_obj = cost_val.as_object().ok_or_else(|| {
                    TurnError::MalformedFrame("usage_update `cost` must be an object".into())
                })?;
                let amount = cost_obj
                    .get("amount")
                    .and_then(Value::as_f64)
                    .ok_or_else(|| {
                        TurnError::MalformedFrame(
                            "usage_update `cost.amount` must be a number".into(),
                        )
                    })?;
                let currency =
                    required_non_empty_str(cost_obj, "currency", "usage_update cost")?.to_owned();
                Some(UsageCost { amount, currency })
            }
        };
        Ok(Self {
            used,
            size,
            cost,
            raw: value.clone(),
        })
    }
}

/// Typed `session/update` payload variants.
#[derive(Debug, Clone, PartialEq)]
pub enum SessionUpdate {
    AgentMessageChunk(ContentBlock),
    AgentThoughtChunk(ContentBlock),
    UserMessageChunk(ContentBlock),
    CurrentModeUpdate {
        current_mode_id: String,
    },
    UsageUpdate(UsageUpdate),
    ToolCall {
        tool_call_id: String,
        title: Option<String>,
        kind: Option<String>,
        status: Option<String>,
        raw: Value,
    },
    ToolCallUpdate {
        tool_call_id: String,
        title: Option<String>,
        kind: Option<String>,
        status: Option<String>,
        raw: Value,
    },
    Other {
        kind: String,
        raw: Value,
    },
}

impl SessionUpdate {
    pub fn from_json(value: &Value) -> Result<Self, TurnError> {
        let obj = value.as_object().ok_or_else(|| {
            TurnError::MalformedFrame("session/update `update` must be an object".into())
        })?;
        let kind = required_non_empty_str(obj, "sessionUpdate", "session/update")?;
        match kind {
            "agent_message_chunk" => {
                let content = obj.get("content").ok_or_else(|| {
                    TurnError::MalformedFrame("agent_message_chunk missing `content`".into())
                })?;
                let block = ContentBlock::from_json(content)?;
                if obj.get("thought") == Some(&Value::Bool(true))
                    || content.get("thought") == Some(&Value::Bool(true))
                {
                    Ok(Self::AgentThoughtChunk(block))
                } else {
                    Ok(Self::AgentMessageChunk(block))
                }
            }
            "agent_thought_chunk" => {
                let content = obj.get("content").ok_or_else(|| {
                    TurnError::MalformedFrame("agent_thought_chunk missing `content`".into())
                })?;
                Ok(Self::AgentThoughtChunk(ContentBlock::from_json(content)?))
            }
            "user_message_chunk" => {
                let content = obj.get("content").ok_or_else(|| {
                    TurnError::MalformedFrame("user_message_chunk missing `content`".into())
                })?;
                Ok(Self::UserMessageChunk(ContentBlock::from_json(content)?))
            }
            "current_mode_update" => {
                let current_mode_id =
                    required_non_empty_str(obj, "currentModeId", "current_mode_update")?.to_owned();
                Ok(Self::CurrentModeUpdate { current_mode_id })
            }
            "usage_update" => Ok(Self::UsageUpdate(UsageUpdate::from_json(value)?)),
            "tool_call" => {
                let tool_call_id =
                    required_non_empty_str(obj, "toolCallId", "tool_call")?.to_owned();
                Ok(Self::ToolCall {
                    tool_call_id,
                    title: optional_str(obj, "title", "tool_call")?,
                    kind: optional_str(obj, "kind", "tool_call")?,
                    status: optional_str(obj, "status", "tool_call")?,
                    raw: value.clone(),
                })
            }
            "tool_call_update" => {
                let tool_call_id =
                    required_non_empty_str(obj, "toolCallId", "tool_call_update")?.to_owned();
                Ok(Self::ToolCallUpdate {
                    tool_call_id,
                    title: optional_str(obj, "title", "tool_call_update")?,
                    kind: optional_str(obj, "kind", "tool_call_update")?,
                    status: optional_str(obj, "status", "tool_call_update")?,
                    raw: value.clone(),
                })
            }
            other => Ok(Self::Other {
                kind: other.to_owned(),
                raw: value.clone(),
            }),
        }
    }
}

/// Parsed `session/update` notification envelope.
#[derive(Debug, Clone, PartialEq)]
pub struct SessionUpdateNotification {
    pub session_id: String,
    pub update: SessionUpdate,
}

impl SessionUpdateNotification {
    pub fn from_params(params: &Value) -> Result<Self, TurnError> {
        let obj = params.as_object().ok_or_else(|| {
            TurnError::MalformedFrame("session/update `params` must be an object".into())
        })?;
        let session_id =
            required_non_empty_str(obj, "sessionId", "session/update params")?.to_owned();
        let update_val = obj.get("update").ok_or_else(|| {
            TurnError::MalformedFrame("session/update params missing `update`".into())
        })?;
        let update = SessionUpdate::from_json(update_val)?;
        Ok(Self { session_id, update })
    }
}

/// Distinguishes `session/load` history replay from live `session/prompt` streaming replies.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UpdateOrigin {
    /// Emitted during `session/load` before the load response arrives.
    Replay,
    /// Emitted during an active `session/prompt` before the prompt response arrives.
    LiveReply,
}

/// Aggregated `session/update` transcript for a single phase (`Replay` or `LiveReply`).
#[derive(Debug, Clone, PartialEq)]
pub struct UpdateTranscript {
    pub origin: UpdateOrigin,
    pub updates: Vec<SessionUpdate>,
    pub agent_chunks: Vec<ContentBlock>,
    pub agent_text: String,
    pub thought_chunks: Vec<ContentBlock>,
    pub thought_text: String,
    pub user_chunks: Vec<ContentBlock>,
    pub user_text: String,
    pub current_mode_id: Option<String>,
    pub usage_updates: Vec<UsageUpdate>,
}

impl UpdateTranscript {
    pub fn new(origin: UpdateOrigin) -> Self {
        Self {
            origin,
            updates: Vec::new(),
            agent_chunks: Vec::new(),
            agent_text: String::new(),
            thought_chunks: Vec::new(),
            thought_text: String::new(),
            user_chunks: Vec::new(),
            user_text: String::new(),
            current_mode_id: None,
            usage_updates: Vec::new(),
        }
    }

    pub fn total_text_bytes(&self) -> usize {
        self.agent_text.len() + self.thought_text.len() + self.user_text.len()
    }

    fn push_checked(
        &mut self,
        update: SessionUpdate,
        limits: AggregatorLimits,
    ) -> Result<(), String> {
        if self.updates.len() >= limits.max_updates_per_phase {
            return Err(format!(
                "{:?} update count exceeded limit of {}",
                self.origin, limits.max_updates_per_phase
            ));
        }
        let added_bytes = match &update {
            SessionUpdate::AgentMessageChunk(block)
            | SessionUpdate::AgentThoughtChunk(block)
            | SessionUpdate::UserMessageChunk(block) => block.as_text().map_or(0, str::len),
            _ => 0,
        };
        if self.total_text_bytes().saturating_add(added_bytes) > limits.max_text_bytes_per_phase {
            return Err(format!(
                "{:?} accumulated text exceeded limit of {} bytes",
                self.origin, limits.max_text_bytes_per_phase
            ));
        }

        match &update {
            SessionUpdate::AgentMessageChunk(block) => {
                if let Some(text) = block.as_text() {
                    self.agent_text.push_str(text);
                }
                self.agent_chunks.push(block.clone());
            }
            SessionUpdate::AgentThoughtChunk(block) => {
                if let Some(text) = block.as_text() {
                    self.thought_text.push_str(text);
                }
                self.thought_chunks.push(block.clone());
            }
            SessionUpdate::UserMessageChunk(block) => {
                if let Some(text) = block.as_text() {
                    self.user_text.push_str(text);
                }
                self.user_chunks.push(block.clone());
            }
            SessionUpdate::CurrentModeUpdate { current_mode_id } => {
                self.current_mode_id = Some(current_mode_id.clone());
            }
            SessionUpdate::UsageUpdate(usage) => {
                self.usage_updates.push(usage.clone());
            }
            SessionUpdate::ToolCall { .. }
            | SessionUpdate::ToolCallUpdate { .. }
            | SessionUpdate::Other { .. } => {}
        }
        self.updates.push(update);
        Ok(())
    }
}

/// Terminal failure reasons for an ACP turn.
#[derive(Debug, Clone, PartialEq)]
pub enum TerminalFailure {
    /// JSON-RPC error response matching the active `session/prompt` request id.
    RpcError(RpcError),
    /// Stream ended before a terminal response arrived for the active request.
    UnexpectedEof { request_id: RequestId },
    /// Aggregation limit or protocol invariant was breached during the turn.
    ProtocolViolation(String),
}

/// Final outcome of a `session/prompt` turn.
#[derive(Debug, Clone, PartialEq)]
pub enum TurnOutcome {
    /// Server returned a non-cancelled `session/prompt` result (`end_turn`, `max_tokens`, etc.).
    Completed(PromptResponse),
    /// Turn ended in cancellation, either via `stopReason == "cancelled"` or `-32800` RPC error.
    Cancelled {
        response: Option<PromptResponse>,
        rpc_error: Option<RpcError>,
        client_requested: bool,
    },
    /// Turn ended with a terminal failure.
    Failed(TerminalFailure),
}

/// Lifecycle state of [`TurnAggregator`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AggregatorState {
    /// Collecting `session/update` replay notifications for an in-flight `session/load`.
    Replaying { request_id: RequestId },
    /// Replay finished (or no prompt started yet); updates are not attributed to any turn.
    Idle,
    /// Collecting live `session/update` notifications for an in-flight `session/prompt`.
    Prompting {
        request_id: RequestId,
        cancel_requested: bool,
    },
    /// Terminal state reached; subsequent frames are ignored and cannot mutate transcripts.
    Finished,
}

/// Memory bounds applied per phase (`Replay` and `LiveReply`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AggregatorLimits {
    pub max_updates_per_phase: usize,
    pub max_text_bytes_per_phase: usize,
}

impl Default for AggregatorLimits {
    fn default() -> Self {
        Self {
            max_updates_per_phase: DEFAULT_MAX_UPDATES_PER_PHASE,
            max_text_bytes_per_phase: DEFAULT_MAX_TEXT_BYTES_PER_PHASE,
        }
    }
}

/// Counters for frames intentionally ignored by scoping or lifecycle guards.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct IgnoredCounts {
    pub session_mismatch: usize,
    pub request_mismatch: usize,
    pub out_of_turn_updates: usize,
    pub post_terminal_updates: usize,
    pub post_terminal_responses: usize,
    pub other_notifications: usize,
    pub server_requests: usize,
}

/// Result of ingesting a single inbound JSON-RPC 2.0 frame.
#[derive(Debug, Clone, PartialEq)]
pub enum IngestDisposition {
    /// Accepted a `session/update` during `session/load` replay.
    ReplayUpdate(SessionUpdate),
    /// Matching `session/load` response succeeded; aggregator is now `Idle`.
    ReplayCompleted,
    /// Matching `session/load` response returned a JSON-RPC error; aggregator is now `Finished`.
    ReplayFailed(RpcError),
    /// Accepted a live `session/update` during an active `session/prompt`.
    LiveUpdate(SessionUpdate),
    /// Active `session/prompt` reached a terminal outcome; aggregator is now `Finished`.
    TurnFinished(TurnOutcome),
    /// Ignored `session/update` because `params.sessionId` did not match the scoped session.
    IgnoredSessionMismatch { received_session_id: String },
    /// Ignored JSON-RPC response because `id` did not match the active request id.
    IgnoredRequestMismatch { received_id: RequestId },
    /// Ignored `session/update` because no `session/load` or `session/prompt` was active.
    IgnoredNoActivePrompt,
    /// Ignored frame because aggregation already reached a terminal state.
    IgnoredAfterTerminal,
    /// Ignored non-`session/update` JSON-RPC notification.
    IgnoredNotification { method: String },
    /// Observed an inbound server-to-client JSON-RPC request (not handled without a transport).
    ServerRequest { id: RequestId, method: String },
}

/// Complete snapshot produced by [`TurnAggregator`].
#[derive(Debug, Clone, PartialEq)]
pub struct TurnSummary {
    pub session_id: String,
    pub load_request_id: Option<RequestId>,
    pub prompt_request_id: Option<RequestId>,
    pub replay: UpdateTranscript,
    pub replay_completed: bool,
    pub replay_failure: Option<TerminalFailure>,
    pub live: UpdateTranscript,
    pub cancel_requested: bool,
    pub outcome: Option<TurnOutcome>,
    pub ignored: IgnoredCounts,
    pub verification_scope: &'static str,
}

/// Deterministic, transport-free aggregator for ACP `session/load` replay and `session/prompt` turns.
#[derive(Debug, Clone)]
pub struct TurnAggregator {
    session_id: String,
    load_request_id: Option<RequestId>,
    prompt_request_id: Option<RequestId>,
    state: AggregatorState,
    limits: AggregatorLimits,
    replay: UpdateTranscript,
    replay_completed: bool,
    replay_failure: Option<TerminalFailure>,
    live: UpdateTranscript,
    cancel_requested: bool,
    outcome: Option<TurnOutcome>,
    ignored: IgnoredCounts,
}

impl TurnAggregator {
    /// Create an aggregator directly scoped to an active `session/prompt` request
    /// (for example after `session/new` or `session/resume`).
    pub fn for_prompt(
        session_id: impl Into<String>,
        request_id: impl Into<RequestId>,
    ) -> Result<Self, TurnError> {
        let session_id = validate_session_id(session_id.into())?;
        let request_id = validate_request_id(request_id.into())?;
        Ok(Self {
            session_id,
            load_request_id: None,
            prompt_request_id: Some(request_id.clone()),
            state: AggregatorState::Prompting {
                request_id,
                cancel_requested: false,
            },
            limits: AggregatorLimits::default(),
            replay: UpdateTranscript::new(UpdateOrigin::Replay),
            replay_completed: false,
            replay_failure: None,
            live: UpdateTranscript::new(UpdateOrigin::LiveReply),
            cancel_requested: false,
            outcome: None,
            ignored: IgnoredCounts::default(),
        })
    }

    /// Create an aggregator scoped to an active `session/load` request so replayed
    /// `session/update` notifications are isolated from any subsequent `session/prompt` reply.
    pub fn for_load(
        session_id: impl Into<String>,
        load_request_id: impl Into<RequestId>,
    ) -> Result<Self, TurnError> {
        let session_id = validate_session_id(session_id.into())?;
        let load_request_id = validate_request_id(load_request_id.into())?;
        Ok(Self {
            session_id,
            load_request_id: Some(load_request_id.clone()),
            prompt_request_id: None,
            state: AggregatorState::Replaying {
                request_id: load_request_id,
            },
            limits: AggregatorLimits::default(),
            replay: UpdateTranscript::new(UpdateOrigin::Replay),
            replay_completed: false,
            replay_failure: None,
            live: UpdateTranscript::new(UpdateOrigin::LiveReply),
            cancel_requested: false,
            outcome: None,
            ignored: IgnoredCounts::default(),
        })
    }

    pub fn with_limits(mut self, limits: AggregatorLimits) -> Self {
        self.limits = limits;
        self
    }

    pub fn session_id(&self) -> &str {
        &self.session_id
    }

    pub fn state(&self) -> &AggregatorState {
        &self.state
    }

    pub fn replay(&self) -> &UpdateTranscript {
        &self.replay
    }

    pub fn live(&self) -> &UpdateTranscript {
        &self.live
    }

    pub fn outcome(&self) -> Option<&TurnOutcome> {
        self.outcome.as_ref()
    }

    pub fn cancel_requested(&self) -> bool {
        self.cancel_requested
    }

    pub fn ignored(&self) -> &IgnoredCounts {
        &self.ignored
    }

    /// Transition from `Idle` (after `session/load` completed) to `Prompting` for a new request id.
    pub fn begin_prompt(
        &mut self,
        prompt_request_id: impl Into<RequestId>,
    ) -> Result<(), TurnError> {
        if !matches!(self.state, AggregatorState::Idle) {
            return Err(TurnError::InvalidState(format!(
                "cannot begin prompt from state {:?}",
                self.state
            )));
        }
        let prompt_request_id = validate_request_id(prompt_request_id.into())?;
        if self.load_request_id.as_ref() == Some(&prompt_request_id) {
            return Err(TurnError::InvalidInput(
                "prompt request_id must differ from load request_id".into(),
            ));
        }
        self.prompt_request_id = Some(prompt_request_id.clone());
        self.state = AggregatorState::Prompting {
            request_id: prompt_request_id,
            cancel_requested: false,
        };
        Ok(())
    }

    /// Record a client-initiated cancellation for the active `session/prompt` and return
    /// the typed `session/cancel` JSON-RPC notification payload to send.
    pub fn request_cancel(&mut self) -> Result<CancelNotification, TurnError> {
        match &mut self.state {
            AggregatorState::Prompting {
                cancel_requested, ..
            } => {
                *cancel_requested = true;
                self.cancel_requested = true;
                CancelNotification::new(self.session_id.clone())
            }
            other => Err(TurnError::InvalidState(format!(
                "cannot request cancel from state {other:?}"
            ))),
        }
    }

    /// Parse and ingest a single newline-delimited JSON-RPC 2.0 frame.
    pub fn ingest_line(&mut self, line: &str) -> Result<IngestDisposition, TurnError> {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            return Err(TurnError::MalformedFrame("empty JSON-RPC line".into()));
        }
        let value: Value = serde_json::from_str(trimmed)
            .map_err(|err| TurnError::MalformedFrame(format!("invalid JSON: {err}")))?;
        self.ingest_frame(&value)
    }

    /// Ingest a parsed JSON-RPC 2.0 frame.
    pub fn ingest_frame(&mut self, frame: &Value) -> Result<IngestDisposition, TurnError> {
        let obj = validate_jsonrpc_object(frame)?;
        let has_id = obj.contains_key("id");
        let has_method = obj.contains_key("method");

        match (has_id, has_method) {
            // Notification (server -> client)
            (false, true) => {
                let method = required_non_empty_str(obj, "method", "JSON-RPC notification")?;
                if method != METHOD_SESSION_UPDATE {
                    self.ignored.other_notifications += 1;
                    return Ok(IngestDisposition::IgnoredNotification {
                        method: method.to_owned(),
                    });
                }
                let params = obj.get("params").ok_or_else(|| {
                    TurnError::MalformedFrame("session/update notification missing `params`".into())
                })?;
                let notif = SessionUpdateNotification::from_params(params)?;
                if notif.session_id != self.session_id {
                    self.ignored.session_mismatch += 1;
                    return Ok(IngestDisposition::IgnoredSessionMismatch {
                        received_session_id: notif.session_id,
                    });
                }

                match &self.state {
                    AggregatorState::Replaying { .. } => {
                        if let Err(reason) =
                            self.replay.push_checked(notif.update.clone(), self.limits)
                        {
                            self.replay_failure =
                                Some(TerminalFailure::ProtocolViolation(reason.clone()));
                            self.state = AggregatorState::Finished;
                            return Err(TurnError::MalformedFrame(reason));
                        }
                        Ok(IngestDisposition::ReplayUpdate(notif.update))
                    }
                    AggregatorState::Prompting { .. } => {
                        if let Err(reason) =
                            self.live.push_checked(notif.update.clone(), self.limits)
                        {
                            let outcome =
                                TurnOutcome::Failed(TerminalFailure::ProtocolViolation(reason));
                            self.outcome = Some(outcome.clone());
                            self.state = AggregatorState::Finished;
                            return Ok(IngestDisposition::TurnFinished(outcome));
                        }
                        Ok(IngestDisposition::LiveUpdate(notif.update))
                    }
                    AggregatorState::Idle => {
                        self.ignored.out_of_turn_updates += 1;
                        Ok(IngestDisposition::IgnoredNoActivePrompt)
                    }
                    AggregatorState::Finished => {
                        self.ignored.post_terminal_updates += 1;
                        Ok(IngestDisposition::IgnoredAfterTerminal)
                    }
                }
            }
            // Response (server -> client)
            (true, false) => {
                let id = RequestId::from_json(obj.get("id").expect("has_id was verified above"))?;
                let result_val = obj.get("result");
                let error_val = obj.get("error");
                if result_val.is_some() == error_val.is_some() {
                    return Err(TurnError::MalformedFrame(
                        "JSON-RPC response must contain exactly one of `result` or `error`".into(),
                    ));
                }

                match self.state.clone() {
                    AggregatorState::Replaying { request_id } => {
                        if id != request_id {
                            self.ignored.request_mismatch += 1;
                            return Ok(IngestDisposition::IgnoredRequestMismatch {
                                received_id: id,
                            });
                        }
                        if let Some(res) = result_val {
                            let res_obj = res.as_object().ok_or_else(|| {
                                TurnError::MalformedFrame(
                                    "session/load result must be a JSON object".into(),
                                )
                            })?;
                            if let Some(echoed_session_id) =
                                optional_non_empty_str(res_obj, "sessionId", "session/load result")?
                                && echoed_session_id != self.session_id
                            {
                                let reason = format!(
                                    "session/load response sessionId mismatch: expected `{}`, got `{echoed_session_id}`",
                                    self.session_id
                                );
                                self.replay_failure =
                                    Some(TerminalFailure::ProtocolViolation(reason.clone()));
                                self.state = AggregatorState::Finished;
                                return Err(TurnError::MalformedFrame(reason));
                            }
                            self.replay_completed = true;
                            self.state = AggregatorState::Idle;
                            Ok(IngestDisposition::ReplayCompleted)
                        } else {
                            let rpc_error = RpcError::from_json(error_val.expect("error present"))?;
                            self.replay_failure =
                                Some(TerminalFailure::RpcError(rpc_error.clone()));
                            self.state = AggregatorState::Finished;
                            Ok(IngestDisposition::ReplayFailed(rpc_error))
                        }
                    }
                    AggregatorState::Prompting {
                        request_id,
                        cancel_requested,
                    } => {
                        if id != request_id {
                            self.ignored.request_mismatch += 1;
                            return Ok(IngestDisposition::IgnoredRequestMismatch {
                                received_id: id,
                            });
                        }
                        let outcome = if let Some(res) = result_val {
                            let response = PromptResponse::from_json(res)?;
                            if let Some(echoed_session_id) = res
                                .as_object()
                                .and_then(|obj| obj.get("sessionId").and_then(Value::as_str))
                                && echoed_session_id != self.session_id
                            {
                                TurnOutcome::Failed(TerminalFailure::ProtocolViolation(format!(
                                    "session/prompt response sessionId mismatch: expected `{}`, got `{echoed_session_id}`",
                                    self.session_id
                                )))
                            } else if response.stop_reason.is_cancelled() {
                                TurnOutcome::Cancelled {
                                    response: Some(response),
                                    rpc_error: None,
                                    client_requested: cancel_requested,
                                }
                            } else {
                                TurnOutcome::Completed(response)
                            }
                        } else {
                            let rpc_error = RpcError::from_json(error_val.expect("error present"))?;
                            if rpc_error.code == RPC_ERROR_REQUEST_CANCELLED {
                                TurnOutcome::Cancelled {
                                    response: None,
                                    rpc_error: Some(rpc_error),
                                    client_requested: cancel_requested,
                                }
                            } else {
                                TurnOutcome::Failed(TerminalFailure::RpcError(rpc_error))
                            }
                        };
                        self.outcome = Some(outcome.clone());
                        self.state = AggregatorState::Finished;
                        Ok(IngestDisposition::TurnFinished(outcome))
                    }
                    AggregatorState::Idle => {
                        self.ignored.request_mismatch += 1;
                        Ok(IngestDisposition::IgnoredRequestMismatch { received_id: id })
                    }
                    AggregatorState::Finished => {
                        self.ignored.post_terminal_responses += 1;
                        Ok(IngestDisposition::IgnoredAfterTerminal)
                    }
                }
            }
            // Server-to-client request (has both `id` and `method`)
            (true, true) => {
                let id = RequestId::from_json(obj.get("id").expect("has_id verified"))?;
                let method = required_non_empty_str(obj, "method", "JSON-RPC request")?.to_owned();
                self.ignored.server_requests += 1;
                Ok(IngestDisposition::ServerRequest { id, method })
            }
            (false, false) => Err(TurnError::MalformedFrame(
                "JSON-RPC frame must contain `method` or `id`".into(),
            )),
        }
    }

    /// Record premature end-of-stream while a request is in flight.
    ///
    /// During `Prompting`, transitions to `Finished` with
    /// [`TurnOutcome::Failed(TerminalFailure::UnexpectedEof)`].
    /// During `Replaying`, records the replay failure and transitions to `Finished`.
    pub fn mark_eof(&mut self) -> Result<Option<TurnOutcome>, TurnError> {
        match self.state.clone() {
            AggregatorState::Prompting { request_id, .. } => {
                let outcome = TurnOutcome::Failed(TerminalFailure::UnexpectedEof { request_id });
                self.outcome = Some(outcome.clone());
                self.state = AggregatorState::Finished;
                Ok(Some(outcome))
            }
            AggregatorState::Replaying { request_id } => {
                self.replay_failure = Some(TerminalFailure::UnexpectedEof { request_id });
                self.state = AggregatorState::Finished;
                Ok(None)
            }
            other => Err(TurnError::InvalidState(format!(
                "cannot mark EOF from state {other:?}"
            ))),
        }
    }

    /// Consume the aggregator into a complete [`TurnSummary`].
    pub fn into_summary(self) -> TurnSummary {
        TurnSummary {
            session_id: self.session_id,
            load_request_id: self.load_request_id,
            prompt_request_id: self.prompt_request_id,
            replay: self.replay,
            replay_completed: self.replay_completed,
            replay_failure: self.replay_failure,
            live: self.live,
            cancel_requested: self.cancel_requested,
            outcome: self.outcome,
            ignored: self.ignored,
            verification_scope: VERIFICATION_SCOPE,
        }
    }
}

fn validate_session_id(session_id: String) -> Result<String, TurnError> {
    if session_id.trim().is_empty() {
        return Err(TurnError::InvalidInput(
            "session_id must not be empty".into(),
        ));
    }
    Ok(session_id)
}

fn validate_request_id(request_id: RequestId) -> Result<RequestId, TurnError> {
    if let RequestId::String(ref s) = request_id
        && s.trim().is_empty()
    {
        return Err(TurnError::InvalidInput(
            "string request_id must not be empty".into(),
        ));
    }
    Ok(request_id)
}

fn validate_jsonrpc_object(value: &Value) -> Result<&Map<String, Value>, TurnError> {
    let obj = value
        .as_object()
        .ok_or_else(|| TurnError::MalformedFrame("JSON-RPC frame must be a JSON object".into()))?;
    let version = obj.get("jsonrpc").and_then(Value::as_str);
    if version != Some(JSONRPC_VERSION) {
        return Err(TurnError::MalformedFrame(format!(
            "expected jsonrpc `{JSONRPC_VERSION}`, got {version:?}"
        )));
    }
    Ok(obj)
}

fn required_non_empty_str<'a>(
    obj: &'a Map<String, Value>,
    key: &str,
    context: &str,
) -> Result<&'a str, TurnError> {
    let val = obj
        .get(key)
        .and_then(Value::as_str)
        .ok_or_else(|| TurnError::MalformedFrame(format!("{context} missing string `{key}`")))?;
    if val.trim().is_empty() {
        return Err(TurnError::MalformedFrame(format!(
            "{context} field `{key}` must not be empty"
        )));
    }
    Ok(val)
}

fn optional_str(
    obj: &Map<String, Value>,
    key: &str,
    context: &str,
) -> Result<Option<String>, TurnError> {
    match obj.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(s)) => Ok(Some(s.clone())),
        Some(_) => Err(TurnError::MalformedFrame(format!(
            "{context} field `{key}` must be a string"
        ))),
    }
}

fn optional_non_empty_str<'a>(
    obj: &'a Map<String, Value>,
    key: &str,
    context: &str,
) -> Result<Option<&'a str>, TurnError> {
    match obj.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(s)) if !s.trim().is_empty() => Ok(Some(s.as_str())),
        Some(Value::String(_)) => Err(TurnError::MalformedFrame(format!(
            "{context} field `{key}` must not be empty"
        ))),
        Some(_) => Err(TurnError::MalformedFrame(format!(
            "{context} field `{key}` must be a string"
        ))),
    }
}

fn optional_u64(
    obj: &Map<String, Value>,
    key: &str,
    context: &str,
) -> Result<Option<u64>, TurnError> {
    match obj.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(v) => v.as_u64().map(Some).ok_or_else(|| {
            TurnError::MalformedFrame(format!("{context} field `{key}` must be u64"))
        }),
    }
}
