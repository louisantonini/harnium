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
pub mod quota;
pub mod reply;
pub mod runtime;
pub mod subagent;
use crate::core::contract::*;
use crate::core::{Binding, Target};

macro_rules! live {
    ($id:literal,$purpose:literal,$file:literal,$shape:expr $(,)?) => {
        Binding::new(
            $id,
            concat!($purpose, " (experimental)"),
            &Target::Socket(include_str!($file)),
        )
        .bind(Contract::read(
            concat!("runtime inspect ", $id),
            crate::harnesses::claude::bindings::inspector_target,
            $shape,
        ))
    };
}

pub const BINDINGS: &[Binding] = &[
    live!(
        "draft",
        "Read the focused composer's text and cursor offset",
        "draft.js",
        Shape::Object(&[("text", Shape::String), ("cursor_offset", Shape::Integer)])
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
    subagent::SEND_MESSAGE,
    agent_details::INSPECT,
    account_usage::INSPECT,
    context::INSPECT,
    permission_mode::INSPECT,
    live!(
        "queue",
        "Inspect pending messages",
        "queue.js",
        Shape::Object(&[(
            "messages",
            Shape::Array(&control::QUEUE_MESSAGE_SHAPE)
        )]),
    ),
    live!(
        "actions",
        "Discover registered chat actions",
        "actions.js",
        Shape::Object(&[("actions", Shape::Array(&Shape::String))]),
    ),
    live!(
        "subagents",
        "Inspect active subagents",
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
    ),
    live!(
        "turn.status",
        "Inspect query activity and loading state",
        "turn.js",
        Shape::Object(control::TURN_STATUS_FIELDS),
    ),
    live!(
        "turn.stream",
        "Inspect streaming tool and thinking indicators",
        "turn_stream.js",
        Shape::Object(&[
            (
                "tool_uses",
                Shape::Array(&Shape::Object(&[
                    ("index", Shape::Integer),
                    ("id", Shape::String),
                    ("name", Shape::String),
                    ("type", Shape::Nullable(&Shape::String)),
                    ("input", Shape::Nullable(&Shape::Any)),
                    ("extra", Shape::Nullable(&Shape::Any)),
                ]))
            ),
            (
                "thinking",
                Shape::Nullable(&Shape::Object(&[
                    ("streaming", Shape::Boolean),
                    ("streaming_ended_at", Shape::Nullable(&Shape::Any)),
                    ("thinking_present", Shape::Boolean),
                    ("redacted_fields", Shape::Array(&Shape::String)),
                ]))
            ),
            ("user_input_on_processing", Shape::Nullable(&Shape::String)),
            ("placeholder_origin", Shape::Nullable(&Shape::Any)),
            ("following_prompts_on_processing", Shape::Array(&Shape::Any)),
            ("placeholder_waited_in_queue", Shape::Nullable(&Shape::Boolean)),
            (
                "tool_progress",
                Shape::Array(&Shape::Object(&[
                    ("tool_use_id", Shape::String),
                    ("progress", Shape::Any),
                ]))
            ),
            ("prompts_awaiting_model", Shape::Array(&Shape::Any)),
            ("settled_reply", Shape::Array(&Shape::Any)),
            ("omitted_fields", Shape::Array(&Shape::String)),
        ]),
    ),
];
