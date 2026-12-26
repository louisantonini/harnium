//! Bounded stdio JSON-RPC 2.0 client for a disposable local Antigravity ACP child (`1.5.31`).
//!
//! Wire framing follows the Agent Client Protocol (ACP) over newline-delimited stdio:
//! JSON-RPC 2.0 objects (`"jsonrpc": "2.0"`), one per line. The client owns a single disposable
//! child process, performs the `initialize` handshake with protocol version and agent identity
//! verification, correlates one in-flight request at a time by monotonic integer request ID,
//! enforces wall-clock I/O and shutdown deadlines, bounds frame size and buffered interleaved
//! notifications/updates, and fails closed by rejecting server-initiated client requests.

use serde_json::{Map, Value, json};
use std::collections::VecDeque;
use std::ffi::OsStr;
use std::fmt;
use std::io::{Read, Write};
use std::os::fd::AsRawFd;
use std::process::{Child, ChildStdin, ChildStdout, Command, ExitStatus, Stdio};
use std::time::{Duration, Instant};

/// Target Antigravity CLI version requirement verified with this client.
pub const ANTIGRAVITY_REQUIREMENT: &str = env!("ANTIGRAVITY_REQUIREMENT");

/// Expected ACP protocol version negotiated during `initialize`.
pub const ACP_PROTOCOL_VERSION: u64 = 1;

/// Expected `agentInfo.name` reported by Antigravity ACP Server.
pub const EXPECTED_AGENT_NAME: &str = "Antigravity ACP Server";

/// JSON-RPC version string required on all ACP frames.
pub const JSONRPC_VERSION: &str = "2.0";

/// Default per-request wall-clock read deadline.
pub const DEFAULT_IO_TIMEOUT: Duration = Duration::from_secs(10);

/// Default grace period for clean EOF shutdown before escalating to `SIGTERM` / `SIGKILL`.
pub const DEFAULT_SHUTDOWN_TIMEOUT: Duration = Duration::from_secs(2);

/// Default maximum inbound JSON-RPC line size in bytes (4 MiB).
pub const DEFAULT_MAX_LINE_BYTES: usize = 4 * 1024 * 1024;

/// Default maximum non-matching frames (notifications or stale IDs) processed per request.
pub const DEFAULT_MAX_INTERLEAVED_MESSAGES: usize = 1024;

/// Default maximum inbound notifications retained in memory.
pub const DEFAULT_MAX_NOTIFICATIONS: usize = 256;

const CLIENT_REQUEST_REJECT_CODE: i64 = -32601;
const CLIENT_REQUEST_REJECT_MESSAGE: &str = "client does not accept server requests";
const READ_CHUNK_BYTES: usize = 8192;
const SHUTDOWN_POLL_INTERVAL: Duration = Duration::from_millis(10);

/// Build a `Command` configured to run `agy acp`.
///
/// Callers remain responsible for environment sanitization, working directory, and isolated config.
pub fn agy_acp_command(agy_bin: impl AsRef<OsStr>) -> Command {
    let mut command = Command::new(agy_bin);
    command.arg("acp");
    command
}

/// Client identity sent in `initialize.params.clientInfo`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ClientInfo {
    pub name: String,
    pub title: Option<String>,
    pub version: String,
}

impl ClientInfo {
    pub fn new(name: impl Into<String>, version: impl Into<String>) -> Self {
        Self {
            name: name.into(),
            title: None,
            version: version.into(),
        }
    }

    fn to_json(&self) -> Value {
        let mut map = Map::new();
        map.insert("name".to_string(), Value::String(self.name.clone()));
        if let Some(title) = &self.title {
            map.insert("title".to_string(), Value::String(title.clone()));
        }
        map.insert("version".to_string(), Value::String(self.version.clone()));
        Value::Object(map)
    }
}

impl Default for ClientInfo {
    fn default() -> Self {
        Self {
            name: env!("CARGO_PKG_NAME").to_string(),
            title: Some(env!("CARGO_PKG_NAME").to_string()),
            version: env!("CARGO_PKG_VERSION").to_string(),
        }
    }
}

/// Configuration, identity checks, and resource bounds for [`AcpClient`].
#[derive(Debug, Clone, PartialEq)]
pub struct Config {
    pub protocol_version: u64,
    pub client_info: ClientInfo,
    pub client_capabilities: Value,
    pub expected_agent_name: Option<String>,
    pub expected_agent_version: Option<String>,
    pub timeout: Duration,
    pub shutdown_timeout: Duration,
    pub max_line_bytes: usize,
    pub max_interleaved_messages: usize,
    pub max_notifications: usize,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            protocol_version: ACP_PROTOCOL_VERSION,
            client_info: ClientInfo::default(),
            client_capabilities: json!({}),
            expected_agent_name: Some(EXPECTED_AGENT_NAME.to_string()),
            expected_agent_version: Some(ANTIGRAVITY_REQUIREMENT.to_string()),
            timeout: DEFAULT_IO_TIMEOUT,
            shutdown_timeout: DEFAULT_SHUTDOWN_TIMEOUT,
            max_line_bytes: DEFAULT_MAX_LINE_BYTES,
            max_interleaved_messages: DEFAULT_MAX_INTERLEAVED_MESSAGES,
            max_notifications: DEFAULT_MAX_NOTIFICATIONS,
        }
    }
}

/// JSON-RPC 2.0 request identifier.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum RequestId {
    Integer(i64),
    String(String),
}

impl RequestId {
    fn from_json(value: &Value) -> Option<Self> {
        match value {
            Value::Number(n) => n.as_i64().map(Self::Integer),
            Value::String(s) if !s.trim().is_empty() => Some(Self::String(s.clone())),
            _ => None,
        }
    }

    pub fn to_json(&self) -> Value {
        match self {
            Self::Integer(n) => Value::from(*n),
            Self::String(s) => Value::String(s.clone()),
        }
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

/// Agent identity reported in `initialize` result (`agentInfo`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AgentInfo {
    pub name: String,
    pub title: Option<String>,
    pub version: String,
}

/// Session capabilities reported in `initialize` (`agentCapabilities.sessionCapabilities`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SessionCapabilities {
    pub resume: bool,
    pub close: bool,
    pub load: bool,
    pub list: bool,
    pub additional_directories: bool,
    pub fork: bool,
}

/// Capabilities reported by the agent in `initialize` (`agentCapabilities`).
#[derive(Debug, Clone, PartialEq)]
pub struct AgentCapabilities {
    pub session: SessionCapabilities,
    pub meta: Option<Value>,
    pub raw: Value,
}

impl Default for AgentCapabilities {
    fn default() -> Self {
        Self {
            session: SessionCapabilities::default(),
            meta: None,
            raw: Value::Object(Map::new()),
        }
    }
}

/// Validated `initialize` response received during [`AcpClient::connect`].
#[derive(Debug, Clone, PartialEq)]
pub struct InitializeResult {
    pub protocol_version: u64,
    pub agent_info: AgentInfo,
    pub agent_capabilities: AgentCapabilities,
    pub raw: Value,
}

impl InitializeResult {
    fn from_json(value: Value) -> Result<Self, Error> {
        let obj = value
            .as_object()
            .ok_or_else(|| Error::InvalidMessage("initialize result must be an object".into()))?;

        let protocol_version = obj
            .get("protocolVersion")
            .and_then(Value::as_u64)
            .ok_or_else(|| {
                Error::InvalidMessage(
                    "initialize result missing unsigned integer `protocolVersion`".into(),
                )
            })?;

        let agent_info_obj = obj
            .get("agentInfo")
            .and_then(Value::as_object)
            .ok_or_else(|| {
                Error::InvalidMessage("initialize result missing `agentInfo` object".into())
            })?;
        let name = agent_info_obj
            .get("name")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .ok_or_else(|| {
                Error::InvalidMessage("initialize `agentInfo` missing non-empty `name`".into())
            })?
            .to_string();
        let version = agent_info_obj
            .get("version")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .ok_or_else(|| {
                Error::InvalidMessage("initialize `agentInfo` missing non-empty `version`".into())
            })?
            .to_string();
        let title = agent_info_obj
            .get("title")
            .and_then(Value::as_str)
            .map(ToOwned::to_owned);

        let agent_capabilities = match obj.get("agentCapabilities") {
            None | Some(Value::Null) => AgentCapabilities::default(),
            Some(caps_val) => parse_agent_capabilities(caps_val)?,
        };

        Ok(Self {
            protocol_version,
            agent_info: AgentInfo {
                name,
                title,
                version,
            },
            agent_capabilities,
            raw: value,
        })
    }
}

fn capability_enabled(obj: &Map<String, Value>, key: &str) -> bool {
    obj.get(key)
        .is_some_and(|v| !v.is_null() && *v != Value::Bool(false))
}

fn parse_agent_capabilities(value: &Value) -> Result<AgentCapabilities, Error> {
    let obj = value.as_object().ok_or_else(|| {
        Error::InvalidMessage("initialize `agentCapabilities` must be an object".into())
    })?;

    let mut session = SessionCapabilities::default();
    if let Some(sc_val) = obj.get("sessionCapabilities")
        && !sc_val.is_null()
    {
        let sc = sc_val.as_object().ok_or_else(|| {
            Error::InvalidMessage(
                "initialize `agentCapabilities.sessionCapabilities` must be an object".into(),
            )
        })?;
        session.resume = capability_enabled(sc, "resume");
        session.close = capability_enabled(sc, "close");
        session.load = capability_enabled(sc, "load");
        session.list = capability_enabled(sc, "list");
        session.additional_directories = capability_enabled(sc, "additionalDirectories");
        session.fork = capability_enabled(sc, "fork");
    }
    if !session.load && capability_enabled(obj, "loadSession") {
        session.load = true;
    }

    let meta = obj.get("_meta").cloned();
    Ok(AgentCapabilities {
        session,
        meta,
        raw: value.clone(),
    })
}

/// Server-returned JSON-RPC 2.0 error payload.
#[derive(Debug, Clone, PartialEq)]
pub struct RpcError {
    pub code: i64,
    pub message: String,
    pub data: Option<Value>,
}

impl fmt::Display for RpcError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "RPC error {}: {}", self.code, self.message)?;
        if let Some(data) = &self.data {
            write!(f, " (data: {data})")?;
        }
        Ok(())
    }
}

/// Server-emitted JSON-RPC notification observed while waiting for a response.
#[derive(Debug, Clone, PartialEq)]
pub struct Notification {
    pub method: String,
    pub params: Option<Value>,
}

/// Server-initiated JSON-RPC 2.0 client request observed while waiting for a response.
#[derive(Debug, Clone, PartialEq)]
pub struct ClientRequest {
    pub id: RequestId,
    pub method: String,
    pub params: Option<Value>,
}

/// Action returned by an explicit opt-in handler in
/// [`AcpClient::request_with_client_request_handler`].
#[allow(dead_code)]
#[derive(Debug, Clone, PartialEq)]
pub enum ClientRequestAction {
    /// Send a JSON-RPC 2.0 `result` response for the server-initiated request and continue
    /// waiting for the outer request's response.
    RespondResult(Value),
    /// Refuse the server-initiated request with the standard `-32601` JSON-RPC error and abort
    /// fail-closed with [`Error::ClientRequestRefused`].
    Refuse,
}

/// Control flow returned by a live notification callback in [`AcpClient::request_streaming`].
#[allow(dead_code)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StreamControl {
    /// Keep reading notifications until the matching JSON-RPC response arrives.
    Continue,
    /// Stop reading before the response arrives and poison the transport so stale in-flight
    /// frames cannot desynchronize subsequent requests.
    Stop,
}

/// Outcome returned by [`AcpClient::request_streaming`].
#[allow(dead_code)]
#[derive(Debug, Clone, PartialEq)]
pub enum StreamRequestOutcome {
    /// The matching JSON-RPC 2.0 `result` arrived normally.
    Completed(Value),
    /// The notification callback returned [`StreamControl::Stop`] before completion.
    StoppedEarly,
}

/// Outcome of [`AcpClient::request_interruptible`], distinguishing whether a cancellation
/// notification was dispatched on our own connection from the server's terminal response.
#[allow(dead_code)]
#[derive(Debug)]
pub struct InterruptibleResponse {
    pub result: Result<Value, Error>,
    pub cancel_sent: bool,
}

impl Notification {
    /// Parse a `session/update` notification into a structured [`SessionUpdate`].
    pub fn as_session_update(&self) -> Option<SessionUpdate> {
        if self.method != "session/update" {
            return None;
        }
        let raw = self.params.clone().unwrap_or(Value::Null);
        let session_id = raw
            .get("sessionId")
            .and_then(Value::as_str)
            .map(ToOwned::to_owned);
        let update = raw.get("update").cloned().unwrap_or_else(|| raw.clone());
        let kind = update
            .get("sessionUpdate")
            .and_then(Value::as_str)
            .map(ToOwned::to_owned);
        Some(SessionUpdate {
            session_id,
            kind,
            update,
            raw,
        })
    }
}

/// Structured view of an interleaved ACP `session/update` notification.
#[derive(Debug, Clone, PartialEq)]
pub struct SessionUpdate {
    pub session_id: Option<String>,
    pub kind: Option<String>,
    pub update: Value,
    pub raw: Value,
}

/// AGY can mark a message as reasoning on the update or on its content.
pub(crate) fn has_thought_flag(update: &Value) -> bool {
    update.get("thought") == Some(&Value::Bool(true))
        || update.pointer("/content/thought") == Some(&Value::Bool(true))
}

impl SessionUpdate {
    /// Extract assistant text when this update is a non-thought `agent_message_chunk` with text content.
    pub fn text_chunk(&self) -> Option<&str> {
        if self.kind.as_deref() != Some("agent_message_chunk") {
            return None;
        }
        if has_thought_flag(&self.update) {
            return None;
        }
        let content = self.update.get("content")?;
        if content.get("type").and_then(Value::as_str) != Some("text") {
            return None;
        }
        content.get("text").and_then(Value::as_str)
    }
}

/// Errors produced by [`AcpClient`].
#[derive(Debug)]
pub enum Error {
    Io(std::io::Error),
    Json(serde_json::Error),
    Timeout {
        method: String,
        timeout: Duration,
    },
    UnexpectedEof {
        method: String,
    },
    FrameTooLarge {
        limit: usize,
    },
    InterleavedMessageLimit {
        method: String,
        limit: usize,
    },
    InvalidMessage(String),
    ProtocolVersionMismatch {
        expected: u64,
        actual: u64,
    },
    AgentNameMismatch {
        expected: String,
        actual: String,
    },
    AgentVersionMismatch {
        expected: String,
        actual: String,
    },
    Rpc(RpcError),
    ClientRequestRefused {
        id: RequestId,
        method: String,
        params: Option<Value>,
    },
    ShutdownTimeout {
        timeout: Duration,
    },
    Closed,
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Io(err) => write!(f, "ACP I/O error: {err}"),
            Self::Json(err) => write!(f, "ACP JSON error: {err}"),
            Self::Timeout { method, timeout } => {
                write!(f, "ACP request `{method}` timed out after {timeout:?}")
            }
            Self::UnexpectedEof { method } => {
                write!(f, "ACP server closed stdout while waiting for `{method}`")
            }
            Self::FrameTooLarge { limit } => {
                write!(f, "ACP frame exceeded {limit} byte limit")
            }
            Self::InterleavedMessageLimit { method, limit } => {
                write!(
                    f,
                    "ACP server exceeded {limit} interleaved messages while waiting for `{method}`"
                )
            }
            Self::InvalidMessage(msg) => write!(f, "invalid ACP message: {msg}"),
            Self::ProtocolVersionMismatch { expected, actual } => {
                write!(
                    f,
                    "ACP protocolVersion mismatch: expected {expected}, got {actual}"
                )
            }
            Self::AgentNameMismatch { expected, actual } => {
                write!(
                    f,
                    "ACP agentInfo.name mismatch: expected `{expected}`, got `{actual}`"
                )
            }
            Self::AgentVersionMismatch { expected, actual } => {
                write!(
                    f,
                    "ACP agentInfo.version mismatch: expected `{expected}`, got `{actual}`"
                )
            }
            Self::Rpc(err) => write!(f, "ACP {err}"),
            Self::ClientRequestRefused { id, method, .. } => {
                write!(
                    f,
                    "refused server-initiated client request `{method}` (id {id}); client fails closed"
                )
            }
            Self::ShutdownTimeout { timeout } => {
                write!(
                    f,
                    "ACP server did not exit within {timeout:?}; process was terminated"
                )
            }
            Self::Closed => write!(f, "ACP client is closed"),
        }
    }
}

impl std::error::Error for Error {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Io(err) => Some(err),
            Self::Json(err) => Some(err),
            _ => None,
        }
    }
}

impl From<std::io::Error> for Error {
    fn from(err: std::io::Error) -> Self {
        Self::Io(err)
    }
}

impl From<serde_json::Error> for Error {
    fn from(err: serde_json::Error) -> Self {
        Self::Json(err)
    }
}

/// Causal arrival phase for notifications observed during [`AcpClient::steered_prompt_with_phase`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SteerPhase {
    /// Emitted before the steering prompt was dispatched (includes the trigger chunk).
    PreSteer,
    /// Emitted after the steering prompt was dispatched while both prompts remained in flight.
    Concurrent,
    /// Emitted after the initial prompt completed while waiting for the steering prompt.
    PostInitialReply,
    /// Emitted after the steering prompt completed while waiting for the initial prompt.
    PostSteerReply,
}

impl SteerPhase {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::PreSteer => "pre_steer",
            Self::Concurrent => "concurrent",
            Self::PostInitialReply => "post_initial_reply",
            Self::PostSteerReply => "post_steer_reply",
        }
    }
}

struct Steering {
    params: Value,
    reply: Option<Value>,
}

enum IncomingMessage {
    Response {
        id: RequestId,
        result: Value,
    },
    Error {
        id: RequestId,
        error: RpcError,
    },
    Notification(Notification),
    ClientRequest {
        id: RequestId,
        method: String,
        params: Option<Value>,
    },
}

/// Bounded synchronous stdio JSON-RPC 2.0 client for a disposable local Antigravity ACP child.
pub struct AcpClient {
    child: Child,
    stdin: Option<ChildStdin>,
    stdout: Option<ChildStdout>,
    read_buf: Vec<u8>,
    next_id: i64,
    config: Config,
    initialize_result: InitializeResult,
    notifications: VecDeque<Notification>,
    dropped_notifications: usize,
    closed: bool,
    poisoned: bool,
}

impl AcpClient {
    /// Spawn the configured child command over stdio and complete the ACP `initialize` handshake
    /// including protocol version and agent identity checks.
    ///
    /// `stdin` and `stdout` are forced to `Stdio::piped()` and `stderr` to `Stdio::null()` so
    /// diagnostics never leak to parent streams or deadlock unread pipes. On any handshake or
    /// validation failure, the child is terminated and reaped before returning `Err`.
    pub fn connect(mut command: Command, config: Config) -> Result<Self, Error> {
        command
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null());
        let mut child = command.spawn()?;
        let stdin = child
            .stdin
            .take()
            .ok_or_else(|| Error::InvalidMessage("child stdin pipe unavailable".into()))?;
        let stdout = child
            .stdout
            .take()
            .ok_or_else(|| Error::InvalidMessage("child stdout pipe unavailable".into()))?;

        let mut client = Self {
            child,
            stdin: Some(stdin),
            stdout: Some(stdout),
            read_buf: Vec::new(),
            next_id: 1,
            config,
            initialize_result: InitializeResult {
                protocol_version: 0,
                agent_info: AgentInfo {
                    name: String::new(),
                    title: None,
                    version: String::new(),
                },
                agent_capabilities: AgentCapabilities::default(),
                raw: Value::Null,
            },
            notifications: VecDeque::new(),
            dropped_notifications: 0,
            closed: false,
            poisoned: false,
        };

        if let Err(err) = set_nonblocking(client.stdin.as_ref().expect("stdin present").as_raw_fd())
        {
            client.force_cleanup();
            return Err(err);
        }

        let init_params = json!({
            "protocolVersion": client.config.protocol_version,
            "clientCapabilities": client.config.client_capabilities,
            "clientInfo": client.config.client_info.to_json(),
        });

        let raw_init = match client.request("initialize", Some(init_params)) {
            Ok(val) => val,
            Err(err) => {
                client.force_cleanup();
                return Err(err);
            }
        };

        let init_result = match InitializeResult::from_json(raw_init) {
            Ok(parsed) => parsed,
            Err(err) => {
                client.force_cleanup();
                return Err(err);
            }
        };

        if let Err(err) = validate_initialize(&client.config, &init_result) {
            client.force_cleanup();
            return Err(err);
        }

        client.initialize_result = init_result;
        Ok(client)
    }

    /// Return the validated `initialize` response received during [`Self::connect`].
    pub fn initialize_result(&self) -> &InitializeResult {
        &self.initialize_result
    }

    /// Return the OS process ID of the disposable child process.
    pub fn child_id(&self) -> u32 {
        self.child.id()
    }

    /// Return the active client configuration and resource bounds.
    pub fn config(&self) -> &Config {
        &self.config
    }

    /// Return the configured default per-request I/O timeout.
    #[allow(dead_code)]
    pub fn default_timeout(&self) -> Duration {
        self.config.timeout
    }

    /// Send a JSON-RPC 2.0 request with the next monotonic integer ID using the configured
    /// default timeout and return the matched `result` JSON value.
    ///
    /// Fails closed on any server-initiated client request.
    pub fn request(&mut self, method: &str, params: Option<Value>) -> Result<Value, Error> {
        self.request_with_timeout(method, params, self.config.timeout)
    }

    /// Send a JSON-RPC 2.0 request with an explicit wall-clock deadline and return the matched
    /// `result` JSON value.
    ///
    /// Fails closed on any server-initiated client request.
    pub fn request_with_timeout(
        &mut self,
        method: &str,
        params: Option<Value>,
        timeout: Duration,
    ) -> Result<Value, Error> {
        self.request_with_client_request_handler(method, params, timeout, |_| {
            ClientRequestAction::Refuse
        })
    }

    /// Send a JSON-RPC 2.0 request with an explicit wall-clock deadline and an opt-in handler
    /// for server-initiated client requests observed while awaiting the response.
    ///
    /// Returning [`ClientRequestAction::Refuse`] preserves the fail-closed default by writing a
    /// `-32601` JSON-RPC error response and aborting with [`Error::ClientRequestRefused`].
    /// Handled client requests count toward `config.max_interleaved_messages`.
    pub fn request_with_client_request_handler<F>(
        &mut self,
        method: &str,
        params: Option<Value>,
        timeout: Duration,
        on_client_request: F,
    ) -> Result<Value, Error>
    where
        F: FnMut(ClientRequest) -> ClientRequestAction,
    {
        match self.request_loop(
            method,
            params,
            timeout,
            None::<fn(Notification, SteerPhase) -> StreamControl>,
            on_client_request,
            None,
        )? {
            StreamRequestOutcome::Completed(result) => Ok(result),
            StreamRequestOutcome::StoppedEarly => {
                unreachable!("buffered request cannot stop early")
            }
        }
    }

    /// Send a JSON-RPC 2.0 request with an explicit wall-clock deadline and deliver each
    /// interleaved notification to `on_notification` immediately as it arrives, before the
    /// terminal response completes.
    ///
    /// Streamed notifications are delivered directly to `on_notification` rather than retained in
    /// the internal notification buffer. Server-initiated client requests fail closed (`-32601`).
    /// Returning [`StreamControl::Stop`] terminates reading early and poisons the transport so
    /// stale in-flight frames cannot desynchronize subsequent requests.
    #[allow(dead_code)]
    pub fn request_streaming<F>(
        &mut self,
        method: &str,
        params: Option<Value>,
        timeout: Duration,
        mut on_notification: F,
    ) -> Result<StreamRequestOutcome, Error>
    where
        F: FnMut(Notification) -> StreamControl,
    {
        self.request_loop(
            method,
            params,
            timeout,
            Some(move |note, _phase| on_notification(note)),
            |_| ClientRequestAction::Refuse,
            None,
        )
    }

    /// The two requests share a deadline. Notifications are session-scoped, not request-scoped.
    #[allow(dead_code)]
    pub fn steered_prompt<F>(
        &mut self,
        prompt: Value,
        steer: Value,
        mut handler: F,
    ) -> Result<(Value, Value), Error>
    where
        F: FnMut(Notification) -> StreamControl,
    {
        self.steered_prompt_with_phase(prompt, steer, move |note, _phase| handler(note))
    }

    /// Execute a steered prompt pair while tagging each notification with its [`SteerPhase`].
    pub fn steered_prompt_with_phase<F>(
        &mut self,
        prompt: Value,
        steer: Value,
        handler: F,
    ) -> Result<(Value, Value), Error>
    where
        F: FnMut(Notification, SteerPhase) -> StreamControl,
    {
        let mut steering = Steering {
            params: steer,
            reply: None,
        };
        let outcome = self.request_loop(
            "session/prompt",
            Some(prompt),
            self.default_timeout(),
            Some(handler),
            |_| ClientRequestAction::Refuse,
            Some(&mut steering),
        )?;
        let StreamRequestOutcome::Completed(first) = outcome else {
            return Err(Error::InvalidMessage(
                "steered prompt stream interrupted".into(),
            ));
        };
        let second = steering.reply.ok_or_else(|| {
            Error::InvalidMessage("initial prompt ended before steering could be sent".into())
        })?;
        Ok((first, second))
    }

    fn request_loop<N, C>(
        &mut self,
        method: &str,
        params: Option<Value>,
        timeout: Duration,
        mut on_notification: Option<N>,
        mut on_client_request: C,
        mut steering: Option<&mut Steering>,
    ) -> Result<StreamRequestOutcome, Error>
    where
        N: FnMut(Notification, SteerPhase) -> StreamControl,
        C: FnMut(ClientRequest) -> ClientRequestAction,
    {
        if self.closed || self.poisoned {
            return Err(Error::Closed);
        }
        let id = self.next_id;
        self.next_id = self
            .next_id
            .checked_add(1)
            .ok_or_else(|| Error::InvalidMessage("request id counter overflow".into()))?;
        let expected_id = RequestId::Integer(id);

        let mut payload = Map::new();
        payload.insert(
            "jsonrpc".to_string(),
            Value::String(JSONRPC_VERSION.to_string()),
        );
        payload.insert("id".to_string(), Value::from(id));
        payload.insert("method".to_string(), Value::String(method.to_string()));
        if let Some(params) = params {
            payload.insert("params".to_string(), params);
        }
        let deadline = Instant::now() + timeout;
        self.write_frame_until(&Value::Object(payload), method, timeout, deadline)?;

        let mut steer_id = None;
        let mut initial_reply = None;
        let mut interleaved = 0usize;

        loop {
            let line = self.read_line_until(method, timeout, deadline)?;
            let trimmed = line.trim();
            if trimmed.is_empty() {
                continue;
            }
            let message = parse_incoming(trimmed)?;
            match message {
                IncomingMessage::Response { id, result } => {
                    if id == expected_id {
                        if steer_id.is_none()
                            || steering.as_ref().is_some_and(|s| s.reply.is_some())
                        {
                            return Ok(StreamRequestOutcome::Completed(result));
                        }
                        if initial_reply.replace(result).is_some() {
                            return Err(Error::InvalidMessage("duplicate initial response".into()));
                        }
                    } else if steer_id.as_ref() == Some(&id)
                        && let Some(s) = steering.as_mut()
                    {
                        if s.reply.replace(result).is_some() {
                            return Err(Error::InvalidMessage(
                                "duplicate steering response".into(),
                            ));
                        }
                        if let Some(first) = initial_reply.take() {
                            return Ok(StreamRequestOutcome::Completed(first));
                        }
                    }
                    interleaved += 1;
                }
                IncomingMessage::Error { id, error } => {
                    if id == expected_id || steer_id.as_ref() == Some(&id) {
                        return Err(Error::Rpc(error));
                    }
                    interleaved += 1;
                }
                IncomingMessage::Notification(notification) => {
                    let phase = if initial_reply.is_some() {
                        SteerPhase::PostInitialReply
                    } else if steering.as_ref().is_some_and(|s| s.reply.is_some()) {
                        SteerPhase::PostSteerReply
                    } else if steer_id.is_some() {
                        SteerPhase::Concurrent
                    } else {
                        SteerPhase::PreSteer
                    };
                    if steer_id.is_none()
                        && let Some(s) = steering.as_ref()
                        && let Some(update) = notification.as_session_update()
                        && update
                            .session_id
                            .as_deref()
                            .is_some_and(|id| s.params["sessionId"] == id)
                        && matches!(
                            update.kind.as_deref(),
                            Some("agent_message_chunk" | "agent_thought_chunk")
                        )
                    {
                        let next = self.next_id;
                        self.next_id = next.checked_add(1).ok_or_else(|| {
                            Error::InvalidMessage("request id counter overflow".into())
                        })?;
                        let follow_up = json!({
                            "jsonrpc": JSONRPC_VERSION,
                            "id": next,
                            "method": method,
                            "params": s.params,
                        });
                        self.write_frame_until(&follow_up, method, timeout, deadline)?;
                        steer_id = Some(RequestId::Integer(next));
                    }
                    if let Some(handler) = on_notification.as_mut() {
                        if handler(notification, phase) == StreamControl::Stop {
                            self.poison_transport();
                            return Ok(StreamRequestOutcome::StoppedEarly);
                        }
                    } else {
                        self.push_notification(notification);
                    }
                    interleaved += 1;
                }
                IncomingMessage::ClientRequest {
                    id,
                    method: req_method,
                    params,
                } => {
                    match on_client_request(ClientRequest {
                        id: id.clone(),
                        method: req_method.clone(),
                        params: params.clone(),
                    }) {
                        ClientRequestAction::RespondResult(result) => {
                            let reply = json!({
                                "jsonrpc": JSONRPC_VERSION,
                                "id": id.to_json(),
                                "result": result,
                            });
                            self.write_frame_until(&reply, &req_method, timeout, deadline)?;
                            interleaved += 1;
                        }
                        ClientRequestAction::Refuse => {
                            // Fail closed: explicitly refuse the server-initiated request and abort.
                            let reject = json!({
                                "jsonrpc": JSONRPC_VERSION,
                                "id": id.to_json(),
                                "error": {
                                    "code": CLIENT_REQUEST_REJECT_CODE,
                                    "message": CLIENT_REQUEST_REJECT_MESSAGE,
                                }
                            });
                            if let Err(write_err) =
                                self.write_frame_until(&reject, &req_method, timeout, deadline)
                            {
                                self.poison_transport();
                                return Err(write_err);
                            }
                            return Err(Error::ClientRequestRefused {
                                id,
                                method: req_method,
                                params,
                            });
                        }
                    }
                }
            }
            if interleaved > self.config.max_interleaved_messages {
                return Err(Error::InterleavedMessageLimit {
                    method: method.to_string(),
                    limit: self.config.max_interleaved_messages,
                });
            }
        }
    }

    /// Send a JSON-RPC 2.0 request and monitor an optional local wakeup pipe (`wake_fd`) so that
    /// when `should_cancel()` becomes true while the request is in flight, a single JSON-RPC 2.0
    /// notification (`cancel_method`, `cancel_params`) is sent on our own stdin pipe and the wait
    /// deadline is bounded by `cancel_grace`.
    ///
    /// Fails closed on any server-initiated client request, on cancel write failure, or on
    /// post-cancel timeout (poisoning the transport so no corrupted connection is reused).
    #[allow(dead_code, clippy::too_many_arguments)]
    pub fn request_interruptible<F>(
        &mut self,
        method: &str,
        params: Option<Value>,
        timeout: Duration,
        wake_fd: Option<i32>,
        cancel_method: &str,
        cancel_params: Option<Value>,
        cancel_grace: Duration,
        mut should_cancel: F,
    ) -> Result<InterruptibleResponse, Error>
    where
        F: FnMut() -> bool,
    {
        if self.closed || self.poisoned {
            return Err(Error::Closed);
        }
        let id = self.next_id;
        self.next_id = self
            .next_id
            .checked_add(1)
            .ok_or_else(|| Error::InvalidMessage("request id counter overflow".into()))?;
        let expected_id = RequestId::Integer(id);

        let mut payload = Map::new();
        payload.insert(
            "jsonrpc".to_string(),
            Value::String(JSONRPC_VERSION.to_string()),
        );
        payload.insert("id".to_string(), Value::from(id));
        payload.insert("method".to_string(), Value::String(method.to_string()));
        if let Some(params) = params {
            payload.insert("params".to_string(), params);
        }
        let mut effective_deadline = Instant::now() + timeout;
        self.write_frame_until(&Value::Object(payload), method, timeout, effective_deadline)?;

        let mut interleaved = 0usize;
        let mut cancel_sent = false;

        loop {
            if !cancel_sent && should_cancel() {
                let cancel_deadline = Instant::now() + cancel_grace;
                let mut cancel_payload = Map::new();
                cancel_payload.insert(
                    "jsonrpc".to_string(),
                    Value::String(JSONRPC_VERSION.to_string()),
                );
                cancel_payload.insert(
                    "method".to_string(),
                    Value::String(cancel_method.to_string()),
                );
                if let Some(ref cparams) = cancel_params {
                    cancel_payload.insert("params".to_string(), cparams.clone());
                }
                if let Err(err) = self.write_frame_until(
                    &Value::Object(cancel_payload),
                    cancel_method,
                    cancel_grace,
                    cancel_deadline,
                ) {
                    self.poison_transport();
                    return Err(err);
                }
                cancel_sent = true;
                effective_deadline = effective_deadline.min(cancel_deadline);
            }

            let active_wake = if cancel_sent { None } else { wake_fd };
            let read_timeout = if cancel_sent { cancel_grace } else { timeout };
            let line = match self.read_line_interruptible_until(
                method,
                read_timeout,
                effective_deadline,
                active_wake,
            ) {
                Ok(ReadLineEvent::Line(line)) => line,
                Ok(ReadLineEvent::Wake) => continue,
                Err(err) => {
                    if cancel_sent {
                        self.poison_transport();
                    }
                    return Ok(InterruptibleResponse {
                        result: Err(err),
                        cancel_sent,
                    });
                }
            };

            let trimmed = line.trim();
            if trimmed.is_empty() {
                continue;
            }
            let message = match parse_incoming(trimmed) {
                Ok(msg) => msg,
                Err(err) => {
                    if cancel_sent {
                        self.poison_transport();
                    }
                    return Ok(InterruptibleResponse {
                        result: Err(err),
                        cancel_sent,
                    });
                }
            };
            match message {
                IncomingMessage::Response { id, result } => {
                    if id == expected_id {
                        return Ok(InterruptibleResponse {
                            result: Ok(result),
                            cancel_sent,
                        });
                    }
                    interleaved += 1;
                }
                IncomingMessage::Error { id, error } => {
                    if id == expected_id {
                        return Ok(InterruptibleResponse {
                            result: Err(Error::Rpc(error)),
                            cancel_sent,
                        });
                    }
                    interleaved += 1;
                }
                IncomingMessage::Notification(notification) => {
                    self.push_notification(notification);
                    interleaved += 1;
                }
                IncomingMessage::ClientRequest {
                    id,
                    method: req_method,
                    params,
                } => {
                    let reject = json!({
                        "jsonrpc": JSONRPC_VERSION,
                        "id": id.to_json(),
                        "error": {
                            "code": CLIENT_REQUEST_REJECT_CODE,
                            "message": CLIENT_REQUEST_REJECT_MESSAGE,
                        }
                    });
                    if let Err(write_err) = self.write_frame_until(
                        &reject,
                        &req_method,
                        read_timeout,
                        effective_deadline,
                    ) {
                        self.poison_transport();
                        return Ok(InterruptibleResponse {
                            result: Err(write_err),
                            cancel_sent,
                        });
                    }
                    return Ok(InterruptibleResponse {
                        result: Err(Error::ClientRequestRefused {
                            id,
                            method: req_method,
                            params,
                        }),
                        cancel_sent,
                    });
                }
            }
            if interleaved > self.config.max_interleaved_messages {
                if cancel_sent {
                    self.poison_transport();
                }
                return Ok(InterruptibleResponse {
                    result: Err(Error::InterleavedMessageLimit {
                        method: method.to_string(),
                        limit: self.config.max_interleaved_messages,
                    }),
                    cancel_sent,
                });
            }
        }
    }

    /// Send a JSON-RPC 2.0 notification (no `id`, no response expected).
    pub fn notify(&mut self, method: &str, params: Option<Value>) -> Result<(), Error> {
        if self.closed || self.poisoned {
            return Err(Error::Closed);
        }
        let mut payload = Map::new();
        payload.insert(
            "jsonrpc".to_string(),
            Value::String(JSONRPC_VERSION.to_string()),
        );
        payload.insert("method".to_string(), Value::String(method.to_string()));
        if let Some(params) = params {
            payload.insert("params".to_string(), params);
        }
        let timeout = self.config.timeout;
        let deadline = Instant::now() + timeout;
        self.write_frame_until(&Value::Object(payload), method, timeout, deadline)
    }

    /// Inspect buffered notifications observed while awaiting responses (oldest first).
    pub fn notifications(&self) -> &VecDeque<Notification> {
        &self.notifications
    }

    /// Drain all buffered notifications observed while awaiting responses (oldest first).
    pub fn drain_notifications(&mut self) -> Vec<Notification> {
        self.notifications.drain(..).collect()
    }

    /// Drain buffered `session/update` notifications as structured [`SessionUpdate`]s while
    /// preserving any other buffered notifications in arrival order.
    pub fn drain_session_updates(&mut self) -> Vec<SessionUpdate> {
        let mut updates = Vec::new();
        let mut remaining = VecDeque::new();
        while let Some(notification) = self.notifications.pop_front() {
            if let Some(update) = notification.as_session_update() {
                updates.push(update);
            } else {
                remaining.push_back(notification);
            }
        }
        self.notifications = remaining;
        updates
    }

    /// Return the latest buffered snapshot or wait for the first matching notification.
    /// Used on a dedicated connection with no outstanding requests.
    pub fn session_snapshot(
        &mut self,
        id: &str,
        kind: &str,
        timeout: Duration,
    ) -> Result<Value, Error> {
        self.session_snapshot_update(id, kind, timeout)
            .map(|update| update.update)
    }

    /// Return the latest buffered `session/update` envelope or wait for the first matching
    /// notification. Used on a dedicated connection with no outstanding requests.
    pub fn session_snapshot_update(
        &mut self,
        id: &str,
        kind: &str,
        timeout: Duration,
    ) -> Result<SessionUpdate, Error> {
        let matches = |u: &SessionUpdate| {
            u.session_id.as_deref() == Some(id) && u.kind.as_deref() == Some(kind)
        };
        if let Some(update) = self.drain_session_updates().into_iter().rev().find(matches) {
            return Ok(update);
        }
        let deadline = Instant::now() + timeout;
        for _ in 0..self.config.max_interleaved_messages {
            let frame = self.read_line_until(kind, timeout, deadline)?;
            if frame.trim().is_empty() {
                continue;
            }
            let IncomingMessage::Notification(note) = parse_incoming(frame.trim())? else {
                return Err(Error::InvalidMessage(format!(
                    "expected a notification while waiting for {kind}"
                )));
            };
            if let Some(update) = note.as_session_update().filter(matches) {
                return Ok(update);
            }
        }
        Err(Error::InterleavedMessageLimit {
            method: kind.into(),
            limit: self.config.max_interleaved_messages,
        })
    }

    /// Number of notifications evicted because the buffer reached `config.max_notifications`.
    pub fn dropped_notifications(&self) -> usize {
        self.dropped_notifications
    }

    /// Return and reset the count of evicted notifications.
    pub fn take_dropped_notifications(&mut self) -> usize {
        std::mem::take(&mut self.dropped_notifications)
    }

    /// Cleanly shut down the child by closing stdin (EOF) and waiting up to
    /// `config.shutdown_timeout`. If the child does not exit in time, sends `SIGTERM` and then
    /// `SIGKILL`, reaps the child, and returns [`Error::ShutdownTimeout`].
    pub fn shutdown(mut self) -> Result<ExitStatus, Error> {
        self.closed = true;
        self.stdin.take();
        self.stdout.take();

        if let Some(status) = wait_with_timeout(&mut self.child, self.config.shutdown_timeout)? {
            return Ok(status);
        }

        terminate_and_reap(&mut self.child, self.config.shutdown_timeout);
        Err(Error::ShutdownTimeout {
            timeout: self.config.shutdown_timeout,
        })
    }

    fn push_notification(&mut self, notification: Notification) {
        if self.config.max_notifications == 0 {
            self.dropped_notifications = self.dropped_notifications.saturating_add(1);
            return;
        }
        if self.notifications.len() >= self.config.max_notifications {
            self.notifications.pop_front();
            self.dropped_notifications = self.dropped_notifications.saturating_add(1);
        }
        self.notifications.push_back(notification);
    }

    fn write_frame_until(
        &mut self,
        value: &Value,
        method: &str,
        timeout: Duration,
        deadline: Instant,
    ) -> Result<(), Error> {
        let mut bytes = serde_json::to_vec(value)?;
        bytes.push(b'\n');

        let mut written = 0usize;
        while written < bytes.len() {
            let fd = self.stdin.as_ref().ok_or(Error::Closed)?.as_raw_fd();
            if !poll_writable_until(fd, deadline)? {
                if written > 0 {
                    self.poison_transport();
                }
                return Err(Error::Timeout {
                    method: method.to_string(),
                    timeout,
                });
            }

            let stdin = self.stdin.as_mut().ok_or(Error::Closed)?;
            match stdin.write(&bytes[written..]) {
                Ok(0) => {
                    if written > 0 {
                        self.poison_transport();
                    }
                    return Err(Error::Io(std::io::Error::new(
                        std::io::ErrorKind::WriteZero,
                        "failed to write ACP frame to child stdin",
                    )));
                }
                Ok(n) => {
                    written += n;
                }
                Err(err)
                    if err.kind() == std::io::ErrorKind::Interrupted
                        || err.kind() == std::io::ErrorKind::WouldBlock =>
                {
                    continue;
                }
                Err(err) => {
                    if written > 0 {
                        self.poison_transport();
                    }
                    return Err(Error::Io(err));
                }
            }
        }
        Ok(())
    }

    fn poison_transport(&mut self) {
        self.poisoned = true;
        self.stdin.take();
        self.stdout.take();
        self.read_buf.clear();
        self.read_buf.shrink_to_fit();
    }

    fn read_line_until(
        &mut self,
        method: &str,
        timeout: Duration,
        deadline: Instant,
    ) -> Result<String, Error> {
        match self.read_line_interruptible_until(method, timeout, deadline, None)? {
            ReadLineEvent::Line(line) => Ok(line),
            ReadLineEvent::Wake => unreachable!("wake_fd is None"),
        }
    }

    fn read_line_interruptible_until(
        &mut self,
        method: &str,
        timeout: Duration,
        deadline: Instant,
        wake_fd: Option<i32>,
    ) -> Result<ReadLineEvent, Error> {
        loop {
            if let Some(newline_pos) = self.read_buf.iter().position(|&b| b == b'\n') {
                let line_len = if newline_pos > 0 && self.read_buf[newline_pos - 1] == b'\r' {
                    newline_pos - 1
                } else {
                    newline_pos
                };
                if line_len > self.config.max_line_bytes {
                    self.poison_transport();
                    return Err(Error::FrameTooLarge {
                        limit: self.config.max_line_bytes,
                    });
                }
                let mut line_bytes: Vec<u8> = self.read_buf.drain(..=newline_pos).collect();
                line_bytes.pop(); // strip trailing '\n'
                if line_bytes.last() == Some(&b'\r') {
                    line_bytes.pop();
                }
                let line = String::from_utf8(line_bytes)
                    .map_err(|err| Error::InvalidMessage(format!("non-UTF-8 frame: {err}")))?;
                return Ok(ReadLineEvent::Line(line));
            }

            if self.read_buf.len() > self.config.max_line_bytes {
                self.poison_transport();
                return Err(Error::FrameTooLarge {
                    limit: self.config.max_line_bytes,
                });
            }

            let stdout = self.stdout.as_mut().ok_or(Error::Closed)?;
            match poll_readable_or_wake_until(stdout.as_raw_fd(), wake_fd, deadline)? {
                PollReadEvent::Timeout => {
                    return Err(Error::Timeout {
                        method: method.to_string(),
                        timeout,
                    });
                }
                PollReadEvent::Wake => return Ok(ReadLineEvent::Wake),
                PollReadEvent::Readable => {}
            }

            let mut chunk = [0u8; READ_CHUNK_BYTES];
            let n = match stdout.read(&mut chunk) {
                Ok(n) => n,
                Err(err) if err.kind() == std::io::ErrorKind::Interrupted => {
                    if wake_fd.is_some() {
                        return Ok(ReadLineEvent::Wake);
                    }
                    continue;
                }
                Err(err) => return Err(Error::Io(err)),
            };
            if n == 0 {
                if !self.read_buf.is_empty() {
                    if self.read_buf.len() > self.config.max_line_bytes {
                        self.poison_transport();
                        return Err(Error::FrameTooLarge {
                            limit: self.config.max_line_bytes,
                        });
                    }
                    let trailing = std::mem::take(&mut self.read_buf);
                    let line = String::from_utf8(trailing).map_err(|err| {
                        Error::InvalidMessage(format!("non-UTF-8 trailing frame: {err}"))
                    })?;
                    return Ok(ReadLineEvent::Line(line));
                }
                return Err(Error::UnexpectedEof {
                    method: method.to_string(),
                });
            }
            self.read_buf.extend_from_slice(&chunk[..n]);
        }
    }

    fn force_cleanup(&mut self) {
        if self.closed {
            return;
        }
        self.closed = true;
        self.stdin.take();
        self.stdout.take();
        let grace = self.config.shutdown_timeout.min(Duration::from_millis(200));
        if matches!(wait_with_timeout(&mut self.child, grace), Ok(Some(_))) {
            return;
        }
        terminate_and_reap(&mut self.child, grace);
    }
}

impl Drop for AcpClient {
    fn drop(&mut self) {
        self.force_cleanup();
    }
}

fn validate_initialize(config: &Config, result: &InitializeResult) -> Result<(), Error> {
    if result.protocol_version != config.protocol_version {
        return Err(Error::ProtocolVersionMismatch {
            expected: config.protocol_version,
            actual: result.protocol_version,
        });
    }
    if let Some(expected_name) = &config.expected_agent_name
        && result.agent_info.name != *expected_name
    {
        return Err(Error::AgentNameMismatch {
            expected: expected_name.clone(),
            actual: result.agent_info.name.clone(),
        });
    }
    if let Some(expected_version) = &config.expected_agent_version
        && !crate::compatibility::allows(expected_version, &result.agent_info.version)
    {
        return Err(Error::AgentVersionMismatch {
            expected: expected_version.clone(),
            actual: result.agent_info.version.clone(),
        });
    }
    Ok(())
}

fn parse_incoming(line: &str) -> Result<IncomingMessage, Error> {
    let value: Value = serde_json::from_str(line)?;
    let Value::Object(mut map) = value else {
        return Err(Error::InvalidMessage(
            "JSON-RPC message must be a JSON object".into(),
        ));
    };

    match map.remove("jsonrpc") {
        Some(Value::String(ref v)) if v == JSONRPC_VERSION => {}
        Some(other) => {
            return Err(Error::InvalidMessage(format!(
                "JSON-RPC `jsonrpc` field must be `\"2.0\"`, got {other}"
            )));
        }
        None => {
            return Err(Error::InvalidMessage(
                "JSON-RPC message missing `jsonrpc` field".into(),
            ));
        }
    }

    if let Some(method_val) = map.remove("method") {
        let Value::String(method) = method_val else {
            return Err(Error::InvalidMessage(
                "JSON-RPC `method` field must be a string".into(),
            ));
        };
        if method.trim().is_empty() {
            return Err(Error::InvalidMessage(
                "JSON-RPC `method` field must not be empty".into(),
            ));
        }
        if map.contains_key("result") || map.contains_key("error") {
            return Err(Error::InvalidMessage(
                "JSON-RPC request or notification must not contain `result` or `error`".into(),
            ));
        }
        let params = map.remove("params");
        if let Some(id_val) = map.remove("id") {
            let id = RequestId::from_json(&id_val).ok_or_else(|| {
                Error::InvalidMessage(
                    "client request `id` must be an integer or non-empty string".into(),
                )
            })?;
            return Ok(IncomingMessage::ClientRequest { id, method, params });
        }
        return Ok(IncomingMessage::Notification(Notification {
            method,
            params,
        }));
    }

    let id_val = map
        .remove("id")
        .ok_or_else(|| Error::InvalidMessage("response missing `id` field".into()))?;
    let id = RequestId::from_json(&id_val).ok_or_else(|| {
        Error::InvalidMessage("response `id` must be an integer or non-empty string".into())
    })?;

    let error_val = map.remove("error");
    let result_val = map.remove("result");
    match (result_val, error_val) {
        (Some(_), Some(_)) => Err(Error::InvalidMessage(
            "response cannot contain both `result` and `error`".into(),
        )),
        (None, Some(err_val)) => {
            let error = parse_rpc_error(err_val)?;
            Ok(IncomingMessage::Error { id, error })
        }
        (Some(result), None) => Ok(IncomingMessage::Response { id, result }),
        (None, None) => Err(Error::InvalidMessage(
            "response missing both `result` and `error`".into(),
        )),
    }
}

fn parse_rpc_error(value: Value) -> Result<RpcError, Error> {
    let Value::Object(mut map) = value else {
        return Err(Error::InvalidMessage(
            "JSON-RPC `error` field must be an object".into(),
        ));
    };
    let code = map
        .remove("code")
        .and_then(|v| v.as_i64())
        .ok_or_else(|| Error::InvalidMessage("JSON-RPC `error.code` must be an integer".into()))?;
    let message = map
        .remove("message")
        .and_then(|v| match v {
            Value::String(s) => Some(s),
            _ => None,
        })
        .ok_or_else(|| Error::InvalidMessage("JSON-RPC `error.message` must be a string".into()))?;
    let data = map.remove("data");
    Ok(RpcError {
        code,
        message,
        data,
    })
}

fn set_nonblocking(fd: i32) -> Result<(), Error> {
    // SAFETY: `fcntl(F_GETFL)` / `fcntl(F_SETFL)` on a valid owned pipe file descriptor.
    let flags = unsafe { libc::fcntl(fd, libc::F_GETFL) };
    if flags < 0 {
        return Err(Error::Io(std::io::Error::last_os_error()));
    }
    let rc = unsafe { libc::fcntl(fd, libc::F_SETFL, flags | libc::O_NONBLOCK) };
    if rc < 0 {
        return Err(Error::Io(std::io::Error::last_os_error()));
    }
    Ok(())
}

enum ReadLineEvent {
    Line(String),
    Wake,
}

enum PollReadEvent {
    Readable,
    Wake,
    Timeout,
}

fn poll_readable_or_wake_until(
    fd: i32,
    wake_fd: Option<i32>,
    deadline: Instant,
) -> Result<PollReadEvent, Error> {
    let Some(wfd) = wake_fd else {
        return Ok(if poll_fd_until(fd, libc::POLLIN, deadline)? {
            PollReadEvent::Readable
        } else {
            PollReadEvent::Timeout
        });
    };

    loop {
        let Some(remaining) = deadline.checked_duration_since(Instant::now()) else {
            return Ok(PollReadEvent::Timeout);
        };
        if remaining.is_zero() {
            return Ok(PollReadEvent::Timeout);
        }
        let timeout_ms = remaining.as_millis().max(1).min(i32::MAX as u128) as libc::c_int;
        let mut pfds = [
            libc::pollfd {
                fd,
                events: libc::POLLIN,
                revents: 0,
            },
            libc::pollfd {
                fd: wfd,
                events: libc::POLLIN,
                revents: 0,
            },
        ];
        // SAFETY: `pfds` is a valid two-element pollfd array for the duration of `poll`.
        let rc = unsafe { libc::poll(pfds.as_mut_ptr(), 2, timeout_ms) };
        if rc < 0 {
            let err = std::io::Error::last_os_error();
            if err.kind() == std::io::ErrorKind::Interrupted {
                return Ok(PollReadEvent::Wake);
            }
            return Err(Error::Io(err));
        }
        if rc == 0 {
            return Ok(PollReadEvent::Timeout);
        }
        if pfds[1].revents & (libc::POLLIN | libc::POLLHUP | libc::POLLERR | libc::POLLNVAL) != 0 {
            return Ok(PollReadEvent::Wake);
        }
        if pfds[0].revents & (libc::POLLIN | libc::POLLHUP | libc::POLLERR | libc::POLLNVAL) != 0 {
            return Ok(PollReadEvent::Readable);
        }
    }
}

fn poll_writable_until(fd: i32, deadline: Instant) -> Result<bool, Error> {
    poll_fd_until(fd, libc::POLLOUT, deadline)
}

fn poll_fd_until(fd: i32, events: libc::c_short, deadline: Instant) -> Result<bool, Error> {
    loop {
        let Some(remaining) = deadline.checked_duration_since(Instant::now()) else {
            return Ok(false);
        };
        if remaining.is_zero() {
            return Ok(false);
        }
        let timeout_ms = remaining.as_millis().max(1).min(i32::MAX as u128) as libc::c_int;
        let mut pfd = libc::pollfd {
            fd,
            events,
            revents: 0,
        };
        // SAFETY: `pfd` is a valid single-element pollfd struct for the duration of `poll`.
        let rc = unsafe { libc::poll(&mut pfd, 1, timeout_ms) };
        if rc < 0 {
            let err = std::io::Error::last_os_error();
            if err.kind() == std::io::ErrorKind::Interrupted {
                continue;
            }
            return Err(Error::Io(err));
        }
        if rc == 0 {
            return Ok(false);
        }
        if pfd.revents & (events | libc::POLLHUP | libc::POLLERR | libc::POLLNVAL) != 0 {
            return Ok(true);
        }
    }
}

fn wait_with_timeout(child: &mut Child, timeout: Duration) -> Result<Option<ExitStatus>, Error> {
    let deadline = Instant::now() + timeout;
    loop {
        if let Some(status) = child.try_wait()? {
            return Ok(Some(status));
        }
        let Some(remaining) = deadline.checked_duration_since(Instant::now()) else {
            return Ok(None);
        };
        std::thread::sleep(remaining.min(SHUTDOWN_POLL_INTERVAL));
    }
}

fn terminate_and_reap(child: &mut Child, budget: Duration) {
    if let Ok(pid) = i32::try_from(child.id()) {
        // SAFETY: sending SIGTERM to our own still-unreaped direct child PID.
        unsafe {
            libc::kill(pid, libc::SIGTERM);
        }
        let term_grace = budget.min(Duration::from_millis(250));
        if matches!(wait_with_timeout(child, term_grace), Ok(Some(_))) {
            return;
        }
    }
    let _ = child.kill();
    let _ = child.wait();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn agy_acp_command_sets_acp_subcommand() {
        let cmd = agy_acp_command("/mock/bin/agy");
        assert_eq!(cmd.get_program(), "/mock/bin/agy");
        let args: Vec<&OsStr> = cmd.get_args().collect();
        assert_eq!(args, vec![OsStr::new("acp")]);
    }

    #[test]
    fn parse_incoming_requires_jsonrpc_2_0_and_valid_shape() {
        assert!(matches!(
            parse_incoming(r#"{"id":1,"result":{}}"#),
            Err(Error::InvalidMessage(_))
        ));
        assert!(matches!(
            parse_incoming(r#"{"jsonrpc":"1.0","id":1,"result":{}}"#),
            Err(Error::InvalidMessage(_))
        ));
        assert!(matches!(
            parse_incoming(
                r#"{"jsonrpc":"2.0","id":1,"result":{},"error":{"code":-1,"message":"x"}}"#
            ),
            Err(Error::InvalidMessage(_))
        ));
        assert!(matches!(
            parse_incoming(r#"{"jsonrpc":"2.0","id":1}"#),
            Err(Error::InvalidMessage(_))
        ));
    }

    #[test]
    fn session_update_extracts_agent_message_text_chunk() {
        let notif = Notification {
            method: "session/update".to_string(),
            params: Some(json!({
                "sessionId": "sess-1",
                "update": {
                    "sessionUpdate": "agent_message_chunk",
                    "content": { "type": "text", "text": "hello" }
                }
            })),
        };
        let update = notif.as_session_update().expect("session update");
        assert_eq!(update.session_id.as_deref(), Some("sess-1"));
        assert_eq!(update.kind.as_deref(), Some("agent_message_chunk"));
        assert_eq!(update.text_chunk(), Some("hello"));
    }
}
