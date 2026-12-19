use crate::core::contract::*;
use crate::core::{Implementation, Operation, Target};

macro_rules! live {
    ($id:literal,$purpose:literal,$source:literal,$file:literal,$shape:literal,$test:literal $(,)?) => {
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
