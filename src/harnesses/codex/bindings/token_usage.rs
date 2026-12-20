//! Read-only bounded `thread/tokenUsage/updated` observation via an explicitly targeted local
//! Codex daemon socket (`0.179.0`).
//!
//! Reuses the shared bounded daemon observation loop in [`super::events`] (read-only `thread/read`
//! loaded preflight, passive `thread/resume` with `excludeTurns: true`, thread/turn filtering,
//! `until_turn_end` termination on `turn/completed`, passive abort on server requests, and
//! best-effort `thread/unsubscribe`), collecting only typed `thread/tokenUsage/updated` updates.

use crate::core::{Binding, Implementation, Output, Result, Target, contract::*};
use crate::harnesses::codex::bindings::events::{
    self, DAEMON_SHAPE, EventsError, INITIAL_STATUS_SHAPE, ObserveQuery, ObservedEvent,
    SUBSCRIPTION_SHAPE, StopReason,
};
use crate::harnesses::codex::bindings::status::ThreadStatus;
use crate::harnesses::codex::interfaces::daemon::DaemonClient;
use clap::{Arg, ArgMatches};
use serde_json::{Value, json};

pub const SELECTOR: &str = "session/token-usage";

const STRING_SHAPE: Shape = Shape::String;
const INTEGER_SHAPE: Shape = Shape::Integer;
const NULLABLE_STRING: Shape = Shape::Nullable(&STRING_SHAPE);
const NULLABLE_INTEGER: Shape = Shape::Nullable(&INTEGER_SHAPE);

const BREAKDOWN_SHAPE: Shape = Shape::Object(&[
    ("total_tokens", Shape::Integer),
    ("input_tokens", Shape::Integer),
    ("cached_input_tokens", Shape::Integer),
    ("cache_write_input_tokens", NULLABLE_INTEGER),
    ("output_tokens", Shape::Integer),
    ("reasoning_output_tokens", Shape::Integer),
]);

const UPDATE_SHAPE: Shape = Shape::Object(&[
    ("seq", Shape::Integer),
    ("method", Shape::String),
    ("thread_id", Shape::String),
    ("turn_id", Shape::String),
    ("total", BREAKDOWN_SHAPE),
    ("last", BREAKDOWN_SHAPE),
    ("model_context_window", NULLABLE_INTEGER),
    ("emitted_at_ms", NULLABLE_INTEGER),
    ("params", Shape::Any),
    ("notification", Shape::Any),
]);

const NULLABLE_UPDATE_SHAPE: Shape = Shape::Nullable(&UPDATE_SHAPE);
const UPDATES_ARRAY_SHAPE: Shape = Shape::Array(&UPDATE_SHAPE);

pub const RESPONSE_SHAPE: Shape = Shape::Object(&[
    ("thread_id", Shape::String),
    ("turn_filter", NULLABLE_STRING),
    ("until_turn_end", Shape::Boolean),
    ("limit", Shape::Integer),
    ("timeout_ms", Shape::Integer),
    ("initial_status", INITIAL_STATUS_SHAPE),
    ("subscription", SUBSCRIPTION_SHAPE),
    ("updates", UPDATES_ARRAY_SHAPE),
    ("latest", NULLABLE_UPDATE_SHAPE),
    ("observed_count", Shape::Integer),
    ("dropped_other_method_count", Shape::Integer),
    ("dropped_other_thread_count", Shape::Integer),
    ("dropped_other_turn_count", Shape::Integer),
    ("dropped_non_thread_count", Shape::Integer),
    ("stop_reason", Shape::String),
    ("truncated", Shape::Boolean),
    ("daemon", DAEMON_SHAPE),
]);

fn arguments() -> Vec<Arg> {
    events::base_arguments()
}

pub const THREAD_TOKEN_USAGE_UPDATED: Binding = Binding::new(
    "session.event.thread.token_usage.updated",
    "Observe bounded live thread/tokenUsage/updated notifications for one already-loaded thread on an explicitly targeted local daemon socket without cold-loading or mutating the thread",
    "app-server server->client thread/tokenUsage/updated (via thread/read + thread/resume(excludeTurns) + thread/unsubscribe) · app-server-protocol/src/protocol/common.rs#ServerNotification::ThreadTokenUsageUpdated",
    &Implementation {
        id: "daemon",
        mechanism: crate::core::Mechanism::UnixSocket,
        custom: false,
        target: Target::Socket(SELECTOR),
    },
)
.bind(Contract {
    path: "app-server session token-usage",
    args: arguments,
    effect: Effect::Observe,
    response: Response::Json(RESPONSE_SHAPE),
});

pub const BINDINGS: &[Binding] = &[THREAD_TOKEN_USAGE_UPDATED];

pub fn handles(selector: &str) -> bool {
    selector == SELECTOR
}

/// Typed `TokenUsageBreakdown` matching Codex `app-server-protocol` v2.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TokenUsageBreakdown {
    pub total_tokens: i64,
    pub input_tokens: i64,
    pub cached_input_tokens: i64,
    pub cache_write_input_tokens: Option<i64>,
    pub output_tokens: i64,
    pub reasoning_output_tokens: i64,
}

impl TokenUsageBreakdown {
    fn to_json(&self) -> Value {
        json!({
            "total_tokens": self.total_tokens,
            "input_tokens": self.input_tokens,
            "cached_input_tokens": self.cached_input_tokens,
            "cache_write_input_tokens": self.cache_write_input_tokens,
            "output_tokens": self.output_tokens,
            "reasoning_output_tokens": self.reasoning_output_tokens,
        })
    }
}

/// Single normalized `thread/tokenUsage/updated` notification scoped to the target thread.
#[derive(Debug, Clone, PartialEq)]
pub struct TokenUsageUpdate {
    pub seq: usize,
    pub thread_id: String,
    pub turn_id: String,
    pub total: TokenUsageBreakdown,
    pub last: TokenUsageBreakdown,
    pub model_context_window: Option<i64>,
    pub emitted_at_ms: Option<i64>,
    pub params: Value,
    pub notification: Value,
}

impl TokenUsageUpdate {
    fn to_json(&self) -> Value {
        json!({
            "seq": self.seq,
            "method": "thread/tokenUsage/updated",
            "thread_id": self.thread_id,
            "turn_id": self.turn_id,
            "total": self.total.to_json(),
            "last": self.last.to_json(),
            "model_context_window": self.model_context_window,
            "emitted_at_ms": self.emitted_at_ms,
            "params": self.params,
            "notification": self.notification,
        })
    }
}

/// Result of bounded live `thread/tokenUsage/updated` observation for one loaded thread.
#[derive(Debug, Clone, PartialEq)]
pub struct TokenUsageObservation {
    pub thread_id: String,
    pub turn_filter: Option<String>,
    pub until_turn_end: bool,
    pub limit: usize,
    pub timeout_ms: u64,
    pub initial_thread_status: ThreadStatus,
    pub initial_ephemeral: bool,
    pub unsubscribed: bool,
    pub updates: Vec<TokenUsageUpdate>,
    pub dropped_other_method_count: usize,
    pub dropped_other_thread_count: usize,
    pub dropped_other_turn_count: usize,
    pub dropped_non_thread_count: usize,
    pub stop_reason: StopReason,
    pub truncated: bool,
}

pub fn validate_args(selector: &str, matches: &ArgMatches) -> Result<()> {
    if selector != SELECTOR {
        return Err(format!("unsupported daemon token-usage selector `{selector}`").into());
    }
    let _ = events::parse_query(matches)?;
    Ok(())
}

/// Observe bounded live `thread/tokenUsage/updated` notifications for one already-loaded thread.
pub fn observe_token_usage(
    client: &mut DaemonClient,
    query: &ObserveQuery,
) -> std::result::Result<TokenUsageObservation, EventsError> {
    let observed = events::observe_thread_notifications(client, query, |seq, event| {
        if event.method != "thread/tokenUsage/updated" {
            return None;
        }
        Some(parse_token_usage_event(seq, event))
    })?;
    let updates: Vec<TokenUsageUpdate> = observed
        .items
        .into_iter()
        .collect::<std::result::Result<Vec<_>, _>>()?;

    Ok(TokenUsageObservation {
        thread_id: query.thread_id.clone(),
        turn_filter: query.turn_id.clone(),
        until_turn_end: query.until_turn_end,
        limit: query.limit,
        timeout_ms: query.timeout_ms,
        initial_thread_status: observed.initial_thread_status,
        initial_ephemeral: observed.initial_ephemeral,
        unsubscribed: observed.unsubscribed,
        updates,
        dropped_other_method_count: observed.dropped_non_matching_count,
        dropped_other_thread_count: observed.dropped_other_thread_count,
        dropped_other_turn_count: observed.dropped_other_turn_count,
        dropped_non_thread_count: observed.dropped_non_thread_count,
        stop_reason: observed.stop_reason,
        truncated: observed.truncated,
    })
}

pub fn execute(client: &mut DaemonClient, selector: &str, matches: &ArgMatches) -> Result<Output> {
    if selector != SELECTOR {
        return Err(format!("unsupported daemon token-usage selector `{selector}`").into());
    }
    let query = events::parse_query(matches)?;
    let observed = observe_token_usage(client, &query)?;
    let updates_json: Vec<Value> = observed
        .updates
        .iter()
        .map(TokenUsageUpdate::to_json)
        .collect();
    let latest_json = observed
        .updates
        .last()
        .map(TokenUsageUpdate::to_json)
        .unwrap_or(Value::Null);

    Ok(Output::Json(json!({
        "thread_id": observed.thread_id,
        "turn_filter": observed.turn_filter,
        "until_turn_end": observed.until_turn_end,
        "limit": observed.limit,
        "timeout_ms": observed.timeout_ms,
        "initial_status": events::initial_status_json(
            &observed.initial_thread_status,
            observed.initial_ephemeral,
        ),
        "subscription": events::subscription_json(observed.unsubscribed),
        "updates": updates_json,
        "latest": latest_json,
        "observed_count": observed.updates.len(),
        "dropped_other_method_count": observed.dropped_other_method_count,
        "dropped_other_thread_count": observed.dropped_other_thread_count,
        "dropped_other_turn_count": observed.dropped_other_turn_count,
        "dropped_non_thread_count": observed.dropped_non_thread_count,
        "stop_reason": observed.stop_reason.as_str(),
        "truncated": observed.truncated,
        "daemon": events::daemon_info_json(client),
    })))
}

fn parse_breakdown(
    value: &Value,
    field_name: &str,
) -> std::result::Result<TokenUsageBreakdown, EventsError> {
    let obj = value.as_object().ok_or_else(|| {
        EventsError::InvalidResponse(format!(
            "thread/tokenUsage/updated `tokenUsage.{field_name}` must be an object"
        ))
    })?;
    let req_i64 = |key: &str| -> std::result::Result<i64, EventsError> {
        obj.get(key).and_then(Value::as_i64).ok_or_else(|| {
            EventsError::InvalidResponse(format!(
                "thread/tokenUsage/updated `tokenUsage.{field_name}.{key}` must be an integer"
            ))
        })
    };
    let cache_write_input_tokens = match obj.get("cacheWriteInputTokens") {
        None => None,
        Some(v) => Some(v.as_i64().ok_or_else(|| {
            EventsError::InvalidResponse(format!(
                "thread/tokenUsage/updated `tokenUsage.{field_name}.cacheWriteInputTokens` must be an integer"
            ))
        })?),
    };
    Ok(TokenUsageBreakdown {
        total_tokens: req_i64("totalTokens")?,
        input_tokens: req_i64("inputTokens")?,
        cached_input_tokens: req_i64("cachedInputTokens")?,
        cache_write_input_tokens,
        output_tokens: req_i64("outputTokens")?,
        reasoning_output_tokens: req_i64("reasoningOutputTokens")?,
    })
}

fn parse_token_usage_event(
    seq: usize,
    event: &ObservedEvent,
) -> std::result::Result<TokenUsageUpdate, EventsError> {
    let params = event.params.as_object().ok_or_else(|| {
        EventsError::InvalidResponse("thread/tokenUsage/updated missing params object".into())
    })?;
    let turn_id = params
        .get("turnId")
        .and_then(Value::as_str)
        .ok_or_else(|| {
            EventsError::InvalidResponse("thread/tokenUsage/updated missing string `turnId`".into())
        })?
        .to_owned();
    let token_usage = params
        .get("tokenUsage")
        .and_then(Value::as_object)
        .ok_or_else(|| {
            EventsError::InvalidResponse(
                "thread/tokenUsage/updated missing `tokenUsage` object".into(),
            )
        })?;
    let total_val = token_usage.get("total").ok_or_else(|| {
        EventsError::InvalidResponse("thread/tokenUsage/updated missing `tokenUsage.total`".into())
    })?;
    let last_val = token_usage.get("last").ok_or_else(|| {
        EventsError::InvalidResponse("thread/tokenUsage/updated missing `tokenUsage.last`".into())
    })?;
    let total = parse_breakdown(total_val, "total")?;
    let last = parse_breakdown(last_val, "last")?;
    let model_context_window = match token_usage.get("modelContextWindow") {
        None | Some(Value::Null) => None,
        Some(v) => Some(v.as_i64().ok_or_else(|| {
            EventsError::InvalidResponse(
                "thread/tokenUsage/updated `tokenUsage.modelContextWindow` must be an integer or null"
                    .into(),
            )
        })?),
    };

    Ok(TokenUsageUpdate {
        seq,
        thread_id: event.thread_id.clone(),
        turn_id,
        total,
        last,
        model_context_window,
        emitted_at_ms: event.emitted_at_ms,
        params: event.params.clone(),
        notification: event.notification.clone(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn operation_contract_matches_expected_token_usage_shape() {
        assert_eq!(
            THREAD_TOKEN_USAGE_UPDATED.name,
            "session.event.thread.token_usage.updated"
        );
        let contract = THREAD_TOKEN_USAGE_UPDATED.contract.unwrap();
        assert_eq!(contract.path, "app-server session token-usage");
        assert!(matches!(contract.effect, Effect::Observe));
        assert!(handles(SELECTOR));
        assert!(!handles("turn/events"));
    }

    #[test]
    fn parses_valid_and_rejects_malformed_token_usage_events() {
        let event = ObservedEvent {
            seq: 0,
            method: "thread/tokenUsage/updated".into(),
            kind: "token_usage_updated",
            thread_id: "thr-1".into(),
            turn_id: Some("turn-7".into()),
            item_id: None,
            item_type: None,
            status: None,
            delta: None,
            emitted_at_ms: Some(1_797_805_843_406),
            params: json!({
                "threadId": "thr-1",
                "turnId": "turn-7",
                "tokenUsage": {
                    "total": {
                        "totalTokens": 120,
                        "inputTokens": 80,
                        "cachedInputTokens": 20,
                        "cacheWriteInputTokens": 5,
                        "outputTokens": 40,
                        "reasoningOutputTokens": 10
                    },
                    "last": {
                        "totalTokens": 60,
                        "inputTokens": 40,
                        "cachedInputTokens": 10,
                        "outputTokens": 20,
                        "reasoningOutputTokens": 4
                    },
                    "modelContextWindow": 200000
                }
            }),
            notification: json!({
                "method": "thread/tokenUsage/updated",
                "emittedAtMs": 1_797_805_843_406i64,
                "params": {
                    "threadId": "thr-1",
                    "turnId": "turn-7"
                }
            }),
        };
        let parsed = parse_token_usage_event(1, &event).unwrap();
        assert_eq!(parsed.seq, 1);
        assert_eq!(parsed.thread_id, "thr-1");
        assert_eq!(parsed.turn_id, "turn-7");
        assert_eq!(parsed.total.total_tokens, 120);
        assert_eq!(parsed.total.cache_write_input_tokens, Some(5));
        assert_eq!(parsed.last.total_tokens, 60);
        assert_eq!(parsed.last.cache_write_input_tokens, None);
        assert_eq!(parsed.model_context_window, Some(200_000));
        assert_eq!(parsed.params, event.params);
        assert!(UPDATE_SHAPE.accepts(&parsed.to_json()));

        let missing_usage = ObservedEvent {
            params: json!({ "threadId": "thr-1", "turnId": "turn-7" }),
            ..event
        };
        assert!(parse_token_usage_event(1, &missing_usage).is_err());
    }
}
