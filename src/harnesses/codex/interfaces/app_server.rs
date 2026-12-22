//! Minimal bounded stdio JSON-RPC client for a disposable local Codex App Server child (`0.179.0`).
//!
//! Wire framing follows `codex-app-server-protocol` (`0.179.0`): newline-delimited JSON objects
//! without a `"jsonrpc"` field. The client owns a single disposable child process, performs the
//! `initialize` / `initialized` handshake on connect, correlates one in-flight request at a time
//! by integer request id, enforces wall-clock I/O and shutdown deadlines, bounds frame size and
//! buffered notifications, and fails closed if the server sends a JSON-RPC request.

use serde_json::{Map, Value, json};
use std::collections::VecDeque;
use std::ffi::OsStr;
use std::fmt;
use std::io::{Read, Write};
use std::os::fd::AsRawFd;
use std::process::{Child, ChildStdin, ChildStdout, Command, ExitStatus, Stdio};
use std::time::{Duration, Instant};

/// Cargo version requirement for supported Codex CLI / App Server binaries.
pub const CODEX_REQUIREMENT: &str = env!("CODEX_REQUIREMENT");

/// Default per-request read deadline.
pub const DEFAULT_IO_TIMEOUT: Duration = Duration::from_secs(10);

/// Default grace period for clean EOF shutdown before escalating to `SIGTERM` / `SIGKILL`.
pub const DEFAULT_SHUTDOWN_TIMEOUT: Duration = Duration::from_secs(2);

/// Default maximum inbound JSON-RPC line size in bytes (4 MiB).
pub const DEFAULT_MAX_LINE_BYTES: usize = 4 * 1024 * 1024;

/// Default maximum non-matching frames (notifications or stale ids) skipped per request.
pub const DEFAULT_MAX_SKIPPED_MESSAGES: usize = 256;

/// Default maximum inbound server notifications retained in memory.
pub const DEFAULT_MAX_NOTIFICATIONS: usize = 64;

const SERVER_REQUEST_REJECT_CODE: i64 = -32601;
const SERVER_REQUEST_REJECT_MESSAGE: &str = "client does not accept server requests";
const READ_CHUNK_BYTES: usize = 8192;
const SHUTDOWN_POLL_INTERVAL: Duration = Duration::from_millis(10);

/// Build a `Command` configured to run `codex app-server --listen stdio://`.
///
/// Callers remain responsible for environment sanitization, working directory, and `CODEX_HOME`.
pub fn codex_stdio_command(codex_bin: impl AsRef<OsStr>) -> Command {
    let mut command = Command::new(codex_bin);
    command.args(["app-server", "--listen", "stdio://"]);
    command
}

/// Disposable empty directory used as `current_dir` for read-only `codex app-server` spawns.
///
/// Running outside the requested `--project` prevents Codex's `thread_from_stored_thread`
/// fallback (`self.config.cwd` / `std::env::current_dir()`) from coercing empty or relative
/// persisted `cwd` values into matching `--project`.
pub struct NeutralWorkdir(std::path::PathBuf);

impl NeutralWorkdir {
    pub fn new() -> std::io::Result<Self> {
        use std::os::unix::fs::DirBuilderExt;
        use std::sync::atomic::{AtomicU64, Ordering};
        use std::time::{SystemTime, UNIX_EPOCH};

        static COUNTER: AtomicU64 = AtomicU64::new(0);
        let base = std::env::temp_dir();
        let pid = std::process::id();
        for _ in 0..32 {
            let n = COUNTER.fetch_add(1, Ordering::Relaxed);
            let nanos = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap_or_default()
                .as_nanos();
            let path = base.join(format!("harnctl-codex-cwd-{pid}-{n}-{nanos}"));
            match std::fs::DirBuilder::new().mode(0o700).create(&path) {
                Ok(()) => return Ok(Self(path)),
                Err(err) if err.kind() == std::io::ErrorKind::AlreadyExists => continue,
                Err(err) => return Err(err),
            }
        }
        Err(std::io::Error::new(
            std::io::ErrorKind::AlreadyExists,
            "failed to create unique neutral working directory",
        ))
    }

    pub fn path(&self) -> &std::path::Path {
        &self.0
    }
}

impl Drop for NeutralWorkdir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// Client identity sent in `initialize` (`ClientInfo` in Codex `0.179.0`).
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
            name: env!("CARGO_PKG_NAME").to_string(),
            title: Some(env!("CARGO_PKG_NAME").to_string()),
            version: env!("CARGO_PKG_VERSION").to_string(),
        }
    }
}

/// Client capabilities negotiated during `initialize` (`InitializeCapabilities` in Codex `0.179.0`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct InitializeCapabilities {
    pub experimental_api: bool,
    pub request_attestation: bool,
    pub opt_out_notification_methods: Vec<String>,
}

impl InitializeCapabilities {
    fn to_json(&self) -> Value {
        let mut map = Map::new();
        map.insert(
            "experimentalApi".to_string(),
            Value::Bool(self.experimental_api),
        );
        map.insert(
            "requestAttestation".to_string(),
            Value::Bool(self.request_attestation),
        );
        if !self.opt_out_notification_methods.is_empty() {
            map.insert(
                "optOutNotificationMethods".to_string(),
                Value::Array(
                    self.opt_out_notification_methods
                        .iter()
                        .cloned()
                        .map(Value::String)
                        .collect(),
                ),
            );
        }
        Value::Object(map)
    }
}

/// Configuration and bounds for [`AppServerClient`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Config {
    pub client_info: ClientInfo,
    pub capabilities: Option<InitializeCapabilities>,
    pub timeout: Duration,
    pub shutdown_timeout: Duration,
    pub max_line_bytes: usize,
    pub max_skipped_messages: usize,
    pub max_notifications: usize,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            client_info: ClientInfo::default(),
            capabilities: None,
            timeout: DEFAULT_IO_TIMEOUT,
            shutdown_timeout: DEFAULT_SHUTDOWN_TIMEOUT,
            max_line_bytes: DEFAULT_MAX_LINE_BYTES,
            max_skipped_messages: DEFAULT_MAX_SKIPPED_MESSAGES,
            max_notifications: DEFAULT_MAX_NOTIFICATIONS,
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
    fn from_json(value: &Value) -> Option<Self> {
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
    pub codex_home: String,
    pub platform_family: String,
    pub platform_os: String,
}

impl RpcResponse for InitializeResponse {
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
        Ok(Self {
            user_agent: field("userAgent")?,
            codex_home: field("codexHome")?,
            platform_family: field("platformFamily")?,
            platform_os: field("platformOs")?,
        })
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
}

/// Typed JSON-RPC response parser for [`AppServerClient::request`] and [`AppServerClient::call`].
pub trait RpcResponse: Sized {
    fn from_json(value: Value) -> Result<Self, Error>;
}

impl RpcResponse for Value {
    fn from_json(value: Value) -> Result<Self, Error> {
        Ok(value)
    }
}

/// Typed JSON-RPC request definition for [`AppServerClient::call`].
pub trait RpcRequest {
    type Response: RpcResponse;
    const METHOD: &'static str;

    fn params(&self) -> Option<Value>;
}

/// Errors produced by [`AppServerClient`].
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
    SkippedMessageLimit {
        method: String,
        limit: usize,
    },
    InvalidMessage(String),
    Rpc(RpcError),
    ServerRequest {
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
            Self::Io(err) => write!(f, "app-server I/O error: {err}"),
            Self::Json(err) => write!(f, "app-server JSON error: {err}"),
            Self::Timeout { method, timeout } => {
                write!(
                    f,
                    "app-server request `{method}` timed out after {timeout:?}"
                )
            }
            Self::UnexpectedEof { method } => {
                write!(f, "app-server closed stdout while waiting for `{method}`")
            }
            Self::FrameTooLarge { limit } => {
                write!(f, "app-server frame exceeded {limit} byte limit")
            }
            Self::SkippedMessageLimit { method, limit } => {
                write!(
                    f,
                    "app-server exceeded {limit} non-matching messages while waiting for `{method}`"
                )
            }
            Self::InvalidMessage(msg) => write!(f, "invalid app-server message: {msg}"),
            Self::Rpc(err) => write!(f, "app-server {err}"),
            Self::ServerRequest { id, method, .. } => {
                write!(
                    f,
                    "rejected unexpected server request `{method}` (id {id}); client fails closed"
                )
            }
            Self::ShutdownTimeout { timeout } => {
                write!(
                    f,
                    "app-server did not exit within {timeout:?}; process was terminated"
                )
            }
            Self::Closed => write!(f, "app-server client is closed"),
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
        params: Option<Value>,
    },
}

/// Bounded synchronous stdio client for a disposable local Codex App Server child process.
pub struct AppServerClient {
    child: Child,
    stdin: Option<ChildStdin>,
    stdout: Option<ChildStdout>,
    read_buf: Vec<u8>,
    next_id: i64,
    config: Config,
    initialize_response: InitializeResponse,
    notifications: VecDeque<Notification>,
    closed: bool,
}

impl AppServerClient {
    /// Spawn the configured child command over stdio and complete the `initialize` + `initialized`
    /// handshake.
    ///
    /// `stdin` and `stdout` are forced to `Stdio::piped()` and `stderr` to `Stdio::null()` so
    /// diagnostics never leak to parent streams or deadlock unread pipes. On handshake failure the
    /// child is terminated and reaped before returning `Err`.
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
            initialize_response: InitializeResponse {
                user_agent: String::new(),
                codex_home: String::new(),
                platform_family: String::new(),
                platform_os: String::new(),
            },
            notifications: VecDeque::new(),
            closed: false,
        };

        let init_params = json!({
            "clientInfo": client.config.client_info.to_json(),
            "capabilities": client
                .config
                .capabilities
                .as_ref()
                .map(InitializeCapabilities::to_json),
        });

        let init_result =
            match client.request::<InitializeResponse>("initialize", Some(init_params)) {
                Ok(resp) => resp,
                Err(err) => {
                    client.force_cleanup();
                    return Err(err);
                }
            };
        client.initialize_response = init_result;

        if let Err(err) = client.notify("initialized", None) {
            client.force_cleanup();
            return Err(err);
        }

        Ok(client)
    }

    /// Return the validated `initialize` response received during [`Self::connect`].
    pub fn initialize_response(&self) -> &InitializeResponse {
        &self.initialize_response
    }

    /// Return the OS process id of the disposable child process.
    pub fn child_id(&self) -> u32 {
        self.child.id()
    }

    /// Send a typed [`RpcRequest`] and decode its typed [`RpcRequest::Response`].
    pub fn call<R: RpcRequest>(&mut self, request: &R) -> Result<R::Response, Error> {
        self.request(R::METHOD, request.params())
    }

    /// Send a JSON-RPC request with the next monotonic integer id and decode the matching response.
    pub fn request<T: RpcResponse>(
        &mut self,
        method: &str,
        params: Option<Value>,
    ) -> Result<T, Error> {
        let value = self.request_raw(method, params)?;
        T::from_json(value)
    }

    /// List hooks scoped to a single working directory (`hooks/list` with `{ "cwds": [cwd] }`).
    pub fn hooks_list_for_cwd(&mut self, cwd: &str) -> Result<Value, Error> {
        self.request_raw("hooks/list", Some(json!({ "cwds": [cwd] })))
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
        self.write_frame(&Value::Object(payload))?;

        let deadline = Instant::now() + self.config.timeout;
        let mut skipped = 0usize;

        loop {
            let line = self.read_line_until(method, deadline)?;
            let trimmed = line.trim();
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
                    self.push_notification(notification);
                    skipped += 1;
                }
                IncomingMessage::ServerRequest { id, method, params } => {
                    // Fail closed: explicitly reject the server request and abort the call.
                    let reject = json!({
                        "id": id.to_json(),
                        "error": {
                            "code": SERVER_REQUEST_REJECT_CODE,
                            "message": SERVER_REQUEST_REJECT_MESSAGE,
                        }
                    });
                    let _ = self.write_frame(&reject);
                    return Err(Error::ServerRequest { id, method, params });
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
        self.write_frame(&Value::Object(payload))
    }

    /// Drain notifications buffered while awaiting responses (oldest first).
    pub fn drain_notifications(&mut self) -> Vec<Notification> {
        self.notifications.drain(..).collect()
    }

    /// Return the next server notification (oldest buffered first), or read from stdout up to
    /// `timeout` until a notification arrives.
    ///
    /// Fails closed if the server sends a JSON-RPC request while waiting.
    #[allow(dead_code)]
    pub fn read_notification(&mut self, timeout: Duration) -> Result<Notification, Error> {
        if let Some(notification) = self.notifications.pop_front() {
            return Ok(notification);
        }
        if self.closed {
            return Err(Error::Closed);
        }
        let deadline = Instant::now() + timeout;
        let mut skipped = 0usize;
        loop {
            let line = match self.read_line_until("notification", deadline) {
                Ok(line) => line,
                Err(Error::Timeout { method, .. }) => {
                    return Err(Error::Timeout { method, timeout });
                }
                Err(err) => return Err(err),
            };
            let trimmed = line.trim();
            if trimmed.is_empty() {
                continue;
            }
            match parse_incoming(trimmed)? {
                IncomingMessage::Notification(notification) => return Ok(notification),
                IncomingMessage::ServerRequest { id, method, params } => {
                    let reject = json!({
                        "id": id.to_json(),
                        "error": {
                            "code": SERVER_REQUEST_REJECT_CODE,
                            "message": SERVER_REQUEST_REJECT_MESSAGE,
                        }
                    });
                    let _ = self.write_frame(&reject);
                    return Err(Error::ServerRequest { id, method, params });
                }
                IncomingMessage::Response { .. } | IncomingMessage::Error { .. } => {
                    skipped += 1;
                    if skipped > self.config.max_skipped_messages {
                        return Err(Error::SkippedMessageLimit {
                            method: "notification".to_string(),
                            limit: self.config.max_skipped_messages,
                        });
                    }
                }
            }
        }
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
            return;
        }
        if self.notifications.len() >= self.config.max_notifications {
            self.notifications.pop_front();
        }
        self.notifications.push_back(notification);
    }

    fn write_frame(&mut self, value: &Value) -> Result<(), Error> {
        let stdin = self.stdin.as_mut().ok_or(Error::Closed)?;
        let mut bytes = serde_json::to_vec(value)?;
        bytes.push(b'\n');
        stdin.write_all(&bytes)?;
        stdin.flush()?;
        Ok(())
    }

    fn read_line_until(&mut self, method: &str, deadline: Instant) -> Result<String, Error> {
        let mut scanned = 0;
        loop {
            if let Some(offset) = self.read_buf[scanned..].iter().position(|&b| b == b'\n') {
                let newline_pos = scanned + offset;
                if newline_pos > self.config.max_line_bytes {
                    return Err(Error::FrameTooLarge {
                        limit: self.config.max_line_bytes,
                    });
                }
                let mut line_bytes: Vec<u8> = self.read_buf.drain(..=newline_pos).collect();
                line_bytes.pop(); // strip trailing '\n'
                if line_bytes.last() == Some(&b'\r') {
                    line_bytes.pop();
                }
                return String::from_utf8(line_bytes)
                    .map_err(|err| Error::InvalidMessage(format!("non-UTF-8 frame: {err}")));
            }

            if self.read_buf.len() > self.config.max_line_bytes {
                return Err(Error::FrameTooLarge {
                    limit: self.config.max_line_bytes,
                });
            }

            let stdout = self.stdout.as_mut().ok_or(Error::Closed)?;
            if !poll_readable_until(stdout.as_raw_fd(), deadline)? {
                return Err(Error::Timeout {
                    method: method.to_string(),
                    timeout: self.config.timeout,
                });
            }

            let mut chunk = [0u8; READ_CHUNK_BYTES];
            let n = match stdout.read(&mut chunk) {
                Ok(n) => n,
                Err(err) if err.kind() == std::io::ErrorKind::Interrupted => continue,
                Err(err) => return Err(Error::Io(err)),
            };
            if n == 0 {
                if !self.read_buf.is_empty() {
                    if self.read_buf.len() > self.config.max_line_bytes {
                        return Err(Error::FrameTooLarge {
                            limit: self.config.max_line_bytes,
                        });
                    }
                    let trailing = std::mem::take(&mut self.read_buf);
                    return String::from_utf8(trailing).map_err(|err| {
                        Error::InvalidMessage(format!("non-UTF-8 trailing frame: {err}"))
                    });
                }
                return Err(Error::UnexpectedEof {
                    method: method.to_string(),
                });
            }
            scanned = self.read_buf.len();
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

impl Drop for AppServerClient {
    fn drop(&mut self) {
        self.force_cleanup();
    }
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
        if let Some(id_val) = map.remove("id")
            && !id_val.is_null()
        {
            let id = RequestId::from_json(&id_val).ok_or_else(|| {
                Error::InvalidMessage("server request `id` must be an integer or string".into())
            })?;
            return Ok(IncomingMessage::ServerRequest { id, method, params });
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

fn poll_readable_until(fd: i32, deadline: Instant) -> Result<bool, Error> {
    loop {
        let Some(remaining) = deadline.checked_duration_since(Instant::now()) else {
            return Ok(false);
        };
        let timeout_ms = remaining.as_millis().max(1).min(i32::MAX as u128) as libc::c_int;
        let mut pfd = libc::pollfd {
            fd,
            events: libc::POLLIN,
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
        if pfd.revents & (libc::POLLIN | libc::POLLHUP | libc::POLLERR | libc::POLLNVAL) != 0 {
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
