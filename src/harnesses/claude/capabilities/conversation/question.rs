use crate::core::{Implementation, Operation, Output, Result, Target, contract::*};
use crate::harnesses::claude::interfaces::inspector::Inspector;
use clap::{Arg, ArgMatches};
use serde_json::{Value, json};
use std::time::{Duration, Instant};

const ROUTES: &[Implementation] = &[Implementation {
    id: "inspector",
    interface: "Bun inspector over private Unix socket",
    custom: true,
    target: Target::Socket(include_str!("question.js")),
    tested: None,
}
.tested_on(
    "2.1.332",
    "tests/question.py",
    "pending AskUserQuestion clarification on a private inspector socket",
)];

const CHOICE_SHAPE: Shape = Shape::Object(&[
    ("value", Shape::String),
    ("label", Shape::String),
    ("description", Shape::String),
]);

const QUESTION_SHAPE: Shape = Shape::Object(&[
    ("request_id", Shape::String),
    ("prompt", Shape::String),
    ("header", Shape::String),
    ("multi_select", Shape::Boolean),
    ("question_index", Shape::Integer),
    ("question_count", Shape::Integer),
    ("ready", Shape::Boolean),
    ("choices", Shape::Array(&CHOICE_SHAPE)),
]);

const INSPECT_SHAPE: Shape = Shape::Object(&[
    ("pending", Shape::Boolean),
    ("question", Shape::Nullable(&QUESTION_SHAPE)),
]);

const ANSWER_SHAPE: Shape = Shape::Object(&[
    ("accepted", Shape::Boolean),
    ("request_id", Shape::String),
    ("prompt", Shape::String),
    ("choice", Shape::String),
]);

fn target() -> Vec<Arg> {
    vec![
        option("socket", "PATH").required(true),
        option("instance", "ID"),
    ]
}

pub const INSPECT: Operation = Operation::new(
    "question",
    "Inspect a pending AskUserQuestion clarification (experimental)",
    "Claude TUI · AskUserQuestion dialog payload and question state",
    ROUTES,
)
.bind(Contract::read("inspect question", target, INSPECT_SHAPE));

pub const ANSWER: Operation = Operation::new(
    "question.answer",
    "Answer a pending single-select AskUserQuestion clarification matching an exact prompt and valid choice",
    "Claude TUI · AskUserQuestion onAnswer",
    ROUTES,
)
.bind(Contract {
    path: "question answer",
    args: || {
        let mut args = target();
        args.extend([
            option("request-id", "ID").required(true),
            option("expect", "PROMPT").required(true),
            option("choice", "CHOICE").required(true),
        ]);
        args
    },
    effect: Effect::Submit,
    response: Response::Json(ANSWER_SHAPE),
});

fn validate_answer_inputs(expected: &str, choice: &str, request_id: &str) -> Result<()> {
    if request_id.trim().is_empty() || request_id.trim() != request_id {
        return Err("request-id must not be empty".into());
    }
    if expected.is_empty() {
        return Err("expected prompt must not be empty".into());
    }
    if choice.is_empty() || choice == "__other__" {
        return Err("choice must be a valid declared option".into());
    }
    Ok(())
}

fn checked(value: Value) -> Result<Value> {
    if let Some(reason) = value["error"].as_str() {
        return Err(reason.to_owned().into());
    }
    if !value.is_object() {
        return Err("unknown live question outcome".into());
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
        let value = invoke(conn, script, json!({"kind": "inspect"}))?;
        return Ok(Output::Json(value));
    }
    if op.name != ANSWER.name {
        return Err(format!("unsupported question operation {}", op.name).into());
    }
    let request_id = options
        .get_one::<String>("request-id")
        .ok_or("missing request-id")?;
    let expected = options
        .get_one::<String>("expect")
        .ok_or("missing expected prompt")?;
    let choice = options
        .get_one::<String>("choice")
        .ok_or("missing choice")?;
    validate_answer_inputs(expected, choice, request_id)?;

    let payload = json!({
        "kind": "answer",
        "request_id": request_id,
        "expected": expected,
        "choice": choice,
    });

    let reply = invoke(conn, script, payload)?;
    if reply["dispatched"] != true {
        return Err("answer outcome unknown, inspect before retrying".into());
    }
    let answered_id = reply["request_id"]
        .as_str()
        .ok_or("answer outcome unknown, inspect before retrying")?
        .to_owned();
    let prompt = reply["prompt"]
        .as_str()
        .ok_or("answer outcome unknown, inspect before retrying")?
        .to_owned();
    let chosen = reply["choice"]
        .as_str()
        .ok_or("answer outcome unknown, inspect before retrying")?
        .to_owned();

    let until = Instant::now() + Duration::from_millis(1500);
    loop {
        if let Ok(snapshot) = invoke(conn, script, json!({"kind": "inspect"})) {
            let cleared = snapshot["pending"] == false
                || snapshot["question"]["request_id"].as_str() != Some(answered_id.as_str());
            if cleared {
                return Ok(Output::Json(json!({
                    "accepted": true,
                    "request_id": answered_id,
                    "prompt": prompt,
                    "choice": chosen,
                })));
            }
        }
        if Instant::now() >= until {
            return Err("answer outcome unknown, inspect before retrying".into());
        }
        std::thread::sleep(Duration::from_millis(25));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rejects_invalid_answer_inputs() {
        assert!(validate_answer_inputs("", "Blue", "toolu_1").is_err());
        assert!(validate_answer_inputs("Pick one?", "", "toolu_1").is_err());
        assert!(validate_answer_inputs("Pick one?", "__other__", "toolu_1").is_err());
        assert!(validate_answer_inputs("Pick one?", "Blue", "").is_err());
        assert!(validate_answer_inputs("Pick one?", "Blue", " toolu_1").is_err());
        assert!(validate_answer_inputs("Pick one?", "Blue", "toolu_1").is_ok());
        let parser = ANSWER.contract.unwrap().parser();
        assert!(
            parser
                .clone()
                .try_get_matches_from([
                    "question answer",
                    "--socket",
                    "/tmp/s",
                    "--expect",
                    "Pick one?",
                    "--choice",
                    "Blue",
                ])
                .is_err()
        );
        assert!(
            parser
                .try_get_matches_from([
                    "question answer",
                    "--socket",
                    "/tmp/s",
                    "--request-id",
                    "toolu_1",
                    "--expect",
                    "Pick one?",
                    "--choice",
                    "Blue",
                ])
                .is_ok()
        );
    }

    #[test]
    fn response_shapes_accept_expected_payloads() {
        assert!(INSPECT_SHAPE.accepts(&json!({"pending": false, "question": null})));
        assert!(INSPECT_SHAPE.accepts(&json!({
            "pending": true,
            "question": {
                "request_id": "toolu_1",
                "prompt": "Which color?",
                "header": "Color",
                "multi_select": false,
                "question_index": 0,
                "question_count": 1,
                "ready": true,
                "choices": [
                    {"value": "Red", "label": "Red", "description": "Warm"}
                ]
            }
        })));
        assert!(!INSPECT_SHAPE.accepts(&json!({"pending": true})));
        assert!(ANSWER_SHAPE.accepts(&json!({
            "accepted": true,
            "request_id": "toolu_1",
            "prompt": "Which color?",
            "choice": "Red"
        })));
    }
}
