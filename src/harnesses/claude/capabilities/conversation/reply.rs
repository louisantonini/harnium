use crate::core::contract::*;
use crate::core::{Implementation, Operation, Target};

pub const SHAPE: Shape = Shape::Object(&[
    ("status", Shape::String),
    ("text", Shape::Nullable(&Shape::String)),
    ("message_id", Shape::Nullable(&Shape::String)),
    ("stop_reason", Shape::Nullable(&Shape::String)),
    ("turn_active", Shape::Boolean),
    ("turn_index", Shape::Integer),
]);

pub const REPLY: Operation = Operation::new(
    "reply",
    "Read the latest assistant answer for the active turn, distinguishing absent, partial and completed responses (experimental)",
    "Claude TUI · transcript.getSnapshot, turn.getSnapshot and turn.stream.previewStore",
    &[Implementation {
        id: "inspector",
        interface: "Bun inspector over private Unix socket",
        custom: true,
        target: Target::Socket(include_str!("reply.js")),
        tested: None,
    }
    .tested_on(
        "2.1.332",
        "tests/reply.py",
        "opt-in interactive TUI live reply inspection",
    )],
)
.bind(Contract::read(
    "runtime inspect reply",
    || {
        vec![
            option("socket", "PATH").required(true),
            option("instance", "ID"),
        ]
    },
    SHAPE,
));

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn shape_accepts_absent_partial_and_completed_payloads() {
        assert!(SHAPE.accepts(&json!({
            "status": "absent",
            "text": null,
            "message_id": null,
            "stop_reason": null,
            "turn_active": false,
            "turn_index": 0
        })));
        assert!(SHAPE.accepts(&json!({
            "status": "partial",
            "text": "Hello ",
            "message_id": "msg_1",
            "stop_reason": null,
            "turn_active": true,
            "turn_index": 1
        })));
        assert!(SHAPE.accepts(&json!({
            "status": "completed",
            "text": "Hello world!",
            "message_id": "msg_1",
            "stop_reason": "end_turn",
            "turn_active": false,
            "turn_index": 1
        })));
    }

    #[test]
    fn shape_rejects_missing_or_wrong_typed_fields() {
        assert!(!SHAPE.accepts(&json!({"status": "absent"})));
        assert!(!SHAPE.accepts(&json!({
            "status": "completed",
            "text": 123,
            "message_id": null,
            "stop_reason": "end_turn",
            "turn_active": false,
            "turn_index": 1
        })));
        assert!(!SHAPE.accepts(&json!({
            "status": "completed",
            "text": "ok",
            "message_id": null,
            "stop_reason": "end_turn",
            "turn_active": "no",
            "turn_index": 1
        })));
    }
}
