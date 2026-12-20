//! Typed ACP v1 session mode, model, and `thought_level` configuration option parsing,
//! validation, explicit `session/set_mode` requests, and session-scoped `current_mode_update` /
//! `config_option_update` tracking for Antigravity CLI (`1.5.31`).
//!
//! # Scope and verification boundary
//!
//! This module implements pure protocol data types, validation, request/response builders, and a
//! deterministic session-scoped options tracker for ACP (`protocolVersion: 1`, JSON-RPC 2.0
//! newline-delimited frames):
//! - Typed parsing and validation of `modes`, `models`, and `configOptions` (with dedicated views
//!   for `model` and `thought_level` categories, supporting flat string, flat object, and grouped
//!   select options).
//! - Explicit representation of unknown states (unreported catalogs, unlisted current values,
//!   conflicting `models` vs `configOptions` model values, unknown option categories/types, and
//!   unconfirmed or aborted `session/set_mode` outcomes).
//! - Explicit ACP `session/set_mode` JSON-RPC 2.0 request construction, target-mode validation,
//!   and response/update reconciliation.
//! - Strictly session-scoped `current_mode_update` and `config_option_update` notification
//!   ingestion that ignores foreign-session or unrelated notifications without mutating state.
//!
//! No transport, subprocess spawning, or live Antigravity CLI interaction is included here.
//! Verification is bounded to synthetic protocol fixtures only, and no live TUI synchrony is
//! claimed or guaranteed.

use serde_json::{Map, Value, json};
use std::collections::HashSet;
use std::fmt;

/// Target Antigravity CLI revision observed in the ACP probe.
pub const TARGET_ANTIGRAVITY_REVISION: &str = env!("ANTIGRAVITY_REVISION");

/// ACP protocol version observed during `initialize`.
pub const ACP_PROTOCOL_VERSION: u64 = 1;

/// JSON-RPC 2.0 protocol version string.
pub const JSONRPC_VERSION: &str = "2.0";

/// JSON-RPC method name for `session/set_mode`.
pub const METHOD_SESSION_SET_MODE: &str = "session/set_mode";

/// JSON-RPC method name for `session/set_model`.
pub const METHOD_SESSION_SET_MODEL: &str = "session/set_model";

/// JSON-RPC method name for `session/set_config_option`.
pub const METHOD_SESSION_SET_CONFIG_OPTION: &str = "session/set_config_option";

/// JSON-RPC notification method name for `session/update`.
pub const METHOD_SESSION_UPDATE: &str = "session/update";

/// `sessionUpdate` discriminator for current mode changes.
pub const UPDATE_CURRENT_MODE: &str = "current_mode_update";

/// `sessionUpdate` discriminator for configuration option updates.
pub const UPDATE_CONFIG_OPTION: &str = "config_option_update";

/// Truthful verification boundary for this module.
pub const VERIFICATION_SCOPE: &str = "synthetic ACP protocol fixtures only (no transport, no live Antigravity CLI process, no TUI synchrony guarantee)";

/// Errors returned while parsing, validating, or updating ACP session modes and config options.
#[derive(Debug, Clone, PartialEq)]
pub enum OptionsError {
    /// Caller supplied an invalid input (e.g. empty session ID or mode ID).
    InvalidInput(String),
    /// Server message, snapshot, or notification violated the expected JSON-RPC 2.0 / ACP schema.
    InvalidMessage(String),
    /// JSON-RPC response ID did not match the expected request ID.
    ResponseIdMismatch {
        expected: RequestId,
        actual: Option<RequestId>,
    },
    /// Server returned a JSON-RPC error object.
    Rpc(RpcError),
    /// Snapshot or request targeted a different `sessionId` than the tracker.
    SessionIdMismatch { expected: String, actual: String },
    /// Attempted to validate a mode change when the session's available modes are unknown.
    UnknownModeState { session_id: String },
    /// Requested or reported mode ID is not present in `availableModes`.
    UnknownMode {
        requested: String,
        available: Vec<String>,
    },
    /// Attempted to issue a `session/set_mode` request while another is already in flight.
    PendingRequestActive { in_flight: RequestId },
    /// Attempted to complete or abort a `session/set_mode` request when none is pending.
    NoPendingRequest,
    /// Attempted to validate a model change when no available model catalog is known.
    UnknownModelState { session_id: String },
    /// Requested model ID is not present as an exact match in declared available models.
    UnknownModel {
        requested: String,
        available: Vec<String>,
    },
    /// Attempted to issue a model selection request while another is already in flight.
    PendingModelRequestActive { in_flight: RequestId },
    /// Attempted to complete or abort a model selection request when none is pending.
    NoPendingModelRequest,
}

impl fmt::Display for OptionsError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidInput(msg) => write!(f, "invalid ACP options input: {msg}"),
            Self::InvalidMessage(msg) => write!(f, "invalid ACP options message: {msg}"),
            Self::ResponseIdMismatch { expected, actual } => match actual {
                Some(actual) => write!(
                    f,
                    "JSON-RPC response id mismatch: expected {expected}, got {actual}"
                ),
                None => write!(f, "JSON-RPC response missing id (expected {expected})"),
            },
            Self::Rpc(err) => write!(f, "{err}"),
            Self::SessionIdMismatch { expected, actual } => write!(
                f,
                "ACP sessionId mismatch: expected `{expected}`, got `{actual}`"
            ),
            Self::UnknownModeState { session_id } => write!(
                f,
                "available session modes are unknown for session `{session_id}`"
            ),
            Self::UnknownMode {
                requested,
                available,
            } => write!(
                f,
                "mode `{requested}` is not in availableModes ({available:?})"
            ),
            Self::PendingRequestActive { in_flight } => write!(
                f,
                "session/set_mode request {in_flight} is already in flight"
            ),
            Self::NoPendingRequest => write!(f, "no session/set_mode request is in flight"),
            Self::UnknownModelState { session_id } => write!(
                f,
                "available session models are unknown for session `{session_id}`"
            ),
            Self::UnknownModel {
                requested,
                available,
            } => write!(
                f,
                "model `{requested}` is not in available models ({available:?})"
            ),
            Self::PendingModelRequestActive { in_flight } => write!(
                f,
                "session model selection request {in_flight} is already in flight"
            ),
            Self::NoPendingModelRequest => {
                write!(f, "no session model selection request is in flight")
            }
        }
    }
}

impl std::error::Error for OptionsError {}

/// JSON-RPC 2.0 request/response identifier (integer or non-empty string).
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum RequestId {
    Integer(i64),
    String(String),
}

impl RequestId {
    pub fn from_json(value: &Value) -> Result<Self, OptionsError> {
        if let Some(n) = value.as_i64() {
            return Ok(Self::Integer(n));
        }
        if let Some(s) = value.as_str() {
            if s.is_empty() {
                return Err(OptionsError::InvalidMessage(
                    "JSON-RPC id string must not be empty".into(),
                ));
            }
            return Ok(Self::String(s.to_owned()));
        }
        Err(OptionsError::InvalidMessage(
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

/// JSON-RPC 2.0 error payload.
#[derive(Debug, Clone, PartialEq)]
pub struct RpcError {
    pub code: i64,
    pub message: String,
    pub data: Option<Value>,
}

impl RpcError {
    pub fn from_json(value: &Value) -> Result<Self, OptionsError> {
        let obj = value.as_object().ok_or_else(|| {
            OptionsError::InvalidMessage("JSON-RPC error must be an object".into())
        })?;
        let code = obj.get("code").and_then(Value::as_i64).ok_or_else(|| {
            OptionsError::InvalidMessage("JSON-RPC error missing integer `code`".into())
        })?;
        let message = obj
            .get("message")
            .and_then(Value::as_str)
            .ok_or_else(|| {
                OptionsError::InvalidMessage("JSON-RPC error missing string `message`".into())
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

/// Explicit resolution status for a session mode, model, or configuration option selection.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SelectionStatus {
    /// Reported value is present and matches a declared available option.
    Known,
    /// Reported value is non-empty, but is not present in the declared available options
    /// (or the available options catalog is absent/empty).
    Unlisted,
    /// Option or current value has not been reported by the server.
    Unknown,
}

impl SelectionStatus {
    pub fn is_known(self) -> bool {
        matches!(self, Self::Known)
    }

    pub fn is_unknown_or_unlisted(self) -> bool {
        !self.is_known()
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
    pub fn from_json(value: &Value) -> Result<Self, OptionsError> {
        let obj = value.as_object().ok_or_else(|| {
            OptionsError::InvalidMessage("session mode entry must be an object".into())
        })?;
        Ok(Self {
            id: required_non_empty_string(obj, "id", "session mode")?,
            name: required_non_empty_string(obj, "name", "session mode")?,
            description: optional_string(obj, "description", "session mode")?,
            meta: optional_meta(obj, "session mode")?,
        })
    }

    pub fn to_json(&self) -> Value {
        let mut obj = Map::new();
        obj.insert("id".into(), Value::String(self.id.clone()));
        obj.insert("name".into(), Value::String(self.name.clone()));
        if let Some(desc) = &self.description {
            obj.insert("description".into(), Value::String(desc.clone()));
        }
        if let Some(meta) = &self.meta {
            obj.insert("_meta".into(), Value::Object(meta.clone()));
        }
        Value::Object(obj)
    }
}

/// Active and available modes for an ACP session (`modes`).
#[derive(Debug, Clone, PartialEq)]
pub struct SessionModeState {
    pub current_mode_id: String,
    pub available_modes: Vec<SessionMode>,
    /// `true` when `available_modes` was supplied by a `modes` snapshot; `false` when only a
    /// `current_mode_update` has been observed without a mode catalog.
    pub available_modes_known: bool,
}

impl SessionModeState {
    /// Parse and validate an ACP `modes` object.
    ///
    /// Rejects malformed shapes, empty IDs, and duplicate `availableModes` IDs. Preserves
    /// unlisted `currentModeId` values so callers can inspect unknown states explicitly via
    /// [`Self::selection_status`] or enforce membership via [`Self::validate_current_known`].
    pub fn from_json(value: &Value) -> Result<Self, OptionsError> {
        let obj = value
            .as_object()
            .ok_or_else(|| OptionsError::InvalidMessage("`modes` must be an object".into()))?;
        let current_mode_id = required_non_empty_string(obj, "currentModeId", "modes")?;
        let raw_modes = obj
            .get("availableModes")
            .and_then(Value::as_array)
            .ok_or_else(|| {
                OptionsError::InvalidMessage("`modes.availableModes` must be an array".into())
            })?;
        let mut available_modes = Vec::with_capacity(raw_modes.len());
        let mut seen_ids = HashSet::with_capacity(raw_modes.len());
        for entry in raw_modes {
            let mode = SessionMode::from_json(entry)?;
            if !seen_ids.insert(mode.id.clone()) {
                return Err(OptionsError::InvalidMessage(format!(
                    "duplicate mode id `{}` in `modes.availableModes`",
                    mode.id
                )));
            }
            available_modes.push(mode);
        }
        Ok(Self {
            current_mode_id,
            available_modes,
            available_modes_known: true,
        })
    }

    /// Construct a mode state observed only from a `current_mode_update` before any catalog.
    pub fn from_observed_mode(current_mode_id: String) -> Self {
        Self {
            current_mode_id,
            available_modes: Vec::new(),
            available_modes_known: false,
        }
    }

    /// Look up the [`SessionMode`] matching `current_mode_id`, if present in `available_modes`.
    pub fn current_mode(&self) -> Option<&SessionMode> {
        self.available_modes
            .iter()
            .find(|mode| mode.id == self.current_mode_id)
    }

    /// Return whether `current_mode_id` is known against the declared `available_modes` catalog.
    pub fn selection_status(&self) -> SelectionStatus {
        if self.available_modes_known && self.current_mode().is_some() {
            SelectionStatus::Known
        } else {
            SelectionStatus::Unlisted
        }
    }

    /// Return `true` iff `mode_id` is listed in `available_modes`.
    pub fn contains_mode(&self, mode_id: &str) -> bool {
        self.available_modes_known && self.available_modes.iter().any(|m| m.id == mode_id)
    }

    /// Return the list of declared mode IDs.
    pub fn available_mode_ids(&self) -> Vec<String> {
        self.available_modes.iter().map(|m| m.id.clone()).collect()
    }

    /// Fail closed unless `current_mode_id` is present in a known `available_modes` catalog.
    pub fn validate_current_known(&self) -> Result<&SessionMode, OptionsError> {
        self.current_mode()
            .filter(|_| self.available_modes_known)
            .ok_or_else(|| OptionsError::UnknownMode {
                requested: self.current_mode_id.clone(),
                available: self.available_mode_ids(),
            })
    }

    /// Fail closed unless `target_mode_id` is a non-empty ID present in `available_modes`.
    pub fn validate_target_mode(
        &self,
        session_id: &str,
        target_mode_id: &str,
    ) -> Result<&SessionMode, OptionsError> {
        validate_non_empty_input(target_mode_id, "modeId")?;
        if !self.available_modes_known {
            return Err(OptionsError::UnknownModeState {
                session_id: session_id.to_owned(),
            });
        }
        self.available_modes
            .iter()
            .find(|mode| mode.id == target_mode_id)
            .ok_or_else(|| OptionsError::UnknownMode {
                requested: target_mode_id.to_owned(),
                available: self.available_mode_ids(),
            })
    }

    pub fn to_json(&self) -> Value {
        json!({
            "currentModeId": self.current_mode_id,
            "availableModes": self.available_modes.iter().map(SessionMode::to_json).collect::<Vec<_>>(),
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
    pub fn from_json(value: &Value) -> Result<Self, OptionsError> {
        let obj = value.as_object().ok_or_else(|| {
            OptionsError::InvalidMessage("session model entry must be an object".into())
        })?;
        Ok(Self {
            model_id: required_non_empty_string(obj, "modelId", "session model")?,
            name: required_non_empty_string(obj, "name", "session model")?,
            description: optional_string(obj, "description", "session model")?,
            meta: optional_meta(obj, "session model")?,
        })
    }

    pub fn to_json(&self) -> Value {
        let mut obj = Map::new();
        obj.insert("modelId".into(), Value::String(self.model_id.clone()));
        obj.insert("name".into(), Value::String(self.name.clone()));
        if let Some(desc) = &self.description {
            obj.insert("description".into(), Value::String(desc.clone()));
        }
        if let Some(meta) = &self.meta {
            obj.insert("_meta".into(), Value::Object(meta.clone()));
        }
        Value::Object(obj)
    }
}

/// Active and available models reported in the session `models` field.
#[derive(Debug, Clone, PartialEq)]
pub struct SessionModelState {
    pub current_model_id: String,
    pub available_models: Vec<SessionModelInfo>,
}

impl SessionModelState {
    pub fn from_json(value: &Value) -> Result<Self, OptionsError> {
        let obj = value
            .as_object()
            .ok_or_else(|| OptionsError::InvalidMessage("`models` must be an object".into()))?;
        let current_model_id = required_non_empty_string(obj, "currentModelId", "models")?;
        let raw_models = obj
            .get("availableModels")
            .and_then(Value::as_array)
            .ok_or_else(|| {
                OptionsError::InvalidMessage("`models.availableModels` must be an array".into())
            })?;
        let mut available_models = Vec::with_capacity(raw_models.len());
        let mut seen_ids = HashSet::with_capacity(raw_models.len());
        for entry in raw_models {
            let model = SessionModelInfo::from_json(entry)?;
            if !seen_ids.insert(model.model_id.clone()) {
                return Err(OptionsError::InvalidMessage(format!(
                    "duplicate modelId `{}` in `models.availableModels`",
                    model.model_id
                )));
            }
            available_models.push(model);
        }
        Ok(Self {
            current_model_id,
            available_models,
        })
    }

    pub fn current_model(&self) -> Option<&SessionModelInfo> {
        self.available_models
            .iter()
            .find(|m| m.model_id == self.current_model_id)
    }

    pub fn selection_status(&self) -> SelectionStatus {
        if self.current_model().is_some() {
            SelectionStatus::Known
        } else {
            SelectionStatus::Unlisted
        }
    }

    /// Return `true` iff `model_id` is an exact match in `available_models`.
    pub fn contains_model(&self, model_id: &str) -> bool {
        self.available_models.iter().any(|m| m.model_id == model_id)
    }

    /// Return the list of declared model IDs.
    pub fn available_model_ids(&self) -> Vec<String> {
        self.available_models
            .iter()
            .map(|m| m.model_id.clone())
            .collect()
    }

    /// Fail closed unless `target_model_id` is a non-empty exact match in `available_models`.
    pub fn validate_target_model(
        &self,
        target_model_id: &str,
    ) -> Result<&SessionModelInfo, OptionsError> {
        validate_non_empty_input(target_model_id, "modelId")?;
        self.available_models
            .iter()
            .find(|m| m.model_id == target_model_id)
            .ok_or_else(|| OptionsError::UnknownModel {
                requested: target_model_id.to_owned(),
                available: self.available_model_ids(),
            })
    }

    pub fn to_json(&self) -> Value {
        json!({
            "currentModelId": self.current_model_id,
            "availableModels": self.available_models.iter().map(SessionModelInfo::to_json).collect::<Vec<_>>(),
        })
    }
}

/// Semantic category of an ACP `SessionConfigOption`.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum ConfigOptionCategory {
    Model,
    ThoughtLevel,
    Mode,
    /// Forward-compatible unknown non-empty category string.
    Other(String),
    /// Category was omitted or `null`.
    Unspecified,
}

impl ConfigOptionCategory {
    pub fn parse(raw: Option<&str>) -> Self {
        match raw {
            None => Self::Unspecified,
            Some("model") => Self::Model,
            Some("thought_level") => Self::ThoughtLevel,
            Some("mode") => Self::Mode,
            Some(other) => Self::Other(other.to_owned()),
        }
    }

    pub fn as_str(&self) -> Option<&str> {
        match self {
            Self::Model => Some("model"),
            Self::ThoughtLevel => Some("thought_level"),
            Self::Mode => Some("mode"),
            Self::Other(s) => Some(s.as_str()),
            Self::Unspecified => None,
        }
    }
}

/// Control type of an ACP `SessionConfigOption`.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum ConfigOptionType {
    Select,
    Boolean,
    /// Forward-compatible unknown non-empty type string.
    Other(String),
    /// Type was omitted or `null`.
    Unspecified,
}

impl ConfigOptionType {
    pub fn parse(raw: Option<&str>) -> Self {
        match raw {
            None => Self::Unspecified,
            Some("select") => Self::Select,
            Some("boolean") => Self::Boolean,
            Some(other) => Self::Other(other.to_owned()),
        }
    }

    pub fn as_str(&self) -> Option<&str> {
        match self {
            Self::Select => Some("select"),
            Self::Boolean => Some("boolean"),
            Self::Other(s) => Some(s.as_str()),
            Self::Unspecified => None,
        }
    }
}

/// A single selectable choice within a `select` configuration option.
#[derive(Debug, Clone, PartialEq)]
pub struct ConfigSelectChoice {
    pub value: String,
    pub name: String,
    pub description: Option<String>,
    pub group: Option<String>,
    pub group_name: Option<String>,
    pub meta: Option<Map<String, Value>>,
}

/// Declared choices for a `SessionConfigOption`.
#[derive(Debug, Clone, PartialEq)]
pub enum ConfigOptionChoices {
    /// Parsed select choices (from string values, option objects, or grouped option objects).
    Select(Vec<ConfigSelectChoice>),
    /// Uninterpreted raw `options` payload for non-select or unknown option types.
    Raw(Value),
    /// No `options` field was provided.
    None,
}

/// Current value of a `SessionConfigOption`.
#[derive(Debug, Clone, PartialEq)]
pub enum ConfigOptionValue {
    String(String),
    Bool(bool),
    Other(Value),
    Unset,
}

impl ConfigOptionValue {
    pub fn as_str(&self) -> Option<&str> {
        match self {
            Self::String(s) => Some(s.as_str()),
            _ => None,
        }
    }

    pub fn as_bool(&self) -> Option<bool> {
        match self {
            Self::Bool(b) => Some(*b),
            _ => None,
        }
    }
}

/// Typed ACP session configuration option from `configOptions` or `config_option_update`.
#[derive(Debug, Clone, PartialEq)]
pub struct SessionConfigOption {
    pub id: String,
    pub name: String,
    pub description: Option<String>,
    pub category: ConfigOptionCategory,
    pub option_type: ConfigOptionType,
    pub current_value: ConfigOptionValue,
    pub choices: ConfigOptionChoices,
    pub meta: Option<Map<String, Value>>,
}

impl SessionConfigOption {
    pub fn from_json(value: &Value) -> Result<Self, OptionsError> {
        let obj = value.as_object().ok_or_else(|| {
            OptionsError::InvalidMessage("configOption entry must be an object".into())
        })?;
        let id = required_non_empty_string(obj, "id", "configOption")?;
        let name = required_non_empty_string(obj, "name", "configOption")?;
        let description = optional_string(obj, "description", "configOption")?;
        let category_raw = optional_non_empty_string(obj, "category", "configOption")?;
        let type_raw = optional_non_empty_string(obj, "type", "configOption")?;
        let category = ConfigOptionCategory::parse(category_raw.as_deref());
        let option_type = ConfigOptionType::parse(type_raw.as_deref());
        let meta = optional_meta(obj, "configOption")?;

        let current_value = match obj.get("currentValue") {
            None | Some(Value::Null) => ConfigOptionValue::Unset,
            Some(Value::String(s)) => {
                if s.trim().is_empty() {
                    return Err(OptionsError::InvalidMessage(format!(
                        "configOption `{id}` has empty string `currentValue`"
                    )));
                }
                ConfigOptionValue::String(s.clone())
            }
            Some(Value::Bool(b)) => ConfigOptionValue::Bool(*b),
            Some(other) => ConfigOptionValue::Other(other.clone()),
        };

        // Enforce type-specific value and choice schema constraints.
        let choices = match &option_type {
            ConfigOptionType::Select => {
                match &current_value {
                    ConfigOptionValue::String(_) | ConfigOptionValue::Unset => {}
                    _ => {
                        return Err(OptionsError::InvalidMessage(format!(
                            "select configOption `{id}` requires string or null `currentValue`"
                        )));
                    }
                }
                match obj.get("options") {
                    None | Some(Value::Null) => ConfigOptionChoices::None,
                    Some(raw) => ConfigOptionChoices::Select(parse_select_choices(raw, &id)?),
                }
            }
            ConfigOptionType::Boolean => {
                match &current_value {
                    ConfigOptionValue::Bool(_) | ConfigOptionValue::Unset => {}
                    _ => {
                        return Err(OptionsError::InvalidMessage(format!(
                            "boolean configOption `{id}` requires boolean or null `currentValue`"
                        )));
                    }
                }
                match obj.get("options") {
                    None | Some(Value::Null) => ConfigOptionChoices::None,
                    Some(raw) => ConfigOptionChoices::Raw(raw.clone()),
                }
            }
            ConfigOptionType::Other(_) | ConfigOptionType::Unspecified => {
                match obj.get("options") {
                    None | Some(Value::Null) => ConfigOptionChoices::None,
                    Some(raw) => ConfigOptionChoices::Raw(raw.clone()),
                }
            }
        };

        Ok(Self {
            id,
            name,
            description,
            category,
            option_type,
            current_value,
            choices,
            meta,
        })
    }

    /// Return the select choices slice when this option has parsed select choices.
    pub fn select_choices(&self) -> Option<&[ConfigSelectChoice]> {
        match &self.choices {
            ConfigOptionChoices::Select(list) => Some(list.as_slice()),
            _ => None,
        }
    }

    /// Look up the currently selected [`ConfigSelectChoice`], if present in `choices`.
    pub fn current_select_choice(&self) -> Option<&ConfigSelectChoice> {
        let current = self.current_value.as_str()?;
        self.select_choices()?
            .iter()
            .find(|choice| choice.value == current)
    }

    /// Return `true` iff `value` is listed among this option's select choices.
    pub fn is_valid_choice(&self, value: &str) -> bool {
        self.select_choices()
            .is_some_and(|choices| choices.iter().any(|c| c.value == value))
    }

    /// Evaluate whether `current_value` is known, unlisted, or unknown against the option schema.
    pub fn selection_status(&self) -> SelectionStatus {
        match &self.option_type {
            ConfigOptionType::Select => match &self.current_value {
                ConfigOptionValue::Unset => SelectionStatus::Unknown,
                ConfigOptionValue::String(current) => match &self.choices {
                    ConfigOptionChoices::Select(choices)
                        if choices.iter().any(|c| c.value == *current) =>
                    {
                        SelectionStatus::Known
                    }
                    _ => SelectionStatus::Unlisted,
                },
                _ => SelectionStatus::Unlisted,
            },
            ConfigOptionType::Boolean => match &self.current_value {
                ConfigOptionValue::Bool(_) => SelectionStatus::Known,
                ConfigOptionValue::Unset => SelectionStatus::Unknown,
                _ => SelectionStatus::Unlisted,
            },
            ConfigOptionType::Other(_) | ConfigOptionType::Unspecified => match &self.current_value
            {
                ConfigOptionValue::Unset => SelectionStatus::Unknown,
                _ => SelectionStatus::Unlisted,
            },
        }
    }

    pub fn to_json(&self) -> Value {
        let mut obj = Map::new();
        obj.insert("id".into(), Value::String(self.id.clone()));
        obj.insert("name".into(), Value::String(self.name.clone()));
        if let Some(desc) = &self.description {
            obj.insert("description".into(), Value::String(desc.clone()));
        }
        if let Some(cat) = self.category.as_str() {
            obj.insert("category".into(), Value::String(cat.to_owned()));
        }
        if let Some(kind) = self.option_type.as_str() {
            obj.insert("type".into(), Value::String(kind.to_owned()));
        }
        match &self.current_value {
            ConfigOptionValue::String(s) => {
                obj.insert("currentValue".into(), Value::String(s.clone()));
            }
            ConfigOptionValue::Bool(b) => {
                obj.insert("currentValue".into(), Value::Bool(*b));
            }
            ConfigOptionValue::Other(v) => {
                obj.insert("currentValue".into(), v.clone());
            }
            ConfigOptionValue::Unset => {}
        }
        match &self.choices {
            ConfigOptionChoices::Select(list) => {
                let mut entries = Vec::new();
                let mut idx = 0;
                while idx < list.len() {
                    if let Some(group_id) = &list[idx].group {
                        let group_name = list[idx]
                            .group_name
                            .as_deref()
                            .unwrap_or(group_id.as_str());
                        let mut group_opts = Vec::new();
                        while idx < list.len()
                            && list[idx].group.as_deref() == Some(group_id.as_str())
                        {
                            group_opts.push(choice_to_json(&list[idx]));
                            idx += 1;
                        }
                        entries.push(json!({
                            "group": group_id,
                            "name": group_name,
                            "options": group_opts,
                        }));
                    } else {
                        entries.push(choice_to_json(&list[idx]));
                        idx += 1;
                    }
                }
                obj.insert("options".into(), Value::Array(entries));
            }
            ConfigOptionChoices::Raw(raw) => {
                obj.insert("options".into(), raw.clone());
            }
            ConfigOptionChoices::None => {}
        }
        if let Some(meta) = &self.meta {
            obj.insert("_meta".into(), Value::Object(meta.clone()));
        }
        Value::Object(obj)
    }
}

fn choice_to_json(choice: &ConfigSelectChoice) -> Value {
    let mut obj = Map::new();
    obj.insert("value".into(), Value::String(choice.value.clone()));
    obj.insert("name".into(), Value::String(choice.name.clone()));
    if let Some(desc) = &choice.description {
        obj.insert("description".into(), Value::String(desc.clone()));
    }
    if let Some(meta) = &choice.meta {
        obj.insert("_meta".into(), Value::Object(meta.clone()));
    }
    Value::Object(obj)
}

/// Typed view of a `category: "model"` configuration option.
#[derive(Debug, Clone, PartialEq)]
pub struct ModelOptionView {
    pub option_id: String,
    pub name: String,
    pub current_model_id: Option<String>,
    pub status: SelectionStatus,
    pub available_models: Vec<ConfigSelectChoice>,
}

impl ModelOptionView {
    pub fn from_config_option(option: &SessionConfigOption) -> Result<Self, OptionsError> {
        if option.category != ConfigOptionCategory::Model {
            return Err(OptionsError::InvalidMessage(format!(
                "configOption `{}` has category {:?}, expected `model`",
                option.id, option.category
            )));
        }
        let available_models = option.select_choices().unwrap_or(&[]).to_vec();
        Ok(Self {
            option_id: option.id.clone(),
            name: option.name.clone(),
            current_model_id: option.current_value.as_str().map(ToOwned::to_owned),
            status: option.selection_status(),
            available_models,
        })
    }

    /// Return `true` iff `model_id` is an exact match in `available_models`.
    pub fn contains_model(&self, model_id: &str) -> bool {
        self.available_models.iter().any(|c| c.value == model_id)
    }

    /// Return the list of declared model IDs from this config option.
    pub fn available_model_ids(&self) -> Vec<String> {
        self.available_models
            .iter()
            .map(|c| c.value.clone())
            .collect()
    }

    /// Fail closed unless `target_model_id` is a non-empty exact match in `available_models`.
    pub fn validate_target_model(
        &self,
        target_model_id: &str,
    ) -> Result<&ConfigSelectChoice, OptionsError> {
        validate_non_empty_input(target_model_id, "modelId")?;
        self.available_models
            .iter()
            .find(|c| c.value == target_model_id)
            .ok_or_else(|| OptionsError::UnknownModel {
                requested: target_model_id.to_owned(),
                available: self.available_model_ids(),
            })
    }
}

/// Typed view of a `category: "thought_level"` configuration option.
#[derive(Debug, Clone, PartialEq)]
pub struct ThoughtLevelOptionView {
    pub option_id: String,
    pub name: String,
    pub current_level: Option<String>,
    pub status: SelectionStatus,
    pub available_levels: Vec<ConfigSelectChoice>,
}

impl ThoughtLevelOptionView {
    pub fn from_config_option(option: &SessionConfigOption) -> Result<Self, OptionsError> {
        if option.category != ConfigOptionCategory::ThoughtLevel {
            return Err(OptionsError::InvalidMessage(format!(
                "configOption `{}` has category {:?}, expected `thought_level`",
                option.id, option.category
            )));
        }
        let available_levels = option.select_choices().unwrap_or(&[]).to_vec();
        Ok(Self {
            option_id: option.id.clone(),
            name: option.name.clone(),
            current_level: option.current_value.as_str().map(ToOwned::to_owned),
            status: option.selection_status(),
            available_levels,
        })
    }
}

/// Authoritative source(s) that reported the active session model.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ModelSource {
    /// Reported only by `models`.
    SessionModels,
    /// Reported only by `configOptions` (`category: "model"`).
    ConfigOption,
    /// Reported identically by both `models` and `configOptions` (`category: "model"`).
    BothAgree,
}

/// Reconciled model state across `models` and `configOptions` (`category: "model"`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ResolvedModelState {
    /// Active model ID is known and validated against declared available choices.
    Known {
        model_id: String,
        source: ModelSource,
    },
    /// Active model ID was reported, but is not present in the declared available choices.
    Unlisted {
        model_id: String,
        source: ModelSource,
    },
    /// `models.currentModelId` and `configOptions[category="model"].currentValue` disagree.
    Conflict {
        models_current: String,
        config_option_current: String,
    },
    /// Neither `models` nor a `model` config option reported a current model.
    Unknown,
}

/// Typed snapshot of `modes`, `models`, and `configOptions` from a session response
/// (`session/new`, `session/load`, or `session/resume`).
#[derive(Debug, Clone, PartialEq)]
pub struct SessionOptionsSnapshot {
    pub session_id: Option<String>,
    pub modes: Option<SessionModeState>,
    pub models: Option<SessionModelState>,
    pub config_options: Option<Vec<SessionConfigOption>>,
    pub meta: Option<Map<String, Value>>,
}

impl SessionOptionsSnapshot {
    pub fn from_session_result(value: &Value) -> Result<Self, OptionsError> {
        let obj = value.as_object().ok_or_else(|| {
            OptionsError::InvalidMessage("session result must be a JSON object".into())
        })?;
        let session_id = optional_non_empty_string(obj, "sessionId", "session result")?;
        let modes = match obj.get("modes") {
            None | Some(Value::Null) => None,
            Some(v) => Some(SessionModeState::from_json(v)?),
        };
        let models = match obj.get("models") {
            None | Some(Value::Null) => None,
            Some(v) => Some(SessionModelState::from_json(v)?),
        };
        let config_options = match obj.get("configOptions") {
            None | Some(Value::Null) => None,
            Some(v) => Some(parse_config_options_list(v, "session result")?),
        };
        let meta = optional_meta(obj, "session result")?;
        Ok(Self {
            session_id,
            modes,
            models,
            config_options,
            meta,
        })
    }

    pub fn mode_selection_status(&self) -> SelectionStatus {
        self.modes
            .as_ref()
            .map_or(SelectionStatus::Unknown, SessionModeState::selection_status)
    }

    pub fn config_option(&self, id: &str) -> Option<&SessionConfigOption> {
        self.config_options
            .as_deref()?
            .iter()
            .find(|opt| opt.id == id)
    }

    pub fn model_option(&self) -> Option<ModelOptionView> {
        let opt = self
            .config_options
            .as_deref()?
            .iter()
            .find(|o| o.category == ConfigOptionCategory::Model)?;
        ModelOptionView::from_config_option(opt).ok()
    }

    pub fn thought_level_option(&self) -> Option<ThoughtLevelOptionView> {
        let opt = self
            .config_options
            .as_deref()?
            .iter()
            .find(|o| o.category == ConfigOptionCategory::ThoughtLevel)?;
        ThoughtLevelOptionView::from_config_option(opt).ok()
    }

    pub fn resolved_model(&self) -> ResolvedModelState {
        reconcile_model_state(self.models.as_ref(), self.model_option().as_ref())
    }

    pub fn resolved_thought_level(&self) -> SelectionStatus {
        self.thought_level_option()
            .map_or(SelectionStatus::Unknown, |view| view.status)
    }
}

/// Explicit ACP `session/set_mode` JSON-RPC 2.0 request payload.
#[derive(Debug, Clone, PartialEq)]
pub struct SetModeRequest {
    pub session_id: String,
    pub mode_id: String,
    pub meta: Option<Map<String, Value>>,
}

impl SetModeRequest {
    pub fn new(
        session_id: impl Into<String>,
        mode_id: impl Into<String>,
    ) -> Result<Self, OptionsError> {
        let session_id = session_id.into();
        let mode_id = mode_id.into();
        validate_non_empty_input(&session_id, "sessionId")?;
        validate_non_empty_input(&mode_id, "modeId")?;
        Ok(Self {
            session_id,
            mode_id,
            meta: None,
        })
    }

    pub fn with_meta(mut self, meta: Map<String, Value>) -> Self {
        self.meta = Some(meta);
        self
    }

    /// Validate that `mode_id` is declared in `modes.availableModes` before sending the request.
    pub fn validate_against_modes<'a>(
        &self,
        modes: Option<&'a SessionModeState>,
    ) -> Result<&'a SessionMode, OptionsError> {
        let state = modes.ok_or_else(|| OptionsError::UnknownModeState {
            session_id: self.session_id.clone(),
        })?;
        state.validate_target_mode(&self.session_id, &self.mode_id)
    }

    pub fn to_params_json(&self) -> Value {
        let mut map = Map::new();
        map.insert("sessionId".into(), Value::String(self.session_id.clone()));
        map.insert("modeId".into(), Value::String(self.mode_id.clone()));
        if let Some(meta) = &self.meta {
            map.insert("_meta".into(), Value::Object(meta.clone()));
        }
        Value::Object(map)
    }

    pub fn to_jsonrpc_request(&self, id: &RequestId) -> Value {
        json!({
            "jsonrpc": JSONRPC_VERSION,
            "id": id.to_json(),
            "method": METHOD_SESSION_SET_MODE,
            "params": self.to_params_json(),
        })
    }

    pub fn from_jsonrpc_request(value: &Value) -> Result<(RequestId, Self), OptionsError> {
        let obj = validate_jsonrpc_object(value)?;
        let id_val = obj.get("id").ok_or_else(|| {
            OptionsError::InvalidMessage("session/set_mode request missing `id`".into())
        })?;
        let id = RequestId::from_json(id_val)?;
        let method = required_non_empty_string(obj, "method", "session/set_mode request")?;
        if method != METHOD_SESSION_SET_MODE {
            return Err(OptionsError::InvalidMessage(format!(
                "expected method `{METHOD_SESSION_SET_MODE}`, got `{method}`"
            )));
        }
        let params = obj
            .get("params")
            .and_then(Value::as_object)
            .ok_or_else(|| {
                OptionsError::InvalidMessage(
                    "session/set_mode request missing object `params`".into(),
                )
            })?;
        let session_id = required_non_empty_string(params, "sessionId", "session/set_mode params")?;
        let mode_id = required_non_empty_string(params, "modeId", "session/set_mode params")?;
        let meta = optional_meta(params, "session/set_mode params")?;
        let mut req = Self::new(session_id, mode_id)?;
        if let Some(m) = meta {
            req = req.with_meta(m);
        }
        Ok((id, req))
    }
}

/// Validated `session/set_mode` JSON-RPC 2.0 result payload.
#[derive(Debug, Clone, PartialEq)]
pub struct SetModeResponse {
    pub meta: Option<Map<String, Value>>,
}

impl SetModeResponse {
    pub fn from_json(value: &Value) -> Result<Self, OptionsError> {
        match value {
            Value::Null => Ok(Self { meta: None }),
            Value::Object(obj) => Ok(Self {
                meta: optional_meta(obj, METHOD_SESSION_SET_MODE)?,
            }),
            _ => Err(OptionsError::InvalidMessage(
                "session/set_mode result must be an object or null".into(),
            )),
        }
    }

    pub fn parse_jsonrpc_response(
        expected_id: &RequestId,
        envelope: &Value,
    ) -> Result<Self, OptionsError> {
        let obj = validate_jsonrpc_object(envelope)?;
        let actual_id = match obj.get("id") {
            Some(raw_id) => Some(RequestId::from_json(raw_id)?),
            None => None,
        };
        if actual_id.as_ref() != Some(expected_id) {
            return Err(OptionsError::ResponseIdMismatch {
                expected: expected_id.clone(),
                actual: actual_id,
            });
        }
        let has_result = obj.contains_key("result");
        let has_error = obj.contains_key("error");
        match (has_result, has_error) {
            (true, true) => Err(OptionsError::InvalidMessage(
                "JSON-RPC response cannot contain both `result` and `error`".into(),
            )),
            (false, false) => Err(OptionsError::InvalidMessage(
                "JSON-RPC response must contain either `result` or `error`".into(),
            )),
            (false, true) => Err(OptionsError::Rpc(RpcError::from_json(&obj["error"])?)),
            (true, false) => Self::from_json(&obj["result"]),
        }
    }
}

/// Wire method used to mutate the active model for an ACP session.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ModelSelectionMethod {
    /// Standard ACP `session/set_config_option` targeting a `category: "model"` config option.
    SetConfigOption { config_id: String },
    /// Direct ACP `session/set_model` targeting `models`.
    SetModel,
}

impl ModelSelectionMethod {
    pub fn model_config() -> Self {
        Self::SetConfigOption {
            config_id: "model".into(),
        }
    }

    pub const fn rpc_method(&self) -> &'static str {
        match self {
            Self::SetConfigOption { .. } => METHOD_SESSION_SET_CONFIG_OPTION,
            Self::SetModel => METHOD_SESSION_SET_MODEL,
        }
    }
}

/// Explicit ACP `session/set_model` JSON-RPC 2.0 request payload.
#[derive(Debug, Clone, PartialEq)]
pub struct SetModelRequest {
    pub session_id: String,
    pub model_id: String,
    pub meta: Option<Map<String, Value>>,
}

impl SetModelRequest {
    pub fn new(
        session_id: impl Into<String>,
        model_id: impl Into<String>,
    ) -> Result<Self, OptionsError> {
        let session_id = session_id.into();
        let model_id = model_id.into();
        validate_non_empty_input(&session_id, "sessionId")?;
        validate_non_empty_input(&model_id, "modelId")?;
        Ok(Self {
            session_id,
            model_id,
            meta: None,
        })
    }

    pub fn with_meta(mut self, meta: Map<String, Value>) -> Self {
        self.meta = Some(meta);
        self
    }

    /// Validate that `model_id` is an exact match in `models.availableModels`.
    pub fn validate_against_models<'a>(
        &self,
        models: Option<&'a SessionModelState>,
    ) -> Result<&'a SessionModelInfo, OptionsError> {
        let state = models.ok_or_else(|| OptionsError::UnknownModelState {
            session_id: self.session_id.clone(),
        })?;
        state.validate_target_model(&self.model_id)
    }

    pub fn to_params_json(&self) -> Value {
        let mut map = Map::new();
        map.insert("sessionId".into(), Value::String(self.session_id.clone()));
        map.insert("modelId".into(), Value::String(self.model_id.clone()));
        if let Some(meta) = &self.meta {
            map.insert("_meta".into(), Value::Object(meta.clone()));
        }
        Value::Object(map)
    }

    pub fn to_jsonrpc_request(&self, id: &RequestId) -> Value {
        json!({
            "jsonrpc": JSONRPC_VERSION,
            "id": id.to_json(),
            "method": METHOD_SESSION_SET_MODEL,
            "params": self.to_params_json(),
        })
    }

    pub fn from_jsonrpc_request(value: &Value) -> Result<(RequestId, Self), OptionsError> {
        let obj = validate_jsonrpc_object(value)?;
        let id_val = obj.get("id").ok_or_else(|| {
            OptionsError::InvalidMessage("session/set_model request missing `id`".into())
        })?;
        let id = RequestId::from_json(id_val)?;
        let method = required_non_empty_string(obj, "method", "session/set_model request")?;
        if method != METHOD_SESSION_SET_MODEL {
            return Err(OptionsError::InvalidMessage(format!(
                "expected method `{METHOD_SESSION_SET_MODEL}`, got `{method}`"
            )));
        }
        let params = obj
            .get("params")
            .and_then(Value::as_object)
            .ok_or_else(|| {
                OptionsError::InvalidMessage(
                    "session/set_model request missing object `params`".into(),
                )
            })?;
        let session_id =
            required_non_empty_string(params, "sessionId", "session/set_model params")?;
        let model_id = required_non_empty_string(params, "modelId", "session/set_model params")?;
        let meta = optional_meta(params, "session/set_model params")?;
        let mut req = Self::new(session_id, model_id)?;
        if let Some(m) = meta {
            req = req.with_meta(m);
        }
        Ok((id, req))
    }
}

/// Validated `session/set_model` JSON-RPC 2.0 result payload.
#[derive(Debug, Clone, PartialEq)]
pub struct SetModelResponse {
    pub meta: Option<Map<String, Value>>,
}

impl SetModelResponse {
    pub fn from_json(value: &Value) -> Result<Self, OptionsError> {
        match value {
            Value::Null => Ok(Self { meta: None }),
            Value::Object(obj) => Ok(Self {
                meta: optional_meta(obj, METHOD_SESSION_SET_MODEL)?,
            }),
            _ => Err(OptionsError::InvalidMessage(
                "session/set_model result must be an object or null".into(),
            )),
        }
    }

    pub fn parse_jsonrpc_response(
        expected_id: &RequestId,
        envelope: &Value,
    ) -> Result<Self, OptionsError> {
        let obj = validate_jsonrpc_object(envelope)?;
        let actual_id = match obj.get("id") {
            Some(raw_id) => Some(RequestId::from_json(raw_id)?),
            None => None,
        };
        if actual_id.as_ref() != Some(expected_id) {
            return Err(OptionsError::ResponseIdMismatch {
                expected: expected_id.clone(),
                actual: actual_id,
            });
        }
        let has_result = obj.contains_key("result");
        let has_error = obj.contains_key("error");
        match (has_result, has_error) {
            (true, true) => Err(OptionsError::InvalidMessage(
                "JSON-RPC response cannot contain both `result` and `error`".into(),
            )),
            (false, false) => Err(OptionsError::InvalidMessage(
                "JSON-RPC response must contain either `result` or `error`".into(),
            )),
            (false, true) => Err(OptionsError::Rpc(RpcError::from_json(&obj["error"])?)),
            (true, false) => Self::from_json(&obj["result"]),
        }
    }
}

/// Explicit ACP `session/set_config_option` JSON-RPC 2.0 request payload.
#[derive(Debug, Clone, PartialEq)]
pub struct SetConfigOptionRequest {
    pub session_id: String,
    pub config_id: String,
    pub value: String,
    pub meta: Option<Map<String, Value>>,
}

impl SetConfigOptionRequest {
    pub fn new(
        session_id: impl Into<String>,
        config_id: impl Into<String>,
        value: impl Into<String>,
    ) -> Result<Self, OptionsError> {
        let session_id = session_id.into();
        let config_id = config_id.into();
        let value = value.into();
        validate_non_empty_input(&session_id, "sessionId")?;
        validate_non_empty_input(&config_id, "configId")?;
        validate_non_empty_input(&value, "value")?;
        Ok(Self {
            session_id,
            config_id,
            value,
            meta: None,
        })
    }

    pub fn with_meta(mut self, meta: Map<String, Value>) -> Self {
        self.meta = Some(meta);
        self
    }

    pub fn to_params_json(&self) -> Value {
        let mut map = Map::new();
        map.insert("sessionId".into(), Value::String(self.session_id.clone()));
        map.insert("configId".into(), Value::String(self.config_id.clone()));
        map.insert("value".into(), Value::String(self.value.clone()));
        if let Some(meta) = &self.meta {
            map.insert("_meta".into(), Value::Object(meta.clone()));
        }
        Value::Object(map)
    }

    pub fn to_jsonrpc_request(&self, id: &RequestId) -> Value {
        json!({
            "jsonrpc": JSONRPC_VERSION,
            "id": id.to_json(),
            "method": METHOD_SESSION_SET_CONFIG_OPTION,
            "params": self.to_params_json(),
        })
    }

    pub fn from_jsonrpc_request(value: &Value) -> Result<(RequestId, Self), OptionsError> {
        let obj = validate_jsonrpc_object(value)?;
        let id_val = obj.get("id").ok_or_else(|| {
            OptionsError::InvalidMessage("session/set_config_option request missing `id`".into())
        })?;
        let id = RequestId::from_json(id_val)?;
        let method = required_non_empty_string(obj, "method", "session/set_config_option request")?;
        if method != METHOD_SESSION_SET_CONFIG_OPTION {
            return Err(OptionsError::InvalidMessage(format!(
                "expected method `{METHOD_SESSION_SET_CONFIG_OPTION}`, got `{method}`"
            )));
        }
        let params = obj
            .get("params")
            .and_then(Value::as_object)
            .ok_or_else(|| {
                OptionsError::InvalidMessage(
                    "session/set_config_option request missing object `params`".into(),
                )
            })?;
        let session_id =
            required_non_empty_string(params, "sessionId", "session/set_config_option params")?;
        let config_id =
            required_non_empty_string(params, "configId", "session/set_config_option params")?;
        let val = required_non_empty_string(params, "value", "session/set_config_option params")?;
        let meta = optional_meta(params, "session/set_config_option params")?;
        let mut req = Self::new(session_id, config_id, val)?;
        if let Some(m) = meta {
            req = req.with_meta(m);
        }
        Ok((id, req))
    }
}

/// Validated `session/set_config_option` JSON-RPC 2.0 result payload.
#[derive(Debug, Clone, PartialEq)]
pub struct SetConfigOptionResponse {
    pub config_options: Option<Vec<SessionConfigOption>>,
    pub meta: Option<Map<String, Value>>,
}

impl SetConfigOptionResponse {
    pub fn from_json(value: &Value) -> Result<Self, OptionsError> {
        match value {
            Value::Null => Ok(Self {
                config_options: None,
                meta: None,
            }),
            Value::Object(obj) => {
                let config_options = match obj.get("configOptions") {
                    None | Some(Value::Null) => None,
                    Some(raw) => Some(parse_config_options_list(
                        raw,
                        METHOD_SESSION_SET_CONFIG_OPTION,
                    )?),
                };
                Ok(Self {
                    config_options,
                    meta: optional_meta(obj, METHOD_SESSION_SET_CONFIG_OPTION)?,
                })
            }
            _ => Err(OptionsError::InvalidMessage(
                "session/set_config_option result must be an object or null".into(),
            )),
        }
    }

    pub fn parse_jsonrpc_response(
        expected_id: &RequestId,
        envelope: &Value,
    ) -> Result<Self, OptionsError> {
        let obj = validate_jsonrpc_object(envelope)?;
        let actual_id = match obj.get("id") {
            Some(raw_id) => Some(RequestId::from_json(raw_id)?),
            None => None,
        };
        if actual_id.as_ref() != Some(expected_id) {
            return Err(OptionsError::ResponseIdMismatch {
                expected: expected_id.clone(),
                actual: actual_id,
            });
        }
        let has_result = obj.contains_key("result");
        let has_error = obj.contains_key("error");
        match (has_result, has_error) {
            (true, true) => Err(OptionsError::InvalidMessage(
                "JSON-RPC response cannot contain both `result` and `error`".into(),
            )),
            (false, false) => Err(OptionsError::InvalidMessage(
                "JSON-RPC response must contain either `result` or `error`".into(),
            )),
            (false, true) => Err(OptionsError::Rpc(RpcError::from_json(&obj["error"])?)),
            (true, false) => Self::from_json(&obj["result"]),
        }
    }
}

/// Typed `session/update` variants relevant to session mode and configuration options.
#[derive(Debug, Clone, PartialEq)]
pub enum OptionSessionUpdate {
    CurrentModeUpdate {
        current_mode_id: String,
    },
    ConfigOptionUpdate {
        config_options: Vec<SessionConfigOption>,
    },
    /// Any other valid `session/update` kind (e.g. `agent_message_chunk`, `usage_update`).
    Other {
        kind: String,
        raw: Value,
    },
}

impl OptionSessionUpdate {
    pub fn from_json(value: &Value) -> Result<Self, OptionsError> {
        let obj = value.as_object().ok_or_else(|| {
            OptionsError::InvalidMessage("session/update `update` must be an object".into())
        })?;
        let kind = required_non_empty_string(obj, "sessionUpdate", "session/update")?;
        match kind.as_str() {
            UPDATE_CURRENT_MODE => {
                let current_mode_id =
                    required_non_empty_string(obj, "currentModeId", UPDATE_CURRENT_MODE)?;
                Ok(Self::CurrentModeUpdate { current_mode_id })
            }
            UPDATE_CONFIG_OPTION => {
                let raw_options = obj.get("configOptions").ok_or_else(|| {
                    OptionsError::InvalidMessage(
                        "config_option_update missing `configOptions` array".into(),
                    )
                })?;
                let config_options = parse_config_options_list(raw_options, UPDATE_CONFIG_OPTION)?;
                Ok(Self::ConfigOptionUpdate { config_options })
            }
            _ => Ok(Self::Other {
                kind,
                raw: value.clone(),
            }),
        }
    }
}

/// Parsed `session/update` notification carrying its scoping `sessionId`.
#[derive(Debug, Clone, PartialEq)]
pub struct ScopedOptionNotification {
    pub session_id: String,
    pub update: OptionSessionUpdate,
}

impl ScopedOptionNotification {
    /// Parse a JSON-RPC 2.0 notification frame.
    ///
    /// Returns `Ok(None)` for valid non-`session/update` notifications, `Ok(Some(_))` for valid
    /// `session/update` notifications, and `Err` for malformed envelopes or frames with an `id`.
    pub fn from_jsonrpc_notification(value: &Value) -> Result<Option<Self>, OptionsError> {
        let obj = validate_jsonrpc_object(value)?;
        if obj.contains_key("id") {
            return Err(OptionsError::InvalidMessage(
                "JSON-RPC notification must not contain `id`".into(),
            ));
        }
        let method = required_non_empty_string(obj, "method", "JSON-RPC notification")?;
        if method != METHOD_SESSION_UPDATE {
            return Ok(None);
        }
        let params = obj
            .get("params")
            .and_then(Value::as_object)
            .ok_or_else(|| {
                OptionsError::InvalidMessage(
                    "session/update notification missing object `params`".into(),
                )
            })?;
        let session_id = required_non_empty_string(params, "sessionId", "session/update params")?;
        let update_val = params.get("update").ok_or_else(|| {
            OptionsError::InvalidMessage("session/update params missing `update`".into())
        })?;
        let update = OptionSessionUpdate::from_json(update_val)?;
        Ok(Some(Self { session_id, update }))
    }
}

/// Result of feeding a notification frame into [`SessionOptionsTracker::ingest_notification`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum UpdateDisposition {
    /// Applied a scoped `current_mode_update` for this session.
    AppliedCurrentMode {
        current_mode_id: String,
        status: SelectionStatus,
    },
    /// Applied a scoped `config_option_update` for this session.
    AppliedConfigOptions {
        option_count: usize,
        model_status: SelectionStatus,
        thought_level_status: SelectionStatus,
    },
    /// Ignored a `session/update` belonging to a different `sessionId`.
    IgnoredForeignSession { session_id: String },
    /// Ignored a non-`session/update` JSON-RPC notification.
    IgnoredOtherMethod { method: String },
    /// Ignored a `session/update` for this session whose kind is unrelated to options/modes.
    IgnoredOtherUpdate { kind: String },
}

/// Truthful outcome of an explicit `session/set_mode` operation.
#[derive(Debug, Clone, PartialEq)]
pub enum SetModeOutcome {
    /// Server returned a successful result AND a scoped `current_mode_update` confirmed the
    /// requested mode ID.
    Confirmed {
        mode_id: String,
        status: SelectionStatus,
    },
    /// Server returned a successful result, but no scoped `current_mode_update` confirmed the
    /// change; callers must not assume the mode changed without readback evidence.
    AcceptedUnconfirmed {
        requested_mode_id: String,
        last_observed_mode_id: Option<String>,
    },
    /// Server returned a successful result, but a scoped `current_mode_update` reported a
    /// different mode ID than requested.
    ObservedDifferentMode {
        requested_mode_id: String,
        observed_mode_id: String,
        status: SelectionStatus,
    },
    /// Server rejected `session/set_mode` with a JSON-RPC error.
    Rejected {
        requested_mode_id: String,
        error: RpcError,
    },
    /// Operation could not be completed (e.g. transport EOF or timeout); outcome is unknown.
    Unknown {
        requested_mode_id: String,
        reason: String,
    },
}

/// Truthful outcome of an explicit session model selection operation.
#[derive(Debug, Clone, PartialEq)]
pub enum SetModelOutcome {
    /// Server returned a successful result AND direct response `configOptions` or a scoped
    /// `config_option_update` confirmed the requested model ID.
    Confirmed {
        model_id: String,
        method: ModelSelectionMethod,
        status: SelectionStatus,
    },
    /// Server returned a successful result, but neither the response nor any scoped
    /// `config_option_update` confirmed the change; callers must rely on readback or treat
    /// the change as unconfirmed.
    AcceptedUnconfirmed {
        requested_model_id: String,
        method: ModelSelectionMethod,
        last_observed_model_id: Option<String>,
    },
    /// Server returned a successful result, but observed option state reported a different
    /// model ID than requested.
    ObservedDifferentModel {
        requested_model_id: String,
        observed_model_id: String,
        method: ModelSelectionMethod,
        status: SelectionStatus,
    },
    /// Server rejected the model selection request with a JSON-RPC error.
    Rejected {
        requested_model_id: String,
        method: ModelSelectionMethod,
        error: RpcError,
    },
    /// Operation could not be completed (e.g. transport EOF or timeout); outcome is unknown.
    Unknown {
        requested_model_id: String,
        method: ModelSelectionMethod,
        reason: String,
    },
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct PendingSetMode {
    request_id: RequestId,
    requested_mode_id: String,
    observed_mode_id: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct PendingSetModel {
    request_id: RequestId,
    requested_model_id: String,
    method: ModelSelectionMethod,
    observed_model_id: Option<String>,
    observed_status: SelectionStatus,
}

/// Session-scoped state tracker for ACP `modes`, `models`, `configOptions`,
/// `current_mode_update`, `config_option_update`, and explicit `session/set_mode` /
/// model selection transitions.
#[derive(Debug, Clone, PartialEq)]
pub struct SessionOptionsTracker {
    session_id: String,
    modes: Option<SessionModeState>,
    models: Option<SessionModelState>,
    config_options: Option<Vec<SessionConfigOption>>,
    pending_set_mode: Option<PendingSetMode>,
    pending_set_model: Option<PendingSetModel>,
}

impl SessionOptionsTracker {
    /// Create a tracker for `session_id` with initially unknown modes, models, and config options.
    pub fn new(session_id: impl Into<String>) -> Result<Self, OptionsError> {
        let session_id = session_id.into();
        validate_non_empty_input(&session_id, "sessionId")?;
        Ok(Self {
            session_id,
            modes: None,
            models: None,
            config_options: None,
            pending_set_mode: None,
            pending_set_model: None,
        })
    }

    /// Create a tracker initialized from a `session/new`, `session/load`, or `session/resume`
    /// result payload, enforcing `sessionId` equality when echoed in the payload.
    pub fn from_session_result(
        session_id: impl Into<String>,
        result: &Value,
    ) -> Result<Self, OptionsError> {
        let mut tracker = Self::new(session_id)?;
        let snapshot = SessionOptionsSnapshot::from_session_result(result)?;
        tracker.apply_snapshot(snapshot)?;
        Ok(tracker)
    }

    /// Apply a parsed [`SessionOptionsSnapshot`], verifying `sessionId` if present.
    pub fn apply_snapshot(&mut self, snapshot: SessionOptionsSnapshot) -> Result<(), OptionsError> {
        if let Some(actual) = snapshot.session_id
            && actual != self.session_id
        {
            return Err(OptionsError::SessionIdMismatch {
                expected: self.session_id.clone(),
                actual,
            });
        }
        if let Some(modes) = snapshot.modes {
            self.modes = Some(modes);
        }
        if let Some(models) = snapshot.models {
            self.models = Some(models);
        }
        if let Some(config_options) = snapshot.config_options {
            self.config_options = Some(config_options);
        }
        Ok(())
    }

    pub fn session_id(&self) -> &str {
        &self.session_id
    }

    pub fn modes(&self) -> Option<&SessionModeState> {
        self.modes.as_ref()
    }

    pub fn current_mode_id(&self) -> Option<&str> {
        self.modes.as_ref().map(|m| m.current_mode_id.as_str())
    }

    pub fn mode_selection_status(&self) -> SelectionStatus {
        self.modes
            .as_ref()
            .map_or(SelectionStatus::Unknown, SessionModeState::selection_status)
    }

    pub fn models(&self) -> Option<&SessionModelState> {
        self.models.as_ref()
    }

    pub fn config_options(&self) -> Option<&[SessionConfigOption]> {
        self.config_options.as_deref()
    }

    pub fn config_option(&self, id: &str) -> Option<&SessionConfigOption> {
        self.config_options
            .as_deref()?
            .iter()
            .find(|opt| opt.id == id)
    }

    pub fn model_option(&self) -> Option<ModelOptionView> {
        let opt = self
            .config_options
            .as_deref()?
            .iter()
            .find(|o| o.category == ConfigOptionCategory::Model)?;
        ModelOptionView::from_config_option(opt).ok()
    }

    pub fn thought_level_option(&self) -> Option<ThoughtLevelOptionView> {
        let opt = self
            .config_options
            .as_deref()?
            .iter()
            .find(|o| o.category == ConfigOptionCategory::ThoughtLevel)?;
        ThoughtLevelOptionView::from_config_option(opt).ok()
    }

    pub fn resolved_model(&self) -> ResolvedModelState {
        reconcile_model_state(self.models.as_ref(), self.model_option().as_ref())
    }

    pub fn resolved_thought_level(&self) -> SelectionStatus {
        self.thought_level_option()
            .map_or(SelectionStatus::Unknown, |view| view.status)
    }

    pub fn has_pending_set_mode(&self) -> bool {
        self.pending_set_mode.is_some()
    }

    pub fn has_pending_set_model(&self) -> bool {
        self.pending_set_model.is_some()
    }

    /// Return the currently tracked `(model_id, status)` within the specific namespace
    /// corresponding to `method`.
    pub fn current_model_for_method(
        &self,
        method: &ModelSelectionMethod,
    ) -> Option<(String, SelectionStatus)> {
        match method {
            ModelSelectionMethod::SetConfigOption { config_id } => {
                let opt = self.config_option(config_id)?;
                let val = opt.current_value.as_str()?.to_owned();
                Some((val, opt.selection_status()))
            }
            ModelSelectionMethod::SetModel => {
                let models = self.models.as_ref()?;
                Some((models.current_model_id.clone(), models.selection_status()))
            }
        }
    }

    pub fn prepare_set_model(
        &mut self,
        request_id: RequestId,
        model_id: impl Into<String>,
        method: ModelSelectionMethod,
        meta: Option<Map<String, Value>>,
    ) -> Result<(ModelSelectionMethod, Value), OptionsError> {
        if let Some(pending) = &self.pending_set_model {
            return Err(OptionsError::PendingModelRequestActive {
                in_flight: pending.request_id.clone(),
            });
        }
        let model_id = model_id.into();
        validate_non_empty_input(&model_id, "modelId")?;

        match &method {
            ModelSelectionMethod::SetConfigOption { config_id } => {
                let opt = self.config_option(config_id).ok_or_else(|| {
                    OptionsError::UnknownModelState {
                        session_id: self.session_id.clone(),
                    }
                })?;
                let view = ModelOptionView::from_config_option(opt)?;
                if view.available_models.is_empty() {
                    return Err(OptionsError::UnknownModelState {
                        session_id: self.session_id.clone(),
                    });
                }
                view.validate_target_model(&model_id)?;
            }
            ModelSelectionMethod::SetModel => {
                let models =
                    self.models
                        .as_ref()
                        .ok_or_else(|| OptionsError::UnknownModelState {
                            session_id: self.session_id.clone(),
                        })?;
                models.validate_target_model(&model_id)?;
            }
        };

        let frame = match &method {
            ModelSelectionMethod::SetConfigOption { config_id } => {
                let mut req =
                    SetConfigOptionRequest::new(self.session_id.clone(), config_id, &model_id)?;
                if let Some(m) = meta {
                    req = req.with_meta(m);
                }
                req.to_jsonrpc_request(&request_id)
            }
            ModelSelectionMethod::SetModel => {
                let mut req = SetModelRequest::new(self.session_id.clone(), &model_id)?;
                if let Some(m) = meta {
                    req = req.with_meta(m);
                }
                req.to_jsonrpc_request(&request_id)
            }
        };

        self.pending_set_model = Some(PendingSetModel {
            request_id,
            requested_model_id: model_id,
            method: method.clone(),
            observed_model_id: None,
            observed_status: SelectionStatus::Unknown,
        });
        Ok((method, frame))
    }

    /// Validate `mode_id` against the known `availableModes` catalog and prepare an explicit
    /// JSON-RPC 2.0 `session/set_mode` request frame.
    pub fn prepare_set_mode(
        &mut self,
        request_id: RequestId,
        mode_id: impl Into<String>,
    ) -> Result<Value, OptionsError> {
        self.prepare_set_mode_with_meta(request_id, mode_id, None)
    }

    /// Validate `mode_id` against `availableModes` and prepare an explicit `session/set_mode`
    /// request frame with optional `_meta`.
    pub fn prepare_set_mode_with_meta(
        &mut self,
        request_id: RequestId,
        mode_id: impl Into<String>,
        meta: Option<Map<String, Value>>,
    ) -> Result<Value, OptionsError> {
        if let Some(pending) = &self.pending_set_mode {
            return Err(OptionsError::PendingRequestActive {
                in_flight: pending.request_id.clone(),
            });
        }
        let mut req = SetModeRequest::new(self.session_id.clone(), mode_id)?;
        if let Some(m) = meta {
            req = req.with_meta(m);
        }
        req.validate_against_modes(self.modes.as_ref())?;
        let frame = req.to_jsonrpc_request(&request_id);
        self.pending_set_mode = Some(PendingSetMode {
            request_id,
            requested_mode_id: req.mode_id,
            observed_mode_id: None,
        });
        Ok(frame)
    }

    /// Prepare an explicit `session/set_mode` request without requiring `mode_id` to exist in
    /// `availableModes` (still validates non-empty `modeId` and single in-flight request).
    pub fn prepare_set_mode_unchecked(
        &mut self,
        request_id: RequestId,
        mode_id: impl Into<String>,
    ) -> Result<Value, OptionsError> {
        if let Some(pending) = &self.pending_set_mode {
            return Err(OptionsError::PendingRequestActive {
                in_flight: pending.request_id.clone(),
            });
        }
        let req = SetModeRequest::new(self.session_id.clone(), mode_id)?;
        let frame = req.to_jsonrpc_request(&request_id);
        self.pending_set_mode = Some(PendingSetMode {
            request_id,
            requested_mode_id: req.mode_id,
            observed_mode_id: None,
        });
        Ok(frame)
    }

    /// Ingest a JSON-RPC 2.0 notification frame, strictly scoped to `self.session_id`.
    ///
    /// Foreign-session `session/update` notifications and unrelated notifications are ignored
    /// without modifying mode or configuration option state.
    pub fn ingest_notification(
        &mut self,
        frame: &Value,
    ) -> Result<UpdateDisposition, OptionsError> {
        let obj = validate_jsonrpc_object(frame)?;
        if obj.contains_key("id") {
            return Err(OptionsError::InvalidMessage(
                "JSON-RPC notification must not contain `id`".into(),
            ));
        }
        let method = required_non_empty_string(obj, "method", "JSON-RPC notification")?;
        if method != METHOD_SESSION_UPDATE {
            return Ok(UpdateDisposition::IgnoredOtherMethod { method });
        }
        let notification = ScopedOptionNotification::from_jsonrpc_notification(frame)?
            .expect("method checked to be session/update");
        if notification.session_id != self.session_id {
            return Ok(UpdateDisposition::IgnoredForeignSession {
                session_id: notification.session_id,
            });
        }

        match notification.update {
            OptionSessionUpdate::CurrentModeUpdate { current_mode_id } => {
                match &mut self.modes {
                    Some(state) => {
                        state.current_mode_id = current_mode_id.clone();
                    }
                    None => {
                        self.modes = Some(SessionModeState::from_observed_mode(
                            current_mode_id.clone(),
                        ));
                    }
                }
                if let Some(pending) = &mut self.pending_set_mode {
                    pending.observed_mode_id = Some(current_mode_id.clone());
                }
                let status = self.mode_selection_status();
                Ok(UpdateDisposition::AppliedCurrentMode {
                    current_mode_id,
                    status,
                })
            }
            OptionSessionUpdate::ConfigOptionUpdate { config_options } => {
                let option_count = config_options.len();
                self.config_options = Some(config_options);
                let model_view = self.model_option();
                if let Some(pending) = &mut self.pending_set_model {
                    let observed = match &pending.method {
                        ModelSelectionMethod::SetConfigOption { config_id } => self
                            .config_options
                            .as_deref()
                            .and_then(|opts| opts.iter().find(|o| o.id == *config_id))
                            .and_then(|o| {
                                o.current_value
                                    .as_str()
                                    .map(|v| (v.to_owned(), o.selection_status()))
                            }),
                        ModelSelectionMethod::SetModel => model_view
                            .as_ref()
                            .and_then(|v| v.current_model_id.clone().map(|id| (id, v.status))),
                    };
                    if let Some((observed_id, status)) = observed {
                        pending.observed_model_id = Some(observed_id);
                        pending.observed_status = status;
                    }
                }
                let model_status = model_view.map_or(SelectionStatus::Unknown, |view| view.status);
                let thought_level_status = self.resolved_thought_level();
                Ok(UpdateDisposition::AppliedConfigOptions {
                    option_count,
                    model_status,
                    thought_level_status,
                })
            }
            OptionSessionUpdate::Other { kind, .. } => {
                Ok(UpdateDisposition::IgnoredOtherUpdate { kind })
            }
        }
    }

    /// Reconcile the JSON-RPC 2.0 response for the in-flight `session/set_mode` request.
    ///
    /// On response ID mismatch or malformed frame, the pending request remains active so callers
    /// can fail closed or continue reading. On valid result or RPC error, the pending request is
    /// cleared and a truthful [`SetModeOutcome`] is returned.
    pub fn complete_set_mode(
        &mut self,
        response_frame: &Value,
    ) -> Result<SetModeOutcome, OptionsError> {
        let expected_id = self
            .pending_set_mode
            .as_ref()
            .ok_or(OptionsError::NoPendingRequest)?
            .request_id
            .clone();

        match SetModeResponse::parse_jsonrpc_response(&expected_id, response_frame) {
            Ok(_resp) => {
                let pending = self
                    .pending_set_mode
                    .take()
                    .expect("checked pending_set_mode");
                let status = self.mode_selection_status();
                match pending.observed_mode_id {
                    Some(observed) if observed == pending.requested_mode_id => {
                        Ok(SetModeOutcome::Confirmed {
                            mode_id: observed,
                            status,
                        })
                    }
                    Some(observed) => Ok(SetModeOutcome::ObservedDifferentMode {
                        requested_mode_id: pending.requested_mode_id,
                        observed_mode_id: observed,
                        status,
                    }),
                    None => Ok(SetModeOutcome::AcceptedUnconfirmed {
                        requested_mode_id: pending.requested_mode_id,
                        last_observed_mode_id: self.current_mode_id().map(ToOwned::to_owned),
                    }),
                }
            }
            Err(OptionsError::Rpc(error)) => {
                let pending = self
                    .pending_set_mode
                    .take()
                    .expect("checked pending_set_mode");
                Ok(SetModeOutcome::Rejected {
                    requested_mode_id: pending.requested_mode_id,
                    error,
                })
            }
            Err(err) => Err(err),
        }
    }

    /// Abort the in-flight `session/set_mode` request (e.g. on transport timeout or EOF),
    /// reporting an explicit unknown outcome without guessing whether the mode changed.
    pub fn abort_pending_set_mode(
        &mut self,
        reason: impl Into<String>,
    ) -> Result<SetModeOutcome, OptionsError> {
        let pending = self
            .pending_set_mode
            .take()
            .ok_or(OptionsError::NoPendingRequest)?;
        Ok(SetModeOutcome::Unknown {
            requested_mode_id: pending.requested_mode_id,
            reason: reason.into(),
        })
    }

    /// Reconcile the JSON-RPC 2.0 response for the in-flight model selection request.
    ///
    /// On response ID mismatch or malformed frame, the pending request remains active so callers
    /// can fail closed. On valid result or RPC error, the pending request is cleared and a
    /// truthful [`SetModelOutcome`] is returned.
    pub fn complete_set_model(
        &mut self,
        response_frame: &Value,
    ) -> Result<SetModelOutcome, OptionsError> {
        let (expected_id, method) = {
            let pending = self
                .pending_set_model
                .as_ref()
                .ok_or(OptionsError::NoPendingModelRequest)?;
            (pending.request_id.clone(), pending.method.clone())
        };

        match method {
            ModelSelectionMethod::SetConfigOption { ref config_id } => {
                match SetConfigOptionResponse::parse_jsonrpc_response(&expected_id, response_frame)
                {
                    Ok(resp) => {
                        let pending = self
                            .pending_set_model
                            .take()
                            .expect("checked pending_set_model");
                        let response_observed = if let Some(opts) = resp.config_options {
                            let obs = opts.iter().find(|o| o.id == *config_id).and_then(|o| {
                                o.current_value
                                    .as_str()
                                    .map(|v| (v.to_owned(), o.selection_status()))
                            });
                            self.config_options = Some(opts);
                            obs
                        } else {
                            None
                        };
                        let observed = response_observed.or_else(|| {
                            pending
                                .observed_model_id
                                .map(|id| (id, pending.observed_status))
                        });
                        match observed {
                            Some((obs_id, status)) if obs_id == pending.requested_model_id => {
                                Ok(SetModelOutcome::Confirmed {
                                    model_id: obs_id,
                                    method: pending.method,
                                    status,
                                })
                            }
                            Some((obs_id, status)) => Ok(SetModelOutcome::ObservedDifferentModel {
                                requested_model_id: pending.requested_model_id,
                                observed_model_id: obs_id,
                                method: pending.method,
                                status,
                            }),
                            None => Ok(SetModelOutcome::AcceptedUnconfirmed {
                                requested_model_id: pending.requested_model_id,
                                method: pending.method,
                                last_observed_model_id: self
                                    .model_option()
                                    .and_then(|v| v.current_model_id),
                            }),
                        }
                    }
                    Err(OptionsError::Rpc(error)) => {
                        let pending = self
                            .pending_set_model
                            .take()
                            .expect("checked pending_set_model");
                        Ok(SetModelOutcome::Rejected {
                            requested_model_id: pending.requested_model_id,
                            method: pending.method,
                            error,
                        })
                    }
                    Err(err) => Err(err),
                }
            }
            ModelSelectionMethod::SetModel => {
                match SetModelResponse::parse_jsonrpc_response(&expected_id, response_frame) {
                    Ok(_resp) => {
                        let pending = self
                            .pending_set_model
                            .take()
                            .expect("checked pending_set_model");
                        match pending.observed_model_id {
                            Some(obs_id) if obs_id == pending.requested_model_id => {
                                Ok(SetModelOutcome::Confirmed {
                                    model_id: obs_id,
                                    method: pending.method,
                                    status: pending.observed_status,
                                })
                            }
                            Some(obs_id) => Ok(SetModelOutcome::ObservedDifferentModel {
                                requested_model_id: pending.requested_model_id,
                                observed_model_id: obs_id,
                                method: pending.method,
                                status: pending.observed_status,
                            }),
                            None => Ok(SetModelOutcome::AcceptedUnconfirmed {
                                requested_model_id: pending.requested_model_id,
                                method: pending.method,
                                last_observed_model_id: self
                                    .models
                                    .as_ref()
                                    .map(|m| m.current_model_id.clone()),
                            }),
                        }
                    }
                    Err(OptionsError::Rpc(error)) => {
                        let pending = self
                            .pending_set_model
                            .take()
                            .expect("checked pending_set_model");
                        Ok(SetModelOutcome::Rejected {
                            requested_model_id: pending.requested_model_id,
                            method: pending.method,
                            error,
                        })
                    }
                    Err(err) => Err(err),
                }
            }
        }
    }

    /// Abort the in-flight model selection request (e.g. on transport timeout or EOF),
    /// reporting an explicit unknown outcome without guessing whether the model changed.
    pub fn abort_pending_set_model(
        &mut self,
        reason: impl Into<String>,
    ) -> Result<SetModelOutcome, OptionsError> {
        let pending = self
            .pending_set_model
            .take()
            .ok_or(OptionsError::NoPendingModelRequest)?;
        Ok(SetModelOutcome::Unknown {
            requested_model_id: pending.requested_model_id,
            method: pending.method,
            reason: reason.into(),
        })
    }
}

fn reconcile_model_state(
    models: Option<&SessionModelState>,
    config_model: Option<&ModelOptionView>,
) -> ResolvedModelState {
    let models_entry = models.map(|m| (m.current_model_id.as_str(), m.selection_status()));
    let config_entry =
        config_model.and_then(|c| c.current_model_id.as_deref().map(|id| (id, c.status)));

    match (models_entry, config_entry) {
        (Some((m_id, m_status)), Some((c_id, c_status))) => {
            if m_id != c_id {
                ResolvedModelState::Conflict {
                    models_current: m_id.to_owned(),
                    config_option_current: c_id.to_owned(),
                }
            } else if m_status == SelectionStatus::Known || c_status == SelectionStatus::Known {
                ResolvedModelState::Known {
                    model_id: m_id.to_owned(),
                    source: ModelSource::BothAgree,
                }
            } else {
                ResolvedModelState::Unlisted {
                    model_id: m_id.to_owned(),
                    source: ModelSource::BothAgree,
                }
            }
        }
        (Some((m_id, m_status)), None) => {
            if m_status == SelectionStatus::Known {
                ResolvedModelState::Known {
                    model_id: m_id.to_owned(),
                    source: ModelSource::SessionModels,
                }
            } else {
                ResolvedModelState::Unlisted {
                    model_id: m_id.to_owned(),
                    source: ModelSource::SessionModels,
                }
            }
        }
        (None, Some((c_id, c_status))) => {
            if c_status == SelectionStatus::Known {
                ResolvedModelState::Known {
                    model_id: c_id.to_owned(),
                    source: ModelSource::ConfigOption,
                }
            } else {
                ResolvedModelState::Unlisted {
                    model_id: c_id.to_owned(),
                    source: ModelSource::ConfigOption,
                }
            }
        }
        (None, None) => ResolvedModelState::Unknown,
    }
}

fn parse_config_options_list(
    value: &Value,
    context: &str,
) -> Result<Vec<SessionConfigOption>, OptionsError> {
    let arr = value.as_array().ok_or_else(|| {
        OptionsError::InvalidMessage(format!("{context} `configOptions` must be an array"))
    })?;
    let mut parsed = Vec::with_capacity(arr.len());
    let mut seen_ids = HashSet::with_capacity(arr.len());
    for entry in arr {
        let option = SessionConfigOption::from_json(entry)?;
        if !seen_ids.insert(option.id.clone()) {
            return Err(OptionsError::InvalidMessage(format!(
                "duplicate configOption id `{}` in {context}",
                option.id
            )));
        }
        parsed.push(option);
    }
    Ok(parsed)
}

fn parse_select_choices(
    value: &Value,
    option_id: &str,
) -> Result<Vec<ConfigSelectChoice>, OptionsError> {
    let arr = value.as_array().ok_or_else(|| {
        OptionsError::InvalidMessage(format!(
            "select configOption `{option_id}` `options` must be an array"
        ))
    })?;
    let mut choices = Vec::new();
    let mut seen_values = HashSet::new();

    for entry in arr {
        match entry {
            Value::String(s) => {
                if s.trim().is_empty() {
                    return Err(OptionsError::InvalidMessage(format!(
                        "select configOption `{option_id}` contains empty string choice"
                    )));
                }
                if !seen_values.insert(s.clone()) {
                    return Err(OptionsError::InvalidMessage(format!(
                        "select configOption `{option_id}` contains duplicate choice `{s}`"
                    )));
                }
                choices.push(ConfigSelectChoice {
                    value: s.clone(),
                    name: s.clone(),
                    description: None,
                    group: None,
                    group_name: None,
                    meta: None,
                });
            }
            Value::Object(obj) => {
                if obj.contains_key("group") {
                    let group_id = required_non_empty_string(obj, "group", "select option group")?;
                    let group_name = required_non_empty_string(obj, "name", "select option group")?;
                    let group_options = obj
                        .get("options")
                        .and_then(Value::as_array)
                        .ok_or_else(|| {
                            OptionsError::InvalidMessage(format!(
                                "select option group `{group_id}` in `{option_id}` missing array `options`"
                            ))
                        })?;
                    for item in group_options {
                        let choice = parse_select_choice_object(
                            item,
                            option_id,
                            Some((&group_id, &group_name)),
                        )?;
                        if !seen_values.insert(choice.value.clone()) {
                            return Err(OptionsError::InvalidMessage(format!(
                                "select configOption `{option_id}` contains duplicate choice `{}`",
                                choice.value
                            )));
                        }
                        choices.push(choice);
                    }
                } else {
                    let choice = parse_select_choice_object(entry, option_id, None)?;
                    if !seen_values.insert(choice.value.clone()) {
                        return Err(OptionsError::InvalidMessage(format!(
                            "select configOption `{option_id}` contains duplicate choice `{}`",
                            choice.value
                        )));
                    }
                    choices.push(choice);
                }
            }
            _ => {
                return Err(OptionsError::InvalidMessage(format!(
                    "select configOption `{option_id}` choices must be strings or objects"
                )));
            }
        }
    }

    Ok(choices)
}

fn parse_select_choice_object(
    value: &Value,
    option_id: &str,
    group: Option<(&str, &str)>,
) -> Result<ConfigSelectChoice, OptionsError> {
    let obj = value.as_object().ok_or_else(|| {
        OptionsError::InvalidMessage(format!(
            "select choice in configOption `{option_id}` must be an object"
        ))
    })?;
    let ctx = format!("select choice in `{option_id}`");
    let choice_value = required_non_empty_string(obj, "value", &ctx)?;
    let name = required_non_empty_string(obj, "name", &ctx)?;
    let description = optional_string(obj, "description", &ctx)?;
    let meta = optional_meta(obj, &ctx)?;
    Ok(ConfigSelectChoice {
        value: choice_value,
        name,
        description,
        group: group.map(|(g, _)| g.to_owned()),
        group_name: group.map(|(_, n)| n.to_owned()),
        meta,
    })
}

fn validate_jsonrpc_object(value: &Value) -> Result<&Map<String, Value>, OptionsError> {
    let obj = value.as_object().ok_or_else(|| {
        OptionsError::InvalidMessage("JSON-RPC frame must be a JSON object".into())
    })?;
    match obj.get("jsonrpc").and_then(Value::as_str) {
        Some(JSONRPC_VERSION) => Ok(obj),
        Some(other) => Err(OptionsError::InvalidMessage(format!(
            "unsupported jsonrpc version `{other}`; expected `{JSONRPC_VERSION}`"
        ))),
        None => Err(OptionsError::InvalidMessage(
            "JSON-RPC frame missing `jsonrpc: \"2.0\"`".into(),
        )),
    }
}

fn validate_non_empty_input(value: &str, field: &str) -> Result<(), OptionsError> {
    if value.trim().is_empty() {
        return Err(OptionsError::InvalidInput(format!(
            "`{field}` must not be empty"
        )));
    }
    Ok(())
}

fn required_non_empty_string(
    obj: &Map<String, Value>,
    key: &str,
    context: &str,
) -> Result<String, OptionsError> {
    let raw = obj
        .get(key)
        .and_then(Value::as_str)
        .ok_or_else(|| OptionsError::InvalidMessage(format!("{context} missing string `{key}`")))?;
    if raw.trim().is_empty() {
        return Err(OptionsError::InvalidMessage(format!(
            "{context} `{key}` must not be empty"
        )));
    }
    Ok(raw.to_owned())
}

fn optional_string(
    obj: &Map<String, Value>,
    key: &str,
    context: &str,
) -> Result<Option<String>, OptionsError> {
    match obj.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(s)) => Ok(Some(s.clone())),
        Some(_) => Err(OptionsError::InvalidMessage(format!(
            "{context} `{key}` must be a string"
        ))),
    }
}

fn optional_non_empty_string(
    obj: &Map<String, Value>,
    key: &str,
    context: &str,
) -> Result<Option<String>, OptionsError> {
    match obj.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(s)) => {
            if s.trim().is_empty() {
                return Err(OptionsError::InvalidMessage(format!(
                    "{context} `{key}` must not be empty"
                )));
            }
            Ok(Some(s.clone()))
        }
        Some(_) => Err(OptionsError::InvalidMessage(format!(
            "{context} `{key}` must be a string"
        ))),
    }
}

fn optional_meta(
    obj: &Map<String, Value>,
    context: &str,
) -> Result<Option<Map<String, Value>>, OptionsError> {
    match obj.get("_meta") {
        None | Some(Value::Null) => Ok(None),
        Some(Value::Object(map)) => Ok(Some(map.clone())),
        Some(_) => Err(OptionsError::InvalidMessage(format!(
            "{context} `_meta` must be an object"
        ))),
    }
}
