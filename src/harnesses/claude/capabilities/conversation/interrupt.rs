use crate::core::{Implementation, Operation, Output, Result, Target, contract::*};
use crate::harnesses::claude::interfaces::inspector::Inspector;
use clap::{Arg, ArgMatches};
use serde_json::{Value, json};
use std::time::{Duration, Instant};

fn target() -> Vec<Arg> {
    vec![
        option("socket", "PATH").required(true),
        option("instance", "ID"),
    ]
}

pub const ACTIVE: Operation = Operation::new(
    "turn.active",
    "Inspect active turn identity and interrupt eligibility (experimental)",
    "Claude TUI · turn.guard and turn.getSnapshot",
    &[Implementation {
        id: "inspector",
        interface: "Bun inspector over private Unix socket",
        custom: true,
        target: Target::Socket(include_str!("turn_active.js")),
        tested: None,
    }
    .tested_on(
        "2.1.332",
        "tests/interrupt.py",
        "opt-in interactive TUI turn identity",
    )],
)
.bind(Contract::read(
    "inspect turn.active",
    target,
    Shape::Object(&[
        ("active", Shape::Boolean),
        ("generation", Shape::Integer),
        ("interruptible", Shape::Boolean),
        ("submit_count", Shape::Integer),
        ("last_turn_end", Shape::Nullable(&Shape::String)),
    ]),
));

pub const INTERRUPT: Operation = Operation::new(
    "turn.interrupt",
    "Cancel a specific active interactive turn by generation and confirm idle state",
    "@anthropic-ai/claude-agent-sdk@0.3.332/sdk.d.ts#Query.interrupt · Claude TUI · turn.cancel and turn.guard",
    &[Implementation {
        id: "inspector",
        interface: "Bun inspector over private Unix socket",
        custom: true,
        target: Target::Socket(include_str!("interrupt.js")),
        tested: None,
    }
    .tested_on(
        "2.1.332",
        "tests/interrupt.py",
        "guarded interactive turn cancellation on a private inspector socket",
    )],
)
.bind(Contract {
    path: "turn interrupt",
    args: || {
        let mut args = target();
        args.push(option("generation", "GENERATION").required(true));
        args
    },
    effect: Effect::Stop,
    response: Response::Json(Shape::Object(&[
        ("interrupted", Shape::Boolean),
        ("generation", Shape::Integer),
        ("next_generation", Shape::Integer),
        ("last_turn_end", Shape::String),
    ])),
});

fn parse_generation(raw: &str) -> Result<u64> {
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
        return Err("unknown turn interrupt outcome".into());
    }
    Ok(value)
}

pub fn execute(conn: &mut Inspector, script: &str, options: &ArgMatches) -> Result<Output> {
    let generation = parse_generation(
        options
            .get_one::<String>("generation")
            .ok_or("missing generation")?,
    )?;
    let renderer = conn.renderer()?;
    let reply = conn.call(
        "Runtime.callFunctionOn",
        json!({
            "objectId": renderer,
            "functionDeclaration": script,
            "arguments": [{"value": {"generation": generation}}],
            "returnByValue": true
        }),
    )?;
    let outcome = checked(reply["result"]["value"].clone())?;
    if outcome["cancelled"] != true || outcome["generation"].as_u64() != Some(generation) {
        return Err("turn interrupt outcome unknown, inspect before retrying".into());
    }
    let until = Instant::now() + Duration::from_secs(3);
    let next_generation = loop {
        let active = conn.read(include_str!("turn_active.js"))?;
        let status = conn.read(include_str!("turn.js"))?;
        let next = active["generation"].as_u64();
        if active["active"] == false
            && status["query_active"] == false
            && status["loading"] == false
            && active["last_turn_end"] == "stopped"
            && let Some(next) = next
            && next > generation
        {
            break next;
        }
        if Instant::now() >= until {
            return Err("turn interrupt outcome unconfirmed, inspect before retrying".into());
        }
        std::thread::sleep(Duration::from_millis(20));
    };
    Ok(Output::Json(json!({
        "interrupted": true,
        "generation": generation,
        "next_generation": next_generation,
        "last_turn_end": "stopped",
    })))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_generation_requires_positive_integer() {
        assert_eq!(parse_generation("1").unwrap(), 1);
        assert_eq!(parse_generation("42").unwrap(), 42);
        assert!(parse_generation("0").is_err());
        assert!(parse_generation("-1").is_err());
        assert!(parse_generation("abc").is_err());
        assert!(parse_generation("").is_err());
    }

    #[test]
    fn contracts_accept_expected_arguments_and_reject_missing_generation() {
        let active = ACTIVE.contract.unwrap().parser();
        assert!(
            active
                .clone()
                .try_get_matches_from(["inspect turn.active", "--socket", "/tmp/a.sock"])
                .is_ok()
        );
        assert!(
            active
                .try_get_matches_from(["inspect turn.active"])
                .is_err()
        );

        let interrupt = INTERRUPT.contract.unwrap().parser();
        assert!(
            interrupt
                .clone()
                .try_get_matches_from([
                    "turn interrupt",
                    "--socket",
                    "/tmp/a.sock",
                    "--generation",
                    "2"
                ])
                .is_ok()
        );
        assert!(
            interrupt
                .try_get_matches_from(["turn interrupt", "--socket", "/tmp/a.sock"])
                .is_err()
        );
    }

    #[test]
    fn checked_rejects_errors_and_non_objects() {
        assert_eq!(
            checked(json!({"error": "no active turn"}))
                .unwrap_err()
                .to_string(),
            "no active turn"
        );
        assert!(checked(Value::Null).is_err());
        assert!(checked(json!({"cancelled": true, "generation": 1})).is_ok());
    }
}
