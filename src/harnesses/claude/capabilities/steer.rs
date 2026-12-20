use crate::core::{Implementation, Operation, Output, Result, Target, contract::*};
use crate::harnesses::claude::interfaces::inspector::Inspector;
use clap::{Arg, ArgMatches};
use serde_json::{Value, json};
use std::time::Duration;

fn target() -> Vec<Arg> {
    vec![
        option("socket", "PATH").required(true),
        option("instance", "ID"),
    ]
}

pub const RESPONSE_SHAPE: Shape = Shape::Object(&[
    ("accepted", Shape::Boolean),
    ("requested_delivery", Shape::String),
    ("generation", Shape::Integer),
    ("wait", Shape::Boolean),
    ("queue_length", Shape::Integer),
]);

const STEER_ROUTES: &[Implementation] = &[Implementation {
    id: "inspector",
    interface: "Bun inspector over private Unix socket",
    custom: true,
    target: Target::Socket(include_str!("steer.js")),
    tested: None,
}
.tested_on(
    "2.1.332",
    "tests/claude_steer.py",
    "opt-in interactive TUI mid-turn steering without interrupt or restart on a private inspector socket",
)];

pub const STEER: Operation = Operation::new(
    "turn.steer",
    "Submit plain text for the next model step of an active local turn with an empty draft. Confirms admission only (experimental)",
    "Claude TUI · turn._host.onSubmit(wait: false) and messageQueue",
    STEER_ROUTES,
)
.bind(Contract {
    path: "runtime turn steer",
    args: || {
        let mut args = target();
        args.extend([
            option("generation", "GENERATION"),
            option("text", "TEXT").required(true),
        ]);
        args
    },
    effect: Effect::Submit,
    response: Response::Json(RESPONSE_SHAPE),
});

pub const OPERATIONS: &[Operation] = &[STEER];

pub fn handles(op: &Operation) -> bool {
    op.name == STEER.name
}

pub fn validate_plain_text(text: &str) -> Result<()> {
    if text.trim().is_empty() || text.trim_start().starts_with(['/', '!']) || text.contains('\0') {
        return Err("expected plain prompt text".into());
    }
    Ok(())
}

pub fn parse_generation(raw: &str) -> Result<u64> {
    let generation = raw
        .parse::<u64>()
        .map_err(|_| "generation must be a positive integer")?;
    if generation == 0 {
        return Err("generation must be a positive integer".into());
    }
    Ok(generation)
}

fn checked(value: Value) -> Result<Value> {
    if let Some(reason) = value["error"].as_str() {
        return Err(reason.to_owned().into());
    }
    if !value.is_object() {
        return Err("unknown turn steer outcome".into());
    }
    Ok(value)
}

pub fn execute(
    conn: &mut Inspector,
    op: &Operation,
    script: &str,
    options: &ArgMatches,
) -> Result<Output> {
    if op.name != STEER.name {
        return Err("unsupported steer operation".into());
    }
    let text = options.get_one::<String>("text").ok_or("missing text")?;
    validate_plain_text(text)?;
    let expected_generation = options
        .get_one::<String>("generation")
        .map(|raw| parse_generation(raw))
        .transpose()?;

    let mut payload = json!({ "text": text });
    if let Some(generation) = expected_generation {
        payload["generation"] = json!(generation);
    }

    let renderer = conn.renderer()?;
    let reply = conn.call(
        "Runtime.callFunctionOn",
        json!({
            "objectId": renderer,
            "functionDeclaration": script,
            "arguments": [{"value": payload}],
            "returnByValue": false,
        }),
    )?;
    let promise_id = reply["result"]["objectId"]
        .as_str()
        .ok_or("missing turn steer promise")?;
    let value = conn.wait_for_event(json!(promise_id), Duration::from_secs(5))?;
    let outcome = checked(value)?;
    if outcome["accepted"] != true
        || outcome["requested_delivery"] != "mid_turn"
        || outcome["wait"] != false
        || !outcome["generation"].as_u64().is_some_and(|g| g > 0)
        || !outcome["queue_length"].is_u64()
        || (expected_generation.is_some() && outcome["generation"].as_u64() != expected_generation)
    {
        return Err("turn steer outcome unknown, inspect before retrying".into());
    }
    Ok(Output::Json(outcome))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn steer_contract_validates_arguments() {
        let parser = STEER.contract.unwrap().parser();
        let basic = parser
            .clone()
            .try_get_matches_from([
                "runtime turn steer",
                "--socket",
                "/tmp/s.sock",
                "--text",
                "adjust",
            ])
            .unwrap();
        assert_eq!(
            basic.get_one::<String>("text").map(String::as_str),
            Some("adjust")
        );
        assert_eq!(basic.get_one::<String>("generation"), None);

        let with_gen = parser
            .clone()
            .try_get_matches_from([
                "runtime turn steer",
                "--socket",
                "/tmp/s.sock",
                "--instance",
                "inst-1",
                "--generation",
                "3",
                "--text",
                "adjust",
            ])
            .unwrap();
        assert_eq!(
            with_gen.get_one::<String>("generation").map(String::as_str),
            Some("3")
        );
        assert_eq!(
            with_gen.get_one::<String>("instance").map(String::as_str),
            Some("inst-1")
        );

        assert!(
            parser
                .clone()
                .try_get_matches_from(["runtime turn steer", "--socket", "/tmp/s.sock"])
                .is_err()
        );
        assert!(
            parser
                .clone()
                .try_get_matches_from(["runtime turn steer", "--text", "adjust"])
                .is_err()
        );
    }

    #[test]
    fn validates_plain_text_and_generation() {
        for rejected in [
            "", "   ", "\n\t", "/clear", "  /exit", "!ls", "  !pwd", "a\0b",
        ] {
            assert!(validate_plain_text(rejected).is_err(), "{rejected:?}");
        }
        for accepted in ["steer step", "  padded  ", "O'Brien $probe 🎨"] {
            assert!(validate_plain_text(accepted).is_ok(), "{accepted:?}");
        }
        assert_eq!(parse_generation("1").unwrap(), 1);
        assert_eq!(parse_generation("42").unwrap(), 42);
        for bad in ["0", "-1", "abc", ""] {
            assert!(parse_generation(bad).is_err(), "{bad:?}");
        }
    }

    #[test]
    fn checks_error_and_response_shape() {
        assert_eq!(
            checked(json!({"error": "no active turn"}))
                .unwrap_err()
                .to_string(),
            "no active turn"
        );
        assert!(checked(Value::Null).is_err());
        let ok = json!({
            "accepted": true,
            "requested_delivery": "mid_turn",
            "generation": 1,
            "wait": false,
            "queue_length": 1,
        });
        assert!(checked(ok.clone()).is_ok());
        assert!(RESPONSE_SHAPE.accepts(&ok));
        assert!(!RESPONSE_SHAPE.accepts(&json!({"accepted": true})));
    }
}
