//! Dedicated adapter-local runtime connecting `capabilities::acp_options` to
//! `acp_runtime::AcpSessionRuntime` for Antigravity CLI (`1.5.31`).
//!
//! # Responsibilities
//!
//! - Seed and maintain a session-scoped [`SessionOptionsTracker`] from `session/new`,
//!   `session/load`, `session/resume`, `session/prompt` turn transcripts, and live
//!   `AcpClient` notification buffers.
//! - Execute guarded `session/set_mode` requests:
//!   - Enforce known `availableModes` catalog membership and optional expected-current-mode
//!     preconditions before any wire traffic is emitted.
//!   - Fail closed on dropped notifications or malformed notification frames.
//!   - Strictly validate `session/update` notifications against the tracked `sessionId`,
//!     ignoring foreign-session updates so they never confirm or mutate this session.
//!   - Report truthful [`SetModeOutcome`] values (`Confirmed`, `AcceptedUnconfirmed`,
//!     `ObservedDifferentMode`, `Rejected`, `Unknown`).
//! - Perform explicit readback via `session/resume` or `session/load` and verify whether
//!   readback confirms, contradicts, or leaves unknown the requested mode.
//!
//! # Scope and verification boundary
//!
//! CLI verification is scoped per operation in the adapter registry.

use serde_json::{Map, Value, json};
use std::fmt;

use super::acp_runtime::{AcpRuntimeError, AcpSessionRuntime};
use super::capabilities::acp_options::{
    JSONRPC_VERSION, METHOD_SESSION_SET_MODE, METHOD_SESSION_UPDATE, ModelOptionView,
    ModelSelectionMethod, ModelSource, OptionsError, RequestId as OptionsRequestId,
    ResolvedModelState, SelectionStatus, SessionConfigOption, SessionModeState, SessionModelState,
    SessionOptionsSnapshot, SessionOptionsTracker, SetModeOutcome, SetModelOutcome,
    ThoughtLevelOptionView, UPDATE_CONFIG_OPTION, UPDATE_CURRENT_MODE, UpdateDisposition,
};
use super::capabilities::acp_session::{
    AcpSessionError, LoadedSession, METHOD_SESSION_LOAD, METHOD_SESSION_RESUME, SessionCapability,
    SessionConfigOption as WireConfigOption, SessionLoadRequest, SessionLoadResponse,
    SessionMode as WireSessionMode, SessionModeState as WireModeState,
    SessionModelInfo as WireModelInfo, SessionModelState as WireModelState, SessionNewRequest,
    SessionNewResponse, SessionResumeRequest, SessionResumeResponse,
    SessionUpdate as WireSessionUpdate, SessionUpdateKind,
};
use super::capabilities::acp_turn::{SessionUpdate as TurnSessionUpdate, TurnSummary};
use super::interfaces::acp::{Error as RpcError, Notification};

/// Explicit verification boundary for this adapter options runtime.
pub const VERIFICATION_SCOPE: &str = "synthetic ACP stdio mock process only (no live Antigravity CLI process, no account/user session access, no TUI synchrony guarantee)";

/// Combined error type for guarded ACP options/mode operations over [`AcpSessionRuntime`].
#[derive(Debug)]
pub enum OptionsRuntimeError {
    Runtime(AcpRuntimeError),
    Options(OptionsError),
    /// Guarded `session/set_mode` precondition failed before any wire request was sent.
    ExpectedModeMismatch {
        session_id: String,
        expected: String,
        actual: Option<String>,
    },
    /// Guarded model selection precondition failed before any wire request was sent.
    ExpectedModelMismatch {
        session_id: String,
        expected: String,
        actual: ResolvedModelState,
    },
    /// Bounded notification queue evicted messages, so option/mode update evidence may be incomplete.
    DroppedNotifications {
        operation: &'static str,
        dropped: usize,
    },
}

impl fmt::Display for OptionsRuntimeError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Runtime(err) => write!(f, "{err}"),
            Self::Options(err) => write!(f, "ACP options error: {err}"),
            Self::ExpectedModeMismatch {
                session_id,
                expected,
                actual,
            } => write!(
                f,
                "guarded set_mode precondition failed for session `{session_id}`: expected current mode `{expected}`, observed {actual:?}"
            ),
            Self::ExpectedModelMismatch {
                session_id,
                expected,
                actual,
            } => write!(
                f,
                "guarded set_model precondition failed for session `{session_id}`: expected current model `{expected}`, observed {actual:?}"
            ),
            Self::DroppedNotifications { operation, dropped } => write!(
                f,
                "ACP notification buffer dropped {dropped} notification(s) during `{operation}`"
            ),
        }
    }
}

impl std::error::Error for OptionsRuntimeError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Runtime(err) => Some(err),
            Self::Options(err) => Some(err),
            Self::ExpectedModeMismatch { .. }
            | Self::ExpectedModelMismatch { .. }
            | Self::DroppedNotifications { .. } => None,
        }
    }
}

impl From<AcpRuntimeError> for OptionsRuntimeError {
    fn from(err: AcpRuntimeError) -> Self {
        Self::Runtime(err)
    }
}

impl From<OptionsError> for OptionsRuntimeError {
    fn from(err: OptionsError) -> Self {
        Self::Options(err)
    }
}

impl From<RpcError> for OptionsRuntimeError {
    fn from(err: RpcError) -> Self {
        Self::Runtime(AcpRuntimeError::Transport(err))
    }
}

impl From<AcpSessionError> for OptionsRuntimeError {
    fn from(err: AcpSessionError) -> Self {
        Self::Runtime(AcpRuntimeError::Session(err))
    }
}

/// Guard preconditions and optional metadata for [`AcpOptionsRuntime::set_mode`].
#[derive(Debug, Clone, Default, PartialEq)]
pub struct SetModeGuard {
    /// If set, fail closed before sending `session/set_mode` unless the currently tracked
    /// mode equals this value.
    pub expected_current_mode_id: Option<String>,
    /// Optional `_meta` object attached to the `session/set_mode` JSON-RPC params.
    pub meta: Option<Map<String, Value>>,
}

impl SetModeGuard {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn expect_current(mode_id: impl Into<String>) -> Self {
        Self {
            expected_current_mode_id: Some(mode_id.into()),
            meta: None,
        }
    }

    pub fn with_expected_current(mut self, mode_id: impl Into<String>) -> Self {
        self.expected_current_mode_id = Some(mode_id.into());
        self
    }

    pub fn with_meta(mut self, meta: Map<String, Value>) -> Self {
        self.meta = Some(meta);
        self
    }
}

/// Guard preconditions and optional metadata for [`AcpOptionsRuntime::set_model`].
#[derive(Debug, Clone, Default, PartialEq)]
pub struct SetModelGuard {
    /// If set, fail closed before sending any wire request unless the currently tracked
    /// resolved model equals this exact model ID (without conflict).
    pub expected_current_model_id: Option<String>,
    /// Optional explicit wire method override (`session/set_config_option` vs `session/set_model`).
    /// When `None`, automatically prefers `session/set_config_option` when a `category: "model"`
    /// select option is present and falls back to `session/set_model` when `models` is present.
    pub method: Option<ModelSelectionMethod>,
    /// Optional `_meta` object attached to the model selection JSON-RPC params.
    pub meta: Option<Map<String, Value>>,
}

impl SetModelGuard {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn expect_current(model_id: impl Into<String>) -> Self {
        Self {
            expected_current_model_id: Some(model_id.into()),
            method: None,
            meta: None,
        }
    }

    pub fn with_expected_current(mut self, model_id: impl Into<String>) -> Self {
        self.expected_current_model_id = Some(model_id.into());
        self
    }

    pub fn with_method(mut self, method: ModelSelectionMethod) -> Self {
        self.method = Some(method);
        self
    }

    pub fn with_meta(mut self, meta: Map<String, Value>) -> Self {
        self.meta = Some(meta);
        self
    }
}

/// Explicit readback request used to refresh and verify session mode/options state.
#[derive(Debug, Clone, PartialEq)]
pub enum ReadbackRequest {
    /// Readback via `session/resume` (no history replay).
    Resume(SessionResumeRequest),
    /// Readback via `session/load` (with history replay).
    Load(SessionLoadRequest),
}

impl ReadbackRequest {
    pub fn resume(session_id: impl Into<String>, cwd: impl Into<String>) -> Self {
        Self::Resume(SessionResumeRequest::new(session_id, cwd))
    }

    pub fn load(session_id: impl Into<String>, cwd: impl Into<String>) -> Self {
        Self::Load(SessionLoadRequest::new(session_id, cwd))
    }

    pub fn session_id(&self) -> &str {
        match self {
            Self::Resume(req) => &req.session_id,
            Self::Load(req) => &req.session_id,
        }
    }

    pub const fn method(&self) -> &'static str {
        match self {
            Self::Resume(_) => METHOD_SESSION_RESUME,
            Self::Load(_) => METHOD_SESSION_LOAD,
        }
    }

    pub const fn required_capability(&self) -> SessionCapability {
        match self {
            Self::Resume(_) => SessionCapability::Resume,
            Self::Load(_) => SessionCapability::Load,
        }
    }
}

/// Summary of validated notifications/updates processed in a single batch.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct UpdateBatchReport {
    pub dispositions: Vec<UpdateDisposition>,
    pub applied_mode_updates: usize,
    pub applied_config_option_updates: usize,
    pub ignored_foreign_session_updates: usize,
    pub ignored_other_updates: usize,
    pub ignored_other_methods: usize,
}

impl UpdateBatchReport {
    fn record(&mut self, disposition: UpdateDisposition) {
        match &disposition {
            UpdateDisposition::AppliedCurrentMode { .. } => self.applied_mode_updates += 1,
            UpdateDisposition::AppliedConfigOptions { .. } => {
                self.applied_config_option_updates += 1;
            }
            UpdateDisposition::IgnoredForeignSession { .. } => {
                self.ignored_foreign_session_updates += 1;
            }
            UpdateDisposition::IgnoredOtherUpdate { .. } => self.ignored_other_updates += 1,
            UpdateDisposition::IgnoredOtherMethod { .. } => self.ignored_other_methods += 1,
        }
        self.dispositions.push(disposition);
    }

    pub fn total_processed(&self) -> usize {
        self.dispositions.len()
    }
}

/// Result of an explicit session options readback (`session/resume` or `session/load`).
#[derive(Debug, Clone, PartialEq)]
pub struct ReadbackSnapshot {
    pub session_id: String,
    pub source_method: &'static str,
    pub snapshot: SessionOptionsSnapshot,
    pub replayed_updates: UpdateBatchReport,
    /// Mode ID explicitly reported by this readback (from `snapshot.modes` or a replayed
    /// `current_mode_update` during `session/load`), if any.
    pub reported_mode_id: Option<String>,
    /// Model state explicitly reported by this readback (from `snapshot.models` /
    /// `snapshot.config_options` or replayed `config_option_update` during `session/load`).
    pub reported_model: ResolvedModelState,
    /// `models.currentModelId` and status explicitly reported by this readback, if any.
    pub reported_models_current: Option<(String, SelectionStatus)>,
    /// `configOptions` explicitly reported by this readback (response or replayed
    /// `config_option_update` during `session/load`), if any.
    pub reported_config_options: Option<Vec<SessionConfigOption>>,
    pub current_mode_id: Option<String>,
    pub mode_status: SelectionStatus,
    pub resolved_model: ResolvedModelState,
    pub resolved_thought_level: SelectionStatus,
}

/// Truthful verification result of comparing post-`set_mode` readback against the requested mode.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ReadbackVerification {
    /// No readback was requested.
    NotPerformed,
    /// Readback was skipped because `session/set_mode` did not succeed (rejected or unknown).
    Skipped { reason: String },
    /// Readback explicitly reported `mode_id == requested_mode_id`.
    Confirmed {
        mode_id: String,
        status: SelectionStatus,
        source_method: &'static str,
    },
    /// Readback reported a different mode than requested.
    Mismatch {
        expected: String,
        observed: String,
        status: SelectionStatus,
        source_method: &'static str,
    },
    /// Readback succeeded, but omitted `modes` (and replayed no mode update), so the active
    /// mode could not be established from readback.
    ModeUnknown {
        expected: String,
        source_method: &'static str,
    },
}

/// Complete report of a guarded `session/set_mode` execution (with optional readback).
#[derive(Debug, Clone, PartialEq)]
pub struct SetModeReport {
    pub session_id: String,
    pub requested_mode_id: String,
    pub outcome: SetModeOutcome,
    pub preflight_updates: UpdateBatchReport,
    pub updates: UpdateBatchReport,
    pub readback: ReadbackVerification,
    pub current_mode_id: Option<String>,
    pub mode_status: SelectionStatus,
    pub resolved_model: ResolvedModelState,
    pub resolved_thought_level: SelectionStatus,
}

impl SetModeReport {
    /// Returns `true` iff available evidence establishes that the requested mode took effect
    /// without contradiction.
    pub fn is_verified(&self) -> bool {
        match &self.readback {
            ReadbackVerification::Confirmed { .. } => !matches!(
                self.outcome,
                SetModeOutcome::ObservedDifferentMode { .. }
                    | SetModeOutcome::Rejected { .. }
                    | SetModeOutcome::Unknown { .. }
            ),
            ReadbackVerification::NotPerformed => {
                matches!(self.outcome, SetModeOutcome::Confirmed { .. })
            }
            ReadbackVerification::Skipped { .. }
            | ReadbackVerification::Mismatch { .. }
            | ReadbackVerification::ModeUnknown { .. } => false,
        }
    }
}

/// Truthful verification result of comparing post-`set_model` readback against the requested model.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ModelReadbackVerification {
    /// No readback was requested.
    NotPerformed,
    /// Readback was skipped because model selection did not succeed (rejected or unknown).
    Skipped { reason: String },
    /// Server advertised neither `session/resume` nor `session/load` readback capability.
    Unavailable { reason: String },
    /// Readback explicitly reported `model_id == requested_model_id` without conflict.
    Confirmed {
        model_id: String,
        source: ModelSource,
        status: SelectionStatus,
        source_method: &'static str,
    },
    /// Readback reported a different model than requested.
    Mismatch {
        expected: String,
        observed: String,
        source: ModelSource,
        status: SelectionStatus,
        source_method: &'static str,
    },
    /// Readback reported conflicting model IDs between `models` and `configOptions`.
    Conflict {
        expected: String,
        models_current: String,
        config_option_current: String,
        source_method: &'static str,
    },
    /// Readback succeeded, but omitted both `models` and `model` config option state.
    ModelUnknown {
        expected: String,
        source_method: &'static str,
    },
}

/// Complete report of a guarded ACP session model selection (with optional readback).
#[derive(Debug, Clone, PartialEq)]
pub struct SetModelReport {
    pub session_id: String,
    pub requested_model_id: String,
    pub method: ModelSelectionMethod,
    pub outcome: SetModelOutcome,
    pub preflight_updates: UpdateBatchReport,
    pub updates: UpdateBatchReport,
    pub readback: ModelReadbackVerification,
    pub resolved_model: ResolvedModelState,
    pub resolved_thought_level: SelectionStatus,
}

impl SetModelReport {
    /// Returns `true` iff available evidence establishes that the requested model took effect
    /// without contradiction.
    pub fn is_verified(&self) -> bool {
        match &self.readback {
            ModelReadbackVerification::Confirmed { .. } => !matches!(
                self.outcome,
                SetModelOutcome::ObservedDifferentModel { .. }
                    | SetModelOutcome::Rejected { .. }
                    | SetModelOutcome::Unknown { .. }
            ),
            ModelReadbackVerification::NotPerformed
            | ModelReadbackVerification::Unavailable { .. } => {
                matches!(self.outcome, SetModelOutcome::Confirmed { .. })
            }
            ModelReadbackVerification::Skipped { .. }
            | ModelReadbackVerification::Mismatch { .. }
            | ModelReadbackVerification::Conflict { .. }
            | ModelReadbackVerification::ModelUnknown { .. } => false,
        }
    }
}

/// Session-scoped options runtime connecting [`SessionOptionsTracker`] to [`AcpSessionRuntime`].
#[derive(Debug, Clone)]
pub struct AcpOptionsRuntime {
    tracker: SessionOptionsTracker,
    next_local_request_id: i64,
}

impl AcpOptionsRuntime {
    /// Create a session-scoped options runtime with initially unknown modes, models, and options.
    pub fn new(session_id: impl Into<String>) -> Result<Self, OptionsRuntimeError> {
        Ok(Self {
            tracker: SessionOptionsTracker::new(session_id)?,
            next_local_request_id: 1,
        })
    }

    /// Seed an options runtime from a [`SessionNewResponse`].
    pub fn from_session_new(response: &SessionNewResponse) -> Result<Self, OptionsRuntimeError> {
        let mut rt = Self::new(response.session_id.clone())?;
        let snapshot = snapshot_from_session_new(response)?;
        rt.tracker.apply_snapshot(snapshot)?;
        Ok(rt)
    }

    /// Seed an options runtime from a [`LoadedSession`], validating replayed option updates in
    /// wire order before applying the final `session/load` response snapshot.
    pub fn from_loaded_session(
        loaded: &LoadedSession,
    ) -> Result<(Self, UpdateBatchReport), OptionsRuntimeError> {
        let mut rt = Self::new(loaded.session_id.clone())?;
        let updates = rt.apply_loaded_session(loaded)?;
        Ok((rt, updates))
    }

    /// Seed an options runtime from a [`SessionResumeResponse`], enforcing echoed `sessionId`.
    pub fn from_session_resume(
        session_id: impl Into<String>,
        response: &SessionResumeResponse,
    ) -> Result<Self, OptionsRuntimeError> {
        let mut rt = Self::new(session_id)?;
        let snapshot = snapshot_from_session_resume(response)?;
        rt.tracker.apply_snapshot(snapshot)?;
        Ok(rt)
    }

    /// Execute `session/new` on `runtime` and return both the response and a seeded
    /// [`AcpOptionsRuntime`].
    pub fn open_session(
        runtime: &mut AcpSessionRuntime,
        request: &SessionNewRequest,
    ) -> Result<(SessionNewResponse, Self), OptionsRuntimeError> {
        let response = runtime.session_new(request)?;
        let options = Self::from_session_new(&response)?;
        Ok((response, options))
    }

    /// Execute `session/load` on `runtime`, validate replayed option updates, and return the
    /// loaded session, seeded [`AcpOptionsRuntime`], and replayed update report.
    pub fn load_session(
        runtime: &mut AcpSessionRuntime,
        request: &SessionLoadRequest,
    ) -> Result<(LoadedSession, Self, UpdateBatchReport), OptionsRuntimeError> {
        let loaded = runtime.session_load(request)?;
        let (options, updates) = Self::from_loaded_session(&loaded)?;
        Ok((loaded, options, updates))
    }

    /// Execute `session/resume` on `runtime` and return both the response and a seeded
    /// [`AcpOptionsRuntime`].
    pub fn resume_session(
        runtime: &mut AcpSessionRuntime,
        request: &SessionResumeRequest,
    ) -> Result<(SessionResumeResponse, Self), OptionsRuntimeError> {
        let response = runtime.session_resume(request)?;
        let options = Self::from_session_resume(request.session_id.clone(), &response)?;
        Ok((response, options))
    }

    pub fn session_id(&self) -> &str {
        self.tracker.session_id()
    }

    pub fn tracker(&self) -> &SessionOptionsTracker {
        &self.tracker
    }

    pub fn modes(&self) -> Option<&SessionModeState> {
        self.tracker.modes()
    }

    pub fn current_mode_id(&self) -> Option<&str> {
        self.tracker.current_mode_id()
    }

    pub fn mode_selection_status(&self) -> SelectionStatus {
        self.tracker.mode_selection_status()
    }

    pub fn models(&self) -> Option<&SessionModelState> {
        self.tracker.models()
    }

    pub fn config_options(&self) -> Option<&[SessionConfigOption]> {
        self.tracker.config_options()
    }

    pub fn model_option(&self) -> Option<ModelOptionView> {
        self.tracker.model_option()
    }

    pub fn thought_level_option(&self) -> Option<ThoughtLevelOptionView> {
        self.tracker.thought_level_option()
    }

    pub fn resolved_model(&self) -> ResolvedModelState {
        self.tracker.resolved_model()
    }

    pub fn resolved_thought_level(&self) -> SelectionStatus {
        self.tracker.resolved_thought_level()
    }

    /// Validate and ingest a single [`Notification`] frame, strictly scoped to `self.session_id()`.
    pub fn ingest_notification(
        &mut self,
        notification: &Notification,
    ) -> Result<UpdateDisposition, OptionsRuntimeError> {
        let frame = notification_to_jsonrpc_frame(notification);
        Ok(self.tracker.ingest_notification(&frame)?)
    }

    /// Drain buffered notifications from `runtime.client_mut()`, fail closed if any notifications
    /// were dropped, and validate/ingest each notification strictly scoped to `self.session_id()`.
    pub fn sync_from_client(
        &mut self,
        runtime: &mut AcpSessionRuntime,
    ) -> Result<UpdateBatchReport, OptionsRuntimeError> {
        self.drain_client_notifications(runtime, METHOD_SESSION_UPDATE)
    }

    /// Sync matching-session `current_mode_update` and `config_option_update` events observed
    /// during a live [`TurnSummary`] from [`AcpSessionRuntime::prompt`] or
    /// [`AcpSessionRuntime::load_and_prompt`].
    pub fn sync_from_turn(
        &mut self,
        summary: &TurnSummary,
    ) -> Result<UpdateBatchReport, OptionsRuntimeError> {
        if summary.session_id != self.tracker.session_id() {
            return Err(OptionsError::SessionIdMismatch {
                expected: self.tracker.session_id().to_owned(),
                actual: summary.session_id.clone(),
            }
            .into());
        }
        let mut report = UpdateBatchReport::default();
        for update in &summary.live.updates {
            let frame = match update {
                TurnSessionUpdate::CurrentModeUpdate { current_mode_id } => json!({
                    "jsonrpc": JSONRPC_VERSION,
                    "method": METHOD_SESSION_UPDATE,
                    "params": {
                        "sessionId": self.tracker.session_id(),
                        "update": {
                            "sessionUpdate": UPDATE_CURRENT_MODE,
                            "currentModeId": current_mode_id,
                        }
                    }
                }),
                TurnSessionUpdate::Other { kind, raw } if kind == UPDATE_CONFIG_OPTION => json!({
                    "jsonrpc": JSONRPC_VERSION,
                    "method": METHOD_SESSION_UPDATE,
                    "params": {
                        "sessionId": self.tracker.session_id(),
                        "update": raw,
                    }
                }),
                _ => continue,
            };
            let disposition = self.tracker.ingest_notification(&frame)?;
            report.record(disposition);
        }
        Ok(report)
    }

    /// Execute a guarded `session/set_mode` over `runtime`.
    ///
    /// Fails closed BEFORE sending any wire request if:
    /// - notifications were dropped prior to execution,
    /// - `guard.expected_current_mode_id` does not match the tracked current mode,
    /// - `availableModes` is unknown (`OptionsError::UnknownModeState`), or
    /// - `target_mode_id` is empty or not in `availableModes` (`OptionsError::UnknownMode`).
    ///
    /// Strictly validates notifications received during `session/set_mode` against
    /// `self.session_id()`, ensuring foreign-session updates never confirm or mutate state.
    pub fn set_mode(
        &mut self,
        runtime: &mut AcpSessionRuntime,
        target_mode_id: &str,
        guard: &SetModeGuard,
    ) -> Result<SetModeReport, OptionsRuntimeError> {
        // 1. Drain and validate any pre-existing buffered notifications so stale updates
        //    cannot be mistaken for confirmation of this set_mode request.
        let preflight_updates =
            self.drain_client_notifications(runtime, METHOD_SESSION_SET_MODE)?;

        // 2. Enforce optional expected-current-mode guard before touching the wire.
        if let Some(expected) = &guard.expected_current_mode_id {
            if expected.trim().is_empty() {
                return Err(OptionsError::InvalidInput(
                    "`expected_current_mode_id` must not be empty".into(),
                )
                .into());
            }
            let actual = self.tracker.current_mode_id();
            if actual != Some(expected.as_str()) {
                return Err(OptionsRuntimeError::ExpectedModeMismatch {
                    session_id: self.tracker.session_id().to_owned(),
                    expected: expected.clone(),
                    actual: actual.map(ToOwned::to_owned),
                });
            }
        }

        // 3. Validate target_mode_id against known availableModes and register pending request.
        let local_id = self.allocate_local_request_id();
        let request_frame = self.tracker.prepare_set_mode_with_meta(
            local_id.clone(),
            target_mode_id,
            guard.meta.clone(),
        )?;
        let params = request_frame
            .get("params")
            .cloned()
            .expect("prepare_set_mode_with_meta always includes params");

        // 4. Send session/set_mode over AcpClient.
        let rpc_outcome = runtime
            .client_mut()
            .request(METHOD_SESSION_SET_MODE, Some(params));

        // 5. Fail closed if bounded notification queue dropped updates during set_mode.
        let dropped = runtime.client_mut().take_dropped_notifications();
        if dropped > 0 {
            let _ = self.tracker.abort_pending_set_mode(format!(
                "notification buffer dropped {dropped} notification(s) during {METHOD_SESSION_SET_MODE}"
            ));
            return Err(OptionsRuntimeError::DroppedNotifications {
                operation: METHOD_SESSION_SET_MODE,
                dropped,
            });
        }

        // 6. Validate and ingest all notifications received during session/set_mode.
        let notifications = runtime.client_mut().drain_notifications();
        let mut updates = UpdateBatchReport::default();
        for notification in &notifications {
            let frame = notification_to_jsonrpc_frame(notification);
            match self.tracker.ingest_notification(&frame) {
                Ok(disposition) => updates.record(disposition),
                Err(err) => {
                    let _ = self.tracker.abort_pending_set_mode(format!(
                        "invalid notification during {METHOD_SESSION_SET_MODE}: {err}"
                    ));
                    return Err(OptionsRuntimeError::Options(err));
                }
            }
        }

        // 7. Reconcile the JSON-RPC outcome truthfully through SessionOptionsTracker.
        let outcome = match rpc_outcome {
            Ok(result) => {
                let response_frame = json!({
                    "jsonrpc": JSONRPC_VERSION,
                    "id": local_id.to_json(),
                    "result": result,
                });
                match self.tracker.complete_set_mode(&response_frame) {
                    Ok(outcome) => outcome,
                    Err(err) => {
                        let _ = self.tracker.abort_pending_set_mode(format!(
                            "invalid {METHOD_SESSION_SET_MODE} response: {err}"
                        ));
                        return Err(OptionsRuntimeError::Options(err));
                    }
                }
            }
            Err(RpcError::Rpc(rpc_err)) => {
                let mut err_obj = Map::new();
                err_obj.insert("code".into(), Value::from(rpc_err.code));
                err_obj.insert("message".into(), Value::String(rpc_err.message));
                if let Some(data) = rpc_err.data {
                    err_obj.insert("data".into(), data);
                }
                let error_frame = json!({
                    "jsonrpc": JSONRPC_VERSION,
                    "id": local_id.to_json(),
                    "error": Value::Object(err_obj),
                });
                match self.tracker.complete_set_mode(&error_frame) {
                    Ok(outcome) => outcome,
                    Err(err) => {
                        let _ = self.tracker.abort_pending_set_mode(format!(
                            "invalid {METHOD_SESSION_SET_MODE} error response: {err}"
                        ));
                        return Err(OptionsRuntimeError::Options(err));
                    }
                }
            }
            Err(err @ (RpcError::Timeout { .. } | RpcError::UnexpectedEof { .. })) => {
                self.tracker.abort_pending_set_mode(err.to_string())?
            }
            Err(other) => {
                let _ = self.tracker.abort_pending_set_mode(other.to_string());
                return Err(OptionsRuntimeError::Runtime(AcpRuntimeError::Transport(
                    other,
                )));
            }
        };

        Ok(SetModeReport {
            session_id: self.tracker.session_id().to_owned(),
            requested_mode_id: target_mode_id.to_owned(),
            outcome,
            preflight_updates,
            updates,
            readback: ReadbackVerification::NotPerformed,
            current_mode_id: self.tracker.current_mode_id().map(ToOwned::to_owned),
            mode_status: self.tracker.mode_selection_status(),
            resolved_model: self.tracker.resolved_model(),
            resolved_thought_level: self.tracker.resolved_thought_level(),
        })
    }

    /// Perform explicit options/mode readback via `session/resume` or `session/load`.
    pub fn readback(
        &mut self,
        runtime: &mut AcpSessionRuntime,
        request: &ReadbackRequest,
    ) -> Result<ReadbackSnapshot, OptionsRuntimeError> {
        if request.session_id() != self.tracker.session_id() {
            return Err(OptionsError::SessionIdMismatch {
                expected: self.tracker.session_id().to_owned(),
                actual: request.session_id().to_owned(),
            }
            .into());
        }

        match request {
            ReadbackRequest::Resume(resume_req) => {
                self.sync_from_client(runtime)?;
                let response = runtime.session_resume(resume_req)?;
                let replayed_updates =
                    self.drain_client_notifications(runtime, METHOD_SESSION_RESUME)?;
                let snapshot = snapshot_from_session_resume(&response)?;
                let reported_mode_id = snapshot
                    .modes
                    .as_ref()
                    .map(|modes| modes.current_mode_id.clone());
                let reported_model = snapshot.resolved_model();
                let reported_models_current = snapshot
                    .models
                    .as_ref()
                    .map(|m| (m.current_model_id.clone(), m.selection_status()));
                let reported_config_options = snapshot.config_options.clone();
                self.tracker.apply_snapshot(snapshot.clone())?;
                Ok(ReadbackSnapshot {
                    session_id: self.tracker.session_id().to_owned(),
                    source_method: METHOD_SESSION_RESUME,
                    snapshot,
                    replayed_updates,
                    reported_mode_id,
                    reported_model,
                    reported_models_current,
                    reported_config_options,
                    current_mode_id: self.tracker.current_mode_id().map(ToOwned::to_owned),
                    mode_status: self.tracker.mode_selection_status(),
                    resolved_model: self.tracker.resolved_model(),
                    resolved_thought_level: self.tracker.resolved_thought_level(),
                })
            }
            ReadbackRequest::Load(load_req) => {
                let loaded = runtime.session_load(load_req)?;
                let snapshot = snapshot_from_session_load(&loaded.response)?;
                let (fresh_from_load, _) = Self::from_loaded_session(&loaded)?;
                let reported_model = fresh_from_load.resolved_model();
                let reported_models_current = fresh_from_load
                    .models()
                    .map(|m| (m.current_model_id.clone(), m.selection_status()));
                let reported_config_options = fresh_from_load.config_options().map(ToOwned::to_owned);
                let replayed_updates = self.apply_loaded_session(&loaded)?;
                let reported_mode_id = snapshot
                    .modes
                    .as_ref()
                    .map(|modes| modes.current_mode_id.clone())
                    .or_else(|| loaded.latest_replayed_mode_id.clone());
                Ok(ReadbackSnapshot {
                    session_id: self.tracker.session_id().to_owned(),
                    source_method: METHOD_SESSION_LOAD,
                    snapshot,
                    replayed_updates,
                    reported_mode_id,
                    reported_model,
                    reported_models_current,
                    reported_config_options,
                    current_mode_id: self.tracker.current_mode_id().map(ToOwned::to_owned),
                    mode_status: self.tracker.mode_selection_status(),
                    resolved_model: self.tracker.resolved_model(),
                    resolved_thought_level: self.tracker.resolved_thought_level(),
                })
            }
        }
    }

    /// Execute guarded `session/set_mode` followed by explicit readback verification.
    ///
    /// Validates readback session identity and server capability preconditions BEFORE sending
    /// `session/set_mode` so an unverified mutation is not started when readback is unavailable.
    pub fn set_mode_with_readback(
        &mut self,
        runtime: &mut AcpSessionRuntime,
        target_mode_id: &str,
        guard: &SetModeGuard,
        readback: &ReadbackRequest,
    ) -> Result<SetModeReport, OptionsRuntimeError> {
        if readback.session_id() != self.tracker.session_id() {
            return Err(OptionsError::SessionIdMismatch {
                expected: self.tracker.session_id().to_owned(),
                actual: readback.session_id().to_owned(),
            }
            .into());
        }
        runtime
            .capabilities()
            .require(readback.required_capability())?;

        let mut report = self.set_mode(runtime, target_mode_id, guard)?;
        match &report.outcome {
            SetModeOutcome::Rejected { error, .. } => {
                report.readback = ReadbackVerification::Skipped {
                    reason: format!("session/set_mode rejected: {error}"),
                };
                return Ok(report);
            }
            SetModeOutcome::Unknown { reason, .. } => {
                report.readback = ReadbackVerification::Skipped {
                    reason: format!("session/set_mode outcome unknown: {reason}"),
                };
                return Ok(report);
            }
            SetModeOutcome::Confirmed { .. }
            | SetModeOutcome::AcceptedUnconfirmed { .. }
            | SetModeOutcome::ObservedDifferentMode { .. } => {}
        }

        let readback_snapshot = self.readback(runtime, readback)?;
        report.readback = match readback_snapshot.reported_mode_id {
            Some(observed) if observed == target_mode_id => ReadbackVerification::Confirmed {
                mode_id: observed,
                status: readback_snapshot.mode_status,
                source_method: readback_snapshot.source_method,
            },
            Some(observed) => ReadbackVerification::Mismatch {
                expected: target_mode_id.to_owned(),
                observed,
                status: readback_snapshot.mode_status,
                source_method: readback_snapshot.source_method,
            },
            None => ReadbackVerification::ModeUnknown {
                expected: target_mode_id.to_owned(),
                source_method: readback_snapshot.source_method,
            },
        };
        report.current_mode_id = readback_snapshot.current_mode_id;
        report.mode_status = readback_snapshot.mode_status;
        report.resolved_model = readback_snapshot.resolved_model;
        report.resolved_thought_level = readback_snapshot.resolved_thought_level;
        Ok(report)
    }

    /// Execute a guarded model selection (`session/set_config_option` or `session/set_model`)
    /// over `runtime`.
    ///
    /// Fails closed BEFORE sending any wire request if:
    /// - notifications were dropped prior to execution,
    /// - `guard.expected_current_model_id` does not match the currently resolved model (or is
    ///   in conflict / unknown),
    /// - no available model catalog is known (`OptionsError::UnknownModelState`), or
    /// - `target_model_id` is empty or does not exactly match a declared available model ID
    ///   (`OptionsError::UnknownModel`).
    pub fn set_model(
        &mut self,
        runtime: &mut AcpSessionRuntime,
        target_model_id: &str,
        guard: &SetModelGuard,
    ) -> Result<SetModelReport, OptionsRuntimeError> {
        let preflight_updates =
            self.drain_client_notifications(runtime, METHOD_SESSION_UPDATE)?;

        if let Some(expected) = &guard.expected_current_model_id {
            if expected.trim().is_empty() {
                return Err(OptionsError::InvalidInput(
                    "`expected_current_model_id` must not be empty".into(),
                )
                .into());
            }
            let selected_namespace = guard
                .method
                .clone()
                .or_else(|| self.tracker.active_model_namespace());
            let actual_in_namespace = selected_namespace
                .as_ref()
                .and_then(|m| self.tracker.current_model_for_method(m));
            let matches_expected = actual_in_namespace
                .as_ref()
                .is_some_and(|(model_id, _)| model_id == expected);
            if !matches_expected {
                let actual = match (&selected_namespace, actual_in_namespace) {
                    (Some(ModelSelectionMethod::SetConfigOption { .. }), Some((id, status))) => {
                        if status == SelectionStatus::Known {
                            ResolvedModelState::Known {
                                model_id: id,
                                source: ModelSource::ConfigOption,
                            }
                        } else {
                            ResolvedModelState::Unlisted {
                                model_id: id,
                                source: ModelSource::ConfigOption,
                            }
                        }
                    }
                    (Some(ModelSelectionMethod::SetModel), Some((id, status))) => {
                        if status == SelectionStatus::Known {
                            ResolvedModelState::Known {
                                model_id: id,
                                source: ModelSource::SessionModels,
                            }
                        } else {
                            ResolvedModelState::Unlisted {
                                model_id: id,
                                source: ModelSource::SessionModels,
                            }
                        }
                    }
                    _ => self.tracker.resolved_model(),
                };
                return Err(OptionsRuntimeError::ExpectedModelMismatch {
                    session_id: self.tracker.session_id().to_owned(),
                    expected: expected.clone(),
                    actual,
                });
            }
        }

        let local_id = self.allocate_local_request_id();
        let (method, request_frame) = self.tracker.prepare_set_model_with_meta(
            local_id.clone(),
            target_model_id,
            guard.method.clone(),
            guard.meta.clone(),
        )?;
        let rpc_method = method.rpc_method();
        let params = request_frame
            .get("params")
            .cloned()
            .expect("prepare_set_model_with_meta always includes params");

        let rpc_outcome = runtime.client_mut().request(rpc_method, Some(params));

        let dropped = runtime.client_mut().take_dropped_notifications();
        if dropped > 0 {
            let _ = self.tracker.abort_pending_set_model(format!(
                "notification buffer dropped {dropped} notification(s) during {rpc_method}"
            ));
            return Err(OptionsRuntimeError::DroppedNotifications {
                operation: rpc_method,
                dropped,
            });
        }

        let notifications = runtime.client_mut().drain_notifications();
        let mut updates = UpdateBatchReport::default();
        for notification in &notifications {
            let frame = notification_to_jsonrpc_frame(notification);
            match self.tracker.ingest_notification(&frame) {
                Ok(disposition) => updates.record(disposition),
                Err(err) => {
                    let _ = self.tracker.abort_pending_set_model(format!(
                        "invalid notification during {rpc_method}: {err}"
                    ));
                    return Err(OptionsRuntimeError::Options(err));
                }
            }
        }

        let outcome = match rpc_outcome {
            Ok(result) => {
                let response_frame = json!({
                    "jsonrpc": JSONRPC_VERSION,
                    "id": local_id.to_json(),
                    "result": result,
                });
                match self.tracker.complete_set_model(&response_frame) {
                    Ok(outcome) => outcome,
                    Err(err) => {
                        let _ = self.tracker.abort_pending_set_model(format!(
                            "invalid {rpc_method} response: {err}"
                        ));
                        return Err(OptionsRuntimeError::Options(err));
                    }
                }
            }
            Err(RpcError::Rpc(rpc_err)) => {
                let mut err_obj = Map::new();
                err_obj.insert("code".into(), Value::from(rpc_err.code));
                err_obj.insert("message".into(), Value::String(rpc_err.message));
                if let Some(data) = rpc_err.data {
                    err_obj.insert("data".into(), data);
                }
                let error_frame = json!({
                    "jsonrpc": JSONRPC_VERSION,
                    "id": local_id.to_json(),
                    "error": Value::Object(err_obj),
                });
                match self.tracker.complete_set_model(&error_frame) {
                    Ok(outcome) => outcome,
                    Err(err) => {
                        let _ = self.tracker.abort_pending_set_model(format!(
                            "invalid {rpc_method} error response: {err}"
                        ));
                        return Err(OptionsRuntimeError::Options(err));
                    }
                }
            }
            Err(err @ (RpcError::Timeout { .. } | RpcError::UnexpectedEof { .. })) => {
                self.tracker.abort_pending_set_model(err.to_string())?
            }
            Err(other) => {
                let _ = self.tracker.abort_pending_set_model(other.to_string());
                return Err(OptionsRuntimeError::Runtime(AcpRuntimeError::Transport(
                    other,
                )));
            }
        };

        Ok(SetModelReport {
            session_id: self.tracker.session_id().to_owned(),
            requested_model_id: target_model_id.to_owned(),
            method,
            outcome,
            preflight_updates,
            updates,
            readback: ModelReadbackVerification::NotPerformed,
            resolved_model: self.tracker.resolved_model(),
            resolved_thought_level: self.tracker.resolved_thought_level(),
        })
    }

    /// Execute guarded model selection followed by explicit readback verification.
    ///
    /// Fails closed BEFORE sending the model selection request if `readback` targets a different
    /// session or if the server does not advertise the required readback capability.
    pub fn set_model_with_readback(
        &mut self,
        runtime: &mut AcpSessionRuntime,
        target_model_id: &str,
        guard: &SetModelGuard,
        readback: &ReadbackRequest,
    ) -> Result<SetModelReport, OptionsRuntimeError> {
        if readback.session_id() != self.tracker.session_id() {
            return Err(OptionsError::SessionIdMismatch {
                expected: self.tracker.session_id().to_owned(),
                actual: readback.session_id().to_owned(),
            }
            .into());
        }
        runtime
            .capabilities()
            .require(readback.required_capability())?;

        let mut report = self.set_model(runtime, target_model_id, guard)?;
        match &report.outcome {
            SetModelOutcome::Rejected { error, .. } => {
                report.readback = ModelReadbackVerification::Skipped {
                    reason: format!("{} rejected: {error}", report.method.rpc_method()),
                };
                return Ok(report);
            }
            SetModelOutcome::Unknown { reason, .. } => {
                report.readback = ModelReadbackVerification::Skipped {
                    reason: format!("{} outcome unknown: {reason}", report.method.rpc_method()),
                };
                return Ok(report);
            }
            SetModelOutcome::Confirmed { .. }
            | SetModelOutcome::AcceptedUnconfirmed { .. }
            | SetModelOutcome::ObservedDifferentModel { .. } => {}
        }

        let readback_snapshot = self.readback(runtime, readback)?;
        report.readback = verify_model_readback(
            target_model_id,
            &report.method,
            readback_snapshot.source_method,
            &readback_snapshot,
        );
        report.resolved_model = readback_snapshot.resolved_model;
        report.resolved_thought_level = readback_snapshot.resolved_thought_level;
        Ok(report)
    }

    /// Execute guarded model selection and perform readback when the server advertises
    /// `session/resume` (preferred) or `session/load`.
    ///
    /// When neither readback capability is advertised, marks readback as
    /// [`ModelReadbackVerification::Unavailable`] rather than failing upfront, and
    /// [`SetModelReport::is_verified`] remains truthful (only `true` if the direct response or
    /// scoped `config_option_update` confirmed the requested model).
    pub fn set_model_with_available_readback(
        &mut self,
        runtime: &mut AcpSessionRuntime,
        target_model_id: &str,
        guard: &SetModelGuard,
        cwd: &str,
    ) -> Result<SetModelReport, OptionsRuntimeError> {
        let caps = runtime.capabilities();
        let readback = if caps.supports(SessionCapability::Resume) {
            Some(ReadbackRequest::resume(self.tracker.session_id(), cwd))
        } else if caps.supports(SessionCapability::Load) {
            Some(ReadbackRequest::load(self.tracker.session_id(), cwd))
        } else {
            None
        };

        if let Some(req) = readback {
            return self.set_model_with_readback(runtime, target_model_id, guard, &req);
        }

        let mut report = self.set_model(runtime, target_model_id, guard)?;
        report.readback = match &report.outcome {
            SetModelOutcome::Rejected { error, .. } => ModelReadbackVerification::Skipped {
                reason: format!("{} rejected: {error}", report.method.rpc_method()),
            },
            SetModelOutcome::Unknown { reason, .. } => ModelReadbackVerification::Skipped {
                reason: format!("{} outcome unknown: {reason}", report.method.rpc_method()),
            },
            SetModelOutcome::Confirmed { .. }
            | SetModelOutcome::AcceptedUnconfirmed { .. }
            | SetModelOutcome::ObservedDifferentModel { .. } => {
                ModelReadbackVerification::Unavailable {
                    reason:
                        "server advertised neither session/resume nor session/load readback capability"
                            .into(),
                }
            }
        };
        Ok(report)
    }

    fn allocate_local_request_id(&mut self) -> OptionsRequestId {
        let id = self.next_local_request_id;
        self.next_local_request_id = self.next_local_request_id.saturating_add(1);
        OptionsRequestId::Integer(id)
    }

    fn drain_client_notifications(
        &mut self,
        runtime: &mut AcpSessionRuntime,
        operation: &'static str,
    ) -> Result<UpdateBatchReport, OptionsRuntimeError> {
        let dropped = runtime.client_mut().take_dropped_notifications();
        if dropped > 0 {
            return Err(OptionsRuntimeError::DroppedNotifications { operation, dropped });
        }
        let notifications = runtime.client_mut().drain_notifications();
        let mut report = UpdateBatchReport::default();
        for notification in &notifications {
            let disposition = self.ingest_notification(notification)?;
            report.record(disposition);
        }
        Ok(report)
    }

    fn apply_loaded_session(
        &mut self,
        loaded: &LoadedSession,
    ) -> Result<UpdateBatchReport, OptionsRuntimeError> {
        if loaded.session_id != self.tracker.session_id() {
            return Err(OptionsError::SessionIdMismatch {
                expected: self.tracker.session_id().to_owned(),
                actual: loaded.session_id.clone(),
            }
            .into());
        }

        let mut report = UpdateBatchReport::default();
        for update in &loaded.replayed_updates {
            if let Some(frame) = wire_session_update_to_jsonrpc_frame(update) {
                let disposition = self.tracker.ingest_notification(&frame)?;
                report.record(disposition);
            }
        }

        let snapshot = snapshot_from_session_load(&loaded.response)?;
        self.tracker.apply_snapshot(snapshot)?;
        Ok(report)
    }
}

/// Convert a [`SessionNewResponse`] into a validated [`SessionOptionsSnapshot`].
pub fn snapshot_from_session_new(
    response: &SessionNewResponse,
) -> Result<SessionOptionsSnapshot, OptionsError> {
    let raw = session_result_to_json(
        Some(&response.session_id),
        response.modes.as_ref(),
        response.models.as_ref(),
        response.config_options.as_deref(),
        response.meta.as_ref(),
    );
    SessionOptionsSnapshot::from_session_result(&raw)
}

/// Convert a [`SessionLoadResponse`] into a validated [`SessionOptionsSnapshot`].
pub fn snapshot_from_session_load(
    response: &SessionLoadResponse,
) -> Result<SessionOptionsSnapshot, OptionsError> {
    let raw = session_result_to_json(
        response.session_id.as_deref(),
        response.modes.as_ref(),
        response.models.as_ref(),
        response.config_options.as_deref(),
        response.meta.as_ref(),
    );
    SessionOptionsSnapshot::from_session_result(&raw)
}

/// Convert a [`SessionResumeResponse`] into a validated [`SessionOptionsSnapshot`].
pub fn snapshot_from_session_resume(
    response: &SessionResumeResponse,
) -> Result<SessionOptionsSnapshot, OptionsError> {
    let raw = session_result_to_json(
        response.session_id.as_deref(),
        response.modes.as_ref(),
        response.models.as_ref(),
        response.config_options.as_deref(),
        response.meta.as_ref(),
    );
    SessionOptionsSnapshot::from_session_result(&raw)
}

fn session_result_to_json(
    session_id: Option<&str>,
    modes: Option<&WireModeState>,
    models: Option<&WireModelState>,
    config_options: Option<&[WireConfigOption]>,
    meta: Option<&Map<String, Value>>,
) -> Value {
    let mut obj = Map::new();
    if let Some(sid) = session_id {
        obj.insert("sessionId".into(), Value::String(sid.to_owned()));
    }
    if let Some(modes) = modes {
        obj.insert("modes".into(), wire_modes_to_json(modes));
    }
    if let Some(models) = models {
        obj.insert("models".into(), wire_models_to_json(models));
    }
    if let Some(config_options) = config_options {
        obj.insert(
            "configOptions".into(),
            Value::Array(
                config_options
                    .iter()
                    .map(wire_config_option_to_json)
                    .collect(),
            ),
        );
    }
    if let Some(meta) = meta {
        obj.insert("_meta".into(), Value::Object(meta.clone()));
    }
    Value::Object(obj)
}

fn wire_modes_to_json(modes: &WireModeState) -> Value {
    json!({
        "currentModeId": modes.current_mode_id,
        "availableModes": modes
            .available_modes
            .iter()
            .map(wire_mode_to_json)
            .collect::<Vec<_>>(),
    })
}

fn wire_mode_to_json(mode: &WireSessionMode) -> Value {
    let mut obj = Map::new();
    obj.insert("id".into(), Value::String(mode.id.clone()));
    obj.insert("name".into(), Value::String(mode.name.clone()));
    if let Some(description) = &mode.description {
        obj.insert("description".into(), Value::String(description.clone()));
    }
    if let Some(meta) = &mode.meta {
        obj.insert("_meta".into(), Value::Object(meta.clone()));
    }
    Value::Object(obj)
}

fn wire_models_to_json(models: &WireModelState) -> Value {
    json!({
        "currentModelId": models.current_model_id,
        "availableModels": models
            .available_models
            .iter()
            .map(wire_model_to_json)
            .collect::<Vec<_>>(),
    })
}

fn wire_model_to_json(model: &WireModelInfo) -> Value {
    let mut obj = Map::new();
    obj.insert("modelId".into(), Value::String(model.model_id.clone()));
    obj.insert("name".into(), Value::String(model.name.clone()));
    if let Some(description) = &model.description {
        obj.insert("description".into(), Value::String(description.clone()));
    }
    if let Some(meta) = &model.meta {
        obj.insert("_meta".into(), Value::Object(meta.clone()));
    }
    Value::Object(obj)
}

fn wire_config_option_to_json(option: &WireConfigOption) -> Value {
    let mut obj = Map::new();
    obj.insert("id".into(), Value::String(option.id.clone()));
    obj.insert("name".into(), Value::String(option.name.clone()));
    if let Some(description) = &option.description {
        obj.insert("description".into(), Value::String(description.clone()));
    }
    if let Some(category) = &option.category {
        obj.insert("category".into(), Value::String(category.clone()));
    }
    if let Some(option_type) = &option.option_type {
        obj.insert("type".into(), Value::String(option_type.clone()));
    }
    if let Some(current_value) = &option.current_value {
        obj.insert("currentValue".into(), current_value.clone());
    }
    if let Some(options) = &option.options {
        obj.insert("options".into(), options.clone());
    }
    if let Some(meta) = &option.meta {
        obj.insert("_meta".into(), Value::Object(meta.clone()));
    }
    Value::Object(obj)
}

fn wire_session_update_to_jsonrpc_frame(update: &WireSessionUpdate) -> Option<Value> {
    let update_val = match &update.update {
        SessionUpdateKind::CurrentModeUpdate { current_mode_id } => json!({
            "sessionUpdate": UPDATE_CURRENT_MODE,
            "currentModeId": current_mode_id,
        }),
        SessionUpdateKind::ConfigOptionUpdate { config_options } => json!({
            "sessionUpdate": UPDATE_CONFIG_OPTION,
            "configOptions": config_options
                .iter()
                .map(wire_config_option_to_json)
                .collect::<Vec<_>>(),
        }),
        _ => return None,
    };
    Some(json!({
        "jsonrpc": JSONRPC_VERSION,
        "method": METHOD_SESSION_UPDATE,
        "params": {
            "sessionId": update.session_id,
            "update": update_val,
        }
    }))
}

fn notification_to_jsonrpc_frame(notification: &Notification) -> Value {
    let mut map = Map::new();
    map.insert(
        "jsonrpc".to_string(),
        Value::String(JSONRPC_VERSION.to_string()),
    );
    map.insert(
        "method".to_string(),
        Value::String(notification.method.clone()),
    );
    if let Some(params) = &notification.params {
        map.insert("params".to_string(), params.clone());
    }
    Value::Object(map)
}

fn verify_model_readback(
    expected: &str,
    method: &ModelSelectionMethod,
    source_method: &'static str,
    readback_snapshot: &ReadbackSnapshot,
) -> ModelReadbackVerification {
    let (observed, source) = match method {
        ModelSelectionMethod::SetConfigOption { config_id } => {
            let entry = readback_snapshot
                .reported_config_options
                .as_deref()
                .and_then(|opts| opts.iter().find(|o| o.id == *config_id))
                .and_then(|opt| {
                    opt.current_value
                        .as_str()
                        .map(|val| (val.to_owned(), opt.selection_status()))
                });
            (entry, ModelSource::ConfigOption)
        }
        ModelSelectionMethod::SetModel => (
            readback_snapshot.reported_models_current.clone(),
            ModelSource::SessionModels,
        ),
    };

    match observed {
        Some((model_id, status)) if model_id == expected => ModelReadbackVerification::Confirmed {
            model_id,
            source,
            status,
            source_method,
        },
        Some((model_id, status)) => ModelReadbackVerification::Mismatch {
            expected: expected.to_owned(),
            observed: model_id,
            source,
            status,
            source_method,
        },
        None => ModelReadbackVerification::ModelUnknown {
            expected: expected.to_owned(),
            source_method,
        },
    }
}
