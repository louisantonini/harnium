use crate::core::{Implementation, Operation, Output, Result, Target, contract::*};
use crate::harnesses::claude::interfaces::inspector::Inspector;
use clap::Arg;
use serde_json::{Value, json};

const ROUTES: &[Implementation] = &[Implementation {
    id: "inspector",
    interface: "Bun inspector over private Unix socket",
    custom: true,
    target: Target::Socket(include_str!("context.js")),
    tested: None,
}
.tested_on(
    "2.1.332",
    "tests/claude_context.py",
    "opt-in interactive TUI read-only runtime context usage inspection",
)];

const OBSERVED_USAGE_SHAPE: Shape = Shape::Object(&[
    ("message_id", Shape::Nullable(&Shape::String)),
    ("model", Shape::Nullable(&Shape::String)),
    ("input_tokens", Shape::Integer),
    ("cache_creation_input_tokens", Shape::Integer),
    ("cache_read_input_tokens", Shape::Integer),
    ("output_tokens", Shape::Integer),
    ("total_tokens", Shape::Integer),
]);

const COMPACTION_SHAPE: Shape = Shape::Object(&[
    ("compacted", Shape::Boolean),
    ("compaction_count", Shape::Integer),
    ("microcompaction_count", Shape::Integer),
    ("pending_post_compaction", Shape::Boolean),
    ("idle_compacting", Shape::Boolean),
    ("last_trigger", Shape::Nullable(&Shape::String)),
    ("pre_tokens", Shape::Nullable(&Shape::Integer)),
    ("post_tokens_estimate", Shape::Nullable(&Shape::Integer)),
]);

pub const SHAPE: Shape = Shape::Object(&[
    ("token_status", Shape::String),
    ("context_tokens", Shape::Nullable(&Shape::Integer)),
    ("estimated_context_tokens", Shape::Nullable(&Shape::Integer)),
    ("observed_usage", Shape::Nullable(&OBSERVED_USAGE_SHAPE)),
    ("model", Shape::Nullable(&Shape::String)),
    ("context_window", Shape::Nullable(&Shape::Integer)),
    ("max_output_tokens", Shape::Nullable(&Shape::Integer)),
    ("context_window_source", Shape::String),
    ("auto_compact_window", Shape::Nullable(&Shape::Integer)),
    ("compaction", COMPACTION_SHAPE),
    ("turn_active", Shape::Boolean),
]);

fn target() -> Vec<Arg> {
    vec![
        option("socket", "PATH").required(true),
        option("instance", "ID"),
    ]
}

pub const INSPECT: Operation = Operation::new(
    "context.usage",
    "Read runtime context token usage, context window and compaction status without triggering token counting requests (experimental)",
    "Claude TUI · transcript.getSnapshot, session.requestJournal, session.costLedger.modelUsage and turn.getSnapshot",
    ROUTES,
)
.bind(Contract::read("runtime inspect context.usage", target, SHAPE));

pub fn handles(op: &Operation) -> bool {
    op.name == INSPECT.name
}

fn validate(value: Value) -> Result<Value> {
    if let Some(reason) = value["error"].as_str() {
        return Err(reason.to_owned().into());
    }
    if !SHAPE.accepts(&value) {
        return Err("unexpected live context usage payload".into());
    }

    let token_status = value["token_status"].as_str().unwrap_or("");
    let context_tokens = &value["context_tokens"];
    let estimated = &value["estimated_context_tokens"];
    let observed = &value["observed_usage"];
    match token_status {
        "observed" => {
            if !context_tokens.is_u64() || !estimated.is_null() || !observed.is_object() {
                return Err("inconsistent observed context token payload".into());
            }
            if observed["total_tokens"] != *context_tokens {
                return Err("observed context token total mismatch".into());
            }
        }
        "estimated" => {
            if !context_tokens.is_null() || !estimated.is_u64() || !observed.is_null() {
                return Err("inconsistent estimated context token payload".into());
            }
        }
        "unavailable" => {
            if !context_tokens.is_null() || !estimated.is_null() || !observed.is_null() {
                return Err("inconsistent unavailable context token payload".into());
            }
        }
        _ => return Err("unknown context token status".into()),
    }

    let cw_source = value["context_window_source"].as_str().unwrap_or("");
    let cw = &value["context_window"];
    match cw_source {
        "cost_ledger" if cw.as_u64().is_some_and(|n| n > 0) => {}
        "unavailable" if cw.is_null() => {}
        _ => return Err("inconsistent context window payload".into()),
    }

    let comp = &value["compaction"];
    let compacted = comp["compacted"].as_bool().unwrap_or(false);
    let count = comp["compaction_count"].as_u64().unwrap_or(0);
    if compacted != (count > 0) {
        return Err("inconsistent compaction status payload".into());
    }

    Ok(value)
}

pub fn execute(conn: &mut Inspector, script: &str) -> Result<Output> {
    let renderer = conn.renderer()?;
    let result = conn.call(
        "Runtime.callFunctionOn",
        json!({
            "objectId": renderer,
            "functionDeclaration": script,
            "returnByValue": true
        }),
    )?;
    validate(result["result"]["value"].clone()).map(Output::Json)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn base_unavailable() -> Value {
        json!({
            "token_status": "unavailable",
            "context_tokens": null,
            "estimated_context_tokens": null,
            "observed_usage": null,
            "model": null,
            "context_window": null,
            "max_output_tokens": null,
            "context_window_source": "unavailable",
            "auto_compact_window": null,
            "compaction": {
                "compacted": false,
                "compaction_count": 0,
                "microcompaction_count": 0,
                "pending_post_compaction": false,
                "idle_compacting": false,
                "last_trigger": null,
                "pre_tokens": null,
                "post_tokens_estimate": null,
            },
            "turn_active": false,
        })
    }

    #[test]
    fn contract_requires_socket_and_allows_optional_instance() {
        let parser = INSPECT.contract.unwrap().parser();
        assert!(
            parser
                .clone()
                .try_get_matches_from(["runtime inspect context.usage", "--socket", "/tmp/c.sock"])
                .is_ok()
        );
        assert!(
            parser
                .clone()
                .try_get_matches_from([
                    "runtime inspect context.usage",
                    "--socket",
                    "/tmp/c.sock",
                    "--instance",
                    "abc",
                ])
                .is_ok()
        );
        assert!(
            parser
                .try_get_matches_from(["runtime inspect context.usage"])
                .is_err()
        );
    }

    #[test]
    fn validates_unavailable_observed_and_estimated_payloads() {
        assert!(validate(base_unavailable()).is_ok());

        let observed = json!({
            "token_status": "observed",
            "context_tokens": 1570,
            "estimated_context_tokens": null,
            "observed_usage": {
                "message_id": "msg_1",
                "model": "claude-haiku-5-5",
                "input_tokens": 1010,
                "cache_creation_input_tokens": 202,
                "cache_read_input_tokens": 303,
                "output_tokens": 55,
                "total_tokens": 1570,
            },
            "model": "claude-haiku-5-5",
            "context_window": 1000000,
            "max_output_tokens": 128000,
            "context_window_source": "cost_ledger",
            "auto_compact_window": null,
            "compaction": {
                "compacted": false,
                "compaction_count": 0,
                "microcompaction_count": 0,
                "pending_post_compaction": false,
                "idle_compacting": false,
                "last_trigger": null,
                "pre_tokens": null,
                "post_tokens_estimate": null,
            },
            "turn_active": false,
        });
        assert!(validate(observed).is_ok());

        let estimated = json!({
            "token_status": "estimated",
            "context_tokens": null,
            "estimated_context_tokens": 2822,
            "observed_usage": null,
            "model": "claude-haiku-5-5",
            "context_window": 1000000,
            "max_output_tokens": 128000,
            "context_window_source": "cost_ledger",
            "auto_compact_window": null,
            "compaction": {
                "compacted": true,
                "compaction_count": 1,
                "microcompaction_count": 0,
                "pending_post_compaction": true,
                "idle_compacting": false,
                "last_trigger": "manual",
                "pre_tokens": 1570,
                "post_tokens_estimate": 2822,
            },
            "turn_active": false,
        });
        assert!(validate(estimated).is_ok());
    }

    #[test]
    fn rejects_error_conflated_or_inconsistent_payloads() {
        assert_eq!(
            validate(json!({"error": "ambiguous or missing interactive session state"}))
                .unwrap_err()
                .to_string(),
            "ambiguous or missing interactive session state"
        );
        assert!(validate(Value::Null).is_err());

        // Conflating observed and estimated
        let mut bad = base_unavailable();
        bad["token_status"] = json!("estimated");
        bad["context_tokens"] = json!(100);
        bad["estimated_context_tokens"] = json!(100);
        assert!(validate(bad).is_err());

        // Unavailable with non-null tokens
        let mut bad = base_unavailable();
        bad["context_tokens"] = json!(100);
        assert!(validate(bad).is_err());

        // Context window source mismatch
        let mut bad = base_unavailable();
        bad["context_window_source"] = json!("cost_ledger");
        assert!(validate(bad).is_err());

        // Compaction flag mismatch
        let mut bad = base_unavailable();
        bad["compaction"]["compacted"] = json!(true);
        assert!(validate(bad).is_err());
    }
}
