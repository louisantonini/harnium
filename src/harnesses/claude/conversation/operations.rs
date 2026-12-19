use crate::core::contract::*;
use crate::core::{Implementation, Operation, Target};

macro_rules! live {
    ($id:literal,$purpose:literal,$source:literal,$file:literal,$shape:literal,$test:literal $(,)?) => {
        Operation::new(
            $id,
            concat!("SOCKET  ", $purpose, " (experimental)"),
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
            || vec![option("socket", "PATH").required(true)],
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
        "{text:string,cursor_offset:integer}",
        "tests/draft.py"
    ),
    Operation::discovered(
        "draft.edit",
        "Edit the current draft without submitting",
        "Claude TUI composer · onChange",
    ),
    live!(
        "queue",
        "Inspect pending messages",
        "Claude TUI · messageQueue.getCommandQueueSnapshot",
        "queue.js",
        "{messages:[{text:string,wait:boolean}]}",
        "tests/draft.py",
    ),
    live!(
        "actions",
        "Discover registered chat actions",
        "Claude TUI · keyHandlerRegistry and hasHandler",
        "actions.js",
        "{actions:[string]}",
        "tests/draft.py",
    ),
    live!(
        "subagents",
        "Inspect active subagents",
        "Claude TUI · store.getState().runningSubagents and tasks",
        "subagents.js",
        "{running:integer,subagents:[object]}",
        "tests/live.py",
    ),
    live!(
        "turn.status",
        "Inspect query activity and loading state",
        "Claude TUI · turn.getSnapshot",
        "turn.js",
        "{query_active:boolean,loading:boolean}",
        "tests/draft.py",
    ),
    live!(
        "turn.stream",
        "Inspect streaming tool and thinking indicators",
        "Claude TUI · turn.stream.getSnapshot",
        "turn_stream.js",
        "{tool_uses:[object],thinking:object|null}",
        "tests/live.py",
    ),
];
