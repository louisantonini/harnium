//! Read-only bounded subagent lifecycle activity observation via an explicitly targeted local
//! Codex daemon socket (`0.179.0`).
//!
//! Reuses the live daemon observation path in [`super::super::events`] (`thread/read` loaded
//! preflight, passive `thread/resume` with `excludeTurns: true`, passive abort on server requests,
//! and best-effort `thread/unsubscribe`) and filters strictly to `item/started` and
//! `item/completed` notifications carrying `item.type == "subAgentActivity"`.

use crate::core::{Implementation, Output, Result, Target, contract::*};
use crate::harnesses::codex::bindings::events::{
    self, EventsError, ObserveQuery, ObservedEvent, StopReason,
};
use crate::harnesses::codex::bindings::status::ThreadStatus;
use crate::harnesses::codex::interfaces::daemon::DaemonClient;
use clap::{Arg, ArgMatches};
use serde_json::{Value, json};

pub const SELECTOR: &str = "subagents/activity";

const STRING_SHAPE: Shape = Shape::String;
const INTEGER_SHAPE: Shape = Shape::Integer;
const NULLABLE_STRING: Shape = Shape::Nullable(&STRING_SHAPE);
const NULLABLE_INTEGER: Shape = Shape::Nullable(&INTEGER_SHAPE);

const ACTIVITY_SHAPE: Shape = Shape::Object(&[
    ("seq", Shape::Integer),
    ("method", Shape::String),
    ("phase", Shape::String),
    ("thread_id", Shape::String),
    ("turn_id", NULLABLE_STRING),
    ("item_id", Shape::String),
    ("kind", Shape::String),
    ("agent_thread_id", Shape::String),
    ("agent_path", Shape::String),
    ("model", NULLABLE_STRING),
    ("reasoning_effort", NULLABLE_STRING),
    ("started_at_ms", NULLABLE_INTEGER),
    ("completed_at_ms", NULLABLE_INTEGER),
    ("emitted_at_ms", NULLABLE_INTEGER),
    ("params", Shape::Any),
    ("notification", Shape::Any),
]);

const ACTIVITIES_ARRAY_SHAPE: Shape = Shape::Array(&ACTIVITY_SHAPE);

pub const RESPONSE_SHAPE: Shape = Shape::Object(&[
    ("thread_id", Shape::String),
    ("turn_filter", NULLABLE_STRING),
    ("agent_filter", NULLABLE_STRING),
    ("kind_filter", NULLABLE_STRING),
    ("until_turn_end", Shape::Boolean),
    ("limit", Shape::Integer),
    ("timeout_ms", Shape::Integer),
    ("initial_status", events::INITIAL_STATUS_SHAPE),
    ("subscription", events::SUBSCRIPTION_SHAPE),
    ("activities", ACTIVITIES_ARRAY_SHAPE),
    ("observed_count", Shape::Integer),
    ("dropped_other_thread_count", Shape::Integer),
    ("dropped_other_turn_count", Shape::Integer),
    ("dropped_non_thread_count", Shape::Integer),
    ("dropped_non_activity_count", Shape::Integer),
    ("dropped_filtered_activity_count", Shape::Integer),
    ("stop_reason", Shape::String),
    ("truncated", Shape::Boolean),
    ("daemon", events::DAEMON_SHAPE),
]);

pub const DAEMON_ACTIVITY: &Implementation = &Implementation {
    id: "daemon",
    mechanism: crate::core::Mechanism::UnixSocket,
    custom: false,
    target: Target::Socket(SELECTOR),
};

pub fn args() -> Vec<Arg> {
    let mut args = events::base_arguments();
    args.push(
        option("agent", "AGENT_THREAD_ID")
            .help("Filter activities to a specific subagent thread ID"),
    );
    args.push(
        option("kind", "KIND")
            .help("Filter activities by lifecycle kind (`started`, `interacted`, `interrupted`, or `completed`)"),
    );
    args
}

pub fn handles(selector: &str) -> bool {
    selector == SELECTOR
}

/// Supported Codex `SubAgentActivityKind` values (`0.179.0`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ActivityKind {
    Started,
    Interacted,
    Interrupted,
    Completed,
}

impl ActivityKind {
    pub fn parse(raw: &str) -> Option<Self> {
        match raw {
            "started" => Some(Self::Started),
            "interacted" => Some(Self::Interacted),
            "interrupted" => Some(Self::Interrupted),
            "completed" => Some(Self::Completed),
            _ => None,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Started => "started",
            Self::Interacted => "interacted",
            Self::Interrupted => "interrupted",
            Self::Completed => "completed",
        }
    }
}

/// Validated bounded subagent activity observation parameters.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ActivityQuery {
    pub observe: ObserveQuery,
    pub agent_thread_id: Option<String>,
    pub kind: Option<ActivityKind>,
}

/// Single normalized `subAgentActivity` item notification scoped to the target thread.
#[derive(Debug, Clone, PartialEq)]
pub struct ObservedSubAgentActivity {
    pub seq: usize,
    pub method: String,
    pub phase: &'static str,
    pub thread_id: String,
    pub turn_id: Option<String>,
    pub item_id: String,
    pub kind: ActivityKind,
    pub agent_thread_id: String,
    pub agent_path: String,
    pub model: Option<String>,
    pub reasoning_effort: Option<String>,
    pub started_at_ms: Option<i64>,
    pub completed_at_ms: Option<i64>,
    pub emitted_at_ms: Option<i64>,
    pub params: Value,
    pub notification: Value,
}

impl ObservedSubAgentActivity {
    fn to_json(&self) -> Value {
        json!({
            "seq": self.seq,
            "method": self.method,
            "phase": self.phase,
            "thread_id": self.thread_id,
            "turn_id": self.turn_id,
            "item_id": self.item_id,
            "kind": self.kind.as_str(),
            "agent_thread_id": self.agent_thread_id,
            "agent_path": self.agent_path,
            "model": self.model,
            "reasoning_effort": self.reasoning_effort,
            "started_at_ms": self.started_at_ms,
            "completed_at_ms": self.completed_at_ms,
            "emitted_at_ms": self.emitted_at_ms,
            "params": self.params,
            "notification": self.notification,
        })
    }
}

/// Result of bounded live subagent activity observation for one loaded thread.
#[derive(Debug, Clone, PartialEq)]
pub struct SubAgentActivityObservation {
    pub thread_id: String,
    pub turn_filter: Option<String>,
    pub agent_filter: Option<String>,
    pub kind_filter: Option<ActivityKind>,
    pub until_turn_end: bool,
    pub limit: usize,
    pub timeout_ms: u64,
    pub initial_thread_status: ThreadStatus,
    pub initial_ephemeral: bool,
    pub unsubscribed: bool,
    pub activities: Vec<ObservedSubAgentActivity>,
    pub dropped_other_thread_count: usize,
    pub dropped_other_turn_count: usize,
    pub dropped_non_thread_count: usize,
    pub dropped_non_activity_count: usize,
    pub dropped_filtered_activity_count: usize,
    pub stop_reason: StopReason,
    pub truncated: bool,
}

pub fn parse_query(matches: &ArgMatches) -> std::result::Result<ActivityQuery, EventsError> {
    let observe = events::parse_query(matches)?;
    let agent_thread_id = match matches.get_one::<String>("agent") {
        Some(raw) => Some(events::validate_identifier("--agent", raw)?.to_owned()),
        None => None,
    };
    let kind = match matches.get_one::<String>("kind") {
        Some(raw) => Some(ActivityKind::parse(raw).ok_or_else(|| {
            EventsError::InvalidArgument(format!(
                "invalid --kind `{raw}`: expected one of started, interacted, interrupted, completed"
            ))
        })?),
        None => None,
    };
    Ok(ActivityQuery {
        observe,
        agent_thread_id,
        kind,
    })
}

pub fn validate_args(selector: &str, matches: &ArgMatches) -> Result<()> {
    if selector != SELECTOR {
        return Err(format!("unsupported daemon subagent activity selector `{selector}`").into());
    }
    let _ = parse_query(matches)?;
    Ok(())
}

pub fn observe_subagent_activity(
    client: &mut DaemonClient,
    query: &ActivityQuery,
) -> std::result::Result<SubAgentActivityObservation, EventsError> {
    if let Some(agent_id) = query.agent_thread_id.as_deref() {
        let _ = events::validate_identifier("--agent", agent_id)?;
    }

    let mut dropped_filtered_activity_count = 0usize;
    let observed = events::observe_thread_notifications(client, &query.observe, |seq, event| {
        let activity = extract_subagent_activity(seq, event)?;
        if let Some(expected_agent) = query.agent_thread_id.as_deref()
            && activity.agent_thread_id != expected_agent
        {
            dropped_filtered_activity_count += 1;
            return None;
        }
        if let Some(expected_kind) = query.kind
            && activity.kind != expected_kind
        {
            dropped_filtered_activity_count += 1;
            return None;
        }
        Some(activity)
    })?;

    let dropped_non_activity_count = observed
        .dropped_non_matching_count
        .saturating_sub(dropped_filtered_activity_count);

    Ok(SubAgentActivityObservation {
        thread_id: query.observe.thread_id.clone(),
        turn_filter: query.observe.turn_id.clone(),
        agent_filter: query.agent_thread_id.clone(),
        kind_filter: query.kind,
        until_turn_end: query.observe.until_turn_end,
        limit: query.observe.limit,
        timeout_ms: query.observe.timeout_ms,
        initial_thread_status: observed.initial_thread_status,
        initial_ephemeral: observed.initial_ephemeral,
        unsubscribed: observed.unsubscribed,
        activities: observed.items,
        dropped_other_thread_count: observed.dropped_other_thread_count,
        dropped_other_turn_count: observed.dropped_other_turn_count,
        dropped_non_thread_count: observed.dropped_non_thread_count,
        dropped_non_activity_count,
        dropped_filtered_activity_count,
        stop_reason: observed.stop_reason,
        truncated: observed.truncated,
    })
}

pub fn execute(client: &mut DaemonClient, selector: &str, matches: &ArgMatches) -> Result<Output> {
    if selector != SELECTOR {
        return Err(format!("unsupported daemon subagent activity selector `{selector}`").into());
    }
    let query = parse_query(matches)?;
    let observed = observe_subagent_activity(client, &query)?;
    let activities_json: Vec<Value> = observed
        .activities
        .iter()
        .map(ObservedSubAgentActivity::to_json)
        .collect();

    Ok(Output::Json(json!({
        "thread_id": observed.thread_id,
        "turn_filter": observed.turn_filter,
        "agent_filter": observed.agent_filter,
        "kind_filter": observed.kind_filter.map(ActivityKind::as_str),
        "until_turn_end": observed.until_turn_end,
        "limit": observed.limit,
        "timeout_ms": observed.timeout_ms,
        "initial_status": events::initial_status_json(&observed.initial_thread_status, observed.initial_ephemeral),
        "subscription": events::subscription_json(observed.unsubscribed),
        "activities": activities_json,
        "observed_count": observed.activities.len(),
        "dropped_other_thread_count": observed.dropped_other_thread_count,
        "dropped_other_turn_count": observed.dropped_other_turn_count,
        "dropped_non_thread_count": observed.dropped_non_thread_count,
        "dropped_non_activity_count": observed.dropped_non_activity_count,
        "dropped_filtered_activity_count": observed.dropped_filtered_activity_count,
        "stop_reason": observed.stop_reason.as_str(),
        "truncated": observed.truncated,
        "daemon": events::daemon_info_json(client),
    })))
}

fn extract_subagent_activity(
    seq: usize,
    event: &ObservedEvent,
) -> Option<ObservedSubAgentActivity> {
    let phase = match event.method.as_str() {
        "item/started" => "started",
        "item/completed" => "completed",
        _ => return None,
    };

    let obj = event.params.as_object()?;
    let item = obj.get("item")?.as_object()?;
    if item.get("type").and_then(Value::as_str) != Some("subAgentActivity") {
        return None;
    }

    let item_id = item.get("id").and_then(Value::as_str)?.to_owned();
    let kind = item
        .get("kind")
        .and_then(Value::as_str)
        .and_then(ActivityKind::parse)?;
    let agent_thread_id = item
        .get("agentThreadId")
        .and_then(Value::as_str)?
        .to_owned();
    let agent_path = item.get("agentPath").and_then(Value::as_str)?.to_owned();
    let model = item
        .get("model")
        .and_then(Value::as_str)
        .map(ToOwned::to_owned);
    let reasoning_effort = item
        .get("reasoningEffort")
        .and_then(Value::as_str)
        .map(ToOwned::to_owned);
    let started_at_ms = obj
        .get("startedAtMs")
        .and_then(Value::as_i64)
        .or_else(|| item.get("startedAtMs").and_then(Value::as_i64));
    let completed_at_ms = obj
        .get("completedAtMs")
        .and_then(Value::as_i64)
        .or_else(|| item.get("completedAtMs").and_then(Value::as_i64));

    Some(ObservedSubAgentActivity {
        seq,
        method: event.method.clone(),
        phase,
        thread_id: event.thread_id.clone(),
        turn_id: event.turn_id.clone(),
        item_id,
        kind,
        agent_thread_id,
        agent_path,
        model,
        reasoning_effort,
        started_at_ms,
        completed_at_ms,
        emitted_at_ms: event.emitted_at_ms,
        params: event.params.clone(),
        notification: event.notification.clone(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::harnesses::codex::bindings::subagents;

    fn activity_op() -> &'static crate::core::Binding {
        subagents::BINDINGS
            .iter()
            .find(|op| op.name == "subagents.protocol.observe-activity")
            .expect("subagents.protocol.observe-activity registered")
    }

    #[test]
    fn operation_contract_matches_expected_subagents_activity_shape() {
        let op = activity_op();
        let contract = op.contract.expect("bound contract");
        assert_eq!(contract.path, "app-server subagents activity");
        assert!(matches!(contract.effect, Effect::Observe));
        assert!(handles(SELECTOR));
        assert!(!handles(events::SELECTOR));
    }

    #[test]
    fn argument_parsing_validates_agent_kind_and_base_bounds() {
        let cmd = activity_op().contract.unwrap().parser();

        let ok = cmd
            .clone()
            .try_get_matches_from([
                "app-server subagents activity",
                "--socket",
                "/tmp/d.sock",
                "--thread",
                "thr-parent",
                "--turn",
                "turn-1",
                "--agent",
                "thr-child",
                "--kind",
                "completed",
                "--limit",
                "10",
                "--timeout-ms",
                "2000",
                "--until-turn-end",
            ])
            .unwrap();
        let query = parse_query(&ok).unwrap();
        assert_eq!(query.observe.thread_id, "thr-parent");
        assert_eq!(query.observe.turn_id.as_deref(), Some("turn-1"));
        assert_eq!(query.agent_thread_id.as_deref(), Some("thr-child"));
        assert_eq!(query.kind, Some(ActivityKind::Completed));
        assert_eq!(query.observe.limit, 10);
        assert_eq!(query.observe.timeout_ms, 2000);
        assert!(query.observe.until_turn_end);

        for bad in [
            vec![
                "app-server subagents activity",
                "--socket",
                "/tmp/d.sock",
                "--thread",
                "thr-parent",
                "--agent",
                "",
            ],
            vec![
                "app-server subagents activity",
                "--socket",
                "/tmp/d.sock",
                "--thread",
                "thr-parent",
                "--agent",
                "bad id",
            ],
            vec![
                "app-server subagents activity",
                "--socket",
                "/tmp/d.sock",
                "--thread",
                "thr-parent",
                "--kind",
                "spawned",
            ],
            vec![
                "app-server subagents activity",
                "--socket",
                "/tmp/d.sock",
                "--thread",
                "thr-parent",
                "--limit",
                "0",
            ],
        ] {
            let matches = cmd.clone().try_get_matches_from(bad).unwrap();
            assert!(parse_query(&matches).is_err());
        }
    }

    #[test]
    fn extracts_only_subagent_activity_items_and_rejects_other_items() {
        let activity_event = ObservedEvent {
            seq: 0,
            method: "item/completed".into(),
            kind: "item_completed",
            thread_id: "thr-parent".into(),
            turn_id: Some("turn-1".into()),
            item_id: Some("act-1".into()),
            item_type: Some("subAgentActivity".into()),
            status: None,
            delta: None,
            emitted_at_ms: Some(1_700_000_000_125),
            params: json!({
                "threadId": "thr-parent",
                "turnId": "turn-1",
                "completedAtMs": 1700000000123i64,
                "item": {
                    "type": "subAgentActivity",
                    "id": "act-1",
                    "kind": "started",
                    "agentThreadId": "thr-child-1",
                    "agentPath": "/root/worker",
                    "model": "gpt-5.4",
                    "reasoningEffort": "medium",
                    "startedAtMs": 1700000000100i64,
                    "completedAtMs": 1700000000123i64
                }
            }),
            notification: json!({
                "method": "item/completed",
                "emittedAtMs": 1_700_000_000_125i64
            }),
        };
        let extracted = extract_subagent_activity(1, &activity_event).expect("activity extracted");
        assert_eq!(extracted.seq, 1);
        assert_eq!(extracted.phase, "completed");
        assert_eq!(extracted.kind, ActivityKind::Started);
        assert_eq!(extracted.agent_thread_id, "thr-child-1");
        assert_eq!(extracted.agent_path, "/root/worker");
        assert_eq!(extracted.model.as_deref(), Some("gpt-5.4"));
        assert_eq!(extracted.reasoning_effort.as_deref(), Some("medium"));
        assert_eq!(extracted.started_at_ms, Some(1700000000100));
        assert_eq!(extracted.completed_at_ms, Some(1700000000123));

        let collab_event = ObservedEvent {
            seq: 0,
            method: "item/completed".into(),
            kind: "item_completed",
            thread_id: "thr-parent".into(),
            turn_id: Some("turn-1".into()),
            item_id: Some("call-1".into()),
            item_type: Some("collabAgentToolCall".into()),
            status: None,
            delta: None,
            emitted_at_ms: None,
            params: json!({
                "threadId": "thr-parent",
                "turnId": "turn-1",
                "completedAtMs": 1700000000200i64,
                "item": {
                    "type": "collabAgentToolCall",
                    "id": "call-1",
                    "tool": "spawnAgent",
                    "status": "completed",
                    "senderThreadId": "thr-parent",
                    "receiverThreadIds": ["thr-child-1"],
                    "agentsStates": {}
                }
            }),
            notification: json!({ "method": "item/completed" }),
        };
        assert!(extract_subagent_activity(2, &collab_event).is_none());

        let turn_done = ObservedEvent {
            seq: 0,
            method: "turn/completed".into(),
            kind: "turn_completed",
            thread_id: "thr-parent".into(),
            turn_id: Some("turn-1".into()),
            item_id: None,
            item_type: None,
            status: Some("completed".into()),
            delta: None,
            emitted_at_ms: None,
            params: json!({
                "threadId": "thr-parent",
                "turn": { "id": "turn-1", "status": "completed", "items": [], "error": null }
            }),
            notification: json!({ "method": "turn/completed" }),
        };
        assert!(extract_subagent_activity(3, &turn_done).is_none());
    }
}
