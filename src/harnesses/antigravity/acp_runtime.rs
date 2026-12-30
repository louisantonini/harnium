//! Harness-local integration connecting the Antigravity ACP stdio JSON-RPC 2.0 client
//! (`interfaces::acp`), typed session protocol (`bindings::acp_session`), and turn/update
//! aggregator (`bindings::acp_turn`).
//!
//! CLI verification is scoped per operation in the harness registry.

use serde_json::{Map, Value, json};
use std::fmt;
use std::process::{Command, ExitStatus};

use super::bindings::acp_session::{
    AcpRequest, AcpResponse, AcpSessionError, DEFAULT_MAX_REPLAY_UPDATES, FilteredSessionList,
    LoadedSession, METHOD_SESSION_UPDATE, ServerSessionCapabilities, SessionCapability,
    SessionCloseRequest, SessionCloseResponse, SessionListRequest, SessionListResponse,
    SessionLoadRequest, SessionLoadResponse, SessionNewRequest, SessionNewResponse,
    SessionReplayAccumulator, SessionResumeRequest, SessionResumeResponse, WorkspaceFilter,
};
use super::bindings::acp_turn::{
    AggregatorLimits, CancelNotification, JSONRPC_VERSION, METHOD_SESSION_CANCEL,
    METHOD_SESSION_PROMPT, PromptRequest, RequestId as TurnRequestId, TurnAggregator, TurnError,
    TurnSummary,
};
use super::interfaces::acp::{
    AcpClient, Config, Error as RpcError, InitializeResult, Notification, StreamControl,
    StreamRequestOutcome,
};

/// Explicit verification boundary for this harness integration.
pub const VERIFICATION_SCOPE: &str = "synthetic ACP stdio mock process only (no live Antigravity CLI process, no account/user session access, no TUI synchrony guarantee)";

/// Combined error type across ACP stdio transport, session protocol, and turn aggregation.
#[derive(Debug)]
pub enum AcpRuntimeError {
    Transport(RpcError),
    Session(AcpSessionError),
    Turn(TurnError),
    DroppedNotifications {
        operation: &'static str,
        dropped: usize,
    },
}

impl fmt::Display for AcpRuntimeError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Transport(err) => write!(f, "ACP transport error: {err}"),
            Self::Session(err) => write!(f, "ACP session error: {err}"),
            Self::Turn(err) => write!(f, "ACP turn error: {err}"),
            Self::DroppedNotifications { operation, dropped } => write!(
                f,
                "ACP notification buffer dropped {dropped} notification(s) during `{operation}`"
            ),
        }
    }
}

impl std::error::Error for AcpRuntimeError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Transport(err) => Some(err),
            Self::Session(err) => Some(err),
            Self::Turn(err) => Some(err),
            Self::DroppedNotifications { .. } => None,
        }
    }
}

impl From<RpcError> for AcpRuntimeError {
    fn from(err: RpcError) -> Self {
        Self::Transport(err)
    }
}

impl From<AcpSessionError> for AcpRuntimeError {
    fn from(err: AcpSessionError) -> Self {
        Self::Session(err)
    }
}

impl From<TurnError> for AcpRuntimeError {
    fn from(err: TurnError) -> Self {
        Self::Turn(err)
    }
}

/// Combined result of a `session/load` followed by `session/prompt` over one ACP connection.
#[derive(Debug, Clone, PartialEq)]
pub struct LoadedTurnResult {
    pub loaded: LoadedSession,
    pub turn: TurnSummary,
}

/// Harness-local runtime wiring [`AcpClient`] with typed ACP session operations and
/// [`TurnAggregator`].
pub struct AcpSessionRuntime {
    client: AcpClient,
    capabilities: ServerSessionCapabilities,
    turn_limits: AggregatorLimits,
}

impl AcpSessionRuntime {
    /// Spawn a local ACP stdio child, validate `initialize` identity/version, and parse
    /// `agentCapabilities.sessionCapabilities`.
    pub fn connect(command: Command, config: Config) -> Result<Self, AcpRuntimeError> {
        let client = AcpClient::connect(command, config)?;
        let capabilities =
            ServerSessionCapabilities::from_initialize_result(&client.initialize_result().raw)?;
        Ok(Self {
            client,
            capabilities,
            turn_limits: AggregatorLimits::default(),
        })
    }

    pub fn with_turn_limits(mut self, limits: AggregatorLimits) -> Self {
        self.turn_limits = limits;
        self
    }

    pub fn initialize_result(&self) -> &InitializeResult {
        self.client.initialize_result()
    }

    pub fn capabilities(&self) -> &ServerSessionCapabilities {
        &self.capabilities
    }

    pub fn client(&self) -> &AcpClient {
        &self.client
    }

    pub fn client_mut(&mut self) -> &mut AcpClient {
        &mut self.client
    }

    /// Execute `session/new` with typed request validation and capability checks.
    pub fn session_new(
        &mut self,
        request: &SessionNewRequest,
    ) -> Result<SessionNewResponse, AcpRuntimeError> {
        if !request.additional_directories.is_empty() {
            self.capabilities
                .require(SessionCapability::AdditionalDirectories)?;
        }
        self.call_session_request(request)
    }

    /// Execute `session/list` without local workspace filtering.
    pub fn session_list(
        &mut self,
        request: &SessionListRequest,
    ) -> Result<SessionListResponse, AcpRuntimeError> {
        self.call_session_request(request)
    }

    /// Execute `session/list` and enforce exact local workspace filtering because Antigravity
    /// ACP `session/list` may include sessions from unrelated workspaces.
    pub fn session_list_for_workspace(
        &mut self,
        workspace: &WorkspaceFilter,
        cursor: Option<String>,
    ) -> Result<FilteredSessionList, AcpRuntimeError> {
        let mut request = SessionListRequest::for_workspace(workspace.path());
        if let Some(cursor) = cursor {
            request = request.with_cursor(cursor);
        }
        let response = self.session_list(&request)?;
        Ok(response.filter_workspace(workspace))
    }

    /// Execute `session/load`, collect replayed `session/update` notifications strictly scoped to
    /// `request.session_id`, and return the validated [`LoadedSession`].
    pub fn session_load(
        &mut self,
        request: &SessionLoadRequest,
    ) -> Result<LoadedSession, AcpRuntimeError> {
        self.session_load_with_limit(request, DEFAULT_MAX_REPLAY_UPDATES)
    }

    /// Execute `session/load` with an explicit replay update bound.
    pub fn session_load_with_limit(
        &mut self,
        request: &SessionLoadRequest,
        max_updates: usize,
    ) -> Result<LoadedSession, AcpRuntimeError> {
        let (loaded, _raw_notifications) =
            self.session_load_with_notifications_limit(request, max_updates)?;
        Ok(loaded)
    }

    /// Execute `session/resume` without history replay and verify any echoed `sessionId`.
    pub fn session_resume(
        &mut self,
        request: &SessionResumeRequest,
    ) -> Result<SessionResumeResponse, AcpRuntimeError> {
        let response = self.call_session_request(request)?;
        response.verify_session_id(&request.session_id)?;
        Ok(response)
    }

    /// Execute `session/close` for an active session ID.
    pub fn session_close(
        &mut self,
        request: &SessionCloseRequest,
    ) -> Result<SessionCloseResponse, AcpRuntimeError> {
        self.call_session_request(request)
    }

    /// Execute `session/prompt` and aggregate all live `session/update` notifications plus the
    /// terminal response into a [`TurnSummary`].
    pub fn prompt(&mut self, request: &PromptRequest) -> Result<TurnSummary, AcpRuntimeError> {
        let prompt_id = TurnRequestId::Integer(1);
        let mut aggregator = TurnAggregator::for_prompt(request.session_id.clone(), prompt_id.clone())?
            .with_limits(self.turn_limits);
        self.run_prompt_into_aggregator(request, &prompt_id, &mut aggregator)?;
        Ok(aggregator.into_summary())
    }

    /// Execute `session/load` followed by `session/prompt` for the same session ID, preserving
    /// strict separation between replayed history updates and the live turn reply.
    pub fn load_and_prompt(
        &mut self,
        load_request: &SessionLoadRequest,
        prompt_request: &PromptRequest,
    ) -> Result<LoadedTurnResult, AcpRuntimeError> {
        if load_request.session_id != prompt_request.session_id {
            return Err(AcpSessionError::SessionIdMismatch {
                expected: load_request.session_id.clone(),
                actual: prompt_request.session_id.clone(),
            }
            .into());
        }

        let load_id = TurnRequestId::Integer(1);
        let prompt_id = TurnRequestId::Integer(2);
        let mut aggregator =
            TurnAggregator::for_load(load_request.session_id.clone(), load_id.clone())?
                .with_limits(self.turn_limits);

        let (loaded, load_notifications) = self.session_load_with_notifications(load_request)?;
        for notification in &load_notifications {
            let frame = notification_to_jsonrpc_frame(notification);
            aggregator.ingest_frame(&frame)?;
        }
        let load_done = json!({
            "jsonrpc": JSONRPC_VERSION,
            "id": load_id.to_json(),
            "result": {},
        });
        aggregator.ingest_frame(&load_done)?;

        aggregator.begin_prompt(prompt_id.clone())?;
        self.run_prompt_into_aggregator(prompt_request, &prompt_id, &mut aggregator)?;

        Ok(LoadedTurnResult {
            loaded,
            turn: aggregator.into_summary(),
        })
    }

    /// Send a typed `session/cancel` JSON-RPC 2.0 notification.
    pub fn cancel(&mut self, notification: &CancelNotification) -> Result<(), AcpRuntimeError> {
        self.client
            .notify(METHOD_SESSION_CANCEL, Some(notification.to_params_json()))?;
        Ok(())
    }

    /// Cleanly shut down the underlying ACP stdio child process.
    pub fn shutdown(self) -> Result<ExitStatus, AcpRuntimeError> {
        Ok(self.client.shutdown()?)
    }

    fn call_session_request<R: AcpRequest>(&mut self, request: &R) -> Result<R::Response, AcpRuntimeError> {
        self.capabilities.require(R::CAPABILITY)?;
        let params = request.to_params()?;
        let raw = self.client.request(R::METHOD, Some(params))?;
        Ok(R::Response::from_json(raw)?)
    }

    fn session_load_with_notifications(
        &mut self,
        request: &SessionLoadRequest,
    ) -> Result<(LoadedSession, Vec<Notification>), AcpRuntimeError> {
        self.session_load_with_notifications_limit(request, DEFAULT_MAX_REPLAY_UPDATES)
    }

    fn session_load_with_notifications_limit(
        &mut self,
        request: &SessionLoadRequest,
        max_updates: usize,
    ) -> Result<(LoadedSession, Vec<Notification>), AcpRuntimeError> {
        self.capabilities.require(SessionLoadRequest::CAPABILITY)?;
        let params = request.to_params()?;
        let mut replay = SessionReplayAccumulator::for_load_with_limit(request, max_updates)?;

        // Clear any stale notifications from earlier operations so replay stays isolated.
        let _ = self.client.drain_notifications();
        let _ = self.client.take_dropped_notifications();

        let timeout = self.client.config().timeout;
        let max_other = self.client.config().max_interleaved_messages;
        let mut notifications = Vec::new();
        let mut ignored_other_notifications = 0usize;
        let mut stream_error: Option<AcpRuntimeError> = None;

        let outcome = self.client.request_streaming(
            SessionLoadRequest::METHOD,
            Some(params),
            timeout,
            |notification| {
                if notification.method == METHOD_SESSION_UPDATE {
                    match replay.push_notification(&notification.method, notification.params.as_ref())
                    {
                        Ok(()) => {
                            notifications.push(notification);
                        }
                        Err(err @ AcpSessionError::ReplayLimitExceeded { .. }) => {
                            stream_error = Some(err.into());
                            return StreamControl::Stop;
                        }
                        Err(err) => {
                            if stream_error.is_none() {
                                stream_error = Some(err.into());
                            }
                        }
                    }
                } else {
                    ignored_other_notifications += 1;
                    if ignored_other_notifications > max_other {
                        stream_error = Some(
                            RpcError::InterleavedMessageLimit {
                                method: SessionLoadRequest::METHOD.to_string(),
                                limit: max_other,
                            }
                            .into(),
                        );
                        return StreamControl::Stop;
                    }
                    notifications.push(notification);
                }
                StreamControl::Continue
            },
        );

        if let Some(err) = stream_error {
            return Err(err);
        }

        let raw = match outcome? {
            StreamRequestOutcome::Completed(raw) => raw,
            StreamRequestOutcome::StoppedEarly => {
                return Err(AcpSessionError::InvalidMessage(
                    "session/load stream stopped unexpectedly".into(),
                )
                .into());
            }
        };

        let response = SessionLoadResponse::from_json(raw)?;
        let mut loaded = replay.finish(response)?;
        loaded.ignored_other_notifications = ignored_other_notifications;
        Ok((loaded, notifications))
    }

    fn run_prompt_into_aggregator(
        &mut self,
        request: &PromptRequest,
        prompt_id: &TurnRequestId,
        aggregator: &mut TurnAggregator,
    ) -> Result<(), AcpRuntimeError> {
        // Clear any notifications buffered before this prompt so prior updates never leak.
        let _ = self.client.drain_notifications();
        let _ = self.client.take_dropped_notifications();

        let rpc_outcome = self
            .client
            .request(METHOD_SESSION_PROMPT, Some(request.to_params_json()));
        let dropped = self.client.take_dropped_notifications();
        if dropped > 0 {
            return Err(AcpRuntimeError::DroppedNotifications {
                operation: METHOD_SESSION_PROMPT,
                dropped,
            });
        }

        let notifications = self.client.drain_notifications();
        for notification in &notifications {
            let frame = notification_to_jsonrpc_frame(notification);
            aggregator.ingest_frame(&frame)?;
        }

        match rpc_outcome {
            Ok(result) => {
                let response_frame = json!({
                    "jsonrpc": JSONRPC_VERSION,
                    "id": prompt_id.to_json(),
                    "result": result,
                });
                aggregator.ingest_frame(&response_frame)?;
                Ok(())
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
                    "id": prompt_id.to_json(),
                    "error": Value::Object(err_obj),
                });
                aggregator.ingest_frame(&error_frame)?;
                Ok(())
            }
            Err(RpcError::UnexpectedEof { .. }) => {
                if aggregator.outcome().is_none() {
                    aggregator.mark_eof()?;
                }
                Ok(())
            }
            Err(other) => Err(AcpRuntimeError::Transport(other)),
        }
    }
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
