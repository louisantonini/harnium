//! Bounded live streaming of Antigravity ACP (`1.5.31`) assistant text chunks as they arrive
//! for a newly submitted `session/prompt` request, before turn completion.
//!
//! # Scope and verification boundary
//!
//! - Reuses the existing bounded ACP stdio JSON-RPC 2.0 transport (`interfaces::acp::AcpClient`)
//!   and typed turn payloads (`bindings::acp_turn`).
//! - Delivers each `session/update` (`agent_message_chunk` with `content.type == "text"`) scoped
//!   to the target `sessionId` directly to the caller's sink as it arrives, before `session/prompt`
//!   returns its terminal `stopReason`.
//! - Enforces explicit chunk count, UTF-8 byte, and wall-clock timeout bounds.
//! - Verification is bounded to synthetic ACP stdio mock processes only: no live Antigravity CLI
//!   process, no account/user session access, and no live TUI synchrony guarantee.

use serde_json::{Map, Value, json};
use std::fmt;
use std::time::Duration;

use super::acp_turn::{
    METHOD_SESSION_PROMPT, PromptRequest, PromptResponse, PromptUsage, StopReason, TurnError,
};
use super::super::interfaces::acp::{
    AcpClient, Error as TransportError, StreamControl, StreamRequestOutcome,
};

/// Truthful verification boundary for this module.
#[allow(dead_code)]
pub const VERIFICATION_SCOPE: &str = "synthetic ACP stdio mock process only (no live Antigravity CLI process, no account/user session access, no TUI synchrony guarantee)";

/// Default maximum emitted UTF-8 assistant text bytes per streamed prompt (16 MiB).
pub const DEFAULT_MAX_STREAM_TEXT_BYTES: usize = 16 * 1024 * 1024;

/// Default wall-clock timeout for a streamed `session/prompt` turn.
pub const DEFAULT_STREAM_TIMEOUT: Duration = Duration::from_secs(120);

/// Maximum allowed wall-clock timeout for a streamed `session/prompt` turn.
pub const MAX_STREAM_TIMEOUT: Duration = Duration::from_secs(600);

/// Resource bounds for a single live `session/prompt` text stream.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct StreamLimits {
    /// Optional cap on emitted assistant text chunks. When reached, streaming stops immediately
    /// without waiting for turn completion.
    pub max_chunks: Option<usize>,
    /// Maximum total UTF-8 bytes of emitted assistant text across all chunks.
    pub max_text_bytes: usize,
    /// Wall-clock deadline for the streamed `session/prompt` request.
    pub timeout: Duration,
}

impl Default for StreamLimits {
    fn default() -> Self {
        Self {
            max_chunks: None,
            max_text_bytes: DEFAULT_MAX_STREAM_TEXT_BYTES,
            timeout: DEFAULT_STREAM_TIMEOUT,
        }
    }
}

impl StreamLimits {
    pub fn validate(&self) -> Result<(), StreamError> {
        if self.max_chunks == Some(0) {
            return Err(StreamError::InvalidInput(
                "max_chunks must be greater than 0".into(),
            ));
        }
        if self.max_text_bytes == 0 {
            return Err(StreamError::InvalidInput(
                "max_text_bytes must be greater than 0".into(),
            ));
        }
        if self.timeout.is_zero() || self.timeout > MAX_STREAM_TIMEOUT {
            return Err(StreamError::InvalidInput(format!(
                "timeout must be between 1ms and {}ms",
                MAX_STREAM_TIMEOUT.as_millis()
            )));
        }
        Ok(())
    }
}

/// Reason a live text stream stopped before `session/prompt` returned a terminal response.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TruncationReason {
    MaxChunks,
    MaxBytes,
}

impl TruncationReason {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::MaxChunks => "max_chunks",
            Self::MaxBytes => "max_bytes",
        }
    }
}

/// Typed event emitted during live ACP assistant text streaming.
#[derive(Debug, Clone, PartialEq)]
pub enum StreamEvent {
    /// Live assistant text chunk received before turn completion.
    Chunk {
        session_id: String,
        seq: usize,
        text: String,
    },
    /// Terminal event emitted after `session/prompt` returns a valid response.
    Complete {
        session_id: String,
        stop_reason: StopReason,
        chunks: usize,
        bytes: usize,
        usage: Option<PromptUsage>,
        meta: Option<Map<String, Value>>,
    },
    /// Terminal event emitted when streaming stopped early due to a caller bound.
    Truncated {
        session_id: String,
        reason: TruncationReason,
        chunks: usize,
        bytes: usize,
    },
}

impl StreamEvent {
    pub fn to_json(&self) -> Value {
        match self {
            Self::Chunk {
                session_id,
                seq,
                text,
            } => json!({
                "event": "chunk",
                "session_id": session_id,
                "seq": seq,
                "text": text,
            }),
            Self::Complete {
                session_id,
                stop_reason,
                chunks,
                bytes,
                usage,
                meta,
            } => {
                let mut obj = json!({
                    "event": "complete",
                    "session_id": session_id,
                    "stop_reason": stop_reason.as_str(),
                    "chunks": chunks,
                    "bytes": bytes,
                });
                if let Some(usage) = usage {
                    obj["usage"] = usage.raw.clone();
                }
                if let Some(meta) = meta {
                    obj["meta"] = Value::Object(meta.clone());
                }
                obj
            }
            Self::Truncated {
                session_id,
                reason,
                chunks,
                bytes,
            } => json!({
                "event": "truncated",
                "session_id": session_id,
                "reason": reason.as_str(),
                "chunks": chunks,
                "bytes": bytes,
            }),
        }
    }
}

/// Terminal disposition of a completed [`stream_prompt_text`] call.
#[derive(Debug, Clone, PartialEq)]
pub enum StreamStatus {
    Completed(PromptResponse),
    Truncated(TruncationReason),
}

/// Summary returned after [`stream_prompt_text`] finishes.
#[derive(Debug, Clone, PartialEq)]
pub struct StreamSummary {
    pub session_id: String,
    pub emitted_chunks: usize,
    pub emitted_bytes: usize,
    pub ignored_foreign_session_updates: usize,
    pub ignored_non_text_updates: usize,
    pub status: StreamStatus,
}

/// Errors produced while validating or driving a live ACP text stream.
#[derive(Debug)]
pub enum StreamError {
    InvalidInput(String),
    Transport(TransportError),
    Protocol(TurnError),
    Sink(String),
}

impl fmt::Display for StreamError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidInput(msg) => write!(f, "invalid ACP stream input: {msg}"),
            Self::Transport(err) => write!(f, "ACP stream transport error: {err}"),
            Self::Protocol(err) => write!(f, "ACP stream protocol error: {err}"),
            Self::Sink(msg) => write!(f, "ACP stream sink error: {msg}"),
        }
    }
}

impl std::error::Error for StreamError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Transport(err) => Some(err),
            Self::Protocol(err) => Some(err),
            Self::InvalidInput(_) | Self::Sink(_) => None,
        }
    }
}

impl From<TransportError> for StreamError {
    fn from(err: TransportError) -> Self {
        Self::Transport(err)
    }
}

impl From<TurnError> for StreamError {
    fn from(err: TurnError) -> Self {
        Self::Protocol(err)
    }
}

/// Submit `session/prompt` over an existing [`AcpClient`] and stream assistant text chunks to
/// `on_event` immediately as `session/update` (`agent_message_chunk`) notifications arrive,
/// before the turn completes.
///
/// Any notifications buffered from earlier requests (such as `session/load`) are drained before
/// sending `session/prompt` so historical replay never leaks into the live stream. Updates for
/// other session IDs or non-text update kinds are ignored and counted in [`StreamSummary`].
pub fn stream_prompt_text<F>(
    client: &mut AcpClient,
    request: &PromptRequest,
    limits: StreamLimits,
    mut on_event: F,
) -> Result<StreamSummary, StreamError>
where
    F: FnMut(StreamEvent) -> Result<(), String>,
{
    limits.validate()?;
    if request.session_id.trim().is_empty() {
        return Err(StreamError::InvalidInput(
            "session_id must not be empty".into(),
        ));
    }
    if request.prompt.is_empty() {
        return Err(StreamError::InvalidInput(
            "prompt must contain at least one content block".into(),
        ));
    }

    // Isolate the live stream from any notifications left over from earlier RPC calls.
    let _ = client.drain_notifications();
    let _ = client.take_dropped_notifications();

    let session_id = request.session_id.clone();
    let mut emitted_chunks = 0usize;
    let mut emitted_bytes = 0usize;
    let mut ignored_foreign_session_updates = 0usize;
    let mut ignored_non_text_updates = 0usize;
    let mut truncation: Option<TruncationReason> = None;
    let mut sink_error: Option<String> = None;

    let outcome = client.request_streaming(
        METHOD_SESSION_PROMPT,
        Some(request.to_params_json()),
        limits.timeout,
        |notification| {
            let Some(update) = notification.as_session_update() else {
                ignored_non_text_updates += 1;
                return StreamControl::Continue;
            };
            if update.session_id.as_deref() != Some(session_id.as_str()) {
                ignored_foreign_session_updates += 1;
                return StreamControl::Continue;
            }
            let Some(text) = update.text_chunk() else {
                ignored_non_text_updates += 1;
                return StreamControl::Continue;
            };
            if text.is_empty() {
                ignored_non_text_updates += 1;
                return StreamControl::Continue;
            }

            let remaining = limits.max_text_bytes.saturating_sub(emitted_bytes);
            if remaining == 0 {
                truncation = Some(TruncationReason::MaxBytes);
                return StreamControl::Stop;
            }

            if text.len() > remaining {
                let prefix = truncate_utf8(text, remaining);
                if !prefix.is_empty() {
                    let seq = emitted_chunks + 1;
                    if let Err(err) = on_event(StreamEvent::Chunk {
                        session_id: session_id.clone(),
                        seq,
                        text: prefix.to_owned(),
                    }) {
                        sink_error = Some(err);
                        return StreamControl::Stop;
                    }
                    emitted_chunks = seq;
                    emitted_bytes += prefix.len();
                }
                truncation = Some(TruncationReason::MaxBytes);
                return StreamControl::Stop;
            }

            let seq = emitted_chunks + 1;
            if let Err(err) = on_event(StreamEvent::Chunk {
                session_id: session_id.clone(),
                seq,
                text: text.to_owned(),
            }) {
                sink_error = Some(err);
                return StreamControl::Stop;
            }
            emitted_chunks = seq;
            emitted_bytes += text.len();

            if limits
                .max_chunks
                .is_some_and(|max| emitted_chunks >= max)
            {
                truncation = Some(TruncationReason::MaxChunks);
                return StreamControl::Stop;
            }

            StreamControl::Continue
        },
    );

    if let Some(err) = sink_error {
        return Err(StreamError::Sink(err));
    }

    match outcome? {
        StreamRequestOutcome::Completed(raw_result) => {
            if let Some(echoed) = raw_result.get("sessionId").and_then(Value::as_str)
                && echoed != session_id
            {
                return Err(StreamError::Protocol(TurnError::MalformedFrame(format!(
                    "session/prompt response sessionId mismatch: expected `{session_id}`, got `{echoed}`"
                ))));
            }
            let response = PromptResponse::from_json(&raw_result)?;
            on_event(StreamEvent::Complete {
                session_id: session_id.clone(),
                stop_reason: response.stop_reason.clone(),
                chunks: emitted_chunks,
                bytes: emitted_bytes,
                usage: response.usage.clone(),
                meta: response.meta.clone(),
            })
            .map_err(StreamError::Sink)?;
            Ok(StreamSummary {
                session_id,
                emitted_chunks,
                emitted_bytes,
                ignored_foreign_session_updates,
                ignored_non_text_updates,
                status: StreamStatus::Completed(response),
            })
        }
        StreamRequestOutcome::StoppedEarly => {
            let reason = truncation.unwrap_or(TruncationReason::MaxChunks);
            on_event(StreamEvent::Truncated {
                session_id: session_id.clone(),
                reason,
                chunks: emitted_chunks,
                bytes: emitted_bytes,
            })
            .map_err(StreamError::Sink)?;
            Ok(StreamSummary {
                session_id,
                emitted_chunks,
                emitted_bytes,
                ignored_foreign_session_updates,
                ignored_non_text_updates,
                status: StreamStatus::Truncated(reason),
            })
        }
    }
}

fn truncate_utf8(s: &str, max_bytes: usize) -> &str {
    if s.len() <= max_bytes {
        return s;
    }
    let mut end = max_bytes;
    while end > 0 && !s.is_char_boundary(end) {
        end -= 1;
    }
    &s[..end]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn truncate_utf8_respects_char_boundaries() {
        let text = "aé🚀z"; // 'a' (1), 'é' (2), '🚀' (4), 'z' (1)
        assert_eq!(truncate_utf8(text, 0), "");
        assert_eq!(truncate_utf8(text, 1), "a");
        assert_eq!(truncate_utf8(text, 2), "a");
        assert_eq!(truncate_utf8(text, 3), "aé");
        assert_eq!(truncate_utf8(text, 6), "aé");
        assert_eq!(truncate_utf8(text, 7), "aé🚀");
        assert_eq!(truncate_utf8(text, 8), "aé🚀z");
        assert_eq!(truncate_utf8(text, 99), "aé🚀z");
    }

    #[test]
    fn stream_limits_reject_zero_and_excessive_values() {
        assert!(StreamLimits::default().validate().is_ok());
        assert!(
            StreamLimits {
                max_chunks: Some(0),
                ..StreamLimits::default()
            }
            .validate()
            .is_err()
        );
        assert!(
            StreamLimits {
                max_text_bytes: 0,
                ..StreamLimits::default()
            }
            .validate()
            .is_err()
        );
        assert!(
            StreamLimits {
                timeout: Duration::ZERO,
                ..StreamLimits::default()
            }
            .validate()
            .is_err()
        );
        assert!(
            StreamLimits {
                timeout: MAX_STREAM_TIMEOUT + Duration::from_secs(1),
                ..StreamLimits::default()
            }
            .validate()
            .is_err()
        );
    }
}
