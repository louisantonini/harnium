use crate::core::Operation;

pub const OPERATIONS: &[Operation] = &[
    Operation::discovered(
        "draft",
        "Read the current draft",
        "Claude TUI composer · value and cursorOffset",
    ),
    Operation::discovered(
        "draft.edit",
        "Edit the current draft without submitting",
        "Claude TUI composer · onChange",
    ),
    Operation::discovered(
        "queue",
        "Inspect pending messages",
        "Claude TUI · messageQueue.getCommandQueueSnapshot",
    ),
    Operation::discovered(
        "actions",
        "Discover registered chat actions",
        "Claude TUI · keyHandlerRegistry and hasHandler",
    ),
    Operation::discovered(
        "subagents",
        "Inspect active subagents",
        "Claude TUI · store.getState().runningSubagents and tasks",
    ),
    Operation::discovered(
        "turn.status",
        "Inspect query activity and loading state",
        "Claude TUI · turn.getSnapshot",
    ),
    Operation::discovered(
        "turn.stream",
        "Inspect streaming tool and thinking indicators",
        "Claude TUI · turn.stream.getSnapshot",
    ),
];
