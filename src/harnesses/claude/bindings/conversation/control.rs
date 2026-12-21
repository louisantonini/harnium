use crate::core::{Binding, Implementation, Output, Result, Target, contract::*};
use crate::harnesses::claude::interfaces::inspector::Inspector;
use clap::{Arg, ArgMatches};
use serde_json::{Value, json};
use std::io::Write;
use std::time::{Duration, Instant};

pub(super) const IMPLEMENTATION: &Implementation = &Implementation {
    id: "inspector",
    mechanism: crate::core::Mechanism::UnixSocket,
    custom: true,
    target: Target::Socket(include_str!("control.js")),
};

pub(super) fn target() -> Vec<Arg> {
    crate::harnesses::claude::bindings::inspector_target()
}

fn observe_limit_arg() -> Arg {
    option("limit", "RECORDS")
        .help("Maximum positive number of NDJSON events to emit before exiting (default: unlimited)")
}

pub const EDIT: Binding = Binding::new(
    "draft.edit",
    "Replace a matching draft without submitting. Expects an empty draft by default.",
    "Claude TUI composer · onChange and onChangeCursorOffset",
    IMPLEMENTATION,
)
.bind(Contract {
    path: "runtime draft edit",
    args: || {
        let mut args = target();
        args.extend([
            option("text", "TEXT")
                .required(true)
                .help("Replacement composer draft text (does not submit)"),
            option("expect", "CURRENT")
                .help("Expected current composer draft text (defaults to \"\", expecting an empty draft)"),
        ]);
        args
    },
    effect: Effect::Edit,
    response: Response::Json(Shape::Object(&[
        ("text", Shape::String),
        ("cursor_offset", Shape::Integer),
    ])),
});

pub const SEND: Binding = Binding::new(
    "prompt.submit",
    "Submit plain text once to an idle, empty prompt",
    "Claude TUI · runAction(chat:submit)",
    IMPLEMENTATION,
)
.bind(Contract {
    path: "runtime send",
    args: || {
        let mut args = target();
        args.push(
            option("text", "TEXT")
                .required(true)
                .help("Non-empty plain prompt text to submit to an idle, empty composer (must not start with / or !)"),
        );
        args
    },
    effect: Effect::Submit,
    response: Response::Json(Shape::Object(&[("accepted", Shape::Boolean)])),
});

pub(super) const TURN_STATUS_FIELDS: &[(&str, Shape)] = &[
    ("query_active", Shape::Boolean),
    ("loading", Shape::Boolean),
    ("external_loading", Shape::Nullable(&Shape::Boolean)),
    ("stop_wait_pending", Shape::Nullable(&Shape::Boolean)),
    ("idle_compacting", Shape::Nullable(&Shape::Boolean)),
    ("submit_count", Shape::Nullable(&Shape::Integer)),
    ("prompt_marks", Shape::Nullable(&Shape::Integer)),
    ("last_query_completion_time", Shape::Nullable(&Shape::Any)),
    ("last_turn_stop_time", Shape::Nullable(&Shape::Any)),
    ("last_turn_end", Shape::Nullable(&Shape::Any)),
    ("next_step", Shape::Nullable(&Shape::Any)),
    ("env_onboarding_offered", Shape::Nullable(&Shape::Boolean)),
    ("has_abort_controller", Shape::Nullable(&Shape::Boolean)),
    ("aborted", Shape::Nullable(&Shape::Boolean)),
    ("generation", Shape::Nullable(&Shape::Integer)),
    ("guard_active", Shape::Nullable(&Shape::Boolean)),
    ("guard_running", Shape::Nullable(&Shape::Boolean)),
    ("guard_status", Shape::Nullable(&Shape::String)),
    ("omitted_fields", Shape::Array(&Shape::String)),
];

pub(super) const QUEUE_MESSAGE_SHAPE: Shape = Shape::Object(&[
    ("text", Shape::String),
    ("pre_expansion_text", Shape::Nullable(&Shape::String)),
    ("uuid", Shape::Nullable(&Shape::String)),
    ("agent_id", Shape::Nullable(&Shape::String)),
    ("mode", Shape::Nullable(&Shape::String)),
    ("priority", Shape::Nullable(&Shape::String)),
    ("wait", Shape::Nullable(&Shape::Boolean)),
    ("submitted_at_ms", Shape::Nullable(&Shape::Any)),
    ("sent_at_ms", Shape::Nullable(&Shape::Any)),
    ("timestamp", Shape::Nullable(&Shape::String)),
    ("input_source", Shape::Nullable(&Shape::String)),
    ("skip_slash_commands", Shape::Nullable(&Shape::Boolean)),
    ("suppress_workflow_keyword", Shape::Nullable(&Shape::Any)),
    ("drain_only", Shape::Nullable(&Shape::Boolean)),
    ("is_meta", Shape::Nullable(&Shape::Boolean)),
    ("origin", Shape::Nullable(&Shape::Any)),
    ("pasted_contents_count", Shape::Integer),
    ("has_composer_enter", Shape::Boolean),
    ("has_history_entry", Shape::Boolean),
    ("has_prompt_submitted", Shape::Boolean),
    ("redacted_fields", Shape::Array(&Shape::String)),
]);

pub const OBSERVE: Binding = Binding::new(
    "turn.observe",
    "Stream initial turn status and state changes as NDJSON",
    "Claude TUI · turn.subscribe and getSnapshot",
    IMPLEMENTATION,
)
.bind(Contract {
    path: "runtime observe turn",
    args: || {
        let mut args = target();
        args.push(observe_limit_arg());
        args
    },
    effect: Effect::Observe,
    response: Response::Stream(Shape::Object(&[
        ("event", Shape::String),
        ("query_active", Shape::Boolean),
        ("loading", Shape::Boolean),
        ("external_loading", Shape::Nullable(&Shape::Boolean)),
        ("stop_wait_pending", Shape::Nullable(&Shape::Boolean)),
        ("idle_compacting", Shape::Nullable(&Shape::Boolean)),
        ("submit_count", Shape::Nullable(&Shape::Integer)),
        ("prompt_marks", Shape::Nullable(&Shape::Integer)),
        ("last_query_completion_time", Shape::Nullable(&Shape::Any)),
        ("last_turn_stop_time", Shape::Nullable(&Shape::Any)),
        ("last_turn_end", Shape::Nullable(&Shape::Any)),
        ("next_step", Shape::Nullable(&Shape::Any)),
        ("env_onboarding_offered", Shape::Nullable(&Shape::Boolean)),
        ("has_abort_controller", Shape::Nullable(&Shape::Boolean)),
        ("aborted", Shape::Nullable(&Shape::Boolean)),
        ("generation", Shape::Nullable(&Shape::Integer)),
        ("guard_active", Shape::Nullable(&Shape::Boolean)),
        ("guard_running", Shape::Nullable(&Shape::Boolean)),
        ("guard_status", Shape::Nullable(&Shape::String)),
        ("omitted_fields", Shape::Array(&Shape::String)),
    ])),
});

const QUEUE_OBSERVE_IMPLEMENTATION: &Implementation = &Implementation {
    id: "inspector",
    mechanism: crate::core::Mechanism::UnixSocket,
    custom: true,
    target: Target::Socket(include_str!("queue_observe.js")),
};

pub const QUEUE_OBSERVE: Binding = Binding::new(
    "queue.observe",
    "Stream initial pending queue and queue changes as NDJSON",
    "Claude TUI · messageQueue.subscribe and getCommandQueueSnapshot",
    QUEUE_OBSERVE_IMPLEMENTATION,
)
.bind(Contract {
    path: "runtime observe queue",
    args: || {
        let mut args = target();
        args.push(observe_limit_arg());
        args
    },
    effect: Effect::Observe,
    response: Response::Stream(Shape::Object(&[
        ("event", Shape::String),
        ("messages", Shape::Array(&QUEUE_MESSAGE_SHAPE)),
    ])),
});

const SUBAGENTS_OBSERVE_IMPLEMENTATION: &Implementation = &Implementation {
    id: "inspector",
    mechanism: crate::core::Mechanism::UnixSocket,
    custom: true,
    target: Target::Socket(include_str!("subagents_observe.js")),
};

pub const SUBAGENTS_OBSERVE: Binding = Binding::new(
    "subagents.observe",
    "Stream initial running subagent count and count transitions as NDJSON",
    "Claude TUI · store.subscribe and getState().runningSubagents",
    SUBAGENTS_OBSERVE_IMPLEMENTATION,
)
.bind(Contract {
    path: "runtime observe subagents",
    args: || {
        let mut args = target();
        args.push(observe_limit_arg());
        args
    },
    effect: Effect::Observe,
    response: Response::Stream(Shape::Object(&[
        ("event", Shape::String),
        ("running", Shape::Integer),
    ])),
});

pub const HOLD: Binding = Binding::new(
    "prompt.hold",
    "Hold one matching Enter on an exact draft for up to 10 seconds",
    "Claude TUI · textEntry onKeyDown",
    IMPLEMENTATION,
)
.bind(Contract {
    path: "runtime intercept enter",
    args: || {
        let mut args = target();
        args.extend([
            option("expect", "CURRENT")
                .required(true)
                .help("Exact current composer draft text required to arm the Enter key intercept"),
            option("timeout-ms", "MILLISECONDS")
                .required(true)
                .help("Maximum intercept hold duration in milliseconds (1..=10000)"),
            option("modifier", "MODIFIER")
                .value_parser(["none", "shift", "meta"])
                .help("Modifier key required with Enter (default: none)"),
        ]);
        args
    },
    effect: Effect::Intercept,
    response: Response::Stream(Shape::Object(&[("event", Shape::String)])),
});

pub const HOLD_BACKSPACE: Binding = Binding::new(
    "prompt.hold.backspace",
    "Hold one unmodified Backspace on an exact draft for up to 10 seconds",
    "Claude TUI · textEntry onKeyDown",
    IMPLEMENTATION,
)
.bind(Contract {
    path: "runtime intercept backspace",
    args: || {
        let mut args = target();
        args.extend([
            option("expect", "CURRENT")
                .required(true)
                .help("Exact current composer draft text required to arm the Backspace key intercept"),
            option("timeout-ms", "MILLISECONDS")
                .required(true)
                .help("Maximum intercept hold duration in milliseconds (1..=10000)"),
        ]);
        args
    },
    effect: Effect::Intercept,
    response: Response::Stream(Shape::Object(&[("event", Shape::String)])),
});

fn checked(value: Value) -> Result<Value> {
    if let Some(reason) = value["error"].as_str() {
        return Err(reason.to_owned().into());
    }
    if !value.is_object() {
        return Err("unknown live outcome".into());
    }
    Ok(value)
}

pub(super) fn invoke(
    conn: &mut Inspector,
    script: &str,
    input: Value,
    by_value: bool,
) -> Result<Value> {
    let renderer = conn.renderer()?;
    let declaration = if script.contains("TURN_SNAPSHOT") {
        std::borrow::Cow::Owned(script.replace("TURN_SNAPSHOT", include_str!("turn.js")))
    } else if script.contains("QUEUE_SNAPSHOT") {
        std::borrow::Cow::Owned(script.replace("QUEUE_SNAPSHOT", include_str!("queue.js")))
    } else {
        std::borrow::Cow::Borrowed(script)
    };
    let result = conn.call(
        "Runtime.callFunctionOn",
        json!({
            "objectId":renderer,"functionDeclaration":declaration,
            "arguments":[{"value":input}],"returnByValue":by_value
        }),
    )?;
    if by_value {
        checked(result["result"]["value"].clone())
    } else {
        Ok(json!(
            result["result"]["objectId"]
                .as_str()
                .ok_or("missing subscription")?
        ))
    }
}

fn emit(op: &Binding, shape: Shape, item: Value, allow_disconnect: bool) -> Result<bool> {
    if !shape.accepts(&item) {
        return Err("unexpected live event".into());
    }
    if allow_disconnect && crate::core::process::output_disconnected()? {
        return Ok(false);
    }
    let record = json!({"meta":{"harness":crate::harnesses::claude::NAME,"namespace":"runtime","binding":op.name,"implementation":"inspector","outcome":"observed"},"result":item});
    let mut out = std::io::stdout().lock();
    if let Err(err) = writeln!(out, "{record}").and_then(|_| out.flush()) {
        if allow_disconnect && err.kind() == std::io::ErrorKind::BrokenPipe {
            return Ok(false);
        }
        return Err(err.into());
    }
    Ok(true)
}

fn stream(
    conn: &mut Inspector,
    script: &str,
    op: &Binding,
    options: &ArgMatches,
    shape: Shape,
) -> Result<Output> {
    let hold = op.name == HOLD.name || op.name == HOLD_BACKSPACE.name;
    let (input, timeout, limit) = if hold {
        let timeout = options
            .get_one::<String>("timeout-ms")
            .unwrap()
            .parse::<u64>()?;
        if !(1..=10000).contains(&timeout) {
            return Err("timeout must be 1..10000 ms".into());
        }
        let expected = options.get_one::<String>("expect").unwrap();
        let (key, modifier) = if op.name == HOLD_BACKSPACE.name {
            ("backspace", "none")
        } else {
            (
                "return",
                options
                    .get_one::<String>("modifier")
                    .map_or("none", String::as_str),
            )
        };
        (
            json!({"kind":"hold","key":key,"modifier":modifier,"expected":expected,"timeout":timeout}),
            2500,
            1,
        )
    } else {
        let limit = options
            .get_one::<String>("limit")
            .map(|v| v.parse::<usize>())
            .transpose()?
            .unwrap_or(usize::MAX);
        if limit == 0 {
            return Err("limit must be positive".into());
        }
        (json!({"kind":"observe"}), 2500, limit)
    };
    let id = invoke(conn, script, input, false)?;
    let result = (|| -> Result<Output> {
        let ready=conn.call("Runtime.callFunctionOn",json!({"objectId":id,"functionDeclaration":"function(){return {error:this.error}}","returnByValue":true}))?;
        checked(ready["result"]["value"].clone())?;
        if hold {
            emit(op, shape, json!({"event":"armed"}), false)?;
        }
        let mut count = 0;
        while count < limit {
            let reply = conn.call(
                "Runtime.callFunctionOn",
                json!({"objectId":id,"functionDeclaration":"function(){return this.next()}"}),
            )?;
            let promise = reply["result"]["objectId"]
                .as_str()
                .ok_or("missing event promise")?;
            let item =
                checked(conn.wait_for_event(json!(promise), Duration::from_millis(timeout))?)?;
            if item["heartbeat"] == true {
                if crate::core::process::output_disconnected()? {
                    break;
                }
                continue;
            }
            if !emit(op, shape, item, !hold)? {
                break;
            }
            count += 1;
        }
        Ok(Output::Streamed)
    })();
    let _ = conn.call(
        "Runtime.callFunctionOn",
        json!({"objectId":id,"functionDeclaration":"function(){this.close?.()}"}),
    );
    result
}

pub fn execute(
    conn: &mut Inspector,
    op: &Binding,
    script: &str,
    options: &ArgMatches,
) -> Result<Output> {
    if let Response::Stream(shape) = op.contract.unwrap().response {
        return stream(conn, script, op, options, shape);
    }
    if super::draft::handles(op) {
        return super::draft::execute(conn, op, script, options);
    }
    if super::queue::handles(op) {
        return super::queue::execute(conn, op, script, options);
    }
    let text = options.get_one::<String>("text").ok_or("missing text")?;
    let send = op.name == SEND.name;
    if send && (text.trim().is_empty() || text.trim_start().starts_with(['/', '!'])) {
        return Err("expected plain prompt text".into());
    }
    let expected = if send {
        ""
    } else {
        options
            .get_one::<String>("expect")
            .map_or("", String::as_str)
    };
    let kind = if send { "prepare" } else { "edit" };
    let edit = invoke(
        conn,
        script,
        json!({"kind":kind,"text":text,"expected":expected}),
        true,
    )?;
    if edit["edited"] != true {
        return Err("draft change unconfirmed".into());
    }
    let until = Instant::now() + Duration::from_secs(1);
    let observed = loop {
        let snapshot = conn.read(include_str!("draft.js"))?;
        if snapshot["text"] == *text && snapshot["cursor_offset"] == text.encode_utf16().count() {
            break snapshot;
        }
        if Instant::now() >= until {
            return Err("draft change unconfirmed, no submit attempted".into());
        }
        std::thread::sleep(Duration::from_millis(20));
    };
    if !send {
        return Ok(Output::Json(observed));
    }
    let reply = invoke(conn, script, json!({"kind":"submit","expected":text}), true)?;
    if reply["accepted"] != true {
        return Err("submit outcome unknown, inspect before retrying".into());
    }
    Ok(Output::Json(reply))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hold_modifier_filter_accepts_proven_choices_only() {
        let parser = HOLD.contract.unwrap().parser();
        for modifier in [None, Some("none"), Some("shift"), Some("meta")] {
            let mut argv = vec![
                "runtime intercept enter",
                "--socket",
                "/tmp/test.sock",
                "--expect",
                "hi",
                "--timeout-ms",
                "500",
            ];
            if let Some(m) = modifier {
                argv.extend(["--modifier", m]);
            }
            let parsed = parser.clone().try_get_matches_from(argv).unwrap();
            assert_eq!(
                parsed.get_one::<String>("modifier").map(String::as_str),
                modifier
            );
        }
        for rejected in ["ctrl", "alt", "super", ""] {
            assert!(
                parser
                    .clone()
                    .try_get_matches_from([
                        "runtime intercept enter",
                        "--socket",
                        "/tmp/test.sock",
                        "--expect",
                        "hi",
                        "--timeout-ms",
                        "500",
                        "--modifier",
                        rejected,
                    ])
                    .is_err()
            );
        }
    }

    #[test]
    fn hold_backspace_requires_expect_and_timeout() {
        let parser = HOLD_BACKSPACE.contract.unwrap().parser();
        assert!(
            parser
                .clone()
                .try_get_matches_from([
                    "runtime intercept backspace",
                    "--socket",
                    "/tmp/test.sock",
                    "--expect",
                    "keep",
                    "--timeout-ms",
                    "500",
                ])
                .is_ok()
        );
        assert!(
            parser
                .clone()
                .try_get_matches_from(["runtime intercept backspace", "--socket", "/tmp/test.sock"])
                .is_err()
        );
    }
}
