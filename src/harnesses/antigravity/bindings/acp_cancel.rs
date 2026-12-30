//! Guarded cancellation for an in-flight Antigravity ACP `session/prompt` on our own stdio
//! connection via JSON-RPC 2.0 `session/cancel` notification triggered by local `SIGINT`.
//!
//! # Scope and verification boundary
//!
//! - Owns cancellation only for an in-flight `session/prompt` running on our own disposable
//!   `AcpSessionRuntime` connection.
//! - Performs NO external PID control, NO process attachment, and NO live TUI synchronization.
//! - Fails closed:
//!   - Rejects invalid session IDs, invalid grace timeouts, and concurrent `SigintGuard`
//!     installation in the same process.
//!   - Never emits a spurious `session/cancel` before `session/prompt` is dispatched or after it
//!     completes.
//!   - Dispatches `session/cancel` at most once per in-flight turn.
//!   - Distinguishes cancel dispatch (`cancel_sent`) from server confirmation (`cancel_confirmed`).
//!   - If `session/cancel` is sent and the server does not return a terminal response within
//!     `cancel_grace` (or closes stdout / returns a non-cancellation error), poisons the transport
//!     and returns [`AcpCancelError::CancelUnconfirmed`] rather than claiming cancellation succeeded.
//!   - Restores the previous `SIGINT` handler on drop only while our installed handler still owns
//!     the binding.
//! - Live verification covers a caller-owned ACP prompt.

use serde_json::{Map, Value, json};
use std::fmt;
use std::os::fd::RawFd;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicI32, Ordering};
use std::time::Duration;

use super::acp_turn::{
    AggregatorLimits, CancelNotification, JSONRPC_VERSION, METHOD_SESSION_CANCEL,
    METHOD_SESSION_PROMPT, PromptRequest, RequestId as TurnRequestId, StopReason, TurnAggregator,
    TurnError, TurnOutcome, TurnSummary,
};
use super::super::acp_runtime::{AcpRuntimeError, AcpSessionRuntime};
use super::super::interfaces::acp::{Error as RpcError, Notification};

/// Default wall-clock grace period to wait for the server's terminal response after dispatching
/// `session/cancel`.
pub const DEFAULT_CANCEL_GRACE: Duration = Duration::from_secs(5);

/// Upper bound on caller-supplied `cancel_grace` so cancellation waits stay bounded.
pub const MAX_CANCEL_GRACE: Duration = Duration::from_secs(60);

/// Truthful verification boundary for this module.
pub const VERIFICATION_SCOPE: &str = "synthetic ACP stdio mock process only (local SIGINT -> session/cancel on own connection; no live Antigravity CLI process, no external PID control or attachment, no TUI synchrony guarantee)";

static GUARD_ACTIVE: AtomicBool = AtomicBool::new(false);
static SIGINT_RECEIVED: AtomicBool = AtomicBool::new(false);
static WAKE_WRITE_FD: AtomicI32 = AtomicI32::new(-1);

extern "C" fn handle_sigint(_sig: libc::c_int) {
    SIGINT_RECEIVED.store(true, Ordering::SeqCst);
    let fd = WAKE_WRITE_FD.load(Ordering::Acquire);
    if fd >= 0 {
        let byte: u8 = 1;
        // SAFETY: `write(2)` to a non-blocking pipe fd is async-signal-safe per POSIX.
        unsafe {
            let _ = libc::write(fd, (&byte as *const u8).cast::<libc::c_void>(), 1);
        }
    }
}

/// Configuration for guarded ACP prompt cancellation.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CancelConfig {
    /// Maximum time to wait for a terminal `session/prompt` response after sending `session/cancel`.
    pub cancel_grace: Duration,
    /// Per-phase aggregation limits applied while collecting live updates.
    pub turn_limits: AggregatorLimits,
}

impl Default for CancelConfig {
    fn default() -> Self {
        Self {
            cancel_grace: DEFAULT_CANCEL_GRACE,
            turn_limits: AggregatorLimits::default(),
        }
    }
}

impl CancelConfig {
    pub fn with_cancel_grace(mut self, grace: Duration) -> Result<Self, AcpCancelError> {
        validate_cancel_grace(grace)?;
        self.cancel_grace = grace;
        Ok(self)
    }

    pub fn from_grace_ms(ms: u64) -> Result<Self, AcpCancelError> {
        Self::default().with_cancel_grace(Duration::from_millis(ms))
    }

    pub fn with_turn_limits(mut self, limits: AggregatorLimits) -> Self {
        self.turn_limits = limits;
        self
    }

    pub fn validate(&self) -> Result<(), AcpCancelError> {
        validate_cancel_grace(self.cancel_grace)
    }
}

fn validate_cancel_grace(grace: Duration) -> Result<(), AcpCancelError> {
    if grace.is_zero() {
        return Err(AcpCancelError::InvalidInput(
            "cancel_grace must be greater than zero".into(),
        ));
    }
    if grace > MAX_CANCEL_GRACE {
        return Err(AcpCancelError::InvalidInput(format!(
            "cancel_grace {:?} exceeds maximum {:?}",
            grace, MAX_CANCEL_GRACE
        )));
    }
    Ok(())
}

/// Errors produced by guarded ACP prompt cancellation.
#[derive(Debug)]
pub enum AcpCancelError {
    InvalidInput(String),
    GuardAlreadyActive,
    SignalInstallFailed(std::io::Error),
    AbortedBeforePrompt {
        session_id: String,
    },
    CancelSendFailed {
        session_id: String,
        source: RpcError,
    },
    CancelUnconfirmed {
        session_id: String,
        reason: String,
    },
    Runtime(AcpRuntimeError),
}

impl fmt::Display for AcpCancelError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidInput(msg) => write!(f, "invalid ACP cancel input: {msg}"),
            Self::GuardAlreadyActive => {
                write!(f, "local SIGINT cancel guard is already active in this process")
            }
            Self::SignalInstallFailed(err) => {
                write!(f, "failed to install local SIGINT cancel guard: {err}")
            }
            Self::AbortedBeforePrompt { session_id } => write!(
                f,
                "local SIGINT received before dispatching session/prompt for `{session_id}`"
            ),
            Self::CancelSendFailed { session_id, source } => write!(
                f,
                "failed to send ACP session/cancel for `{session_id}`: {source}"
            ),
            Self::CancelUnconfirmed { session_id, reason } => write!(
                f,
                "ACP session/cancel for `{session_id}` could not be confirmed: {reason}"
            ),
            Self::Runtime(err) => write!(f, "{err}"),
        }
    }
}

impl std::error::Error for AcpCancelError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::SignalInstallFailed(err) => Some(err),
            Self::CancelSendFailed { source, .. } => Some(source),
            Self::Runtime(err) => Some(err),
            _ => None,
        }
    }
}

impl From<TurnError> for AcpCancelError {
    fn from(err: TurnError) -> Self {
        Self::Runtime(AcpRuntimeError::Turn(err))
    }
}

impl From<AcpRuntimeError> for AcpCancelError {
    fn from(err: AcpRuntimeError) -> Self {
        Self::Runtime(err)
    }
}

/// RAII POSIX `SIGINT` guard backed by an async-signal-safe self-pipe.
///
/// Installs a `sigaction(SIGINT)` handler without `SA_RESTART` so blocked `poll`/`read` calls wake
/// immediately and without race conditions. On drop, restores the previous handler only if our
/// handler still owns the `SIGINT` binding.
pub struct SigintGuard {
    read_fd: RawFd,
    write_fd: RawFd,
    prev_action: libc::sigaction,
}

impl SigintGuard {
    pub fn install() -> Result<Self, AcpCancelError> {
        if GUARD_ACTIVE
            .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
            .is_err()
        {
            return Err(AcpCancelError::GuardAlreadyActive);
        }

        let (read_fd, write_fd) = match create_nonblocking_cloexec_pipe() {
            Ok(fds) => fds,
            Err(err) => {
                GUARD_ACTIVE.store(false, Ordering::Release);
                return Err(AcpCancelError::SignalInstallFailed(err));
            }
        };

        SIGINT_RECEIVED.store(false, Ordering::SeqCst);
        WAKE_WRITE_FD.store(write_fd, Ordering::SeqCst);

        // SAFETY: zero-initialized `libc::sigaction` filled with a valid `extern "C"` handler
        // and empty signal mask; `sigaction` atomically installs our handler and returns the old.
        let prev_action = unsafe {
            let mut sa: libc::sigaction = std::mem::zeroed();
            sa.sa_sigaction = handle_sigint as *const () as libc::sighandler_t;
            libc::sigemptyset(&mut sa.sa_mask);
            sa.sa_flags = 0; // Explicitly omit SA_RESTART so poll wakes promptly.
            let mut prev: libc::sigaction = std::mem::zeroed();
            if libc::sigaction(libc::SIGINT, &sa, &mut prev) != 0 {
                let err = std::io::Error::last_os_error();
                WAKE_WRITE_FD.store(-1, Ordering::SeqCst);
                let _ = libc::close(read_fd);
                let _ = libc::close(write_fd);
                GUARD_ACTIVE.store(false, Ordering::Release);
                return Err(AcpCancelError::SignalInstallFailed(err));
            }
            prev
        };

        Ok(Self {
            read_fd,
            write_fd,
            prev_action,
        })
    }

    pub fn wake_fd(&self) -> RawFd {
        self.read_fd
    }

    pub fn is_triggered(&self) -> bool {
        SIGINT_RECEIVED.load(Ordering::Acquire)
    }

    pub fn drain_wake_pipe(&self) {
        drain_fd_nonblocking(self.read_fd);
    }
}

impl Drop for SigintGuard {
    fn drop(&mut self) {
        WAKE_WRITE_FD.store(-1, Ordering::SeqCst);

        // Restore the previous SIGINT handler only while our installed handler still owns it.
        // SAFETY: querying and conditionally restoring `SIGINT` with a valid saved `sigaction`.
        unsafe {
            let mut current: libc::sigaction = std::mem::zeroed();
            if libc::sigaction(libc::SIGINT, std::ptr::null(), &mut current) == 0
                && current.sa_sigaction == handle_sigint as *const () as libc::sighandler_t
            {
                let _ = libc::sigaction(libc::SIGINT, &self.prev_action, std::ptr::null_mut());
            }
            let _ = libc::close(self.read_fd);
            let _ = libc::close(self.write_fd);
        }

        SIGINT_RECEIVED.store(false, Ordering::SeqCst);
        GUARD_ACTIVE.store(false, Ordering::Release);
    }
}

/// Deterministic local interrupt pipe for synthetic tests that want to trigger cancellation from
/// another thread without mutating the process-wide `SIGINT` handler.
pub struct ManualInterruptGuard {
    read_fd: RawFd,
    triggered: Arc<AtomicBool>,
}

/// Thread-safe handle paired with [`ManualInterruptGuard`] to trigger a guarded local interrupt.
#[derive(Clone)]
pub struct ManualInterruptTrigger {
    write_fd: Arc<OwnedFdGuard>,
    triggered: Arc<AtomicBool>,
}

struct OwnedFdGuard(RawFd);

impl Drop for OwnedFdGuard {
    fn drop(&mut self) {
        // SAFETY: `self.0` is an owned pipe fd created by `create_nonblocking_cloexec_pipe`.
        unsafe {
            let _ = libc::close(self.0);
        }
    }
}

impl ManualInterruptGuard {
    pub fn pair() -> Result<(Self, ManualInterruptTrigger), AcpCancelError> {
        let (read_fd, write_fd) =
            create_nonblocking_cloexec_pipe().map_err(AcpCancelError::SignalInstallFailed)?;
        let triggered = Arc::new(AtomicBool::new(false));
        Ok((
            Self {
                read_fd,
                triggered: Arc::clone(&triggered),
            },
            ManualInterruptTrigger {
                write_fd: Arc::new(OwnedFdGuard(write_fd)),
                triggered,
            },
        ))
    }

    pub fn wake_fd(&self) -> RawFd {
        self.read_fd
    }

    pub fn is_triggered(&self) -> bool {
        self.triggered.load(Ordering::Acquire)
    }

    pub fn drain_wake_pipe(&self) {
        drain_fd_nonblocking(self.read_fd);
    }
}

impl Drop for ManualInterruptGuard {
    fn drop(&mut self) {
        // SAFETY: `self.read_fd` is owned exclusively by this guard.
        unsafe {
            let _ = libc::close(self.read_fd);
        }
    }
}

impl ManualInterruptTrigger {
    pub fn trigger(&self) {
        self.triggered.store(true, Ordering::SeqCst);
        let byte: u8 = 1;
        // SAFETY: non-blocking 1-byte write to owned wake pipe.
        unsafe {
            let _ = libc::write(
                self.write_fd.0,
                (&byte as *const u8).cast::<libc::c_void>(),
                1,
            );
        }
    }
}

/// How the server confirmed an ACP cancellation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CancelConfirmation {
    /// Server returned `session/prompt` result with `stopReason == "cancelled"`.
    StopReasonCancelled,
    /// Server returned JSON-RPC error `-32800` (request cancelled) for `session/prompt`.
    RpcRequestCancelled { code: i64, message: String },
}

/// Truthful disposition of guarded cancellation for a `session/prompt` turn.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CancelDisposition {
    /// No local interrupt occurred; the turn completed without sending `session/cancel`.
    NotRequested,
    /// Local interrupt dispatched `session/cancel` and the server confirmed cancellation.
    ConfirmedCancelled { confirmation: CancelConfirmation },
    /// Local interrupt dispatched `session/cancel`, but the server completed the turn before
    /// cancellation took effect.
    RacedWithCompletion { stop_reason: StopReason },
}

/// Structured result of an interruptible `session/prompt` on our own ACP connection.
#[derive(Debug, Clone, PartialEq)]
pub struct GuardedPromptReport {
    pub session_id: String,
    pub turn: TurnSummary,
    pub cancel_sent: bool,
    pub cancel_confirmed: bool,
    pub disposition: CancelDisposition,
    pub verification_scope: &'static str,
}

impl GuardedPromptReport {
    pub fn is_cancelled(&self) -> bool {
        self.cancel_confirmed
    }

    pub fn stop_reason_str(&self) -> Option<&str> {
        match &self.turn.outcome {
            Some(TurnOutcome::Completed(resp)) => Some(resp.stop_reason.as_str()),
            Some(TurnOutcome::Cancelled { .. }) => Some("cancelled"),
            _ => None,
        }
    }

    pub fn to_cli_json(&self) -> Value {
        json!({
            "session_id": self.session_id,
            "text": self.turn.live.agent_text,
            "stop_reason": self.stop_reason_str().unwrap_or("unknown"),
            "cancel_sent": self.cancel_sent,
            "cancel_confirmed": self.cancel_confirmed,
        })
    }
}

/// Execute `session/prompt` on our own ACP connection with a local `SIGINT` guard.
///
/// If `SIGINT` arrives while `session/prompt` is in flight, dispatches a single `session/cancel`
/// notification for `request.session_id` over our own connection and waits up to
/// `config.cancel_grace` for server confirmation. Fails closed if cancellation cannot be
/// confirmed.
pub fn prompt_with_sigint_cancel(
    runtime: &mut AcpSessionRuntime,
    request: &PromptRequest,
    config: CancelConfig,
) -> Result<GuardedPromptReport, AcpCancelError> {
    config.validate()?;
    let cancel_notification = CancelNotification::new(&request.session_id)?;
    let guard = SigintGuard::install()?;
    if guard.is_triggered() {
        return Err(AcpCancelError::AbortedBeforePrompt {
            session_id: request.session_id.clone(),
        });
    }
    execute_guarded_prompt(
        runtime,
        request,
        &cancel_notification,
        config,
        guard.wake_fd(),
        || {
            if guard.is_triggered() {
                guard.drain_wake_pipe();
                true
            } else {
                false
            }
        },
    )
}

/// Execute `session/prompt` on our own ACP connection with an injectable [`ManualInterruptGuard`].
///
/// Uses the exact same guarded cancellation state machine and fail-closed verification logic as
/// [`prompt_with_sigint_cancel`], without modifying the process-wide `SIGINT` disposition.
pub fn prompt_with_manual_cancel(
    runtime: &mut AcpSessionRuntime,
    request: &PromptRequest,
    guard: &ManualInterruptGuard,
    config: CancelConfig,
) -> Result<GuardedPromptReport, AcpCancelError> {
    config.validate()?;
    let cancel_notification = CancelNotification::new(&request.session_id)?;
    if guard.is_triggered() {
        return Err(AcpCancelError::AbortedBeforePrompt {
            session_id: request.session_id.clone(),
        });
    }
    execute_guarded_prompt(
        runtime,
        request,
        &cancel_notification,
        config,
        guard.wake_fd(),
        || {
            if guard.is_triggered() {
                guard.drain_wake_pipe();
                true
            } else {
                false
            }
        },
    )
}

fn execute_guarded_prompt<F>(
    runtime: &mut AcpSessionRuntime,
    request: &PromptRequest,
    cancel_notification: &CancelNotification,
    config: CancelConfig,
    wake_fd: RawFd,
    should_cancel: F,
) -> Result<GuardedPromptReport, AcpCancelError>
where
    F: FnMut() -> bool,
{
    let prompt_id = TurnRequestId::Integer(1);
    let mut aggregator = TurnAggregator::for_prompt(request.session_id.clone(), prompt_id.clone())?
        .with_limits(config.turn_limits);

    let client = runtime.client_mut();
    let _ = client.drain_notifications();
    let _ = client.take_dropped_notifications();
    let timeout = client.default_timeout();

    let interruptible = match client.request_interruptible(
        METHOD_SESSION_PROMPT,
        Some(request.to_params_json()),
        timeout,
        Some(wake_fd),
        METHOD_SESSION_CANCEL,
        Some(cancel_notification.to_params_json()),
        config.cancel_grace,
        should_cancel,
    ) {
        Ok(resp) => resp,
        Err(err) => {
            return Err(AcpCancelError::CancelSendFailed {
                session_id: request.session_id.clone(),
                source: err,
            });
        }
    };

    let dropped = client.take_dropped_notifications();
    if dropped > 0 {
        return Err(AcpRuntimeError::DroppedNotifications {
            operation: METHOD_SESSION_PROMPT,
            dropped,
        }
        .into());
    }

    // Buffered updates may finish the turn on an aggregation limit.
    if interruptible.cancel_sent {
        let _ = aggregator.request_cancel()?;
    }

    let notifications = client.drain_notifications();
    for notification in &notifications {
        let frame = notification_to_jsonrpc_frame(notification);
        aggregator.ingest_frame(&frame)?;
    }

    match interruptible.result {
        Ok(result) => {
            let response_frame = json!({
                "jsonrpc": JSONRPC_VERSION,
                "id": prompt_id.to_json(),
                "result": result,
            });
            aggregator.ingest_frame(&response_frame)?;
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
        }
        Err(RpcError::UnexpectedEof { .. }) => {
            if interruptible.cancel_sent {
                return Err(AcpCancelError::CancelUnconfirmed {
                    session_id: request.session_id.clone(),
                    reason: "ACP server closed stdout after session/cancel without a terminal response"
                        .into(),
                });
            }
            if aggregator.outcome().is_none() {
                aggregator.mark_eof()?;
            }
        }
        Err(other) => {
            if interruptible.cancel_sent {
                return Err(AcpCancelError::CancelUnconfirmed {
                    session_id: request.session_id.clone(),
                    reason: other.to_string(),
                });
            }
            return Err(AcpRuntimeError::Transport(other).into());
        }
    }

    let summary = aggregator.into_summary();
    let (cancel_confirmed, disposition) = match (&summary.outcome, interruptible.cancel_sent) {
        (
            Some(TurnOutcome::Cancelled {
                response,
                rpc_error,
                ..
            }),
            true,
        ) => {
            let confirmation = if response.is_some() {
                CancelConfirmation::StopReasonCancelled
            } else if let Some(err) = rpc_error {
                CancelConfirmation::RpcRequestCancelled {
                    code: err.code,
                    message: err.message.clone(),
                }
            } else {
                return Err(AcpCancelError::CancelUnconfirmed {
                    session_id: request.session_id.clone(),
                    reason: "cancelled outcome lacked confirmation payload".into(),
                });
            };
            (true, CancelDisposition::ConfirmedCancelled { confirmation })
        }
        (Some(TurnOutcome::Completed(resp)), true) => (
            false,
            CancelDisposition::RacedWithCompletion {
                stop_reason: resp.stop_reason.clone(),
            },
        ),
        (Some(TurnOutcome::Failed(failure)), true) => {
            return Err(AcpCancelError::CancelUnconfirmed {
                session_id: request.session_id.clone(),
                reason: format!("server returned terminal failure after session/cancel: {failure:?}"),
            });
        }
        (None, true) => {
            return Err(AcpCancelError::CancelUnconfirmed {
                session_id: request.session_id.clone(),
                reason: "no terminal outcome recorded after session/cancel".into(),
            });
        }
        (_, false) => (false, CancelDisposition::NotRequested),
    };

    Ok(GuardedPromptReport {
        session_id: request.session_id.clone(),
        turn: summary,
        cancel_sent: interruptible.cancel_sent,
        cancel_confirmed,
        disposition,
        verification_scope: VERIFICATION_SCOPE,
    })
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

fn create_nonblocking_cloexec_pipe() -> std::io::Result<(RawFd, RawFd)> {
    let mut fds = [-1 as libc::c_int; 2];
    // SAFETY: `fds` is a valid 2-element array for `pipe(2)`.
    if unsafe { libc::pipe(fds.as_mut_ptr()) } != 0 {
        return Err(std::io::Error::last_os_error());
    }
    for fd in fds {
        if let Err(err) = configure_pipe_fd(fd) {
            // SAFETY: closing newly created pipe fds on setup failure.
            unsafe {
                let _ = libc::close(fds[0]);
                let _ = libc::close(fds[1]);
            }
            return Err(err);
        }
    }
    Ok((fds[0], fds[1]))
}

fn configure_pipe_fd(fd: RawFd) -> std::io::Result<()> {
    // SAFETY: `fcntl` on valid owned pipe fd.
    unsafe {
        let fd_flags = libc::fcntl(fd, libc::F_GETFD);
        if fd_flags < 0 {
            return Err(std::io::Error::last_os_error());
        }
        if libc::fcntl(fd, libc::F_SETFD, fd_flags | libc::FD_CLOEXEC) < 0 {
            return Err(std::io::Error::last_os_error());
        }
        let fl_flags = libc::fcntl(fd, libc::F_GETFL);
        if fl_flags < 0 {
            return Err(std::io::Error::last_os_error());
        }
        if libc::fcntl(fd, libc::F_SETFL, fl_flags | libc::O_NONBLOCK) < 0 {
            return Err(std::io::Error::last_os_error());
        }
    }
    Ok(())
}

fn drain_fd_nonblocking(fd: RawFd) {
    let mut buf = [0u8; 64];
    loop {
        // SAFETY: reading from an owned non-blocking pipe fd into stack buffer.
        let n = unsafe { libc::read(fd, buf.as_mut_ptr().cast::<libc::c_void>(), buf.len()) };
        if n <= 0 {
            break;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cancel_config_rejects_zero_and_excessive_grace() {
        assert!(matches!(
            CancelConfig::from_grace_ms(0),
            Err(AcpCancelError::InvalidInput(_))
        ));
        assert!(matches!(
            CancelConfig::default().with_cancel_grace(MAX_CANCEL_GRACE + Duration::from_millis(1)),
            Err(AcpCancelError::InvalidInput(_))
        ));
        let ok = CancelConfig::from_grace_ms(250).expect("valid grace");
        assert_eq!(ok.cancel_grace, Duration::from_millis(250));
    }

    #[test]
    fn sigint_guard_rejects_concurrent_install_and_restores_on_drop() {
        let guard = SigintGuard::install().expect("first guard installs");
        assert!(matches!(
            SigintGuard::install(),
            Err(AcpCancelError::GuardAlreadyActive)
        ));
        drop(guard);
        let guard2 = SigintGuard::install().expect("reinstall after drop succeeds");
        drop(guard2);
    }
}
