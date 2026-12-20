use crate::core::{Implementation, Operation, Output, Result, Target, contract::*};
use crate::harnesses::claude::interfaces::inspector::Inspector;
use clap::{Arg, ArgMatches};
use serde_json::{Value, json};
use std::time::{Duration, Instant};

const ROUTES: &[Implementation] = &[Implementation {
    id: "inspector",
    interface: "Bun inspector over private Unix socket",
    custom: true,
    target: Target::Socket(include_str!("approval.js")),
    tested: None,
}
.tested_on(
    "2.1.332",
    "tests/approval.py",
    "interactive tool permission prompt on a private inspector socket",
)];

fn target() -> Vec<Arg> {
    vec![
        option("socket", "PATH").required(true),
        option("instance", "ID"),
    ]
}

const PENDING_SHAPE: Shape = Shape::Object(&[
    ("id", Shape::String),
    ("tool", Shape::String),
    ("input", Shape::Any),
    ("title", Shape::Nullable(&Shape::String)),
    ("subtitle", Shape::Nullable(&Shape::String)),
    ("description", Shape::Nullable(&Shape::String)),
    ("message", Shape::Nullable(&Shape::String)),
    ("decisions", Shape::Array(&Shape::String)),
    ("ready", Shape::Boolean),
]);

pub const INSPECT: Operation = Operation::new(
    "approval",
    "Inspect a pending interactive tool permission prompt (experimental)",
    "Claude TUI · tool permission dialog payload and single-shot confirmation options",
    ROUTES,
)
.bind(Contract::read(
    "runtime inspect approval",
    target,
    Shape::Object(&[("pending", Shape::Nullable(&PENDING_SHAPE))]),
));

pub const RESOLVE: Operation = Operation::new(
    "approval.resolve",
    "Resolve a pending interactive tool permission prompt once by exact request ID (allow or deny)",
    "Claude TUI · tool permission dialog single-shot onChange and wouldTakeAnswer",
    ROUTES,
)
.bind(Contract {
    path: "runtime approval resolve",
    args: || {
        let mut args = target();
        args.extend([
            option("id", "REQUEST_ID").required(true),
            option("decision", "DECISION")
                .required(true)
                .value_parser(["allow", "deny"]),
        ]);
        args
    },
    effect: Effect::Submit,
    response: Response::Json(Shape::Object(&[
        ("id", Shape::String),
        ("tool", Shape::String),
        ("decision", Shape::String),
        ("resolved", Shape::Boolean),
    ])),
});

pub const OPERATIONS: &[Operation] = &[INSPECT, RESOLVE];

pub fn handles(op: &Operation) -> bool {
    op.name == INSPECT.name || op.name == RESOLVE.name
}

fn checked(value: Value) -> Result<Value> {
    if let Some(reason) = value["error"].as_str() {
        return Err(reason.to_owned().into());
    }
    if !value.is_object() {
        return Err("unknown approval outcome".into());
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
    op: &Operation,
    script: &str,
    options: &ArgMatches,
) -> Result<Output> {
    if op.name == INSPECT.name {
        return invoke(conn, script, json!({"kind": "inspect"})).map(Output::Json);
    }
    if op.name != RESOLVE.name {
        return Err("unsupported approval operation".into());
    }
    let id = options
        .get_one::<String>("id")
        .ok_or("missing permission prompt id")?;
    if id.trim().is_empty() || id.trim() != id {
        return Err("invalid permission prompt id".into());
    }
    let decision = options
        .get_one::<String>("decision")
        .ok_or("missing permission decision")?;
    if decision != "allow" && decision != "deny" {
        return Err("decision must be allow or deny".into());
    }
    let reply = invoke(
        conn,
        script,
        json!({"kind": "resolve", "id": id, "decision": decision}),
    )?;
    if reply["resolved"] != true {
        return Err("permission decision unconfirmed, inspect before retrying".into());
    }
    let until = Instant::now() + Duration::from_secs(1);
    loop {
        if let Ok(snapshot) = invoke(conn, script, json!({"kind": "inspect"})) {
            let still_same = snapshot["pending"].is_object()
                && snapshot["pending"]["id"].as_str() == Some(id.as_str());
            if !still_same {
                return Ok(Output::Json(reply));
            }
        }
        if Instant::now() >= until {
            return Err("permission decision unconfirmed, inspect before retrying".into());
        }
        std::thread::sleep(Duration::from_millis(20));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resolve_contract_accepts_only_single_shot_decisions() {
        let parser = RESOLVE.contract.unwrap().parser();
        assert!(
            parser
                .clone()
                .try_get_matches_from([
                    "runtime approval resolve",
                    "--socket",
                    "/tmp/s",
                    "--id",
                    "toolu_1",
                    "--decision",
                    "allow",
                ])
                .is_ok()
        );
        assert!(
            parser
                .clone()
                .try_get_matches_from([
                    "runtime approval resolve",
                    "--socket",
                    "/tmp/s",
                    "--id",
                    "toolu_1",
                    "--decision",
                    "deny",
                ])
                .is_ok()
        );
        for rejected in ["allow-session", "always", "auto", "yes", "no", ""] {
            assert!(
                parser
                    .clone()
                    .try_get_matches_from([
                        "runtime approval resolve",
                        "--socket",
                        "/tmp/s",
                        "--id",
                        "toolu_1",
                        "--decision",
                        rejected,
                    ])
                    .is_err(),
                "decision {rejected:?} should be rejected"
            );
        }
        assert!(
            parser
                .clone()
                .try_get_matches_from([
                    "runtime approval resolve",
                    "--socket",
                    "/tmp/s",
                    "--decision",
                    "deny",
                ])
                .is_err()
        );
    }

    #[test]
    fn checked_rejects_errors_and_non_objects() {
        assert!(checked(json!({"error": "stale"})).is_err());
        assert!(checked(Value::Null).is_err());
        assert!(checked(json!({"pending": null})).is_ok());
    }
}
