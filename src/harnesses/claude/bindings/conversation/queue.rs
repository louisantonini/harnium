use super::control::{invoke, target};
use super::draft::confirm_draft;
use crate::core::{Binding, Implementation, Output, Result, Target, contract::*};
use crate::harnesses::claude::interfaces::inspector::Inspector;
use clap::ArgMatches;
use serde_json::json;

const QUEUE_SUBMIT_IMPLEMENTATION: &Implementation = &Implementation {
    id: "inspector",
    mechanism: crate::core::Mechanism::UnixSocket,
    custom: true,
    target: Target::Socket(include_str!("queue_submit.js")),
};

pub const SUBMIT: Binding = Binding::new(
    "prompt.queue",
    "Queue plain text once to an empty draft while busy. Expects an empty queue by default.",
    "Claude TUI · runAction(chat:queueSubmit)",
    QUEUE_SUBMIT_IMPLEMENTATION,
)
.bind(Contract {
    path: "runtime queue submit",
    args: || {
        let mut args = target();
        args.extend([
            option("text", "TEXT")
                .required(true)
                .help("Non-empty plain prompt text to queue (must not start with / or !)"),
            option("expect-queue-length", "COUNT")
                .value_parser(clap::value_parser!(usize))
                .help("Expected current pending queue length before queuing (default: 0)"),
        ]);
        args
    },
    effect: Effect::Queue,
    response: Response::Json(Shape::Object(&[
        ("accepted", Shape::Boolean),
        ("delivery", Shape::String),
        ("wait", Shape::Boolean),
        ("queue_length", Shape::Integer),
    ])),
});

pub fn handles(op: &Binding) -> bool {
    op.name == SUBMIT.name
}

pub fn validate_plain_text(text: &str) -> Result<()> {
    if text.trim().is_empty() || text.trim_start().starts_with(['/', '!']) {
        return Err("expected plain prompt text".into());
    }
    Ok(())
}

pub fn execute(
    conn: &mut Inspector,
    op: &Binding,
    script: &str,
    options: &ArgMatches,
) -> Result<Output> {
    if op.name != SUBMIT.name {
        return Err("unsupported queue operation".into());
    }
    let text = options.get_one::<String>("text").ok_or("missing text")?;
    validate_plain_text(text)?;
    let expected_queue_length = options
        .get_one::<usize>("expect-queue-length")
        .copied()
        .unwrap_or(0);
    let prepared = invoke(
        conn,
        script,
        json!({
            "kind": "prepare",
            "text": text,
            "expectedQueueLength": expected_queue_length,
        }),
        true,
    )?;
    if prepared["edited"] != true || !prepared["queue"].is_array() {
        return Err("draft change unconfirmed, no queue submit attempted".into());
    }
    let expected_queue = prepared["queue"].clone();
    confirm_draft(conn, text, text.encode_utf16().count())
        .map_err(|_| "draft change unconfirmed, no queue submit attempted")?;
    let reply = invoke(
        conn,
        script,
        json!({
            "kind": "submit",
            "expected": text,
            "expectedQueue": expected_queue,
        }),
        true,
    )?;
    if reply["accepted"] != true || reply["delivery"] != "queued" || reply["wait"] != true {
        return Err("queue submit outcome unknown, inspect before retrying".into());
    }
    Ok(Output::Json(reply))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn queue_submit_contract_validates_arguments() {
        let parser = SUBMIT.contract.unwrap().parser();
        let parsed = parser
            .clone()
            .try_get_matches_from([
                "runtime queue submit",
                "--socket",
                "/tmp/s",
                "--text",
                "follow-up",
            ])
            .unwrap();
        assert_eq!(
            parsed.get_one::<String>("text").map(String::as_str),
            Some("follow-up")
        );
        assert_eq!(
            parsed.get_one::<usize>("expect-queue-length").copied(),
            None
        );

        let with_len = parser
            .clone()
            .try_get_matches_from([
                "runtime queue submit",
                "--socket",
                "/tmp/s",
                "--text",
                "follow-up",
                "--expect-queue-length",
                "2",
            ])
            .unwrap();
        assert_eq!(
            with_len.get_one::<usize>("expect-queue-length").copied(),
            Some(2)
        );

        for bad in ["-1", "1.5", "abc", ""] {
            assert!(
                parser
                    .clone()
                    .try_get_matches_from([
                        "runtime queue submit",
                        "--socket",
                        "/tmp/s",
                        "--text",
                        "follow-up",
                        "--expect-queue-length",
                        bad,
                    ])
                    .is_err()
            );
        }
        assert!(
            parser
                .clone()
                .try_get_matches_from(["runtime queue submit", "--socket", "/tmp/s"])
                .is_err()
        );
    }

    #[test]
    fn queue_submit_rejects_empty_and_command_text() {
        for rejected in ["", "   ", "\n\t", "/exit", "  /clear", "!ls", "  !pwd"] {
            assert!(validate_plain_text(rejected).is_err(), "{rejected:?}");
        }
        for accepted in ["follow up", "  padded  ", "O'Brien $probe 🎨"] {
            assert!(validate_plain_text(accepted).is_ok(), "{accepted:?}");
        }
    }
}
