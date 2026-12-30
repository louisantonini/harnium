//! Safe client for an explicitly targeted local Codex App Server daemon socket (`0.179.0`).
//!
//! Connects exclusively to a caller-supplied local Unix domain socket path without auto-starting
//! a daemon or probing default user socket locations. Verifies socket ownership, permissions,
//! symlink safety, and peer EUID before upgrading to WebSocket (`ws://localhost/`) and completing
//! the `initialize` / `initialized` JSON-RPC handshake (`codex-app-server-protocol` `0.179.0`).

use serde_json::{Map, Value, json};
use std::collections::VecDeque;
use std::fmt;
use std::fs;
use std::io;
use std::os::fd::AsRawFd;
use std::os::unix::fs::{FileTypeExt, MetadataExt};
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};
use tungstenite::protocol::WebSocketConfig;
use tungstenite::{Message, WebSocket};

/// Cargo version requirement for supported Codex App Server daemons.
pub const CODEX_REQUIREMENT: &str = env!("CODEX_REQUIREMENT");

/// Default per-request wall-clock I/O deadline.
pub const DEFAULT_IO_TIMEOUT: Duration = Duration::from_secs(5);

/// Default maximum inbound WebSocket message/frame size in bytes (4 MiB).
pub const DEFAULT_MAX_MESSAGE_BYTES: usize = 4 * 1024 * 1024;

/// Default maximum non-matching frames (notifications or stale ids) skipped per request.
pub const DEFAULT_MAX_SKIPPED_MESSAGES: usize = 256;

/// Default maximum inbound server notifications retained in memory.
pub const DEFAULT_MAX_NOTIFICATIONS: usize = 64;

const SERVER_REQUEST_REJECT_CODE: i64 = -32601;
const SERVER_REQUEST_REJECT_MESSAGE: &str = "client does not accept server requests";
const DAEMON_WS_URL: &str = "ws://localhost/";

/// Client identity sent in `initialize` (`ClientInfo` in Codex `0.179.0`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ClientInfo {
    pub name: String,
    pub title: Option<String>,
    pub version: String,
}

impl ClientInfo {
    fn to_json(&self) -> Value {
        json!({
            "name": self.name,
            "title": self.title,
            "version": self.version,
        })
    }
}

impl Default for ClientInfo {
    fn default() -> Self {
        Self {
            name: crate::compatibility::CLIENT_NAME.to_string(),
            title: Some(crate::compatibility::CLIENT_NAME.to_string()),
            version: env!("CARGO_PKG_VERSION").to_string(),
        }
    }
}

/// Policy for handling unexpected server-initiated JSON-RPC requests (`method` + `id`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ServerRequestPolicy {
    /// Default: send a JSON-RPC `-32601` error reply and fail closed.
    #[default]
    Reject,
    /// Passive observation: never send any JSON-RPC response to server requests; abort immediately
    /// so pending approval/user-input prompts are left unanswered for other clients.
    #[allow(dead_code)]
    PassiveAbort,
}

/// Configuration and safety bounds for [`DaemonClient`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Config {
    pub client_info: ClientInfo,
    pub expected_revision: Option<String>,
    pub timeout: Duration,
    pub max_message_bytes: usize,
    pub max_skipped_messages: usize,
    pub max_notifications: usize,
    pub server_request_policy: ServerRequestPolicy,
    pub experimental_api: bool,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            client_info: ClientInfo::default(),
            expected_revision: Some(CODEX_REQUIREMENT.to_string()),
            timeout: DEFAULT_IO_TIMEOUT,
            max_message_bytes: DEFAULT_MAX_MESSAGE_BYTES,
            max_skipped_messages: DEFAULT_MAX_SKIPPED_MESSAGES,
            max_notifications: DEFAULT_MAX_NOTIFICATIONS,
            server_request_policy: ServerRequestPolicy::Reject,
            experimental_api: false,
        }
    }
}

/// JSON-RPC request identifier (`RequestId` in Codex `0.179.0`).
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum RequestId {
    Integer(i64),
    String(String),
}

impl RequestId {
    pub(crate) fn from_json(value: &Value) -> Option<Self> {
        match value {
            Value::Number(n) => n.as_i64().map(Self::Integer),
            Value::String(s) => Some(Self::String(s.clone())),
            _ => None,
        }
    }

    fn to_json(&self) -> Value {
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

/// Typed `initialize` response (`InitializeResponse` in Codex `0.179.0`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InitializeResponse {
    pub user_agent: String,
    pub version: String,
    pub codex_home: String,
    pub platform_family: String,
    pub platform_os: String,
}

impl InitializeResponse {
    fn from_json(value: Value) -> Result<Self, Error> {
        let obj = value
            .as_object()
            .ok_or_else(|| Error::InvalidMessage("initialize result must be an object".into()))?;
        let field = |key: &str| -> Result<String, Error> {
            obj.get(key)
                .and_then(Value::as_str)
                .map(ToOwned::to_owned)
                .ok_or_else(|| {
                    Error::InvalidMessage(format!("initialize result missing string field `{key}`"))
                })
        };
        let user_agent = field("userAgent")?;
        let version = parse_version_from_user_agent(&user_agent)?;
        Ok(Self {
            user_agent,
            version,
            codex_home: field("codexHome")?,
            platform_family: field("platformFamily")?,
            platform_os: field("platformOs")?,
        })
    }
}

/// Typed `thread/loaded/list` response (`ThreadLoadedListResponse` in Codex `0.179.0`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ThreadLoadedListResponse {
    pub data: Vec<String>,
    pub next_cursor: Option<String>,
}

impl ThreadLoadedListResponse {
    fn from_json(value: Value) -> Result<Self, Error> {
        let obj = value.as_object().ok_or_else(|| {
            Error::InvalidMessage("thread/loaded/list result must be an object".into())
        })?;
        let raw_data = obj.get("data").and_then(Value::as_array).ok_or_else(|| {
            Error::InvalidMessage("thread/loaded/list result missing `data` array".into())
        })?;
        let mut data = Vec::with_capacity(raw_data.len());
        for entry in raw_data {
            let id = entry.as_str().ok_or_else(|| {
                Error::InvalidMessage("thread/loaded/list `data` entries must be strings".into())
            })?;
            data.push(id.to_owned());
        }
        let next_cursor = match obj.get("nextCursor") {
            None | Some(Value::Null) => None,
            Some(Value::String(s)) => Some(s.clone()),
            Some(_) => {
                return Err(Error::InvalidMessage(
                    "thread/loaded/list `nextCursor` must be a string or null".into(),
                ));
            }
        };
        Ok(Self { data, next_cursor })
    }
}

/// Server-returned JSON-RPC error payload (`JSONRPCErrorError` in Codex `0.179.0`).
#[derive(Debug, Clone, PartialEq)]
pub struct RpcError {
    pub code: i64,
    pub message: String,
    pub data: Option<Value>,
}

impl fmt::Display for RpcError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "RPC error {}: {}", self.code, self.message)
    }
}

/// Server-emitted notification observed while waiting for a response.
#[derive(Debug, Clone, PartialEq)]
pub struct Notification {
    pub method: String,
    pub params: Option<Value>,
    pub extra: Map<String, Value>,
}

impl Notification {
    /// Return the server-emitted timestamp (`emittedAtMs`) when present on the notification envelope.
    pub fn emitted_at_ms(&self) -> Option<i64> {
        self.extra.get("emittedAtMs").and_then(Value::as_i64)
    }

    /// Reconstruct the JSON-RPC notification object preserving `method`, `params`, and extra fields.
    pub fn to_json(&self) -> Value {
        let mut obj = self.extra.clone();
        obj.insert("method".to_string(), Value::String(self.method.clone()));
        if let Some(params) = &self.params {
            obj.insert("params".to_string(), params.clone());
        }
        Value::Object(obj)
    }
}

/// Server-initiated JSON-RPC request observed when opt-in buffering is enabled.
#[derive(Debug, Clone, PartialEq)]
pub struct ServerRequest {
    pub id: RequestId,
    pub method: String,
    pub params: Option<Value>,
}

/// Inbound server-initiated message returned by [`DaemonClient::read_incoming`].
#[allow(dead_code)]
#[derive(Debug, Clone, PartialEq)]
pub enum IncomingEvent {
    Notification(Notification),
    ServerRequest(ServerRequest),
}

/// Errors produced by [`DaemonClient`].
#[derive(Debug)]
pub enum Error {
    InvalidSocket(String),
    Io(io::Error),
    WebSocket(String),
    Json(serde_json::Error),
    UnsupportedRevision {
        expected: String,
        actual: String,
    },
    Timeout {
        method: String,
        timeout: Duration,
    },
    Disconnected {
        method: String,
    },
    SkippedMessageLimit {
        method: String,
        limit: usize,
    },
    InvalidMessage(String),
    Rpc(RpcError),
    ServerRequest {
        id: RequestId,
        method: String,
        #[allow(dead_code)]
        params: Option<Value>,
        rejected: bool,
    },
    Closed,
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidSocket(msg) => write!(f, "invalid daemon socket: {msg}"),
            Self::Io(err) => write!(f, "daemon socket I/O error: {err}"),
            Self::WebSocket(msg) => write!(f, "daemon WebSocket error: {msg}"),
            Self::Json(err) => write!(f, "daemon JSON error: {err}"),
            Self::UnsupportedRevision { expected, actual } => write!(
                f,
                "unsupported Codex daemon revision {actual} (expected {expected})"
            ),
            Self::Timeout { method, timeout } => {
                write!(f, "daemon request `{method}` timed out after {timeout:?}")
            }
            Self::Disconnected { method } => {
                write!(f, "daemon closed socket while waiting for `{method}`")
            }
            Self::SkippedMessageLimit { method, limit } => write!(
                f,
                "daemon exceeded {limit} non-matching messages while waiting for `{method}`"
            ),
            Self::InvalidMessage(msg) => write!(f, "invalid daemon message: {msg}"),
            Self::Rpc(err) => write!(f, "daemon {err}"),
            Self::ServerRequest {
                id,
                method,
                rejected,
                ..
            } => {
                if *rejected {
                    write!(
                        f,
                        "rejected unexpected daemon server request `{method}` (id {id}); client fails closed"
                    )
                } else {
                    write!(
                        f,
                        "aborted passively without replying to daemon server request `{method}` (id {id})"
                    )
                }
            }
            Self::Closed => write!(f, "daemon client is closed"),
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

impl From<io::Error> for Error {
    fn from(err: io::Error) -> Self {
        Self::Io(err)
    }
}

impl From<serde_json::Error> for Error {
    fn from(err: serde_json::Error) -> Self {
        Self::Json(err)
    }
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
    ServerRequest {
        id: RequestId,
        method: String,
        #[allow(dead_code)]
        params: Option<Value>,
    },
}

/// Bounded synchronous WebSocket JSON-RPC client for a local Codex App Server daemon socket.
pub struct DaemonClient {
    socket_path: PathBuf,
    ws: WebSocket<UnixStream>,
    next_id: i64,
    config: Config,
    initialize_response: InitializeResponse,
    notifications: VecDeque<Notification>,
    server_requests: VecDeque<ServerRequest>,
    buffer_server_requests: bool,
    closed: bool,
}

impl DaemonClient {
    /// Connect to an explicitly targeted local Codex daemon socket and complete the
    /// `initialize` + `initialized` handshake.
    ///
    /// Never auto-starts a daemon and never falls back to default user socket paths.
    pub fn connect(raw_socket: &str, config: Config) -> Result<Self, Error> {
        let validated = validate_socket_path(raw_socket)?;
        let stream = UnixStream::connect(&validated.connect_path).map_err(|err| {
            if err.kind() == io::ErrorKind::ConnectionRefused {
                Error::InvalidSocket(format!(
                    "daemon socket is not accepting connections (stale or stopped): {}",
                    validated.advertised_path.display()
                ))
            } else {
                Error::Io(err)
            }
        })?;
        verify_peer_euid(&stream)?;
        stream.set_read_timeout(Some(config.timeout))?;
        stream.set_write_timeout(Some(config.timeout))?;

        let mut ws_config = WebSocketConfig::default();
        ws_config.max_message_size = Some(config.max_message_bytes);
        ws_config.max_frame_size = Some(config.max_message_bytes);

        let (ws, _response) =
            tungstenite::client::client_with_config(DAEMON_WS_URL, stream, Some(ws_config))
                .map_err(|err| Error::WebSocket(err.to_string()))?;

        let mut client = Self {
            socket_path: validated.advertised_path,
            ws,
            next_id: 1,
            config,
            initialize_response: InitializeResponse {
                user_agent: String::new(),
                version: String::new(),
                codex_home: String::new(),
                platform_family: String::new(),
                platform_os: String::new(),
            },
            notifications: VecDeque::new(),
            server_requests: VecDeque::new(),
            buffer_server_requests: false,
            closed: false,
        };

        let init_params = json!({
            "clientInfo": client.config.client_info.to_json(),
            "capabilities": {
                "experimentalApi": client.config.experimental_api,
                "requestAttestation": false,
            },
        });

        let raw_init = match client.request_raw("initialize", Some(init_params)) {
            Ok(val) => val,
            Err(err) => {
                let _ = client.ws.close(None);
                client.closed = true;
                return Err(err);
            }
        };
        let init_response = match InitializeResponse::from_json(raw_init) {
            Ok(resp) => resp,
            Err(err) => {
                let _ = client.ws.close(None);
                client.closed = true;
                return Err(err);
            }
        };

        if let Some(expected) = &client.config.expected_revision
            && !crate::compatibility::allows(expected, &init_response.version)
        {
            let actual = init_response.version.clone();
            let expected = expected.clone();
            let _ = client.ws.close(None);
            client.closed = true;
            return Err(Error::UnsupportedRevision { expected, actual });
        }

        client.initialize_response = init_response;
        if let Err(err) = client.notify("initialized", None) {
            let _ = client.ws.close(None);
            client.closed = true;
            return Err(err);
        }

        Ok(client)
    }

    /// Return the validated socket path targeted by this client.
    pub fn socket_path(&self) -> &Path {
        &self.socket_path
    }

    /// Return the validated `initialize` response received during [`Self::connect`].
    pub fn initialize_response(&self) -> &InitializeResponse {
        &self.initialize_response
    }

    /// Call read-only `thread/loaded/list` to discover currently loaded in-memory thread IDs.
    pub fn thread_loaded_list(
        &mut self,
        cursor: Option<&str>,
        limit: Option<u32>,
    ) -> Result<ThreadLoadedListResponse, Error> {
        let mut params = Map::new();
        if let Some(cursor) = cursor {
            params.insert("cursor".to_string(), Value::String(cursor.to_owned()));
        }
        if let Some(limit) = limit {
            params.insert("limit".to_string(), Value::from(limit));
        }
        let raw = self.request_raw("thread/loaded/list", Some(Value::Object(params)))?;
        ThreadLoadedListResponse::from_json(raw)
    }

    /// Drain notifications buffered while awaiting responses (oldest first).
    pub fn drain_notifications(&mut self) -> Vec<Notification> {
        self.notifications.drain(..).collect()
    }

    /// Read the next server notification within `timeout`.
    ///
    /// Returns buffered notifications (oldest first) before reading from the socket.
    /// Returns `Ok(None)` when `timeout` elapses with no notification. Fails closed on
    /// server-initiated requests (sending JSON-RPC `-32601` error) and skips unexpected
    /// stray responses up to `config.max_skipped_messages`.
    #[allow(dead_code)]
    pub fn read_notification(&mut self, timeout: Duration) -> Result<Option<Notification>, Error> {
        if let Some(buffered) = self.notifications.pop_front() {
            return Ok(Some(buffered));
        }
        if self.closed {
            return Err(Error::Closed);
        }

        let deadline = Instant::now() + timeout;
        let mut skipped = 0usize;

        loop {
            let Some(remaining) = deadline.checked_duration_since(Instant::now()) else {
                return Ok(None);
            };
            if let Err(err) = self
                .ws
                .get_mut()
                .set_read_timeout(Some(remaining.max(Duration::from_millis(1))))
                && err.kind() != io::ErrorKind::InvalidInput
            {
                return Err(Error::Io(err));
            }

            let frame = match self.ws.read() {
                Ok(msg) => msg,
                Err(tungstenite::Error::Io(err))
                    if matches!(
                        err.kind(),
                        io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut
                    ) =>
                {
                    return Ok(None);
                }
                Err(tungstenite::Error::ConnectionClosed | tungstenite::Error::AlreadyClosed) => {
                    return Err(Error::Disconnected {
                        method: "notification".to_string(),
                    });
                }
                Err(err) => return Err(Error::WebSocket(err.to_string())),
            };

            let text = match frame {
                Message::Text(t) => t,
                Message::Close(_) => {
                    return Err(Error::Disconnected {
                        method: "notification".to_string(),
                    });
                }
                Message::Ping(_) | Message::Pong(_) => continue,
                Message::Binary(_) | Message::Frame(_) => {
                    return Err(Error::InvalidMessage(
                        "unexpected non-text WebSocket frame from daemon".into(),
                    ));
                }
            };

            let trimmed = text.trim();
            if trimmed.is_empty() {
                continue;
            }
            match parse_incoming(trimmed)? {
                IncomingMessage::Notification(notification) => return Ok(Some(notification)),
                IncomingMessage::Response { .. } | IncomingMessage::Error { .. } => {
                    skipped += 1;
                    if skipped > self.config.max_skipped_messages {
                        return Err(Error::SkippedMessageLimit {
                            method: "notification".to_string(),
                            limit: self.config.max_skipped_messages,
                        });
                    }
                }
                IncomingMessage::ServerRequest { id, method, params } => {
                    return Err(self.handle_server_request(id, method, params));
                }
            }
        }
    }

    /// Send a JSON-RPC request with the next monotonic integer id and return the raw `result` JSON.
    pub fn request_raw(&mut self, method: &str, params: Option<Value>) -> Result<Value, Error> {
        if self.closed {
            return Err(Error::Closed);
        }
        let id = self.next_id;
        self.next_id = self
            .next_id
            .checked_add(1)
            .ok_or_else(|| Error::InvalidMessage("request id counter overflow".into()))?;
        let expected_id = RequestId::Integer(id);

        let mut payload = Map::new();
        payload.insert("id".to_string(), Value::from(id));
        payload.insert("method".to_string(), Value::String(method.to_string()));
        if let Some(params) = params {
            payload.insert("params".to_string(), params);
        }
        self.send_json(&Value::Object(payload))?;

        let deadline = Instant::now() + self.config.timeout;
        let mut skipped = 0usize;

        loop {
            let Some(remaining) = deadline.checked_duration_since(Instant::now()) else {
                return Err(Error::Timeout {
                    method: method.to_string(),
                    timeout: self.config.timeout,
                });
            };
            if let Err(err) = self
                .ws
                .get_mut()
                .set_read_timeout(Some(remaining.max(Duration::from_millis(1))))
                && err.kind() != io::ErrorKind::InvalidInput
            {
                return Err(Error::Io(err));
            }

            let frame = match self.ws.read() {
                Ok(msg) => msg,
                Err(tungstenite::Error::Io(err))
                    if matches!(
                        err.kind(),
                        io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut
                    ) =>
                {
                    return Err(Error::Timeout {
                        method: method.to_string(),
                        timeout: self.config.timeout,
                    });
                }
                Err(tungstenite::Error::ConnectionClosed | tungstenite::Error::AlreadyClosed) => {
                    return Err(Error::Disconnected {
                        method: method.to_string(),
                    });
                }
                Err(err) => return Err(Error::WebSocket(err.to_string())),
            };

            let text = match frame {
                Message::Text(t) => t,
                Message::Close(_) => {
                    return Err(Error::Disconnected {
                        method: method.to_string(),
                    });
                }
                Message::Ping(_) | Message::Pong(_) => continue,
                Message::Binary(_) | Message::Frame(_) => {
                    return Err(Error::InvalidMessage(
                        "unexpected non-text WebSocket frame from daemon".into(),
                    ));
                }
            };

            let trimmed = text.trim();
            if trimmed.is_empty() {
                continue;
            }
            let message = parse_incoming(trimmed)?;
            match message {
                IncomingMessage::Response { id, result } => {
                    if id == expected_id {
                        return Ok(result);
                    }
                    skipped += 1;
                }
                IncomingMessage::Error { id, error } => {
                    if id == expected_id {
                        return Err(Error::Rpc(error));
                    }
                    skipped += 1;
                }
                IncomingMessage::Notification(notification) => {
                    if self.config.server_request_policy == ServerRequestPolicy::PassiveAbort
                        && self.notifications.len() >= self.config.max_notifications
                    {
                        return Err(Error::InvalidMessage(
                            "notification buffer overflow during attachment".into(),
                        ));
                    }
                    self.push_notification(notification);
                    skipped += 1;
                }
                IncomingMessage::ServerRequest { id, method, params } => {
                    if !self.buffer_server_requests {
                        return Err(self.handle_server_request(id, method, params));
                    }
                    if self.server_requests.len() >= self.config.max_notifications {
                        return Err(Error::InvalidMessage(
                            "server request buffer overflow during attachment".into(),
                        ));
                    }
                    self.server_requests
                        .push_back(ServerRequest { id, method, params });
                    skipped += 1;
                }
            }
            if skipped > self.config.max_skipped_messages {
                return Err(Error::SkippedMessageLimit {
                    method: method.to_string(),
                    limit: self.config.max_skipped_messages,
                });
            }
        }
    }

    /// List hooks scoped to a single thread (`hooks/list` with `{ "threadId": thread_id }`).
    pub fn hooks_list_for_thread(&mut self, thread_id: &str) -> Result<Value, Error> {
        self.request_raw("hooks/list", Some(json!({ "threadId": thread_id })))
    }

    /// Send a JSON-RPC notification (no `id`, no response expected).
    pub fn notify(&mut self, method: &str, params: Option<Value>) -> Result<(), Error> {
        if self.closed {
            return Err(Error::Closed);
        }
        let mut payload = Map::new();
        payload.insert("method".to_string(), Value::String(method.to_string()));
        if let Some(params) = params {
            payload.insert("params".to_string(), params);
        }
        self.send_json(&Value::Object(payload))
    }

    /// Cleanly close the WebSocket connection.
    pub fn close(mut self) {
        if !self.closed {
            self.closed = true;
            let _ = self.ws.close(None);
        }
    }

    fn push_notification(&mut self, notification: Notification) {
        if self.config.max_notifications == 0 {
            return;
        }
        if self.notifications.len() >= self.config.max_notifications {
            self.notifications.pop_front();
        }
        self.notifications.push_back(notification);
    }

    fn handle_server_request(
        &mut self,
        id: RequestId,
        method: String,
        params: Option<Value>,
    ) -> Error {
        let rejected = self.config.server_request_policy == ServerRequestPolicy::Reject;
        if rejected {
            let reject = json!({
                "id": id.to_json(),
                "error": {
                    "code": SERVER_REQUEST_REJECT_CODE,
                    "message": SERVER_REQUEST_REJECT_MESSAGE,
                }
            });
            let _ = self.send_json(&reject);
        }
        Error::ServerRequest {
            id,
            method,
            params,
            rejected,
        }
    }

    fn send_json(&mut self, value: &Value) -> Result<(), Error> {
        let text = serde_json::to_string(value)?;
        self.ws
            .send(Message::text(text))
            .map_err(|err| Error::WebSocket(err.to_string()))
    }

    /// Opt in to buffering inbound server->client requests instead of implicitly rejecting them
    /// with JSON-RPC `-32601`.
    #[allow(dead_code)]
    pub fn set_buffer_server_requests(&mut self, enabled: bool) {
        self.buffer_server_requests = enabled;
    }

    /// Send a JSON-RPC response (`{ "id": ..., "result": ... }`) for an exact server request ID.
    #[allow(dead_code)]
    pub fn respond_server_request(&mut self, id: &RequestId, result: Value) -> Result<(), Error> {
        if self.closed {
            return Err(Error::Closed);
        }
        let payload = json!({
            "id": id.to_json(),
            "result": result,
        });
        self.send_json(&payload)
    }

    /// Read the next inbound server request or notification within `timeout` without implicitly
    /// rejecting server requests.
    #[allow(dead_code)]
    pub fn read_incoming(&mut self, timeout: Duration) -> Result<Option<IncomingEvent>, Error> {
        if let Some(req) = self.server_requests.pop_front() {
            return Ok(Some(IncomingEvent::ServerRequest(req)));
        }
        if let Some(notif) = self.notifications.pop_front() {
            return Ok(Some(IncomingEvent::Notification(notif)));
        }
        if self.closed {
            return Err(Error::Closed);
        }

        let deadline = Instant::now() + timeout;
        let mut skipped = 0usize;

        loop {
            let Some(remaining) = deadline.checked_duration_since(Instant::now()) else {
                return Ok(None);
            };
            if let Err(err) = self
                .ws
                .get_mut()
                .set_read_timeout(Some(remaining.max(Duration::from_millis(1))))
                && err.kind() != io::ErrorKind::InvalidInput
            {
                return Err(Error::Io(err));
            }

            let frame = match self.ws.read() {
                Ok(msg) => msg,
                Err(tungstenite::Error::Io(err))
                    if matches!(
                        err.kind(),
                        io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut
                    ) =>
                {
                    return Ok(None);
                }
                Err(tungstenite::Error::ConnectionClosed | tungstenite::Error::AlreadyClosed) => {
                    return Err(Error::Disconnected {
                        method: "incoming".to_string(),
                    });
                }
                Err(err) => return Err(Error::WebSocket(err.to_string())),
            };

            let text = match frame {
                Message::Text(t) => t,
                Message::Close(_) => {
                    return Err(Error::Disconnected {
                        method: "incoming".to_string(),
                    });
                }
                Message::Ping(_) | Message::Pong(_) => continue,
                Message::Binary(_) | Message::Frame(_) => {
                    return Err(Error::InvalidMessage(
                        "unexpected non-text WebSocket frame from daemon".into(),
                    ));
                }
            };

            let trimmed = text.trim();
            if trimmed.is_empty() {
                continue;
            }
            match parse_incoming(trimmed)? {
                IncomingMessage::Notification(notification) => {
                    return Ok(Some(IncomingEvent::Notification(notification)));
                }
                IncomingMessage::ServerRequest { id, method, params } => {
                    return Ok(Some(IncomingEvent::ServerRequest(ServerRequest {
                        id,
                        method,
                        params,
                    })));
                }
                IncomingMessage::Response { .. } | IncomingMessage::Error { .. } => {
                    skipped += 1;
                    if skipped > self.config.max_skipped_messages {
                        return Err(Error::SkippedMessageLimit {
                            method: "incoming".to_string(),
                            limit: self.config.max_skipped_messages,
                        });
                    }
                }
            }
        }
    }
}

impl Drop for DaemonClient {
    fn drop(&mut self) {
        if !self.closed {
            self.closed = true;
            let _ = self.ws.close(None);
        }
    }
}

pub(crate) struct ValidatedSocket {
    pub(crate) advertised_path: PathBuf,
    pub(crate) connect_path: PathBuf,
}

fn current_euid() -> u32 {
    // SAFETY: `geteuid` has no arguments or preconditions.
    unsafe { libc::geteuid() }
}

pub(crate) fn validate_socket_path(raw: &str) -> Result<ValidatedSocket, Error> {
    if raw.is_empty() || raw.contains('\0') {
        return Err(Error::InvalidSocket(
            "socket path must be a non-empty filesystem path".into(),
        ));
    }
    if raw.contains("://") {
        return Err(Error::InvalidSocket(
            "expected a local Unix socket filesystem path, not a URI".into(),
        ));
    }

    let path = Path::new(raw);
    let parent = path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .ok_or_else(|| Error::InvalidSocket("socket path must have a parent directory".into()))?;
    let file_name = path
        .file_name()
        .ok_or_else(|| Error::InvalidSocket("socket path must have a filename".into()))?;

    let canonical_parent = parent.canonicalize().map_err(|err| {
        Error::InvalidSocket(format!(
            "socket parent directory is unavailable ({}): {err}",
            parent.display()
        ))
    })?;
    let euid = current_euid();
    let parent_meta = fs::metadata(&canonical_parent)?;
    if !parent_meta.is_dir()
        || (parent_meta.uid() != euid
            && (parent_meta.uid() != 0 || parent_meta.mode() & 0o1000 == 0))
        || (parent_meta.mode() & 0o022 != 0 && parent_meta.mode() & 0o1000 == 0)
    {
        return Err(Error::InvalidSocket(
            "socket parent directory must be owned by you (or sticky root) and not group/world-writable".into(),
        ));
    }

    let advertised_path = canonical_parent.join(file_name);
    let meta = match fs::symlink_metadata(&advertised_path) {
        Ok(m) => m,
        Err(err) if err.kind() == io::ErrorKind::NotFound => {
            return Err(Error::InvalidSocket(format!(
                "daemon socket does not exist: {}",
                advertised_path.display()
            )));
        }
        Err(err) => return Err(Error::Io(err)),
    };

    if meta.file_type().is_symlink() {
        // Real `codex app-server --listen unix://<PATH>` publishes a symlink pointing to a
        // 0600 socket inside a user-owned 0700 directory (`/private/tmp/codex-daemon-<uid>`).
        if meta.uid() != euid {
            return Err(Error::InvalidSocket(
                "daemon socket symlink must be owned by you".into(),
            ));
        }
        let link_target = fs::read_link(&advertised_path)?;
        let resolved = if link_target.is_absolute() {
            link_target
        } else {
            canonical_parent.join(link_target)
        };
        let target_parent = resolved.parent().ok_or_else(|| {
            Error::InvalidSocket("daemon socket symlink target missing parent directory".into())
        })?;
        let target_parent_meta = fs::symlink_metadata(target_parent).map_err(|err| {
            Error::InvalidSocket(format!(
                "daemon socket target directory is unavailable: {err}"
            ))
        })?;
        if !target_parent_meta.is_dir()
            || target_parent_meta.file_type().is_symlink()
            || target_parent_meta.uid() != euid
            || target_parent_meta.mode() & 0o777 != 0o700
        {
            return Err(Error::InvalidSocket(
                "daemon socket symlink target directory must be a user-owned private directory (0700)"
                    .into(),
            ));
        }
        let target_meta = fs::symlink_metadata(&resolved).map_err(|err| {
            if err.kind() == io::ErrorKind::NotFound {
                Error::InvalidSocket(format!(
                    "daemon socket symlink target does not exist (stale socket): {}",
                    advertised_path.display()
                ))
            } else {
                Error::Io(err)
            }
        })?;
        if target_meta.file_type().is_symlink() || !target_meta.file_type().is_socket() {
            return Err(Error::InvalidSocket(
                "daemon socket symlink must resolve directly to a Unix domain socket".into(),
            ));
        }
        if target_meta.uid() != euid || target_meta.mode() & 0o077 != 0 {
            return Err(Error::InvalidSocket(
                "daemon socket target must be owned by you with private permissions (0600)".into(),
            ));
        }
        return Ok(ValidatedSocket {
            advertised_path,
            connect_path: resolved,
        });
    }

    if !meta.file_type().is_socket() {
        return Err(Error::InvalidSocket(format!(
            "path is not a Unix domain socket: {}",
            advertised_path.display()
        )));
    }
    if meta.uid() != euid {
        return Err(Error::InvalidSocket(
            "daemon socket must be owned by you".into(),
        ));
    }
    let parent_private = parent_meta.uid() == euid && parent_meta.mode() & 0o077 == 0;
    let socket_private = meta.mode() & 0o077 == 0;
    if !socket_private && !parent_private {
        return Err(Error::InvalidSocket(
            "daemon socket must have private permissions (0600) or live in a private directory (0700)"
                .into(),
        ));
    }

    Ok(ValidatedSocket {
        connect_path: advertised_path.clone(),
        advertised_path,
    })
}

fn verify_peer_euid(stream: &UnixStream) -> Result<(), Error> {
    let expected = current_euid();
    #[cfg(any(target_os = "macos", target_os = "freebsd", target_os = "openbsd"))]
    {
        let mut peer_uid: libc::uid_t = 0;
        let mut peer_gid: libc::gid_t = 0;
        // SAFETY: `getpeereid` writes to valid stack pointers for an open Unix domain socket fd.
        let rc = unsafe { libc::getpeereid(stream.as_raw_fd(), &mut peer_uid, &mut peer_gid) };
        if rc != 0 {
            return Err(Error::Io(io::Error::last_os_error()));
        }
        if peer_uid != expected {
            return Err(Error::InvalidSocket(format!(
                "daemon peer uid {peer_uid} does not match current user {expected}"
            )));
        }
        Ok(())
    }
    #[cfg(target_os = "linux")]
    {
        let mut cred = libc::ucred {
            pid: 0,
            uid: 0,
            gid: 0,
        };
        let mut len = std::mem::size_of::<libc::ucred>() as libc::socklen_t;
        // SAFETY: `getsockopt(SO_PEERCRED)` writes `ucred` into `cred` up to `len` bytes.
        let rc = unsafe {
            libc::getsockopt(
                stream.as_raw_fd(),
                libc::SOL_SOCKET,
                libc::SO_PEERCRED,
                (&raw mut cred).cast(),
                &raw mut len,
            )
        };
        if rc != 0 {
            return Err(Error::Io(io::Error::last_os_error()));
        }
        if cred.uid != expected {
            return Err(Error::InvalidSocket(format!(
                "daemon peer uid {} does not match current user {expected}",
                cred.uid
            )));
        }
        Ok(())
    }
    #[cfg(not(any(
        target_os = "macos",
        target_os = "freebsd",
        target_os = "openbsd",
        target_os = "linux"
    )))]
    {
        let _ = (stream, expected);
        Err(Error::InvalidSocket(
            "peer credential verification is unsupported on this platform".into(),
        ))
    }
}

/// Extract the Codex version token from `initialize.userAgent` (e.g. `"harnctl/0.179.0 (...)"`).
pub fn parse_version_from_user_agent(user_agent: &str) -> Result<String, Error> {
    let (_originator, rest) = user_agent.split_once('/').ok_or_else(|| {
        Error::InvalidMessage("daemon userAgent omitted version separator".into())
    })?;
    let version = rest
        .split_whitespace()
        .next()
        .filter(|v| !v.is_empty() && v.as_bytes()[0].is_ascii_digit())
        .ok_or_else(|| Error::InvalidMessage("daemon userAgent omitted version".into()))?;
    Ok(version.to_owned())
}

fn parse_incoming(line: &str) -> Result<IncomingMessage, Error> {
    let value: Value = serde_json::from_str(line)?;
    let Value::Object(mut map) = value else {
        return Err(Error::InvalidMessage(
            "JSON-RPC message must be a JSON object".into(),
        ));
    };

    if let Some(method_val) = map.remove("method") {
        let Value::String(method) = method_val else {
            return Err(Error::InvalidMessage(
                "JSON-RPC `method` field must be a string".into(),
            ));
        };
        let params = map.remove("params");
        if map.get("id").is_some_and(|v| !v.is_null()) {
            let id_val = map.remove("id").expect("checked id exists");
            let id = RequestId::from_json(&id_val).ok_or_else(|| {
                Error::InvalidMessage("server request `id` must be an integer or string".into())
            })?;
            return Ok(IncomingMessage::ServerRequest { id, method, params });
        }
        return Ok(IncomingMessage::Notification(Notification {
            method,
            params,
            extra: map,
        }));
    }

    let id_val = map
        .remove("id")
        .ok_or_else(|| Error::InvalidMessage("response missing `id` field".into()))?;
    let id = RequestId::from_json(&id_val).ok_or_else(|| {
        Error::InvalidMessage("response `id` must be an integer or string".into())
    })?;

    if let Some(error_val) = map.remove("error") {
        let error = parse_rpc_error(error_val)?;
        return Ok(IncomingMessage::Error { id, error });
    }
    if let Some(result) = map.remove("result") {
        return Ok(IncomingMessage::Response { id, result });
    }
    Err(Error::InvalidMessage(
        "response missing both `result` and `error`".into(),
    ))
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_codex_user_agent_versions() {
        assert_eq!(
            parse_version_from_user_agent(
                "harnctl/0.179.0 (Mac OS 26.6.2; arm64) unknown (harnctl; 0.1.0)"
            )
            .unwrap(),
            "0.179.0"
        );
        assert_eq!(
            parse_version_from_user_agent("codex_app_server_daemon/0.179.0").unwrap(),
            "0.179.0"
        );
        assert!(parse_version_from_user_agent("no-slash").is_err());
        assert!(parse_version_from_user_agent("harnctl/").is_err());
        assert!(parse_version_from_user_agent("harnctl/abc").is_err());
    }

    #[test]
    fn rejects_empty_and_uri_socket_paths() {
        assert!(validate_socket_path("").is_err());
        assert!(validate_socket_path("unix:///tmp/daemon.sock").is_err());
        assert!(validate_socket_path("ws://127.0.0.1:8080").is_err());
        assert!(validate_socket_path("bad\0path").is_err());
    }

    #[test]
    fn parse_incoming_preserves_notification_envelope_fields() {
        let msg = parse_incoming(
            r#"{"method":"thread/tokenUsage/updated","params":{"threadId":"t1"},"emittedAtMs":1797805843406,"customField":"kept"}"#,
        )
        .unwrap();
        let IncomingMessage::Notification(notif) = msg else {
            panic!("expected notification");
        };
        assert_eq!(notif.method, "thread/tokenUsage/updated");
        assert_eq!(notif.emitted_at_ms(), Some(1_797_805_843_406));
        assert_eq!(notif.extra.get("customField"), Some(&json!("kept")));
        assert_eq!(
            notif.to_json(),
            json!({
                "method": "thread/tokenUsage/updated",
                "params": { "threadId": "t1" },
                "emittedAtMs": 1_797_805_843_406i64,
                "customField": "kept",
            })
        );
    }
}
