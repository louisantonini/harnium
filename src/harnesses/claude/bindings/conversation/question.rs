use crate::core::{Binding, Implementation, Output, Result, Target, contract::*};
use crate::harnesses::claude::interfaces::inspector::Inspector;
use clap::{Arg, ArgAction, ArgMatches};
use serde_json::{Value, json};
use std::collections::HashSet;
use std::time::{Duration, Instant};

const IMPLEMENTATION: &Implementation = &Implementation {
    id: "inspector",
    mechanism: crate::core::Mechanism::UnixSocket,
    custom: true,
    target: Target::Socket(include_str!("question.js")),
};

const CHOICE_SHAPE: Shape = Shape::Object(&[
    ("value", Shape::String),
    ("label", Shape::String),
    ("description", Shape::String),
    ("disabled", Shape::Boolean),
    ("kind", Shape::String),
    ("selectable", Shape::Boolean),
    ("preview", Shape::Nullable(&Shape::String)),
]);

const QUESTION_ENTRY_SHAPE: Shape = Shape::Object(&[
    ("prompt", Shape::String),
    ("header", Shape::String),
    ("multi_select", Shape::Boolean),
    ("choices", Shape::Array(&CHOICE_SHAPE)),
]);

const QUESTION_SHAPE: Shape = Shape::Object(&[
    ("request_id", Shape::String),
    ("phase", Shape::String),
    ("prompt", Shape::Nullable(&Shape::String)),
    ("header", Shape::Nullable(&Shape::String)),
    ("multi_select", Shape::Nullable(&Shape::Boolean)),
    ("question_index", Shape::Integer),
    ("question_count", Shape::Integer),
    ("ready", Shape::Boolean),
    ("in_text_input", Shape::Boolean),
    ("selector_disabled", Shape::Boolean),
    ("all_questions_answered", Shape::Boolean),
    ("choices", Shape::Array(&CHOICE_SHAPE)),
    ("questions", Shape::Array(&QUESTION_ENTRY_SHAPE)),
    ("answers", Shape::Object(&[])),
    ("question_states", Shape::Object(&[])),
    ("asked", Shape::Nullable(&Shape::Array(&Shape::Any))),
    ("hide_submit_tab", Shape::Nullable(&Shape::Boolean)),
    ("hide_other_row", Shape::Nullable(&Shape::Boolean)),
    ("pasted_contents_count", Shape::Integer),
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

const ANSWER_MULTI_SHAPE: Shape = Shape::Object(&[
    ("accepted", Shape::Boolean),
    ("request_id", Shape::String),
    ("prompt", Shape::String),
    ("choices", Shape::Array(&Shape::String)),
]);

fn target() -> Vec<Arg> {
    crate::harnesses::claude::bindings::inspector_target()
}

fn request_id_arg() -> Arg {
    option("request-id", "ID")
        .required(true)
        .help("Pending AskUserQuestion request ID (from `runtime inspect question`)")
}

fn expect_prompt_arg() -> Arg {
    option("expect", "PROMPT")
        .required(true)
        .help("Exact pending question prompt text to guard against stale answers")
}

pub const INSPECT: Binding = Binding::new(
    "question",
    "Inspect a pending AskUserQuestion clarification (experimental)",
    "Claude TUI · AskUserQuestion dialog payload and question state",
    IMPLEMENTATION,
)
.bind(Contract::read(
    "runtime inspect question",
    target,
    INSPECT_SHAPE,
));

pub const ANSWER: Binding = Binding::new(
    "question.answer",
    "Answer a pending single-select AskUserQuestion clarification matching an exact prompt and valid choice",
    "Claude TUI · AskUserQuestion onAnswer",
    IMPLEMENTATION,
)
.bind(Contract {
    path: "runtime question answer",
    args: || {
        let mut args = target();
        args.extend([
            request_id_arg(),
            expect_prompt_arg(),
            option("choice", "CHOICE")
                .required(true)
                .help("Exact option value or label to select (from `runtime inspect question`)"),
        ]);
        args
    },
    effect: Effect::Submit,
    response: Response::Json(ANSWER_SHAPE),
});

pub const ANSWER_MULTI: Binding = Binding::new(
    "question.answer-multi",
    "Answer a pending single-question multi-select AskUserQuestion clarification matching an exact prompt and valid choices",
    "Claude TUI · AskUserQuestion onUpdateQuestionState, onAnswer, onSubmit and onFinalResponse",
    IMPLEMENTATION,
)
.bind(Contract {
    path: "runtime question answer-multi",
    args: || {
        let mut args = target();
        args.extend([
            request_id_arg(),
            expect_prompt_arg(),
            option("choice", "CHOICE")
                .required(true)
                .action(ArgAction::Append)
                .help("Option value or label to select; repeat --choice for multiple selections"),
        ]);
        args
    },
    effect: Effect::Submit,
    response: Response::Json(ANSWER_MULTI_SHAPE),
});

pub fn handles(op: &Binding) -> bool {
    op.name == INSPECT.name || op.name == ANSWER.name || op.name == ANSWER_MULTI.name
}

fn validate_answer_inputs(expected: &str, choice: &str, request_id: &str) -> Result<()> {
    if request_id.trim().is_empty() || request_id.trim() != request_id {
        return Err("request-id must not be empty".into());
    }
    if expected.is_empty() {
        return Err("expected prompt must not be empty".into());
    }
    if choice.is_empty() || choice == "__other__" || choice == "__chat__" {
        return Err("choice must be a valid declared option".into());
    }
    Ok(())
}

fn validate_multi_answer_inputs(
    expected: &str,
    choices: &[String],
    request_id: &str,
) -> Result<()> {
    if request_id.trim().is_empty() || request_id.trim() != request_id {
        return Err("request-id must not be empty".into());
    }
    if expected.is_empty() {
        return Err("expected prompt must not be empty".into());
    }
    if choices.is_empty() {
        return Err("at least one choice is required".into());
    }
    let mut seen = HashSet::with_capacity(choices.len());
    for choice in choices {
        if choice.is_empty() || choice == "__other__" || choice == "__chat__" {
            return Err("choice must be a valid declared option".into());
        }
        if !seen.insert(choice.as_str()) {
            return Err("duplicate choice in multi-select answer".into());
        }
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

fn checked_inspect(value: Value) -> Result<Value> {
    let value = checked(value)?;
    if !INSPECT_SHAPE.accepts(&value) {
        return Err("unexpected live question payload".into());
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

fn wait_cleared(conn: &mut Inspector, script: &str, answered_id: &str) -> Result<()> {
    let until = Instant::now() + Duration::from_millis(1500);
    loop {
        if let Ok(snapshot) = invoke(conn, script, json!({"kind": "inspect"})) {
            let cleared = snapshot["pending"] == false
                || snapshot["question"]["request_id"].as_str() != Some(answered_id);
            if cleared {
                return Ok(());
            }
        }
        if Instant::now() >= until {
            return Err("answer outcome unknown, inspect before retrying".into());
        }
        std::thread::sleep(Duration::from_millis(25));
    }
}

fn execute_multi_answer(
    conn: &mut Inspector,
    script: &str,
    options: &ArgMatches,
) -> Result<Output> {
    let request_id = options
        .get_one::<String>("request-id")
        .ok_or("missing request-id")?;
    let expected = options
        .get_one::<String>("expect")
        .ok_or("missing expected prompt")?;
    let choices: Vec<String> = options
        .get_many::<String>("choice")
        .ok_or("missing choice")?
        .cloned()
        .collect();
    validate_multi_answer_inputs(expected, &choices, request_id)?;

    let prepare_reply = invoke(
        conn,
        script,
        json!({
            "kind": "answer_multi_prepare",
            "request_id": request_id,
            "expected": expected,
            "choices": choices,
        }),
    )?;
    if prepare_reply["prepared"] != true {
        return Err("answer outcome unknown, inspect before retrying".into());
    }
    let answered_id = prepare_reply["request_id"]
        .as_str()
        .ok_or("answer outcome unknown, inspect before retrying")?
        .to_owned();
    let prompt = prepare_reply["prompt"]
        .as_str()
        .ok_or("answer outcome unknown, inspect before retrying")?
        .to_owned();
    let prepared_choices: Vec<String> = prepare_reply["choices"]
        .as_array()
        .and_then(|arr| {
            arr.iter()
                .map(|v| v.as_str().map(ToOwned::to_owned))
                .collect::<Option<Vec<_>>>()
        })
        .ok_or("answer outcome unknown, inspect before retrying")?;
    if prepared_choices != choices {
        return Err("answer outcome unknown, inspect before retrying".into());
    }

    let submit_until = Instant::now() + Duration::from_millis(1500);
    loop {
        let submit_reply = match invoke(
            conn,
            script,
            json!({
                "kind": "answer_multi_submit",
                "request_id": answered_id,
                "expected": prompt,
                "choices": prepared_choices,
            }),
        ) {
            Ok(reply) => reply,
            Err(err) => {
                return Err(format!(
                    "multi-select answer prepared but submit failed ({err}); dialog state may have changed, inspect before retrying"
                )
                .into());
            }
        };
        if submit_reply["waiting"] == true {
            if Instant::now() >= submit_until {
                return Err(
                    "multi-select answer prepared but submit tab did not become ready; dialog state may have changed, inspect before retrying"
                        .into(),
                );
            }
            std::thread::sleep(Duration::from_millis(25));
            continue;
        }
        if submit_reply["dispatched"] != true {
            return Err(
                "multi-select answer prepared but submit outcome unknown; dialog state may have changed, inspect before retrying"
                    .into(),
            );
        }
        break;
    }

    wait_cleared(conn, script, &answered_id)?;
    Ok(Output::Json(json!({
        "accepted": true,
        "request_id": answered_id,
        "prompt": prompt,
        "choices": prepared_choices,
    })))
}

pub fn execute(
    conn: &mut Inspector,
    op: &Binding,
    script: &str,
    options: &ArgMatches,
) -> Result<Output> {
    if op.name == INSPECT.name {
        let value = invoke(conn, script, json!({"kind": "inspect"})).and_then(checked_inspect)?;
        return Ok(Output::Json(value));
    }
    if op.name == ANSWER_MULTI.name {
        return execute_multi_answer(conn, script, options);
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

    wait_cleared(conn, script, &answered_id)?;
    Ok(Output::Json(json!({
        "accepted": true,
        "request_id": answered_id,
        "prompt": prompt,
        "choice": chosen,
    })))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rejects_invalid_answer_inputs() {
        assert!(validate_answer_inputs("", "Blue", "toolu_1").is_err());
        assert!(validate_answer_inputs("Pick one?", "", "toolu_1").is_err());
        assert!(validate_answer_inputs("Pick one?", "__other__", "toolu_1").is_err());
        assert!(validate_answer_inputs("Pick one?", "__chat__", "toolu_1").is_err());
        assert!(validate_answer_inputs("Pick one?", "Blue", "").is_err());
        assert!(validate_answer_inputs("Pick one?", "Blue", " toolu_1").is_err());
        assert!(validate_answer_inputs("Pick one?", "Blue", "toolu_1").is_ok());
        let parser = ANSWER.contract.unwrap().parser();
        assert!(
            parser
                .clone()
                .try_get_matches_from([
                    "runtime question answer",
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
                    "runtime question answer",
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
    fn rejects_invalid_multi_answer_inputs_and_parses_repeated_choices() {
        let s = |v: &str| v.to_owned();
        assert!(validate_multi_answer_inputs("", &[s("Metrics")], "toolu_1").is_err());
        assert!(validate_multi_answer_inputs("Features?", &[], "toolu_1").is_err());
        assert!(validate_multi_answer_inputs("Features?", &[s("")], "toolu_1").is_err());
        assert!(validate_multi_answer_inputs("Features?", &[s("__other__")], "toolu_1").is_err());
        assert!(validate_multi_answer_inputs("Features?", &[s("__chat__")], "toolu_1").is_err());
        assert!(
            validate_multi_answer_inputs("Features?", &[s("Metrics"), s("Metrics")], "toolu_1")
                .is_err()
        );
        assert!(validate_multi_answer_inputs("Features?", &[s("Metrics")], "").is_err());
        assert!(validate_multi_answer_inputs("Features?", &[s("Metrics")], " toolu_1").is_err());
        assert!(validate_multi_answer_inputs("Features?", &[s("Metrics")], "toolu_1").is_ok());
        assert!(
            validate_multi_answer_inputs("Features?", &[s("Metrics"), s("Logging")], "toolu_1")
                .is_ok()
        );

        let parser = ANSWER_MULTI.contract.unwrap().parser();
        assert!(
            parser
                .clone()
                .try_get_matches_from([
                    "runtime question answer-multi",
                    "--socket",
                    "/tmp/s",
                    "--expect",
                    "Features?",
                    "--choice",
                    "Metrics",
                ])
                .is_err()
        );
        assert!(
            parser
                .clone()
                .try_get_matches_from([
                    "runtime question answer-multi",
                    "--socket",
                    "/tmp/s",
                    "--request-id",
                    "toolu_1",
                    "--expect",
                    "Features?",
                ])
                .is_err()
        );
        let parsed = parser
            .try_get_matches_from([
                "runtime question answer-multi",
                "--socket",
                "/tmp/s",
                "--request-id",
                "toolu_1",
                "--expect",
                "Features?",
                "--choice",
                "Metrics",
                "--choice",
                "Logging",
            ])
            .unwrap();
        let choices: Vec<&str> = parsed
            .get_many::<String>("choice")
            .unwrap()
            .map(String::as_str)
            .collect();
        assert_eq!(choices, vec!["Metrics", "Logging"]);
    }

    #[test]
    fn response_shapes_accept_question_and_submit_payloads() {
        assert!(INSPECT_SHAPE.accepts(&json!({"pending": false, "question": null})));
        let choice = json!({
            "value": "Red",
            "label": "Red",
            "description": "Warm",
            "disabled": false,
            "kind": "declared",
            "selectable": true,
            "preview": null
        });
        assert!(INSPECT_SHAPE.accepts(&json!({
            "pending": true,
            "question": {
                "request_id": "toolu_1",
                "phase": "question",
                "prompt": "Which color?",
                "header": "Color",
                "multi_select": false,
                "question_index": 0,
                "question_count": 1,
                "ready": true,
                "in_text_input": false,
                "selector_disabled": false,
                "all_questions_answered": false,
                "choices": [choice],
                "questions": [
                    {
                        "prompt": "Which color?",
                        "header": "Color",
                        "multi_select": false,
                        "choices": [choice]
                    }
                ],
                "answers": {},
                "question_states": {},
                "asked": ["Which color?"],
                "hide_submit_tab": false,
                "hide_other_row": false,
                "pasted_contents_count": 0
            }
        })));
        assert!(INSPECT_SHAPE.accepts(&json!({
            "pending": true,
            "question": {
                "request_id": "toolu_2",
                "phase": "submit",
                "prompt": null,
                "header": null,
                "multi_select": null,
                "question_index": 1,
                "question_count": 1,
                "ready": true,
                "in_text_input": false,
                "selector_disabled": false,
                "all_questions_answered": true,
                "choices": [],
                "questions": [
                    {
                        "prompt": "Which features?",
                        "header": "Features",
                        "multi_select": true,
                        "choices": []
                    }
                ],
                "answers": {"Which features?": "Metrics"},
                "question_states": {"Which features?": {"selectedValue": ["Metrics"]}},
                "asked": ["Which features?"],
                "hide_submit_tab": null,
                "hide_other_row": null,
                "pasted_contents_count": 0
            }
        })));
        assert!(!INSPECT_SHAPE.accepts(&json!({"pending": true})));
        assert!(ANSWER_SHAPE.accepts(&json!({
            "accepted": true,
            "request_id": "toolu_1",
            "prompt": "Which color?",
            "choice": "Red"
        })));
        assert!(ANSWER_MULTI_SHAPE.accepts(&json!({
            "accepted": true,
            "request_id": "toolu_2",
            "prompt": "Which features?",
            "choices": ["Metrics", "Logging"]
        })));
        assert!(!ANSWER_MULTI_SHAPE.accepts(&json!({
            "accepted": true,
            "request_id": "toolu_2",
            "prompt": "Which features?",
            "choice": "Metrics"
        })));
    }
}
