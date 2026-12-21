use crate::core::{Binding, Implementation, Output, Result, Target, contract::*};
use crate::harnesses::claude::interfaces::inspector::Inspector;
use clap::{Arg, ArgMatches};
use serde_json::{Value, json};
use std::time::{Duration, Instant};

const IMPLEMENTATION: &Implementation = &Implementation {
    id: "inspector",
    mechanism: crate::core::Mechanism::UnixSocket,
    custom: true,
    target: Target::Socket(include_str!("approval.js")),
};

fn target() -> Vec<Arg> {
    crate::harnesses::claude::bindings::inspector_target()
}

const OPTION_SHAPE: Shape = Shape::Object(&[
    ("value", Shape::Nullable(&Shape::String)),
    ("label", Shape::Nullable(&Shape::String)),
    ("label_omitted", Shape::Boolean),
    ("description", Shape::Nullable(&Shape::String)),
    ("disabled", Shape::Boolean),
    ("option_type", Shape::Nullable(&Shape::String)),
    ("option", Shape::Nullable(&Shape::Any)),
    ("single_shot_decision", Shape::Nullable(&Shape::String)),
]);

const SELECTOR_SHAPE: Shape = Shape::Object(&[
    ("disabled", Shape::Boolean),
    ("in_text_input", Shape::Boolean),
    ("decline_value", Shape::Nullable(&Shape::String)),
]);

const PENDING_SHAPE: Shape = Shape::Object(&[
    ("id", Shape::String),
    ("tool", Shape::String),
    ("input", Shape::Any),
    ("title", Shape::Nullable(&Shape::String)),
    ("subtitle", Shape::Nullable(&Shape::String)),
    ("description", Shape::Nullable(&Shape::String)),
    ("message", Shape::Nullable(&Shape::String)),
    ("decisions", Shape::Array(&Shape::String)),
    ("options", Shape::Array(&OPTION_SHAPE)),
    ("selector", SELECTOR_SHAPE),
    ("permission_result", Shape::Nullable(&Shape::Object(&[]))),
    ("payload_extra", Shape::Object(&[])),
    ("omitted_fields", Shape::Array(&Shape::String)),
    ("ready", Shape::Boolean),
]);

const INSPECT_SHAPE: Shape = Shape::Object(&[("pending", Shape::Nullable(&PENDING_SHAPE))]);

pub const INSPECT: Binding = Binding::new(
    "approval",
    "Inspect a pending interactive tool permission prompt (experimental)",
    "Claude TUI · tool permission dialog payload and single-shot confirmation options",
    IMPLEMENTATION,
)
.bind(Contract::read(
    "runtime inspect approval",
    target,
    INSPECT_SHAPE,
));

pub const RESOLVE: Binding = Binding::new(
    "approval.resolve",
    "Resolve a pending interactive tool permission prompt once by exact request ID (allow or deny)",
    "Claude TUI · tool permission dialog single-shot onChange and wouldTakeAnswer",
    IMPLEMENTATION,
)
.bind(Contract {
    path: "runtime approval resolve",
    args: || {
        let mut args = target();
        args.extend([
            option("id", "REQUEST_ID")
                .required(true)
                .help("Exact pending permission prompt request ID (from `runtime inspect approval`)"),
            option("decision", "DECISION")
                .required(true)
                .value_parser(["allow", "deny"])
                .help("Single-shot resolution decision for the pending tool permission prompt"),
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

pub const BINDINGS: &[Binding] = &[INSPECT, RESOLVE];

pub fn handles(op: &Binding) -> bool {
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

fn checked_inspect(value: Value) -> Result<Value> {
    let value = checked(value)?;
    if !INSPECT_SHAPE.accepts(&value) {
        return Err("unexpected live approval payload".into());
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
    if op.name == INSPECT.name {
        return invoke(conn, script, json!({"kind": "inspect"}))
            .and_then(checked_inspect)
            .map(Output::Json);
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
        for rejected in [
            "allow-session",
            "always",
            "auto",
            "yes",
            "no",
            "",
            "yes-apply-suggestions",
            "yes-enable-auto-mode",
        ] {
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
    fn checked_inspect_validates_empty_and_rich_pending_payloads() {
        assert!(checked_inspect(json!({"error": "stale"})).is_err());
        assert!(checked_inspect(Value::Null).is_err());
        assert!(checked_inspect(json!({"pending": null})).is_ok());

        let bash_pending = json!({
            "pending": {
                "id": "toolu_bash_1",
                "tool": "Bash",
                "input": {"command": "touch /tmp/nope"},
                "title": null,
                "subtitle": null,
                "description": "Run shell command",
                "message": "Needs approval",
                "decisions": [],
                "options": [
                    {
                        "value": "yes",
                        "label": "Yes",
                        "label_omitted": false,
                        "description": null,
                        "disabled": false,
                        "option_type": null,
                        "option": null,
                        "single_shot_decision": null
                    },
                    {
                        "value": "yes-apply-suggestions",
                        "label": null,
                        "label_omitted": true,
                        "description": null,
                        "disabled": false,
                        "option_type": null,
                        "option": null,
                        "single_shot_decision": null
                    },
                    {
                        "value": "no",
                        "label": "No",
                        "label_omitted": false,
                        "description": null,
                        "disabled": false,
                        "option_type": null,
                        "option": null,
                        "single_shot_decision": null
                    }
                ],
                "selector": {
                    "disabled": false,
                    "in_text_input": false,
                    "decline_value": "no"
                },
                "permission_result": {
                    "behavior": "ask",
                    "message": "Needs approval",
                    "blockedPath": "/tmp/nope",
                    "suggestions": [{"type": "setMode", "mode": "acceptEdits", "destination": "session"}]
                },
                "payload_extra": {
                    "command": "touch /tmp/nope",
                    "showAlwaysAllow": true
                },
                "omitted_fields": ["options[1].label"],
                "ready": true
            }
        });
        assert!(checked_inspect(bash_pending).is_ok());
    }
}
