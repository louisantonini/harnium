pub mod account_usage;
pub mod agent_details;
pub mod context;
pub mod control;
pub mod draft;
pub mod interrupt;
pub mod model;
pub mod permission_mode;
pub mod question;
pub mod queue;
pub mod reply;
pub mod runtime;
use crate::core::contract::*;
use crate::core::{Implementation, Operation, Target};

macro_rules! live {
    ($id:literal,$purpose:literal,$source:literal,$file:literal,$shape:expr,$test:literal $(,)?) => {
        Operation::new(
            $id,
            concat!($purpose, " (experimental)"),
            $source,
            &[Implementation {
                id: "inspector",
                interface: "Bun inspector over private Unix socket",
                custom: true,
                target: Target::Socket(include_str!($file)),
                tested: None,
            }
            .tested_on("2.1.332", $test, "opt-in interactive TUI")],
        )
        .bind(Contract::read(
            concat!("inspect ", $id),
            || {
                vec![
                    option("socket", "PATH").required(true),
                    option("instance", "ID"),
                ]
            },
            $shape,
        ))
    };
}

pub const OPERATIONS: &[Operation] = &[
    live!(
        "draft",
        "Read the focused composer's text and cursor offset",
        "Claude TUI composer · value and cursorOffset",
        "draft.js",
        Shape::Object(&[("text", Shape::String), ("cursor_offset", Shape::Integer)]),
        "tests/draft.py"
    ),
    control::EDIT,
    draft::CURSOR,
    draft::INSERT,
    control::SEND,
    queue::SUBMIT,
    control::OBSERVE,
    control::QUEUE_OBSERVE,
    control::SUBAGENTS_OBSERVE,
    control::HOLD,
    control::HOLD_BACKSPACE,
    reply::REPLY,
    interrupt::ACTIVE,
    interrupt::CANCEL,
    question::INSPECT,
    question::ANSWER,
    question::ANSWER_MULTI,
    model::INSPECT,
    model::SET,
    runtime::MODEL_CHOICES,
    runtime::EFFORT,
    agent_details::INSPECT,
    account_usage::INSPECT,
    context::INSPECT,
    permission_mode::INSPECT,
    live!(
        "queue",
        "Inspect pending messages",
        "Claude TUI · messageQueue.getCommandQueueSnapshot",
        "queue.js",
        Shape::Object(&[(
            "messages",
            Shape::Array(&Shape::Object(&[
                ("text", Shape::String),
                ("wait", Shape::Boolean)
            ]))
        )]),
        "tests/draft.py",
    ),
    live!(
        "actions",
        "Discover registered chat actions",
        "Claude TUI · keyHandlerRegistry and hasHandler",
        "actions.js",
        Shape::Object(&[("actions", Shape::Array(&Shape::String))]),
        "tests/draft.py",
    ),
    live!(
        "subagents",
        "Inspect active subagents",
        "Claude TUI · store.getState().runningSubagents and tasks",
        "subagents.js",
        Shape::Object(&[
            ("running", Shape::Integer),
            (
                "subagents",
                Shape::Array(&Shape::Object(&[
                    ("id", Shape::String),
                    ("type", Shape::String),
                    ("status", Shape::String),
                    ("background", Shape::Boolean)
                ]))
            )
        ]),
        "tests/live.py",
    ),
    live!(
        "turn.status",
        "Inspect query activity and loading state",
        "Claude TUI · turn.getSnapshot",
        "turn.js",
        Shape::Object(&[
            ("query_active", Shape::Boolean),
            ("loading", Shape::Boolean)
        ]),
        "tests/draft.py",
    ),
    live!(
        "turn.stream",
        "Inspect streaming tool and thinking indicators",
        "Claude TUI · turn.stream.getSnapshot",
        "turn_stream.js",
        Shape::Object(&[
            (
                "tool_uses",
                Shape::Array(&Shape::Object(&[
                    ("id", Shape::String),
                    ("name", Shape::String),
                    ("index", Shape::Integer)
                ]))
            ),
            (
                "thinking",
                Shape::Nullable(&Shape::Object(&[("streaming", Shape::Boolean)]))
            )
        ]),
        "tests/live.py",
    ),
];

#[rustfmt::skip]
pub const INVENTORY:&[Operation]=&[
    Operation::discovered(
        "interactive.command.clear",
        "Start a fresh conversation while retaining loops",
        "/clear /new /reset",
    ),
    Operation::discovered(
        "interactive.command.compact",
        "Summarize the conversation with optional instructions",
        "/compact",
    ),
    Operation::discovered(
        "interactive.command.rewind",
        "Restore code, conversation or both from a checkpoint",
        "/rewind /checkpoint /undo",
    ),
    Operation::discovered(
        "interactive.command.usage",
        "Inspect session costs, activity and usage limits",
        "/usage /cost /stats",
    ),
    query!("turn.interrupt",interrupt,"Interrupt the current query and return a receipt when supported"),
    query!("context",getContextUsage,"Read context usage by category","/context"),
    query!("usage",usage_EXPERIMENTAL_MAY_CHANGE_DO_NOT_RELY_ON_THIS_API_YET,"Read structured cost and usage data (experimental)"),
    query!("files.rewind",rewindFiles,"Preview or restore tracked files at a user message checkpoint"),
    query!("files.seed-read",seedReadState,"Seed the file read cache if the modification time matches"),
    query!("send",streamInput,"Stream user messages into a running SDK query"),
    query!("task.stop",stopTask,"Stop a running task by ID"),
    query!("task.background",backgroundTasks,"Move eligible running tasks to the background"),
];
