use crate::core::{Binding, Implementation, Output, Result, Target, contract::*};
use crate::harnesses::claude::interfaces::inspector::Inspector;
use clap::{Arg, ArgMatches};
use serde_json::{Value, json};

const IMPLEMENTATION: &Implementation = &Implementation {
    id: "inspector",
    mechanism: crate::core::Mechanism::UnixSocket,
    custom: true,
    target: Target::Socket(include_str!("agent_details.js")),
};

const STATUS_CHOICES: [&str; 8] = [
    "running",
    "completed",
    "failed",
    "error",
    "killed",
    "stopped",
    "cancelled",
    "pending",
];

const COUNTS_SHAPE: Shape = Shape::Object(&[
    ("running", Shape::Integer),
    ("completed", Shape::Integer),
    ("failed", Shape::Integer),
    ("stopped", Shape::Integer),
    ("other", Shape::Integer),
]);

const AGENT_SHAPE: Shape = Shape::Object(&[
    ("id", Shape::String),
    ("agent_id", Shape::Nullable(&Shape::String)),
    ("task_type", Shape::String),
    ("agent_type", Shape::Nullable(&Shape::String)),
    ("status", Shape::String),
    ("active", Shape::Boolean),
    ("background", Shape::Boolean),
    ("idle", Shape::Nullable(&Shape::Boolean)),
    ("notified", Shape::Nullable(&Shape::Boolean)),
    ("retrieved", Shape::Nullable(&Shape::Boolean)),
    ("finalizing", Shape::Nullable(&Shape::Boolean)),
    ("tool_use_id", Shape::Nullable(&Shape::String)),
    ("owner_agent_id", Shape::Nullable(&Shape::String)),
    ("parent_agent_id", Shape::Nullable(&Shape::String)),
    ("spawn_depth", Shape::Nullable(&Shape::Integer)),
    ("model", Shape::Nullable(&Shape::String)),
    ("started_at_ms", Shape::Nullable(&Shape::Integer)),
    ("ended_at_ms", Shape::Nullable(&Shape::Integer)),
    ("duration_ms", Shape::Nullable(&Shape::Integer)),
    ("tool_use_count", Shape::Nullable(&Shape::Integer)),
    ("token_count", Shape::Nullable(&Shape::Integer)),
]);

const INSPECT_SHAPE: Shape = Shape::Object(&[
    ("running", Shape::Integer),
    ("total", Shape::Integer),
    ("matched", Shape::Integer),
    ("counts", COUNTS_SHAPE),
    ("agents", Shape::Array(&AGENT_SHAPE)),
]);

fn inputs() -> Vec<Arg> {
    let mut args = crate::harnesses::claude::bindings::inspector_target();
    args.extend([
        option("id", "AGENT_ID").help(
            "Filter to a single subagent by ID (up to 128 chars: ASCII alphanumeric, _, -, :, .)",
        ),
        option("status", "STATUS")
            .value_parser(STATUS_CHOICES)
            .help("Filter subagents by lifecycle status"),
    ]);
    args
}

pub const INSPECT: Binding = Binding::new(
    "subagents.details",
    "Inspect interactive subagent identity and lifecycle state beyond counts without exposing prompts or transcripts (experimental)",
    "Claude TUI · store.getState().runningSubagents and tasks",
    IMPLEMENTATION,
)
.bind(Contract::read("runtime inspect subagents.details", inputs, INSPECT_SHAPE));

pub fn handles(op: &Binding) -> bool {
    op.name == INSPECT.name
}

pub fn validate_agent_id(raw: &str) -> Result<()> {
    if raw.is_empty() || raw.len() > 128 || raw.trim() != raw || raw.starts_with('-') {
        return Err("invalid subagent id".into());
    }
    if !raw
        .bytes()
        .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-' | b':' | b'.'))
    {
        return Err("invalid subagent id".into());
    }
    Ok(())
}

fn checked(value: Value) -> Result<Value> {
    if let Some(reason) = value["error"].as_str() {
        return Err(reason.to_owned().into());
    }
    if !value.is_object() {
        return Err("unknown live subagent details outcome".into());
    }
    Ok(value)
}

fn invoke(conn: &mut Inspector, script: &str, input: Value) -> Result<Value> {
    let renderer = conn.renderer()?;
    let result = conn.call(
        "Runtime.callFunctionOn",
        json!({
            "objectId": renderer,
            "functionDeclaration": script,
            "arguments": [{"value": input}],
            "returnByValue": true
        }),
    )?;
    checked(result["result"]["value"].clone())
}

pub fn execute(
    conn: &mut Inspector,
    op: &Binding,
    script: &str,
    options: &ArgMatches,
) -> Result<Output> {
    if op.name != INSPECT.name {
        return Err(format!("unsupported subagent details operation {}", op.name).into());
    }
    let id = match options.get_one::<String>("id") {
        Some(raw) => {
            validate_agent_id(raw)?;
            Some(raw.as_str())
        }
        None => None,
    };
    let status = options.get_one::<String>("status").map(String::as_str);

    invoke(
        conn,
        script,
        json!({
            "id": id,
            "status": status,
        }),
    )
    .map(Output::Json)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn validates_stable_agent_ids_and_rejects_malformed() {
        for ok in [
            "a059797720d668d72",
            "agent_1",
            "agent-123:sub.0",
            "391804e9-075c-46a0-ada6-2cb42065c24c",
        ] {
            assert!(validate_agent_id(ok).is_ok(), "{ok:?}");
        }
        let long = "a".repeat(129);
        for bad in [
            "", " ", " a059", "a059 ", "a059\n", "-a059", "agent 1", "agent/1", &long,
        ] {
            assert!(validate_agent_id(bad).is_err(), "{bad:?}");
        }
    }

    #[test]
    fn contract_enforces_socket_and_status_choices() {
        let parser = INSPECT.contract.unwrap().parser();
        assert!(
            parser
                .clone()
                .try_get_matches_from([
                    "runtime inspect subagents.details",
                    "--socket",
                    "/tmp/a.sock"
                ])
                .is_ok()
        );
        assert!(
            parser
                .clone()
                .try_get_matches_from([
                    "runtime inspect subagents.details",
                    "--socket",
                    "/tmp/a.sock",
                    "--id",
                    "a059797720d668d72",
                    "--status",
                    "completed",
                ])
                .is_ok()
        );
        assert!(
            parser
                .clone()
                .try_get_matches_from(["runtime inspect subagents.details"])
                .is_err()
        );
        assert!(
            parser
                .try_get_matches_from([
                    "runtime inspect subagents.details",
                    "--socket",
                    "/tmp/a.sock",
                    "--status",
                    "invalid-status",
                ])
                .is_err()
        );
    }

    #[test]
    fn shape_accepts_empty_and_populated_and_rejects_invalid() {
        assert!(INSPECT_SHAPE.accepts(&json!({
            "running": 0,
            "total": 0,
            "matched": 0,
            "counts": {
                "running": 0,
                "completed": 0,
                "failed": 0,
                "stopped": 0,
                "other": 0
            },
            "agents": []
        })));
        assert!(INSPECT_SHAPE.accepts(&json!({
            "running": 1,
            "total": 2,
            "matched": 1,
            "counts": {
                "running": 1,
                "completed": 1,
                "failed": 0,
                "stopped": 0,
                "other": 0
            },
            "agents": [{
                "id": "a059797720d668d72",
                "agent_id": "a059797720d668d72",
                "task_type": "local_agent",
                "agent_type": "Explore",
                "status": "running",
                "active": true,
                "background": true,
                "idle": false,
                "notified": false,
                "retrieved": false,
                "finalizing": null,
                "tool_use_id": "toolu_probe_1",
                "owner_agent_id": "391804e9-075c-46a0-ada6-2cb42065c24c",
                "parent_agent_id": null,
                "spawn_depth": 1,
                "model": "claude-opus-5-5",
                "started_at_ms": 1797710330502_i64,
                "ended_at_ms": null,
                "duration_ms": null,
                "tool_use_count": 0,
                "token_count": 0
            }]
        })));
        assert!(!INSPECT_SHAPE.accepts(&json!({
            "running": 0,
            "agents": []
        })));
        assert!(!AGENT_SHAPE.accepts(&json!({
            "id": 123,
            "status": "running"
        })));
    }

    #[test]
    fn checked_rejects_errors_and_non_objects() {
        assert_eq!(
            checked(json!({"error": "ambiguous or missing interactive session state"}))
                .unwrap_err()
                .to_string(),
            "ambiguous or missing interactive session state"
        );
        assert!(checked(Value::Null).is_err());
        assert!(checked(json!({"running": 0})).is_ok());
    }
}
