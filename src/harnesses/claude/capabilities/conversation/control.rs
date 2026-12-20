use crate::core::{Implementation, Operation, Output, Result, Target, contract::*};
use crate::harnesses::claude::interfaces::inspector::Inspector;
use clap::{Arg, ArgMatches};
use serde_json::{Value, json};
use std::io::Write;
use std::time::{Duration, Instant};

pub(super) const ROUTES: &[Implementation] = &[Implementation {
    id: "inspector",
    interface: "Bun inspector over private Unix socket",
    custom: true,
    target: Target::Socket(include_str!("control.js")),
    tested: None,
}
.tested_on(
    "2.1.332",
    "tests/draft.py",
    "interactive prompt on a private inspector socket",
)];

pub(super) fn target() -> Vec<Arg> {
    vec![
        option("socket", "PATH").required(true),
        option("instance", "ID"),
    ]
}

pub const EDIT: Operation = Operation::new(
    "draft.edit",
    "Replace a matching draft without submitting. Expects an empty draft by default.",
    "Claude TUI composer · onChange and onChangeCursorOffset",
    ROUTES,
)
.bind(Contract {
    path: "runtime draft edit",
    args: || {
        let mut args = target();
        args.extend([
            option("text", "TEXT").required(true),
            option("expect", "CURRENT"),
        ]);
        args
    },
    effect: Effect::Edit,
    response: Response::Json(Shape::Object(&[
        ("text", Shape::String),
        ("cursor_offset", Shape::Integer),
    ])),
});

pub const SEND: Operation = Operation::new(
    "prompt.submit",
    "Submit plain text once to an idle, empty prompt",
    "Claude TUI · runAction(chat:submit)",
    ROUTES,
)
.bind(Contract {
    path: "runtime send",
    args: || {
        let mut args = target();
        args.push(option("text", "TEXT").required(true));
        args
    },
    effect: Effect::Submit,
    response: Response::Json(Shape::Object(&[("accepted", Shape::Boolean)])),
});

pub const OBSERVE: Operation = Operation::new(
    "turn.observe",
    "Stream initial turn status and state changes as NDJSON",
    "Claude TUI · turn.subscribe and getSnapshot",
    ROUTES,
)
.bind(Contract {
    path: "runtime observe turn",
    args: || {
        let mut args = target();
        args.push(option("limit", "RECORDS"));
        args
    },
    effect: Effect::Observe,
    response: Response::Stream(Shape::Object(&[
        ("event", Shape::String),
        ("query_active", Shape::Boolean),
        ("loading", Shape::Boolean),
    ])),
});

const QUEUE_OBSERVE_ROUTES: &[Implementation] = &[Implementation {
    id: "inspector",
    interface: "Bun inspector over private Unix socket",
    custom: true,
    target: Target::Socket(include_str!("queue_observe.js")),
    tested: None,
}
.tested_on(
    "2.1.332",
    "tests/observe.py",
    "interactive prompt on a private inspector socket",
)];

pub const QUEUE_OBSERVE: Operation = Operation::new(
    "queue.observe",
    "Stream initial pending queue and queue changes as NDJSON",
    "Claude TUI · messageQueue.subscribe and getCommandQueueSnapshot",
    QUEUE_OBSERVE_ROUTES,
)
.bind(Contract {
    path: "runtime observe queue",
    args: || {
        let mut args = target();
        args.push(option("limit", "RECORDS"));
        args
    },
    effect: Effect::Observe,
    response: Response::Stream(Shape::Object(&[
        ("event", Shape::String),
        (
            "messages",
            Shape::Array(&Shape::Object(&[
                ("text", Shape::String),
                ("wait", Shape::Boolean),
            ])),
        ),
    ])),
});

const SUBAGENTS_OBSERVE_ROUTES: &[Implementation] = &[Implementation {
    id: "inspector",
    interface: "Bun inspector over private Unix socket",
    custom: true,
    target: Target::Socket(include_str!("subagents_observe.js")),
    tested: None,
}
.tested_on(
    "2.1.332",
    "tests/observe.py",
    "interactive prompt on a private inspector socket",
)];

pub const SUBAGENTS_OBSERVE: Operation = Operation::new(
    "subagents.observe",
    "Stream initial running subagent count and count transitions as NDJSON",
    "Claude TUI · store.subscribe and getState().runningSubagents",
    SUBAGENTS_OBSERVE_ROUTES,
)
.bind(Contract {
    path: "runtime observe subagents",
    args: || {
        let mut args = target();
        args.push(option("limit", "RECORDS"));
        args
    },
    effect: Effect::Observe,
    response: Response::Stream(Shape::Object(&[
        ("event", Shape::String),
        ("running", Shape::Integer),
    ])),
});

pub const HOLD: Operation = Operation::new(
    "prompt.hold",
    "Hold one matching Enter on an exact draft for up to 10 seconds",
    "Claude TUI · textEntry onKeyDown",
    ROUTES,
)
.bind(Contract {
    path: "runtime intercept enter",
    args: || {
        let mut args = target();
        args.extend([
            option("expect", "CURRENT").required(true),
            option("timeout-ms", "MILLISECONDS").required(true),
            option("modifier", "MODIFIER").value_parser(["none", "shift", "meta"]),
        ]);
        args
    },
    effect: Effect::Intercept,
    response: Response::Stream(Shape::Object(&[("event", Shape::String)])),
});

pub const HOLD_BACKSPACE: Operation = Operation::new(
    "prompt.hold.backspace",
    "Hold one unmodified Backspace on an exact draft for up to 10 seconds",
    "Claude TUI · textEntry onKeyDown",
    ROUTES,
)
.bind(Contract {
    path: "runtime intercept backspace",
    args: || {
        let mut args = target();
        args.extend([
            option("expect", "CURRENT").required(true),
            option("timeout-ms", "MILLISECONDS").required(true),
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
    let result = conn.call(
        "Runtime.callFunctionOn",
        json!({
            "objectId":renderer,"functionDeclaration":script,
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

fn emit(op: &Operation, shape: Shape, item: Value) -> Result<()> {
    if !shape.accepts(&item) {
        return Err("unexpected live event".into());
    }
    let record = json!({"meta":{"harness":crate::harnesses::claude::NAME,"capability":op.name,"implementation":"inspector","outcome":"observed"},"result":item});
    let mut out = std::io::stdout().lock();
    writeln!(out, "{record}")?;
    out.flush()?;
    Ok(())
}

fn stream(
    conn: &mut Inspector,
    script: &str,
    op: &Operation,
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
            emit(op, shape, json!({"event":"armed"}))?;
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
                if crate::transports::process::output_disconnected()? {
                    break;
                }
                continue;
            }
            emit(op, shape, item)?;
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
    op: &Operation,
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
