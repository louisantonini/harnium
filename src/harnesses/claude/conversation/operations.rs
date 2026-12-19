use crate::core::{Implementation, Operation, Target};

macro_rules! live {
    ($id:literal,$purpose:literal,$source:literal,$file:literal $(,)?) => {
        Operation::new(
            $id,
            concat!("SOCKET  ", $purpose, " (experimental)"),
            $source,
            &[Implementation {
                id: "inspector",
                interface: "Bun inspector over private Unix socket",
                custom: true,
                target: Target::Socket(|args| super::inspector::inspect(args, include_str!($file))),
                tested: Some("2.1.332"),
            }],
        )
    };
}

pub const OPERATIONS: &[Operation] = &[
    live!(
        "draft",
        "Read the focused composer's text and cursor offset",
        "Claude TUI composer · value and cursorOffset",
        "draft.js"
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
    ),
    live!(
        "actions",
        "Discover registered chat actions",
        "Claude TUI · keyHandlerRegistry and hasHandler",
        "actions.js",
    ),
    live!(
        "subagents",
        "Inspect active subagents",
        "Claude TUI · store.getState().runningSubagents and tasks",
        "subagents.js",
    ),
    live!(
        "turn.status",
        "Inspect query activity and loading state",
        "Claude TUI · turn.getSnapshot",
        "turn.js",
    ),
    live!(
        "turn.stream",
        "Inspect streaming tool and thinking indicators",
        "Claude TUI · turn.stream.getSnapshot",
        "turn_stream.js",
    ),
];
